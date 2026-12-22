//! A copy of a shared folder for overlayfs, which can't read a case-folded one.
//!
//! SteamOS keeps `/home` on an ext4 that can fold the case of names, and Proton turns that on for
//! the `drive_c` of each prefix it makes there. An overlay over such a folder mounts, then fails
//! every file in it. Folding is a mark on each folder, set only while it is empty. So the copy has
//! new folders without the mark, and a hard link to each file: it takes no space, and lies on the
//! file's own filesystem. The overlay keeps a seat's writes off those files, as it does without a
//! copy.
//!
//! [`super::mount_share`] makes the copy before each start and [`run`] removes it after, so a game
//! the owner deletes gives its space back once the seat stops.

use rustix::fs::{AtFlags, FileType, Gid, Mode, OFlags, Uid};
use rustix::io::Errno;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

/// The copy's folder in an overlay's, root's alone: the files keep their modes in the copy.
const DIR: &str = "unfolded";
/// `FS_CASEFOLD_FL` of `linux/fs.h`.
const CASEFOLD: u32 = 0x4000_0000;

/// What the copy leaves out of a prefix: the owner's profile, which the mask covers anyway. A link
/// would keep a save the owner deletes.
const PROFILE: [&str; 2] = ["pfx/drive_c/users", "pfx/user.reg"];

/// Removes the copy in `overlay`, an overlay's folder.
pub fn run(overlay: &str) -> u8 {
    if !super::mount_share::upper_ok(overlay) {
        eprintln!("seat stage: {overlay} is no overlay's folder");
        return 1;
    }
    match remove(Path::new(overlay)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("seat stage: copy in {overlay} not removed: {error}");
            1
        }
    }
}

