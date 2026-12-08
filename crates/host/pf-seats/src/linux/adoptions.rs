//! The emulators the box owner adopted, for every made seat to run.
//!
//! The owner's host lists them in its hermir prefix, in `adopted.json`. [`refresh`] puts the rows
//! a made seat may run into the box library as [`LIST`]. Each made seat's trust copy carries the
//! list ([`super::library_copy::refresh_seat_library`]), and the seat's host reads it as copies of
//! its own, with its own config and saves. A row goes on the list when every account may run its
//! program and only the owner or root can change what runs ([`shared_program`]). The list names
//! the program's real path, the one the check walked. A row kept off the list is a line of the
//! seat check ([`diagnostics`]).
//!
//! The check walks paths the owner chose, maybe on a network mount that hangs. So it runs on a
//! thread of its own, outside the copy lock, and [`refresh`] copies its last answer.

use super::layout::{box_library_dir, io_err};
use super::safe_open;
use super::trust_copy::{open_copy, put_file, Reader, MAX_TRUST_BYTES};
use crate::backend::BackendError;
use crate::ipc::Diagnostic;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat};
use std::ffi::OsStr;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The rows a made seat may run, in hermir's `adopted.json` form, beside the library a made seat's host reads.
pub const LIST: &str = "emulator-adoptions.json";
/// The list with no row on it.
const NONE: &[u8] = b"[]";

/// The owner's hermir prefix, under the owner's home, and the list of copies the owner adopted.
const PREFIX: [&str; 4] = [".local", "share", "punktfunk", "emulators"];
const ADOPTED: &str = "adopted.json";

/// How long an answer for unchanged rows stands: a program's owner or mode can change under it.
const RECHECK: Duration = Duration::from_secs(30);
/// A check that runs this long hangs on some path. Until it ends, the list is empty.
const STUCK: Duration = Duration::from_secs(120);
/// Names one check of a program's folder reads. An emulator's folder holds a few hundred.
const MAX_FOLDER_NAMES: usize = 4096;
/// `statfs`'s `f_type` for FUSE. A FUSE filesystem reports whatever owner and mode it likes.
#[cfg(target_os = "linux")]
const FUSE_SUPER_MAGIC: rustix::fs::FsWord = 0x6573_5546;
/// Another unix builds this module for its tests, and its `statfs` has a `u32` type field.
#[cfg(not(target_os = "linux"))]
const FUSE_SUPER_MAGIC: u32 = 0x6573_5546;

/// One row of hermir's `adopted.json`.
#[derive(serde::Deserialize, serde::Serialize)]
struct Adopted {
    emulator: String,
    exe: PathBuf,
}

/// Why a row is kept from seats. Its `Display` is the log's wording.
#[derive(Clone, Debug, PartialEq)]
enum Why {
    /// No file at the path. The owner's own host lists no such copy either.
    Gone,
    /// The group or everyone may write to this file or folder.
    Writable(PathBuf),
    /// Any other reason, in the log's words.
    Other(String),
}

impl From<String> for Why {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => f.write_str("the path names no file"),
            Self::Writable(path) => write!(f, "other accounts can change {}", path.display()),
            Self::Other(why) => f.write_str(why),
        }
    }
}

/// One row kept from seats: its program as the owner wrote it, and why. `exe` is `None` when
/// the owner's whole list couldn't be read.
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    exe: Option<PathBuf>,
    why: Why,
}

impl std::fmt::Display for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.exe {
            Some(exe) => write!(f, "{}: {}", exe.display(), self.why),
            None => write!(f, "{ADOPTED}: {}", self.why),
        }
    }
}

/// One finished check: the rows it read for which owner, when, the list it made and the rows it
/// kept from seats.
struct Checked {
    rows: Vec<u8>,
    owner: u32,
    at: Instant,
    list: Vec<u8>,
    refused: Vec<Kept>,
}

/// The last finished check, and since when one runs, if one does.
static CHECKER: Mutex<(Option<Checked>, Option<Instant>)> = Mutex::new((None, None));

