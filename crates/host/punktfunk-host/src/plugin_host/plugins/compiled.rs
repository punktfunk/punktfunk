//! Where the Windows runner keeps plugins compiled ahead of time (`sdk/src/compile.ts`), and who
//! may do what there. The program folder `<config>\plugin-compiled` holds the program files: the
//! runner's account writes them, and each plugin's container reads and runs them. In its `work`
//! folder the runner makes one folder per compile, and the compile container writes only there
//! and in its own profile folder, which the host deletes before and after each compile. The host
//! makes both folders admin-only with a protected DACL, so an ACE on the program folder never
//! reaches the work folder.
//! Pin: the tests below, and `sdk/test/compile.test.ts` for the runner's side.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// The program folder, under the config dir.
pub(crate) const PROGRAM_DIR: &str = "plugin-compiled";
/// The work folder, under the program folder.
pub(crate) const WORK_DIR: &str = "work";

/// Who holds an ACE on the two folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grantee {
    /// The runner's account.
    Runner,
    /// A plugin's files capability.
    Plugin,
    /// The compile container's capability.
    Compiler,
}

/// What a grantee may do in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Right {
    /// Read and run.
    Run,
    Modify,
    /// Modify on what is made inside the folder, not on the folder itself.
    ModifyInside,
}

/// The right `who` holds on the program folder and on the work folder. A runner that does not
/// compile (a seat's, or one with the sandbox off) gives nobody either folder.
pub(crate) fn rights(who: Grantee, compiles: bool) -> (Option<Right>, Option<Right>) {
    match (compiles, who) {
        (false, _) => (None, None),
        (true, Grantee::Runner) => (Some(Right::Modify), Some(Right::Modify)),
        (true, Grantee::Plugin) => (Some(Right::Run), None),
        (true, Grantee::Compiler) => (None, Some(Right::ModifyInside)),
    }
}

/// The program folder and the work folder under `config`, each made admin-only when missing, as
/// real paths. A folder that is a link, or that can't be made, is `None` and gets no ACE: the
/// runner's account writes in the program folder, and icacls would follow a link left there.
/// An existing folder is never locked again, which would strip its ACEs.
pub(crate) fn folders(config: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let program = prepare(&config.join(PROGRAM_DIR));
    let work = program.as_deref().and_then(|p| prepare(&p.join(WORK_DIR)));
    (program, work)
}

fn prepare(dir: &Path) -> Option<PathBuf> {
    if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        tracing::warn!(dir = %dir.display(), "compiled-plugin folder is a link and gets no ACE");
        return None;
    }
    if !dir.is_dir()
        && let Err(e) = pf_paths::create_private_dir(dir)
    {
        tracing::warn!(dir = %dir.display(), error = %e, "compiled-plugin folder not created");
        return None;
    }
    Some(crate::hostsys::files::real(dir))
}

/// `work` as a compile may use it: a folder strictly inside the work folder `root`. Both are
/// compared as real paths, so neither a link nor `..` leads out. Windows gets the plain spelling
/// back, not the `\\?\` one, since it becomes the compile's current folder.
pub(crate) fn work_inside(work: &Path, root: &Path) -> Result<PathBuf> {
    let root = root
        .canonicalize()
        .with_context(|| format!("resolve {}", root.display()))?;
    let real = work
        .canonicalize()
        .with_context(|| format!("resolve {}", work.display()))?;
    if real == root || !real.starts_with(&root) || !real.is_dir() {
        bail!(
            "{} is not a folder inside {}",
            work.display(),
            root.display()
        );
    }
    Ok(crate::hostsys::files::real(work))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runner's account writes both folders, a plugin reads and runs the programs and never
    /// sees the work folder, and the compile container writes only inside the work folder.
    #[test]
    fn who_gets_what_on_the_two_folders() {
        use Grantee::*;
        use Right::*;
        assert_eq!(rights(Runner, true), (Some(Modify), Some(Modify)));
        assert_eq!(rights(Plugin, true), (Some(Run), None));
        assert_eq!(rights(Compiler, true), (None, Some(ModifyInside)));
    }

    /// A seat's runner, or one with the sandbox off, compiles nothing, so nobody gets a folder.
    #[test]
    fn a_runner_that_does_not_compile_gives_no_folder() {
        for who in [Grantee::Runner, Grantee::Plugin, Grantee::Compiler] {
            assert_eq!(rights(who, false), (None, None), "{who:?}");
        }
    }

    /// Both folders are made when missing; a work folder that is a link gets nothing.
    #[cfg(unix)]
    #[test]
    fn missing_folders_are_made_and_a_link_gets_nothing() {
        let config = tempfile::tempdir().unwrap();
        let (program, work) = folders(config.path());
        let program = program.unwrap();
        assert!(work.unwrap().is_dir());
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::remove_dir(program.join(WORK_DIR)).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), program.join(WORK_DIR)).unwrap();
        assert_eq!(folders(config.path()), (Some(program), None));
    }

    /// A compile runs in a folder inside the work folder, never the work folder itself or one a
    /// link or `..` leads out to.
    #[test]
    fn a_compile_runs_only_inside_the_work_folder() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("work");
        let inside = root.join(".work-1");
        std::fs::create_dir_all(&inside).unwrap();
        let outside = base.path().join("other");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(
            work_inside(&inside, &root).unwrap(),
            crate::hostsys::files::real(&inside)
        );
        assert!(work_inside(&root, &root).is_err());
        assert!(work_inside(&outside, &root).is_err());
        assert!(work_inside(&root.join("..").join("other"), &root).is_err());
        assert!(work_inside(&root.join(".work-missing"), &root).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join(".work-link")).unwrap();
            assert!(work_inside(&root.join(".work-link"), &root).is_err());
        }
    }
}