fn remove(overlay: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(overlay.join(DIR)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether `dir` or a folder below it folds case. A filesystem without the mark answers for the
/// first folder, so only a drive that has it is walked.
pub(super) fn folds(dir: &OwnedFd) -> std::io::Result<bool> {
    let flags = match rustix::fs::ioctl_getflags(dir) {
        Ok(flags) => flags.bits(),
        Err(Errno::NOTTY | Errno::OPNOTSUPP | Errno::INVAL) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if flags & CASEFOLD != 0 {
        return Ok(true);
    }
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        if let Some(below) = folder(dir, entry.file_name(), entry.file_type())?
            && folds(&below)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The copy of `source`, opened as `folder`, in `overlay`, an overlay's folder on the same drive.
/// An earlier copy goes first. `masked` leaves out [`PROFILE`].
pub(super) fn copy(
    source: &Path,
    folder: &OwnedFd,
    overlay: &Path,
    masked: bool,
) -> std::io::Result<PathBuf> {
    remove(overlay)?;
    let closed = Mode::RWXU;
    rustix::fs::mkdir(overlay.join(DIR), closed)?;
    // The kernel links within one mount only. SteamOS binds the seats' folder from `/home`, so the
    // copy is made through the mount that holds the source.
    let dir = beside(source, &overlay.join(DIR))?;
    let to = open(rustix::fs::CWD, &dir)?;
    rustix::fs::mkdirat(&to, "root", closed)?;
    let to = open(&to, "root")?;
    let skip: &[&str] = if masked { &PROFILE } else { &[] };
    fill(folder, &to, Path::new(""), skip)?;
    Ok(overlay.join(DIR).join("root"))
}

/// `path` as the mount that holds `source` shows it, when both are on one filesystem.
fn beside(source: &Path, path: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    let elsewhere = || std::io::Error::other("the seats' folder is on another drive");
    let (from, to) = (mount_of(source)?, mount_of(path)?);
    let shown = (path.strip_prefix(&to.target).ok())
        .map(|below| to.root.join(below))
        .and_then(|inner| Some(from.target.join(inner.strip_prefix(&from.root).ok()?)))
        .filter(|_| from.device == to.device)
        .ok_or_else(elsewhere)?;
    let id = |path: &Path| std::fs::symlink_metadata(path).map(|m| (m.dev(), m.ino()));
    if id(&shown)? != id(path)? {
        return Err(elsewhere());
    }
    Ok(shown)
}

struct Mount {
    device: String,
    /// The folder of the filesystem the mount shows.
    root: PathBuf,
    target: PathBuf,
}

fn mount_of(path: &Path) -> std::io::Result<Mount> {
    let bad = || std::io::Error::other(format!("read the mount of {}", path.display()));
    let args = ["-J", "-v", "-o", "MAJ:MIN,FSROOT,TARGET", "--target"];
    let args = [&args[..], &[path.to_str().ok_or_else(bad)?]].concat();
    let found =
        super::run("findmnt", "findmnt", &args).map_err(|e| std::io::Error::other(e.message))?;
    let found: serde_json::Value = serde_json::from_str(&found)?;
    let of = |key: &str| Some(found["filesystems"][0][key].as_str()?.to_owned());
    let mount = || {
        Some(Mount {
            device: of("maj:min")?,
            root: of("fsroot")?.into(),
            target: of("target")?.into(),
        })
    };
    mount().ok_or_else(bad)
}

/// Fills `to` with a folder for each folder in `from`, and a link to everything else. `at` is
/// `from`'s path in the shared folder; what `skip` names is left out. The folder takes the owner
/// and mode of `from` last, and what goes away meanwhile is left out.
fn fill(from: &OwnedFd, to: &OwnedFd, at: &Path, skip: &[&str]) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    for entry in rustix::fs::Dir::read_from(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let path = at.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
        if skip.iter().any(|skipped| path == Path::new(skipped))
            || matches!(name.to_bytes(), b"." | b"..")
        {
            continue;
        }
        if let Some(below) = folder(from, name, entry.file_type())? {
            rustix::fs::mkdirat(to, name, Mode::RWXU)?;
            fill(&below, &open(to, name)?, &path, skip)?;
            continue;
        }
        match rustix::fs::linkat(from, name, to, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let stat = rustix::fs::fstat(from)?;
    let (uid, gid) = (Uid::from_raw(stat.st_uid), Gid::from_raw(stat.st_gid));
    rustix::fs::fchown(to, Some(uid), Some(gid))?;
    Ok(rustix::fs::fchmod(to, Mode::from_raw_mode(stat.st_mode))?)
}

/// The folder `name` in `dir`, opened, or `None` for a file, a link, and what went away.
fn folder(
    dir: &OwnedFd,
    name: &std::ffi::CStr,
    kind: FileType,
) -> std::io::Result<Option<OwnedFd>> {
    if matches!(name.to_bytes(), b"." | b"..")
        || !matches!(kind, FileType::Directory | FileType::Unknown)
    {
        return Ok(None);
    }
    match open(dir, name) {
        Ok(below) => Ok(Some(below)),
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// `path` in `at`, a folder and not a link.
fn open(at: impl AsFd, path: impl rustix::path::Arg) -> rustix::io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(at, path, flags, Mode::empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    /// The copy has the owner's files themselves in folders of its own, without the profile of a
    /// prefix, and goes without them.
    #[test]
    fn a_copy_links_each_file_and_leaves_the_profile_out() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let (prefix, overlay) = (base.join("my prefix"), base.join("overlay"));
        let game = prefix.join("pfx/drive_c/Game");
        for made in [&game, &prefix.join("pfx/drive_c/users/steamuser"), &overlay] {
            std::fs::create_dir_all(made).unwrap();
        }
        for file in [
            "system.reg",
            "user.reg",
            "drive_c/Game/Game.exe",
            "drive_c/users/save",
        ] {
            std::fs::write(prefix.join("pfx").join(file), "owner").unwrap();
        }
        std::os::unix::fs::symlink("../drive_c", prefix.join("pfx/c:")).unwrap();
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o750)).unwrap();
        let from = open(rustix::fs::CWD, &prefix).unwrap();
        for _ in 0..2 {
            copy(&prefix, &from, &overlay, true).unwrap();
        }
        let made = copy(&prefix, &from, &overlay, true).unwrap().join("pfx");
        let meta = |path: PathBuf| std::fs::symlink_metadata(path).unwrap();
        let file = "drive_c/Game/Game.exe";
        assert_eq!(
            meta(made.join(file)).ino(),
            meta(prefix.join("pfx").join(file)).ino()
        );
        assert_eq!(meta(made.join("drive_c/Game")).mode() & 0o777, 0o750);
        assert!(meta(made.join("c:")).is_symlink());
        assert!(made.join("system.reg").exists());
        assert!(!made.join("user.reg").exists() && !made.join("drive_c/users").exists());
        assert_eq!(meta(overlay.join(DIR)).mode() & 0o777, 0o700);
        remove(&overlay).unwrap();
        remove(&overlay).unwrap();
        assert!(!overlay.join(DIR).exists());
        assert_eq!(
            std::fs::read(prefix.join("pfx").join(file)).unwrap(),
            b"owner"
        );
    }
}