/// Brings [`LIST`] in the box library level with the owner's `adopted.json` in `home`, for
/// `reader`: the rows the last check passed. A check starts when the rows or `owner` changed, or
/// the last one is [`RECHECK`] old. Until a check of the current rows has finished, the list stays
/// as it is. No such file, one that can't be read and a check past [`STUCK`] empty it. Without
/// rows the last check is forgotten too, so [`diagnostics`] names no row that is gone.
/// Returns whether the list changed.
pub(super) fn refresh(
    home: &Path,
    owner: u32,
    state: &Path,
    reader: Reader,
) -> Result<bool, BackendError> {
    let io = |what: &str, e| io_err("box_adoptions", what, e);
    let (rows, unread) = match owner_rows(home) {
        Ok(rows) => (rows, None),
        Err(e) => (None, Some(io("read the owner's adopted emulators", e))),
    };
    let list = match rows {
        Some(rows) => match last_list(rows, owner, home) {
            Some(list) => list,
            None => return Ok(false),
        },
        None => {
            CHECKER.lock().unwrap_or_else(|e| e.into_inner()).0 = None;
            NONE.to_vec()
        }
    };
    let (dst, reader) =
        open_copy(&box_library_dir(state), reader).map_err(|e| io("open the library copy", e))?;
    let changed =
        put_file(&dst, LIST, &list, reader).map_err(|e| io("write the adoptions list", e))?;
    unread.map_or(Ok(changed), Err)
}

/// The bytes of the owner's `adopted.json`; `None` when it, or a folder on the way, is absent.
fn owner_rows(home: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let prefix = match safe_open::dir(home).and_then(|at| safe_open::walk(at, &PREFIX)) {
        Ok(Some(prefix)) => prefix,
        Ok(None) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let rows = safe_open::read_at(prefix, ADOPTED, MAX_TRUST_BYTES)?;
    Ok(rows.map(|(bytes, _)| bytes))
}

/// The list the last check of `rows` for `owner` made, or `None` before one has finished. Starts
/// a check on its own thread when [`refresh`] says one is due and none runs.
fn last_list(rows: Vec<u8>, owner: u32, home: &Path) -> Option<Vec<u8>> {
    let mut checker = CHECKER.lock().unwrap_or_else(|e| e.into_inner());
    let (last, running) = &mut *checker;
    if running.is_some_and(|since| since.elapsed() >= STUCK) {
        return Some(NONE.to_vec());
    }
    let current = last.as_ref().filter(|c| c.rows == rows && c.owner == owner);
    let list = current.map(|c| c.list.clone());
    if running.is_none() && current.is_none_or(|c| c.at.elapsed() >= RECHECK) {
        let home = home.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("seats-adoptions".into())
            .spawn(move || store(rows, owner, &home));
        match spawned {
            Ok(_) => *running = Some(Instant::now()),
            Err(error) => tracing::warn!(%error, "adopted emulators not checked"),
        }
    }
    list
}

/// Runs [`check`] on `rows` and stores its answer for [`last_list`]. A refusal the last check
/// didn't make is logged. A check that panics stores nothing, and the next tick starts another.
fn store(rows: Vec<u8>, owner: u32, home: &Path) {
    let root = Path::new("/");
    let answer = std::panic::catch_unwind(|| check(&rows, owner, home, root));
    let mut checker = CHECKER.lock().unwrap_or_else(|e| e.into_inner());
    checker.1 = None;
    let Ok((list, refused)) = answer else { return };
    let before = checker.0.take().map(|c| c.refused).unwrap_or_default();
    for kept in refused.iter().filter(|kept| !before.contains(kept)) {
        tracing::warn!(reason = %kept, "adopted emulator kept from seats");
    }
    let at = Instant::now();
    checker.0 = Some(Checked {
        rows,
        owner,
        at,
        list,
        refused,
    });
}

/// The list `rows` makes, each row passed with its program's real path ([`shared_program`],
/// walked from `root`), and each row kept from seats with why.
fn check(rows: &[u8], owner: u32, home: &Path, root: &Path) -> (Vec<u8>, Vec<Kept>) {
    let mut passed = Vec::new();
    let mut refused = Vec::new();
    match serde_json::from_slice::<Vec<Adopted>>(rows) {
        Ok(adopted) => {
            for row in adopted {
                let fit = match crate::ipc::valid_emulator_id(&row.emulator) {
                    true => shared_program(&row.exe, owner, home, root),
                    false => Err(format!("{} is not a catalog id", row.emulator).into()),
                };
                match fit {
                    Ok(exe) => passed.push(Adopted { exe, ..row }),
                    Err(why) => refused.push(Kept {
                        exe: Some(row.exe),
                        why,
                    }),
                }
            }
        }
        Err(error) => refused.push(Kept {
            exe: None,
            why: error.to_string().into(),
        }),
    }
    let list = serde_json::to_vec(&passed).unwrap_or_else(|_| NONE.to_vec());
    (list, refused)
}

/// One warning for each program the last check kept from seats, for the seat check. The owner's
/// console lists such a copy as usable and a made seat has none, so this line says why.
pub(super) fn diagnostics() -> Vec<Diagnostic> {
    let checker = CHECKER.lock().unwrap_or_else(|e| e.into_inner());
    checker.0.as_ref().map_or(Vec::new(), |c| lines(&c.refused))
}

/// [`diagnostics`] for `kept`. A write access names its file or folder, which may lie far above
/// the program. A program that is gone gets no line: the console lists no such copy.
fn lines(kept: &[Kept]) -> Vec<Diagnostic> {
    let line = |kept: &Kept| {
        let exe = kept.exe.as_ref()?.display();
        let line = match &kept.why {
            Why::Gone => return None,
            Why::Writable(open) => Diagnostic::warning(
                "adopted_emulator",
                format!(
                    "Seats can't run your emulator copy at {exe} — {} can be changed by its \
                     group or by everyone. Remove that write access, or move the copy to a \
                     folder only you can change.",
                    open.display()
                ),
            )
            .worded("seatcheck_adopted_emulator_writable")
            .param("writable", open.display()),
            Why::Other(_) => Diagnostic::warning(
                "adopted_emulator",
                format!(
                    "Seats can't run your emulator copy at {exe}. Keep it outside your home \
                     folder, in a folder every account can open and no other account can change."
                ),
            )
            .worded("seatcheck_adopted_emulator_kept"),
        };
        Some(line.param("path", exe))
    };
    kept.iter().filter_map(line).collect()
}

/// The real path of `exe` when every account may run it while only `owner` or root can change
/// what it runs. That covers the program, each folder on its path and, unless it is an AppImage,
/// the folder it loads libraries from ([`program_folder`]). Also refused:
///
/// - a set-id file, and anything on FUSE;
/// - a link that leads out of the program's folder;
/// - an AppImage's portable folder beside it, which holds the owner's data;
/// - anything in `home`, the owner's home: a seat sees in there only the folders the owner
///   granted, so such a row works on one box and not on the next.
///
/// The walk starts at `root`, `/` but in tests. The error is why, for the log.
fn shared_program(exe: &Path, owner: u32, home: &Path, root: &Path) -> Result<PathBuf, Why> {
    if !exe.is_absolute() {
        return Err(Why::Other("the path is not absolute".into()));
    }
    let real = std::fs::canonicalize(exe).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Why::Gone,
        _ => Why::Other(format!("the path does not resolve: {e}")),
    })?;
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    if real.starts_with(&home) {
        return Err(Why::Other("it lies in the owner's home folder".into()));
    }
    shared_below(root, &real, owner)?;
    Ok(real)
}

/// [`shared_program`]'s walk down to `real`, a canonical path in `top`, each folder opened in
/// the one above it without following a link, and checked before the walk goes into it.
fn shared_below(top: &Path, real: &Path, owner: u32) -> Result<(), Why> {
    let refused =
        |path: &Path, e: rustix::io::Errno| format!("{} can't be read: {e}", path.display());
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let mut folder = rustix::fs::open(top, flags, Mode::empty()).map_err(|e| refused(top, e))?;
    checked(&folder, top, owner, Want::Folder)?;
    let names: Vec<&OsStr> = match real.strip_prefix(top) {
        Ok(rest) => rest.iter().collect(),
        Err(_) => return Err(format!("{} is not in {}", real.display(), top.display()).into()),
    };
    let mut path = top.to_path_buf();
    let mut above = None;
    for (at, name) in names.iter().enumerate() {
        path.push(name);
        if at + 1 < names.len() {
            let next = rustix::fs::openat(&folder, *name, flags | OFlags::NOFOLLOW, Mode::empty());
            let next = next.map_err(|e| refused(&path, e))?;
            checked(&next, &path, owner, Want::Folder)?;
            above = Some(std::mem::replace(&mut folder, next));
            continue;
        }
        let listed = rustix::fs::statat(&folder, *name, AtFlags::SYMLINK_NOFOLLOW);
        if FileType::from_raw_mode(listed.map_err(|e| refused(&path, e))?.st_mode)
            != FileType::RegularFile
        {
            return Err(format!("{} is not a file", path.display()).into());
        }
        let file_flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = rustix::fs::openat(&folder, *name, file_flags | OFlags::CLOEXEC, Mode::empty())
            .map_err(|e| refused(&path, e))?;
        checked(&file, &path, owner, Want::Program)?;
        return program_folder(folder, above, &file, &path, owner);
    }
    Err(format!("{} names no file", real.display()).into())
}

/// What a path on the walk must be, beyond what [`checked`] asks of everything.
#[derive(Clone, Copy, PartialEq)]
enum Want {
    /// A folder every account may enter.
    Folder,
    /// A file every account may read and run.
    Program,
    /// Anything in the program's folder.
    Any,
}

/// Whether `fd`, at `path`, is `owner`'s or root's, and is set-id free, off FUSE and as `want`
/// asks. Other accounts must not be able to change it.
fn checked(fd: impl AsFd, path: &Path, owner: u32, want: Want) -> Result<(), Why> {
    let shown = path.display();
    let stat = rustix::fs::fstat(&fd).map_err(|e| format!("{shown} can't be read: {e}"))?;
    let fs = rustix::fs::fstatfs(&fd).map_err(|e| format!("{shown} can't be read: {e}"))?;
    if fs.f_type == FUSE_SUPER_MAGIC {
        return Err(format!("{shown} is on a FUSE filesystem").into());
    }
    owned(&stat, path, owner)?;
    let kind = FileType::from_raw_mode(stat.st_mode);
    let why = match want {
        Want::Folder if kind != FileType::Directory => format!("{shown} is not a folder"),
        Want::Folder if stat.st_mode & 0o001 == 0 => format!("other accounts can't open {shown}"),
        Want::Program if stat.st_mode & 0o005 != 0o005 => {
            format!("other accounts can't run {shown}")
        }
        _ => return Ok(()),
    };
    Err(why.into())
}

/// Whether `stat`, of `path`, is `owner`'s or root's, and neither set-id nor changeable by
/// another account.
fn owned(stat: &Stat, path: &Path, owner: u32) -> Result<(), Why> {
    let shown = path.display();
    let file = FileType::from_raw_mode(stat.st_mode) != FileType::Directory;
    if stat.st_uid != 0 && stat.st_uid != owner {
        Err(format!("{shown} belongs to another account").into())
    } else if stat.st_mode & 0o022 != 0 {
        Err(Why::Writable(path.to_path_buf()))
    } else if file && stat.st_mode & 0o6000 != 0 {
        Err(format!("{shown} runs as its owner").into())
    } else {
        Ok(())
    }
}

/// Checks what `program`, at `path` in `folder`, runs beside itself. An AppImage carries its
/// libraries inside, but a folder named `<it>.home` or `<it>.config` beside it is its portable
/// data. Any other program loads from its folder, so the whole folder is checked
/// ([`folder_tree`]). A program in a `bin` folder loads from the folders beside it, `../lib`
/// and the like, so then the folder `above` it is checked.
fn program_folder(
    folder: OwnedFd,
    above: Option<OwnedFd>,
    program: &OwnedFd,
    path: &Path,
    owner: u32,
) -> Result<(), Why> {
    let mut head = [0u8; 11];
    let read = rustix::io::pread(program, &mut head, 0).unwrap_or(0);
    let appimage = read == head.len() && head[8..10] == *b"AI" && matches!(head[10], 1 | 2);
    if appimage {
        let name = path.file_name().unwrap_or_default();
        for suffix in [".home", ".config"] {
            let mut beside = name.to_os_string();
            beside.push(suffix);
            if rustix::fs::statat(&folder, &beside, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
                let beside = beside.display();
                return Err(format!("its portable folder {beside} is beside it").into());
            }
        }
        return Ok(());
    }
    let dir = path.parent().unwrap_or(path);
    match above {
        Some(above) if dir.file_name() == Some(OsStr::new("bin")) => {
            folder_tree(above, dir.parent().unwrap_or(dir), owner)
        }
        _ => folder_tree(folder, dir, owner),
    }
}

/// Checks everything below `top`, at `path`, as [`owned`] asks, each folder also off FUSE. A
/// link must resolve inside `path`; whatever it names is checked where it lies. At most
/// [`MAX_FOLDER_NAMES`] names are read.
fn folder_tree(top: OwnedFd, path: &Path, owner: u32) -> Result<(), Why> {
    let unread = |at: &Path, e| format!("{} can't be read: {e}", at.display());
    let mut names = MAX_FOLDER_NAMES;
    let mut stack = vec![(
        Dir::new(top).map_err(|e| unread(path, e))?,
        path.to_path_buf(),
    )];
    while let Some((dir, at)) = stack.last_mut() {
        let Some(entry) = dir.read() else {
            stack.pop();
            continue;
        };
        let entry = entry.map_err(|e| unread(at, e))?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        names = names
            .checked_sub(1)
            .ok_or_else(|| format!("{} holds over {MAX_FOLDER_NAMES} names", path.display()))?;
        let child = at.join(OsStr::from_bytes(name.to_bytes()));
        let fd = dir.fd().map_err(|e| unread(at, e))?;
        let stat = rustix::fs::statat(fd, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| unread(&child, e))?;
        let sub = match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => {
                let target = std::fs::canonicalize(&child);
                if !target.is_ok_and(|target| target.starts_with(path)) {
                    let link = child.display();
                    return Err(format!("the link {link} leads out of its folder").into());
                }
                None
            }
            FileType::Directory => {
                owned(&stat, &child, owner)?;
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW;
                let flags = flags | OFlags::NONBLOCK | OFlags::CLOEXEC;
                let sub = rustix::fs::openat(fd, name, flags, Mode::empty())
                    .map_err(|e| unread(&child, e))?;
                checked(&sub, &child, owner, Want::Any)?;
                Some((Dir::new(sub).map_err(|e| unread(&child, e))?, child))
            }
            _ => {
                owned(&stat, &child, owner)?;
                None
            }
        };
        stack.extend(sub);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A program folder at `<top>/opt/emu`: the program, and a library in `lib`.
    fn layout() -> (tempfile::TempDir, PathBuf, u32) {
        let top = tempfile::tempdir().unwrap();
        mode(top.path(), 0o755);
        let emu = top.path().join("opt/emu");
        std::fs::create_dir_all(emu.join("lib")).unwrap();
        for dir in [top.path().join("opt"), emu.clone(), emu.join("lib")] {
            mode(&dir, 0o755);
        }
        std::fs::write(emu.join("emu"), "#!/bin/sh\n").unwrap();
        mode(&emu.join("emu"), 0o755);
        std::fs::write(emu.join("lib/libemu.so"), "").unwrap();
        mode(&emu.join("lib/libemu.so"), 0o644);
        (top, emu, rustix::process::getuid().as_raw())
    }

    fn walk(top: &tempfile::TempDir, exe: &Path, owner: u32) -> Result<(), String> {
        shared_below(top.path(), exe, owner).map_err(|why| why.to_string())
    }

    /// The program, every folder above it and everything in its folder must be the owner's or
    /// root's, closed to other writers and set-id free. Every account must reach and run it.
    #[test]
    fn only_a_program_other_accounts_cannot_change_passes() {
        let (top, emu, owner) = layout();
        let exe = emu.join("emu");
        assert_eq!(walk(&top, &exe, owner), Ok(()));
        let refused = |path: &Path, bits: u32, why: &str| {
            let before = std::fs::metadata(path).unwrap().permissions().mode();
            mode(path, bits);
            let answer = walk(&top, &exe, owner).unwrap_err();
            mode(path, before);
            assert!(answer.contains(why), "{answer}");
        };
        refused(
            &emu.join("lib/libemu.so"),
            0o664,
            "other accounts can change",
        );
        refused(&emu.join("lib"), 0o777, "other accounts can change");
        refused(&top.path().join("opt"), 0o1777, "other accounts can change");
        refused(&emu, 0o750, "other accounts can't open");
        refused(&exe, 0o750, "other accounts can't run");
        refused(&exe, 0o4755, "runs as its owner");
        refused(&emu.join("lib/libemu.so"), 0o2644, "runs as its owner");
        assert_eq!(walk(&top, &exe, owner), Ok(()));
        if owner == 0 {
            std::os::unix::fs::chown(emu.join("lib"), Some(4242), None).unwrap();
            let answer = walk(&top, &exe, 1000).unwrap_err();
            assert!(answer.contains("belongs to another account"), "{answer}");
        }
    }

    /// A link inside the folder may name another file in it; one out of it is refused.
    #[test]
    fn a_link_must_stay_in_the_program_folder() {
        let (top, emu, owner) = layout();
        let exe = emu.join("emu");
        std::os::unix::fs::symlink("libemu.so", emu.join("lib/libemu.so.1")).unwrap();
        assert_eq!(walk(&top, &exe, owner), Ok(()));
        std::os::unix::fs::symlink("/etc/hostname", emu.join("lib/libout.so")).unwrap();
        let answer = walk(&top, &exe, owner).unwrap_err();
        assert!(answer.contains("leads out of its folder"), "{answer}");
    }

    /// A program in `bin` is checked with the folders beside it: a library in `../lib` that
    /// another account can change refuses it.
    #[test]
    fn a_program_in_bin_is_checked_with_the_folders_beside_it() {
        let (top, emu, owner) = layout();
        std::fs::create_dir(emu.join("bin")).unwrap();
        mode(&emu.join("bin"), 0o755);
        let exe = emu.join("bin/emu");
        std::fs::rename(emu.join("emu"), &exe).unwrap();
        assert_eq!(walk(&top, &exe, owner), Ok(()));
        mode(&emu.join("lib/libemu.so"), 0o666);
        let answer = walk(&top, &exe, owner).unwrap_err();
        assert!(answer.contains("other accounts can change"), "{answer}");
    }

    /// An AppImage's folder is not walked, but its portable folder beside it is refused.
    #[test]
    fn an_appimage_passes_alone_unless_it_is_portable() {
        let (top, emu, owner) = layout();
        let exe = emu.join("eden.AppImage");
        std::fs::write(&exe, b"\x7fELF\x02\x01\x01\0AI\x02 the image").unwrap();
        mode(&exe, 0o755);
        mode(&emu.join("lib/libemu.so"), 0o666);
        assert_eq!(walk(&top, &exe, owner), Ok(()));
        std::fs::create_dir(emu.join("eden.AppImage.home")).unwrap();
        let answer = walk(&top, &exe, owner).unwrap_err();
        assert!(answer.contains("eden.AppImage.home"), "{answer}");
    }

    /// A copy in the owner's home or on a relative path never passes.
    #[test]
    fn a_copy_in_the_owners_home_is_refused() {
        let (top, emu, owner) = layout();
        let home = |exe: &Path| {
            let kept = shared_program(exe, owner, top.path(), top.path());
            kept.unwrap_err().to_string()
        };
        assert!(home(&emu.join("emu")).contains("owner's home"));
        assert!(home(Path::new("opt/emu/emu")).contains("not absolute"));
    }

    /// The seat check names the file or folder that is open to other writers, gives any other
    /// refusal the general line, and says nothing of a program that is gone.
    #[test]
    fn the_seat_check_names_what_other_accounts_can_change() {
        let (top, emu, owner) = layout();
        let exe = emu.join("emu");
        mode(&top.path().join("opt"), 0o775);
        let open = shared_below(top.path(), &exe, owner).unwrap_err();
        assert_eq!(open, Why::Writable(top.path().join("opt")));
        let gone = shared_program(&emu.join("none"), owner, Path::new("/home/x"), top.path());
        assert_eq!(gone, Err(Why::Gone));
        let kept = |why| Kept {
            exe: Some(exe.clone()),
            why,
        };
        let other = Why::Other("it lies in the owner's home folder".into());
        let lines = lines(&[kept(open), kept(Why::Gone), kept(other)]);
        let ids: Vec<_> = lines.iter().map(|line| line.id.as_deref()).collect();
        let ids: Vec<_> = ids.into_iter().flatten().collect();
        assert_eq!(
            ids,
            [
                "seatcheck_adopted_emulator_writable",
                "seatcheck_adopted_emulator_kept"
            ]
        );
        let opt = top.path().join("opt").display().to_string();
        assert_eq!(lines[0].params["writable"], opt);
        assert_eq!(lines[1].params["path"], exe.display().to_string());
    }

    /// The list names the path the check walked, never the path as written: a link on the way
    /// could name another file at the next launch.
    #[test]
    fn a_row_passes_with_the_path_the_check_walked() {
        let (top, emu, owner) = layout();
        let root = std::fs::canonicalize(top.path()).unwrap();
        std::os::unix::fs::symlink("opt/emu", root.join("link")).unwrap();
        let written = root.join("link/emu");
        let rows = format!(
            r#"[{{"emulator":"eden","exe":{:?}}},{{"emulator":"-x","exe":"/x"}}]"#,
            written.display().to_string()
        );
        let (list, refused) = check(rows.as_bytes(), owner, &root.join("home"), &root);
        let passed: Vec<Adopted> = serde_json::from_slice(&list).unwrap();
        assert_eq!(passed.len(), 1);
        assert_eq!(
            passed[0].exe,
            std::fs::canonicalize(emu.join("emu")).unwrap()
        );
        let refused: Vec<String> = refused.iter().map(Kept::to_string).collect();
        assert_eq!(refused, ["/x: -x is not a catalog id"]);
    }

    /// No `adopted.json` empties the list at once. Rows wait for the check, and a row it refuses
    /// stays out. The seat check names that row until the file is gone.
    #[test]
    fn the_list_follows_the_owners_rows_once_checked() {
        let (top, _, owner) = layout();
        let home = top.path().join("home");
        let state = top.path().join("state");
        let reader = Reader::group(rustix::process::getgid().as_raw());
        let list = || std::fs::read(box_library_dir(&state).join(LIST)).unwrap();
        assert!(refresh(&home, owner, &state, reader).unwrap());
        assert_eq!(list(), NONE);
        let prefix = home.join(".local/share/punktfunk/emulators");
        std::fs::create_dir_all(&prefix).unwrap();
        let rows = r#"[{"emulator":"eden","exe":"relative/eden"},{"emulator":"-x","exe":"/x"}]"#;
        std::fs::write(prefix.join(ADOPTED), rows).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while last_list(rows.as_bytes().to_vec(), owner, &home).is_none() {
            assert!(Instant::now() < deadline, "the check never finished");
            std::thread::sleep(Duration::from_millis(20));
        }
        refresh(&home, owner, &state, reader).unwrap();
        assert_eq!(list(), NONE);
        let named = || -> Vec<String> {
            let lines = diagnostics().into_iter();
            lines.map(|line| line.params["path"].clone()).collect()
        };
        assert_eq!(named(), ["relative/eden", "/x"]);
        std::fs::remove_file(prefix.join(ADOPTED)).unwrap();
        refresh(&home, owner, &state, reader).unwrap();
        assert!(named().is_empty());
    }
}
