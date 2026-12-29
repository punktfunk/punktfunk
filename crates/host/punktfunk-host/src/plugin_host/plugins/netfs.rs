//! A plugin's files in its network folders, which the host opens for it as the desk user.
//!
//! Each operation takes a [`NetTarget`] that [`target`] resolved by its spelling into one of the
//! plugin's own network grants, and runs as the desk user on the calling thread. That thread is
//! never an async worker: a silent share holds a call for tens of seconds. What the OS opened is
//! judged, not what was asked: every handle that reads, writes, lists, deletes or moves lies
//! inside the grant's root, and the folder a new file or folder lands in resolves inside it, or
//! the operation is refused as not granted. A listing reads through the folder handle it judged,
//! and a remove or a move acts through the handle it judged, so no second open does the work. A
//! listing neither lists nor enters a link or other reparse point; a remove takes a link itself.
//! A link the file server resolves itself never shows here: the granted folder is what the share
//! presents under it.
//!
//! What only Windows answers (a reparse point, a handle's final path, a listing, delete or move
//! by handle) sits in small functions with a portable twin, so the tests run every decision
//! against a temp folder.

use super::access::{AccessStore, NetTarget};
use super::netpath;
use serde::Serialize;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use utoipa::ToSchema;

/// The most one read or write carries.
pub const MAX_CHUNK: usize = 8 * 1024 * 1024;
/// The deepest a listing goes below its folder.
pub const MAX_DEPTH: u32 = 32;
/// The most entries one listing holds before it answers `truncated`.
pub const MAX_ENTRIES: usize = 200_000;
/// The most path text one listing holds before it answers `truncated`: 200 000 paths of 168
/// bytes.
pub const MAX_PATH_BYTES: usize = 32 << 20;

/// A delete retries, as std's `remove_dir_all` does, at most [`RETRIES`] times while another
/// handle still holds the file (Win32 error 32) or the folder's children are still being
/// deleted (145).
const SHARING_VIOLATION: i32 = 32;
const DIR_NOT_EMPTY: i32 = 145;
const RETRIES: usize = 50;

/// Why an operation did nothing. The routes answer each with its own status.
#[derive(Debug)]
pub enum NetError {
    /// Outside the plugin's network grants, a write without a write grant, or opened outside
    /// the grant's root.
    NotGranted,
    /// The share refused the desk user.
    Denied,
    /// No such file or folder.
    Missing,
    /// A write's offset is not the file's size.
    Offset,
    /// Nobody is signed in on the host to act as.
    SignedOut,
    /// The share didn't answer.
    Offline,
    /// A request no share answers, in developer words.
    Invalid(&'static str),
    /// Anything else the share said.
    Failed(io::Error),
}

impl From<io::Error> for NetError {
    /// Windows files a server that didn't answer (53) under `NotFound` too, so there only a
    /// missing file, path or share (2, 3, 67), or one already being deleted (303), is missing.
    fn from(e: io::Error) -> Self {
        use io::ErrorKind as K;
        let missing = match e.raw_os_error() {
            Some(code) if cfg!(windows) => matches!(code, 2 | 3 | 67 | 303),
            _ => e.kind() == K::NotFound,
        };
        // No network path (51, 53, 1203), a network fault (59), a dropped connection (64, 2250),
        // no network at all (1222).
        let silent = cfg!(windows)
            && matches!(
                e.raw_os_error(),
                Some(51 | 53 | 59 | 64 | 1203 | 1222 | 2250)
            );
        match e.kind() {
            _ if missing => Self::Missing,
            K::PermissionDenied => Self::Denied,
            K::TimedOut
            | K::HostUnreachable
            | K::NetworkUnreachable
            | K::NetworkDown
            | K::ConnectionReset
            | K::ConnectionAborted
            | K::ConnectionRefused => Self::Offline,
            _ if silent => Self::Offline,
            _ => Self::Failed(e),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum NetKind {
    File,
    Dir,
}

/// What the listed path is itself.
#[derive(Debug, Serialize, ToSchema)]
pub struct NetStat {
    pub kind: NetKind,
    /// Bytes; 0 for a folder.
    pub size: u64,
    /// Last written, in milliseconds since 1970.
    pub mtime_ms: u64,
    /// Bytes the desk user may still write on the share: a folder's, when the share tells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
}

/// One file or folder below the listed one.
#[derive(Debug, Serialize, ToSchema)]
pub struct NetEntry {
    /// Relative to the listed folder, `/`-separated.
    pub path: String,
    pub dir: bool,
    /// Bytes; 0 for a folder.
    pub size: u64,
    /// Last written, in milliseconds since 1970.
    pub mtime_ms: u64,
}

/// The listed path, and what lies below it, depth first.
#[derive(Debug, Serialize, ToSchema)]
pub struct NetTree {
    pub root: NetStat,
    pub entries: Vec<NetEntry>,
    /// The listing stopped at 200 000 entries or 32 MiB of paths.
    pub truncated: bool,
}

/// What a listing may still hold.
#[derive(Clone, Copy)]
struct Cap {
    entries: usize,
    /// Bytes of path text.
    bytes: usize,
}

const CAP: Cap = Cap {
    entries: MAX_ENTRIES,
    bytes: MAX_PATH_BYTES,
};

/// One name a folder's listing holds.
struct Listed {
    name: String,
    /// A folder that is not a link.
    dir: bool,
    /// A link, another reparse point or a device: never listed by a tree, never entered.
    link: bool,
    /// Bytes; 0 for a folder.
    size: u64,
    mtime_ms: u64,
}

/// What [`open`] opens a path for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    /// Its metadata.
    Stat,
    /// Its listing.
    List,
    /// Its delete or move.
    Delete,
}

/// `raw`, absolute in either spelling, inside one of plugin `id`'s network grants: a write
/// grant when `write`. Lexical, as [`AccessStore::net_grant_for`] is.
pub fn target(
    store: &AccessStore,
    id: &str,
    raw: &str,
    write: bool,
) -> Result<NetTarget, NetError> {
    if netpath::spelled(raw).is_none() {
        return Err(NetError::Invalid("the path must be absolute"));
    }
    store
        .net_grant_for(id, raw, write)
        .ok_or(NetError::NotGranted)
}

/// `path` itself, a link there followed, and, when it is a folder, what lies `depth` levels
/// below it, at most [`MAX_DEPTH`]. A folder below that can't be read lists nothing; past
/// [`MAX_ENTRIES`] entries or [`MAX_PATH_BYTES`] of paths the listing stops as `truncated`.
pub fn tree(target: &NetTarget, depth: u32) -> Result<NetTree, NetError> {
    tree_within(target, depth, CAP)
}

fn tree_within(target: &NetTarget, depth: u32, mut cap: Cap) -> Result<NetTree, NetError> {
    desk(|| {
        let meta = open(&target.path, &target.root, Open::Stat, false)?.metadata()?;
        let dir = meta.is_dir();
        let free_bytes = dir
            .then(|| crate::hostsys::files::free_bytes(&target.path.join("")))
            .flatten();
        let root = NetStat {
            kind: if dir { NetKind::Dir } else { NetKind::File },
            size: if dir { 0 } else { meta.len() },
            mtime_ms: mtime_ms(&meta),
            free_bytes,
        };
        let mut entries = Vec::new();
        let depth = depth.min(MAX_DEPTH);
        let truncated = dir
            && walk(
                &target.path,
                "",
                depth,
                &target.root,
                &mut cap,
                &mut entries,
            )?;
        Ok(NetTree {
            root,
            entries,
            truncated,
        })
    })
}

/// Lists folder `dir`, at `rel` below the listed one, `depth` levels deep into `entries`,
/// through a handle on `dir` that lies inside `root`; below the top a link opens as itself.
/// True once the listing stops at `cap`. A subfolder that can't be read, is gone, lies outside
/// `root` or isn't a real folder lists nothing; a share that stops answering fails the whole
/// listing, never shortens it.
fn walk(
    dir: &Path,
    rel: &str,
    depth: u32,
    root: &Path,
    cap: &mut Cap,
    entries: &mut Vec<NetEntry>,
) -> Result<bool, NetError> {
    if depth == 0 {
        return Ok(false);
    }
    let top = rel.is_empty();
    let unread = |e: &NetError| {
        !top && matches!(
            e,
            NetError::Denied | NetError::Missing | NetError::NotGranted
        )
    };
    let opened = open(dir, root, Open::List, !top).and_then(|h| Ok((h.metadata()?, h)));
    let (meta, handle) = match opened {
        Ok(opened) => opened,
        Err(e) if unread(&e) => return Ok(false),
        Err(e) => return Err(e),
    };
    if !meta.is_dir() || (!top && link(&meta)) {
        if top {
            return Err(NetError::Failed(io::ErrorKind::NotADirectory.into()));
        }
        return Ok(false);
    }
    let listed = listing(&handle, dir, |item| {
        if item.link {
            return Ok(ControlFlow::Continue(()));
        }
        let child = item.dir.then(|| dir.join(&item.name));
        let path = if top {
            item.name
        } else {
            format!("{rel}/{}", item.name)
        };
        if cap.entries == 0 || path.len() > cap.bytes {
            return Ok(ControlFlow::Break(()));
        }
        cap.entries -= 1;
        cap.bytes -= path.len();
        entries.push(NetEntry {
            path: path.clone(),
            dir: item.dir,
            size: item.size,
            mtime_ms: item.mtime_ms,
        });
        match child {
            Some(child) if walk(&child, &path, depth - 1, root, cap, entries)? => {
                Ok(ControlFlow::Break(()))
            }
            _ => Ok(ControlFlow::Continue(())),
        }
    });
    match listed {
        Ok(listed) => Ok(listed.is_break()),
        Err(e) if unread(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Up to `length` bytes of the file at `target` from `offset`, at most [`MAX_CHUNK`], and the
/// file's size. From the end on it reads nothing.
pub fn read(target: &NetTarget, offset: u64, length: u64) -> Result<(Vec<u8>, u64), NetError> {
    desk(|| {
        let mut f = File::open(&target.path)?;
        held(&f, &target.root, false)?;
        let meta = f.metadata()?;
        if !meta.is_file() {
            return Err(NetError::Invalid("the path is a folder"));
        }
        let size = meta.len();
        let want = length
            .min(MAX_CHUNK as u64)
            .min(size.saturating_sub(offset));
        let mut bytes = Vec::with_capacity(usize::try_from(want).unwrap_or(MAX_CHUNK));
        if want > 0 {
            f.seek(SeekFrom::Start(offset))?;
            f.take(want).read_to_end(&mut bytes)?;
        }
        Ok((bytes, size))
    })
}

/// Writes `body` into the file at `target` at `offset`, and answers the file's size after it.
/// Offset 0 creates the file or empties it first, in a folder that resolves inside the grant;
/// any other offset is the file's size, or nothing is written.
pub fn write(target: &NetTarget, offset: u64, body: &[u8]) -> Result<u64, NetError> {
    desk(|| {
        let create = offset == 0;
        if create {
            resolve(parent(&target.path)?, &target.root)?;
        }
        let mut f = OpenOptions::new()
            .write(true)
            .create(create)
            .open(&target.path)?;
        // Judged before anything shrinks: an open that landed outside the grant changes nothing.
        held(&f, &target.root, false)?;
        if create {
            f.set_len(0)?;
        } else if f.metadata()?.len() != offset {
            return Err(NetError::Offset);
        }
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(body)?;
        Ok(offset + body.len() as u64)
    })
}

/// Makes the folder at `target` and every missing parent, once the nearest one that exists
/// resolves inside the grant.
pub fn mkdir(target: &NetTarget) -> Result<(), NetError> {
    desk(|| {
        let mut at = target.path.as_path();
        loop {
            match resolve(at, &target.root) {
                Ok(_) => break,
                Err(NetError::Missing) => at = parent(at)?,
                Err(e) => return Err(e),
            }
        }
        std::fs::create_dir_all(&target.path)?;
        Ok(())
    })
}

/// Removes the file or the folder at `target`, with everything in it ([`clear`]); nothing there
/// is done. A link goes itself, never what it points at. The grant's root itself stays.
pub fn remove(target: &NetTarget) -> Result<(), NetError> {
    desk(|| {
        match resolve(parent(&target.path)?, &target.root) {
            Ok(_) => {}
            Err(NetError::Missing) => return Ok(()),
            Err(e) => return Err(e),
        }
        match clear(&target.path, &target.root) {
            Ok(()) | Err(NetError::Missing) => Ok(()),
            Err(e) => Err(e),
        }
    })
}

/// Removes `path` and, when it is a real folder, everything in it, deepest first. Each name is
/// opened as itself and deleted through a handle below `root`, so a link goes itself. The heap
/// holds one listing handle per folder level, never a list of names, and a folder is listed
/// again from its start once a subfolder in it is gone.
fn clear(path: &Path, root: &Path) -> Result<(), NetError> {
    let meta = open(path, root, Open::Delete, true)?.metadata()?;
    if !meta.is_dir() || link(&meta) {
        return erase(path, root, false);
    }
    let mut at = path.to_path_buf();
    let mut folders = vec![open(&at, root, Open::List, true)?];
    while let Some(dir) = folders.last() {
        let next = listing(dir, &at, |item| {
            let child = at.join(&item.name);
            if !item.dir {
                return erase(&child, root, false).map(ControlFlow::Continue);
            }
            match open(&child, root, Open::List, true) {
                Ok(handle) => Ok(ControlFlow::Break((item.name, handle))),
                Err(NetError::Missing) => Ok(ControlFlow::Continue(())),
                Err(e) => Err(e),
            }
        });
        // A folder that went while it was listed is done, as a gone name is in `erase`.
        let next = match next {
            Err(NetError::Missing) => ControlFlow::Continue(()),
            next => next?,
        };
        match next {
            ControlFlow::Break((name, handle)) => {
                at.push(name);
                folders.push(handle);
            }
            ControlFlow::Continue(()) => {
                // The listing handle closes first: a folder goes once its last handle does.
                folders.pop();
                erase(&at, root, true)?;
                at.pop();
            }
        }
    }
    Ok(())
}

/// Deletes `path`, opened as itself below `root`, through its own handle. A share that is still
/// letting go of it is asked again; nothing there, before or during the delete, or a delete
/// already pending, is gone.
fn erase(path: &Path, root: &Path, folder: bool) -> Result<(), NetError> {
    let busy = if folder {
        DIR_NOT_EMPTY
    } else {
        SHARING_VIOLATION
    };
    let once = || {
        let done = open(path, root, Open::Delete, true).and_then(|f| Ok(delete(&f, path, folder)?));
        match done {
            Err(NetError::Missing) => Ok(()),
            done => done,
        }
    };
    for _ in 1..RETRIES {
        match once() {
            Err(NetError::Failed(e)) if cfg!(windows) && e.raw_os_error() == Some(busy) => {
                std::thread::yield_now();
            }
            done => return done,
        }
    }
    once()
}

/// Moves the file or folder at `from` to `to`, replacing a file there. Both ends' folders
/// resolve inside their grants, neither end is a grant's root, and the move goes through
/// `from`'s own handle, opened as itself below its root, to its name in the resolved folder of
/// `to`, which on Windows is a `\\?\UNC\` path of any length.
pub fn rename(from: &NetTarget, to: &NetTarget) -> Result<(), NetError> {
    desk(|| {
        resolve(parent(&from.path)?, &from.root)?;
        let folder = resolve(parent(&to.path)?, &to.root)?;
        let f = open(&from.path, &from.root, Open::Delete, true)?;
        move_to(&f, &from.path, &folder.join(name(&to.path)?))?;
        Ok(())
    })
}

/// The last segment of `path`. On Windows without trailing dots and spaces, which a `\\?\`
/// path keeps and any other path drops.
fn name(path: &Path) -> Result<&std::ffi::OsStr, NetError> {
    let name = path.file_name().ok_or(NetError::NotGranted)?;
    #[cfg(windows)]
    let name = match name.to_str().map(|n| n.trim_end_matches(['.', ' '])) {
        Some(n) if !n.is_empty() => std::ffi::OsStr::new(n),
        _ => return Err(NetError::NotGranted),
    };
    Ok(name)
}

/// `f` as the desk user ([`super::as_desk_user`]); nobody signed in is
/// [`NetError::SignedOut`].
fn desk<T>(f: impl FnOnce() -> Result<T, NetError>) -> Result<T, NetError> {
    super::as_desk_user(f).map_err(|_| NetError::SignedOut)?
}

/// The folder `path` lies in. The root of a share has none, and is no plugin's.
fn parent(path: &Path) -> Result<&Path, NetError> {
    path.parent().ok_or(NetError::NotGranted)
}

/// `path` as the OS resolves it, which opens it on Windows: refused unless `path` and what it
/// resolves to both lie inside `root`. Nothing outside `root` is opened.
fn resolve(path: &Path, root: &Path) -> Result<PathBuf, NetError> {
    if !inside(path, root) {
        return Err(NetError::NotGranted);
    }
    let real = std::fs::canonicalize(path)?;
    if inside(&real, root) {
        Ok(real)
    } else {
        Err(NetError::NotGranted)
    }
}

/// `path` opened for `how`, kept only when the handle lies inside `root`, and for
/// [`Open::Delete`] below it. `itself` opens a link as itself. Nothing outside `root` by
/// spelling is opened.
fn open(path: &Path, root: &Path, how: Open, itself: bool) -> Result<File, NetError> {
    if !inside(path, root) {
        return Err(NetError::NotGranted);
    }
    let f = open_as(path, how, itself)?;
    held(&f, root, how == Open::Delete)?;
    Ok(f)
}

/// Refused unless the file `f` is open on lies inside `root`, whatever path opened it, and is
/// not `root` itself when `below`.
fn held(f: &File, root: &Path, below: bool) -> Result<(), NetError> {
    match crate::hostsys::files::final_path_of(f) {
        Some(real) if inside(&real, root) && !(below && inside(root, &real)) => Ok(()),
        _ => Err(NetError::NotGranted),
    }
}

/// Is `path`, as spelled or as the OS resolved it, at or below `root`? On Windows a resolved
/// path is `\\?\UNC\server\share\…` and `root` the grant's plain UNC one.
#[cfg(windows)]
fn inside(path: &Path, root: &Path) -> bool {
    netpath::within(&path.to_string_lossy(), &root.to_string_lossy())
}

#[cfg(not(windows))]
fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

/// A link or any other reparse point, which a listing neither lists nor enters. `meta` is a
/// directory entry's own, or a handle's opened as itself, never what it points at.
#[cfg(windows)]
fn link(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

#[cfg(not(windows))]
fn link(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn mtime_ms(meta: &Metadata) -> u64 {
    let since = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// `path` opened for `how`, with every sharing mode, so it blocks no other open. A delete
/// already pending answers 303, which [`NetError`] reads as missing.
#[cfg(windows)]
fn open_as(path: &Path, how: Open, itself: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING, NTSTATUS, STATUS_DELETE_PENDING,
    };
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    windows::core::link!("ntdll.dll" "system" fn RtlGetLastNtStatus() -> NTSTATUS);
    let access = match how {
        Open::Stat => FILE_READ_ATTRIBUTES,
        Open::List => FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
        Open::Delete => DELETE | FILE_READ_ATTRIBUTES,
    };
    let flags = if itself {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    } else {
        FILE_FLAG_BACKUP_SEMANTICS
    };
    let opened = OpenOptions::new()
        .access_mode(access.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags(flags.0)
        .open(path);
    opened.map_err(|e| {
        let denied = e.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32);
        // SAFETY: the call takes nothing and reads the status this thread's failed open left,
        // which CreateFileW files under access denied.
        if denied && unsafe { RtlGetLastNtStatus() } == STATUS_DELETE_PENDING {
            io::Error::from_raw_os_error(ERROR_DELETE_PENDING.0 as i32)
        } else {
            e
        }
    })
}

/// The portable form of the Windows [`open_as`]. On Linux the handle is `O_PATH`, which a
/// folder or file the desk user may not read still answers.
#[cfg(not(windows))]
fn open_as(path: &Path, _how: Open, itself: bool) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    #[cfg(target_os = "linux")]
    let flags = libc::O_PATH | if itself { libc::O_NOFOLLOW } else { 0 };
    #[cfg(not(target_os = "linux"))]
    let flags = if itself { libc::O_SYMLINK } else { 0 };
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

/// One read of a folder's listing, which is one round trip to a share.
#[cfg(windows)]
const LISTING_BYTES: usize = 64 * 1024;

/// Each name in the folder `dir` is open on, read through that handle from the folder's start,
/// until `each` breaks. `.`, `..` and names that aren't Unicode are left out. A first read that
/// finds no file at all is an empty folder, as a share's root without `.` answers.
#[cfg(windows)]
fn listing<T>(
    dir: &File,
    _path: &Path,
    mut each: impl FnMut(Listed) -> Result<ControlFlow<T>, NetError>,
) -> Result<ControlFlow<T>, NetError> {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HANDLE, WIN32_ERROR,
    };
    use windows::Win32::Storage::FileSystem::{
        FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
    };
    let mut words = vec![0u64; LISTING_BYTES / 8];
    let mut first = true;
    loop {
        let class = if first {
            FileFullDirectoryRestartInfo
        } else {
            FileFullDirectoryInfo
        };
        // SAFETY: the handle is `dir`'s, open for the call, and the call writes at most
        // `LISTING_BYTES` into `words`, which is that long and 8-byte aligned as the class needs.
        let read = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(dir.as_raw_handle()),
                class,
                words.as_mut_ptr().cast(),
                LISTING_BYTES as u32,
            )
        };
        if let Err(e) = read {
            return match WIN32_ERROR::from_error(&e) {
                Some(ERROR_NO_MORE_FILES) => Ok(ControlFlow::Continue(())),
                Some(ERROR_FILE_NOT_FOUND) if first => Ok(ControlFlow::Continue(())),
                _ => Err(os_error(e).into()),
            };
        }
        first = false;
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut at = 0;
        while let Some((next, item)) = record(&bytes, at) {
            if let Some(item) = item
                && let ControlFlow::Break(t) = each(item)?
            {
                return Ok(ControlFlow::Break(t));
            }
            if next == 0 {
                break;
            }
            at = at.saturating_add(next);
        }
    }
}

/// The `FILE_FULL_DIR_INFO` record at `at` in one read: the offset of the next one, 0 for the
/// last, and its name unless that is `.`, `..`, empty, not Unicode or holds a separator. `None`
/// when the record runs past the read.
#[cfg(windows)]
fn record(bytes: &[u8], at: usize) -> Option<(usize, Option<Listed>)> {
    use std::mem::offset_of;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FULL_DIR_INFO as Info,
    };
    let record = bytes.get(at..)?;
    let field = |offset: usize, len: usize| record.get(offset..offset.checked_add(len)?);
    let u32_at = |offset| Some(u32::from_le_bytes(field(offset, 4)?.try_into().ok()?));
    let i64_at = |offset| Some(i64::from_le_bytes(field(offset, 8)?.try_into().ok()?));
    let next = u32_at(offset_of!(Info, NextEntryOffset))? as usize;
    let attributes = u32_at(offset_of!(Info, FileAttributes))?;
    let written = i64_at(offset_of!(Info, LastWriteTime))?;
    let size = i64_at(offset_of!(Info, EndOfFile))?;
    let length = u32_at(offset_of!(Info, FileNameLength))? as usize;
    let units: Vec<u16> = field(offset_of!(Info, FileName), length)?
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .collect();
    let name = String::from_utf16(&units)
        .ok()
        .filter(|n| !matches!(n.as_str(), "" | "." | "..") && !n.contains(['\\', '/']));
    let Some(name) = name else {
        return Some((next, None));
    };
    let link = attributes & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DEVICE.0) != 0;
    let dir = attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    // 100 ns ticks since 1601; before 1970 reads as 0, as `mtime_ms` does.
    let since_1970 = written.saturating_sub(116_444_736_000_000_000) / 10_000;
    let listed = Listed {
        name,
        dir: dir && !link,
        link,
        size: if dir {
            0
        } else {
            u64::try_from(size).unwrap_or(0)
        },
        mtime_ms: u64::try_from(since_1970).unwrap_or(0),
    };
    Some((next, Some(listed)))
}

/// The portable form of the Windows [`listing`], by `path`, which the tests keep still.
#[cfg(not(windows))]
fn listing<T>(
    _dir: &File,
    path: &Path,
    mut each: impl FnMut(Listed) -> Result<ControlFlow<T>, NetError>,
) -> Result<ControlFlow<T>, NetError> {
    for item in std::fs::read_dir(path)? {
        let item = item?;
        // A name that isn't Unicode can't be asked for again; an entry gone before its stat
        // is left out.
        let (Ok(name), Ok(meta)) = (item.file_name().into_string(), item.metadata()) else {
            continue;
        };
        let link = link(&meta) || !(meta.is_file() || meta.is_dir());
        let listed = Listed {
            name,
            dir: meta.is_dir() && !link,
            link,
            size: if meta.is_dir() { 0 } else { meta.len() },
            mtime_ms: mtime_ms(&meta),
        };
        if let ControlFlow::Break(t) = each(listed)? {
            return Ok(ControlFlow::Break(t));
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// Deletes what `f` is open on, with POSIX semantics and past a read-only attribute where the
/// share takes them, else as Windows always did: the two steps std's `remove_dir_all` takes.
#[cfg(windows)]
fn delete(f: &File, _path: &Path, _folder: bool) -> io::Result<()> {
    use windows::Win32::Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    };
    use windows::Win32::Storage::FileSystem::{
        FileDispositionInfo, FileDispositionInfoEx, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS,
    };
    let flags = FILE_DISPOSITION_INFO_EX_FLAGS(
        FILE_DISPOSITION_FLAG_DELETE.0
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
    );
    let unsupported = [
        ERROR_INVALID_FUNCTION,
        ERROR_NOT_SUPPORTED,
        ERROR_INVALID_PARAMETER,
    ]
    .map(|code| Some(code.0 as i32));
    match set_info(
        f,
        FileDispositionInfoEx,
        &FILE_DISPOSITION_INFO_EX { Flags: flags },
    ) {
        Err(e) if unsupported.contains(&e.raw_os_error()) => set_info(
            f,
            FileDispositionInfo,
            &FILE_DISPOSITION_INFO { DeleteFile: true },
        ),
        done => done,
    }
}

/// The portable form of the Windows [`delete`], by `path`.
#[cfg(not(windows))]
fn delete(_f: &File, path: &Path, folder: bool) -> io::Result<()> {
    if folder {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Moves what `f` is open on to `to`, replacing a file there, as `MoveFileExW` does; a file in
/// the way that refuses is replaced with POSIX semantics where the share takes them, as std's
/// `rename` does. The move runs on `f`'s own connection to its share.
#[cfg(windows)]
pub(crate) fn move_to(f: &File, _from: &Path, to: &Path) -> io::Result<()> {
    use std::mem::offset_of;
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows::Win32::Storage::FileSystem::{
        FileRenameInfo, FileRenameInfoEx, FILE_INFO_BY_HANDLE_CLASS, FILE_RENAME_INFO,
    };
    // FILE_RENAME_FLAG_REPLACE_IF_EXISTS, which also reads as `ReplaceIfExists`, and
    // FILE_RENAME_FLAG_POSIX_SEMANTICS.
    const REPLACE: u32 = 1;
    const POSIX: u32 = 2;
    let name: Vec<u16> = to.as_os_str().encode_wide().chain([0]).collect();
    let length = u32::try_from((name.len() - 1) * 2).map_err(|_| io::ErrorKind::InvalidInput)?;
    let start = offset_of!(FILE_RENAME_INFO, FileName);
    let rename = |class: FILE_INFO_BY_HANDLE_CLASS, flags: u32| {
        // The root handle stays null: `to` is a whole path.
        let mut bytes = vec![0u8; start + name.len() * 2];
        bytes[..4].copy_from_slice(&flags.to_le_bytes());
        let at = offset_of!(FILE_RENAME_INFO, FileNameLength);
        bytes[at..at + 4].copy_from_slice(&length.to_le_bytes());
        for (unit, slot) in name.iter().zip(bytes[start..].chunks_exact_mut(2)) {
            slot.copy_from_slice(&unit.to_le_bytes());
        }
        let words: Vec<u64> = bytes
            .chunks(8)
            .map(|chunk| {
                let mut word = [0u8; 8];
                word[..chunk.len()].copy_from_slice(chunk);
                u64::from_le_bytes(word)
            })
            .collect();
        set_info(f, class, words.as_slice())
    };
    match rename(FileRenameInfo, REPLACE) {
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) => {
            rename(FileRenameInfoEx, REPLACE | POSIX).map_err(|_| e)
        }
        done => done,
    }
}

/// The portable form of the Windows [`move_to`], by path.
#[cfg(not(windows))]
fn move_to(_f: &File, from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// Sets `info` of class `class` on what `f` is open on.
#[cfg(windows)]
fn set_info<T: ?Sized>(
    f: &File,
    class: windows::Win32::Storage::FileSystem::FILE_INFO_BY_HANDLE_CLASS,
    info: &T,
) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::SetFileInformationByHandle;
    let size = u32::try_from(size_of_val(info)).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: the handle is `f`'s, open for the call; `info` is `size` readable bytes that
    // outlive it, and the call only reads them.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(f.as_raw_handle()),
            class,
            std::ptr::from_ref(info).cast(),
            size,
        )
    }
    .map_err(os_error)
}

/// A Win32 failure as the OS error it carries, so [`NetError`] reads its code.
#[cfg(windows)]
fn os_error(e: windows::core::Error) -> io::Error {
    match windows::Win32::Foundation::WIN32_ERROR::from_error(&e) {
        Some(code) => io::Error::from_raw_os_error(code.0 as i32),
        None => io::Error::other(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grant's root as a canonical temp folder, so it compares as the OS resolves it. Windows
    /// grants network shares alone, so there it is the folder on this computer's `C$` share,
    /// which takes an administrator.
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = {
            let local = root.to_str().unwrap().trim_start_matches(r"\\?\");
            PathBuf::from(format!(r"\\localhost\{}", local.replacen(':', "$", 1)))
        };
        (dir, root)
    }

    fn at(root: &Path, rel: &str) -> NetTarget {
        NetTarget {
            path: if rel.is_empty() {
                root.to_path_buf()
            } else {
                root.join(rel)
            },
            root: root.to_path_buf(),
        }
    }

    /// The entries' paths, sorted.
    fn paths(tree: &NetTree) -> Vec<String> {
        let mut paths: Vec<String> = tree.entries.iter().map(|e| e.path.clone()).collect();
        paths.sort_unstable();
        paths
    }

    fn put(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_tree_lists_files_and_folders_as_deep_as_asked() {
        let (_dir, root) = folder();
        put(&root, "snes/a.sfc", b"abc");
        put(&root, "snes/deep/b.sfc", b"x");
        put(&root, "top.txt", b"hello");

        let flat = tree(&at(&root, ""), 0).unwrap();
        assert_eq!(flat.root.kind, NetKind::Dir);
        assert_eq!(flat.root.size, 0);
        assert!(flat.root.mtime_ms > 0);
        assert!(flat.root.free_bytes.is_some_and(|free| free > 0));
        assert!(flat.entries.is_empty() && !flat.truncated);

        assert_eq!(
            paths(&tree(&at(&root, ""), 1).unwrap()),
            ["snes", "top.txt"]
        );

        let deep = tree(&at(&root, ""), MAX_DEPTH + 10).unwrap();
        assert_eq!(
            paths(&deep),
            [
                "snes",
                "snes/a.sfc",
                "snes/deep",
                "snes/deep/b.sfc",
                "top.txt"
            ]
        );
        let entry = |p: &str| deep.entries.iter().find(|e| e.path == p).unwrap();
        assert_eq!((entry("snes").dir, entry("snes").size), (true, 0));
        assert_eq!(
            (entry("snes/a.sfc").dir, entry("snes/a.sfc").size),
            (false, 3)
        );

        assert_eq!(
            paths(&tree(&at(&root, "snes"), 1).unwrap()),
            ["a.sfc", "deep"]
        );
    }

    #[test]
    fn a_file_lists_as_itself_and_a_missing_path_is_missing() {
        let (_dir, root) = folder();
        put(&root, "top.txt", b"hello");
        let file = tree(&at(&root, "top.txt"), 3).unwrap();
        assert_eq!((file.root.kind, file.root.size), (NetKind::File, 5));
        assert!(file.root.free_bytes.is_none() && file.entries.is_empty());
        assert!(matches!(
            tree(&at(&root, "gone"), 1),
            Err(NetError::Missing)
        ));
    }

    #[test]
    fn a_listing_stops_at_its_cap() {
        let (_dir, root) = folder();
        for name in ["a", "b", "c"] {
            put(&root, &format!("{name}/f"), b"x");
        }
        let entries = |entries| Cap {
            entries,
            bytes: MAX_PATH_BYTES,
        };
        let full = tree_within(&at(&root, ""), 2, entries(6)).unwrap();
        assert_eq!((full.entries.len(), full.truncated), (6, false));
        let cut = tree_within(&at(&root, ""), 2, entries(4)).unwrap();
        assert_eq!((cut.entries.len(), cut.truncated), (4, true));
    }

    /// `a`, `a/f`, `b`, `b/f`, `c`, `c/f` hold 12 bytes of paths in any listing order.
    #[test]
    fn a_listing_stops_at_its_byte_cap() {
        let (_dir, root) = folder();
        for name in ["a", "b", "c"] {
            put(&root, &format!("{name}/f"), b"x");
        }
        let bytes = |bytes| Cap {
            entries: MAX_ENTRIES,
            bytes,
        };
        let full = tree_within(&at(&root, ""), 2, bytes(12)).unwrap();
        assert_eq!((full.entries.len(), full.truncated), (6, false));
        let cut = tree_within(&at(&root, ""), 2, bytes(11)).unwrap();
        assert_eq!((cut.entries.len(), cut.truncated), (5, true));
    }

    /// A link is neither listed nor entered, wherever it points.
    #[cfg(unix)]
    #[test]
    fn a_tree_skips_links() {
        let (_dir, root) = folder();
        let (_other, outside) = folder();
        put(&outside, "secret.txt", b"s");
        put(&root, "real/a.sfc", b"a");
        std::os::unix::fs::symlink(&outside, root.join("out")).unwrap();
        std::os::unix::fs::symlink(root.join("real/a.sfc"), root.join("a-link.sfc")).unwrap();
        assert_eq!(
            paths(&tree(&at(&root, ""), 5).unwrap()),
            ["real", "real/a.sfc"]
        );
    }

    /// A folder the desk user can't read lists nothing; the rest of the tree still lists.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_folder_lists_nothing() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_dir, root) = folder();
        put(&root, "locked/inside.sfc", b"x");
        put(&root, "open/a.sfc", b"a");
        let locked = root.join("locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads every folder: nothing to judge then.
        let readable = std::fs::read_dir(&locked).is_ok();
        let listed = tree(&at(&root, ""), 5);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            return;
        }
        assert_eq!(paths(&listed.unwrap()), ["locked", "open", "open/a.sfc"]);
    }

    #[test]
    fn chunks_write_in_order_and_read_back() {
        let (_dir, root) = folder();
        let file = at(&root, "rom.part");
        assert_eq!(write(&file, 0, b"hello ").unwrap(), 6);
        assert_eq!(write(&file, 6, b"world").unwrap(), 11);
        assert!(matches!(write(&file, 3, b"x"), Err(NetError::Offset)));
        assert!(matches!(write(&file, 12, b"x"), Err(NetError::Offset)));
        assert_eq!(
            read(&file, 0, 1 << 30).unwrap(),
            (b"hello world".to_vec(), 11)
        );
        assert_eq!(read(&file, 6, 3).unwrap(), (b"wor".to_vec(), 11));
        assert_eq!(read(&file, 11, 5).unwrap(), (Vec::new(), 11));
        assert_eq!(read(&file, 40, 5).unwrap(), (Vec::new(), 11));
        assert_eq!(read(&file, 0, 0).unwrap(), (Vec::new(), 11));
        // Offset 0 starts the file over.
        assert_eq!(write(&file, 0, b"new").unwrap(), 3);
        assert_eq!(std::fs::read(root.join("rom.part")).unwrap(), b"new");
    }

    #[test]
    fn an_empty_write_at_zero_makes_an_empty_file() {
        let (_dir, root) = folder();
        let file = at(&root, "empty.txt");
        assert_eq!(write(&file, 0, b"").unwrap(), 0);
        assert_eq!(std::fs::metadata(root.join("empty.txt")).unwrap().len(), 0);
        put(&root, "full.txt", b"abc");
        assert_eq!(write(&at(&root, "full.txt"), 0, b"").unwrap(), 0);
        assert_eq!(std::fs::read(root.join("full.txt")).unwrap(), b"");
        // A later chunk never makes a file.
        assert!(matches!(
            write(&at(&root, "never.txt"), 4, b"x"),
            Err(NetError::Missing)
        ));
        assert!(!root.join("never.txt").exists());
        assert!(matches!(
            read(&at(&root, "never.txt"), 0, 1),
            Err(NetError::Missing)
        ));
    }

    #[test]
    fn folders_are_made_moved_and_removed() {
        let (_dir, root) = folder();
        mkdir(&at(&root, "a/b/c")).unwrap();
        mkdir(&at(&root, "a/b/c")).unwrap();
        mkdir(&at(&root, "")).unwrap();
        assert!(root.join("a/b/c").is_dir());

        put(&root, "a/x.part", b"data");
        put(&root, "a/x", b"old");
        rename(&at(&root, "a/x.part"), &at(&root, "a/x")).unwrap();
        assert_eq!(std::fs::read(root.join("a/x")).unwrap(), b"data");
        assert!(!root.join("a/x.part").exists());
        assert!(matches!(
            rename(&at(&root, "a/gone"), &at(&root, "a/y")),
            Err(NetError::Missing)
        ));

        remove(&at(&root, "a/x")).unwrap();
        assert!(!root.join("a/x").exists());
        put(&root, "a/b/c/deep.sfc", b"x");
        remove(&at(&root, "a")).unwrap();
        assert!(!root.join("a").exists());
        remove(&at(&root, "a")).unwrap();
        remove(&at(&root, "never/was/here")).unwrap();
        assert!(root.is_dir());
    }

    /// The grant's root is the operator's: a plugin works inside it, never on it.
    #[test]
    fn the_root_itself_is_never_moved_or_removed() {
        let (_dir, root) = folder();
        put(&root, "keep.sfc", b"x");
        assert!(matches!(remove(&at(&root, "")), Err(NetError::NotGranted)));
        let elsewhere = NetTarget {
            path: root.join("moved"),
            root: root.clone(),
        };
        assert!(matches!(
            rename(&at(&root, ""), &elsewhere),
            Err(NetError::NotGranted)
        ));
        assert!(root.join("keep.sfc").exists());
        // A root that is gone is not made again from outside it.
        let gone = root.join("gone");
        assert!(matches!(mkdir(&at(&gone, "a")), Err(NetError::NotGranted)));
        assert!(!gone.exists());
    }

    /// A link inside the root that leads out of it is refused on every operation, and nothing
    /// outside is created, emptied, moved or removed.
    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_root_reaches_nothing() {
        let (_dir, root) = folder();
        let (_other, outside) = folder();
        put(&outside, "secret.txt", b"secret");
        std::os::unix::fs::symlink(&outside, root.join("out")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("s.txt")).unwrap();

        let refused = |r: Result<(), NetError>| matches!(r, Err(NetError::NotGranted));
        assert!(matches!(
            tree(&at(&root, "out"), 1),
            Err(NetError::NotGranted)
        ));
        assert!(matches!(
            read(&at(&root, "out/secret.txt"), 0, 9),
            Err(NetError::NotGranted)
        ));
        assert!(matches!(
            read(&at(&root, "s.txt"), 0, 9),
            Err(NetError::NotGranted)
        ));
        assert!(matches!(
            write(&at(&root, "s.txt"), 0, b""),
            Err(NetError::NotGranted)
        ));
        assert!(matches!(
            write(&at(&root, "s.txt"), 6, b"!"),
            Err(NetError::NotGranted)
        ));
        assert!(matches!(
            write(&at(&root, "out/new.txt"), 0, b"x"),
            Err(NetError::NotGranted)
        ));
        assert!(refused(mkdir(&at(&root, "out/made"))));
        assert!(refused(remove(&at(&root, "out/secret.txt"))));
        assert!(refused(rename(
            &at(&root, "out/secret.txt"),
            &at(&root, "mine.txt")
        )));
        assert_eq!(
            std::fs::read(outside.join("secret.txt")).unwrap(),
            b"secret"
        );
        let mut left: Vec<_> = std::fs::read_dir(&outside)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["secret.txt"]);
        // The link itself is the plugin's to remove.
        remove(&at(&root, "s.txt")).unwrap();
        assert!(!root.join("s.txt").exists() && outside.join("secret.txt").exists());
    }

    /// A listing or a remove judges each folder by its own handle: a path inside the root by
    /// spelling that opens outside it, as a link in the middle does here, lists and removes
    /// nothing.
    #[cfg(unix)]
    #[test]
    fn a_handle_that_lands_outside_the_root_does_nothing() {
        let (_dir, root) = folder();
        let (_other, outside) = folder();
        put(&outside, "sub/secret.txt", b"s");
        std::os::unix::fs::symlink(&outside, root.join("out")).unwrap();

        let mut entries = Vec::new();
        let mut cap = CAP;
        assert!(matches!(
            walk(&root.join("out"), "", 2, &root, &mut cap, &mut entries),
            Err(NetError::NotGranted)
        ));
        assert!(matches!(
            walk(
                &root.join("out/sub"),
                "out/sub",
                2,
                &root,
                &mut cap,
                &mut entries
            ),
            Ok(false)
        ));
        assert!(entries.is_empty());
        for path in ["out/sub", "out/sub/secret.txt"] {
            assert!(matches!(
                clear(&root.join(path), &root),
                Err(NetError::NotGranted)
            ));
        }
        assert!(outside.join("sub/secret.txt").exists());
    }

    /// A removed folder takes the links in it, never what they name.
    #[cfg(unix)]
    #[test]
    fn a_removed_folder_takes_its_links_and_nothing_they_name() {
        let (_dir, root) = folder();
        let (_other, outside) = folder();
        put(&outside, "keep/secret.txt", b"s");
        put(&root, "a/file.sfc", b"x");
        put(&root, "a/deep/er/b.sfc", b"y");
        std::os::unix::fs::symlink(outside.join("keep"), root.join("a/deep/out")).unwrap();
        remove(&at(&root, "a")).unwrap();
        assert!(!root.join("a").exists());
        assert!(outside.join("keep/secret.txt").exists());
    }

    /// Listing, delete, move and the handle check on real Windows handles, through the SMB
    /// redirector at `\\localhost\C$`.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the C$ share on this computer and a temp folder on C:"]
    fn handles_work_through_the_redirector() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().canonicalize().unwrap();
        let rest = local.to_str().unwrap().strip_prefix(r"\\?\C:\").unwrap();
        let root = PathBuf::from(format!(r"\\localhost\C$\{rest}"));
        put(&root, "a/b/deep.sfc", b"abc");
        put(&root, "a/x.part", b"data");
        put(&root, "top.txt", b"hello");
        std::fs::create_dir_all(root.join("empty")).unwrap();

        let listed = tree(&at(&root, ""), MAX_DEPTH).unwrap();
        assert_eq!(
            paths(&listed),
            ["a", "a/b", "a/b/deep.sfc", "a/x.part", "empty", "top.txt"]
        );
        let deep = listed.entries.iter().find(|e| e.path == "a/b/deep.sfc");
        assert!(deep.is_some_and(|e| e.size == 3 && !e.dir && e.mtime_ms > 0));
        assert!(tree(&at(&root, "empty"), 1).unwrap().entries.is_empty());

        rename(&at(&root, "a/x.part"), &at(&root, "a/x")).unwrap();
        assert_eq!(read(&at(&root, "a/x"), 0, 9).unwrap().0, b"data");
        assert!(!root.join("a/x.part").exists());
        // A target past 260 characters moves as std's rename moves it.
        let long = format!("a/{}/{}/x", "d".repeat(120), "e".repeat(120));
        std::fs::create_dir_all(root.join(&long).parent().unwrap()).unwrap();
        rename(&at(&root, "a/x"), &at(&root, &long)).unwrap();
        assert_eq!(read(&at(&root, &long), 0, 9).unwrap().0, b"data");
        rename(&at(&root, &long), &at(&root, "a/x")).unwrap();

        // The root's own handle is never deleted, whatever path names it.
        assert!(matches!(clear(&root, &root), Err(NetError::NotGranted)));
        remove(&at(&root, "a")).unwrap();
        remove(&at(&root, "top.txt")).unwrap();
        assert_eq!(paths(&tree(&at(&root, ""), 2).unwrap()), ["empty"]);
    }

    /// A store whose `demo` plugin holds `\\nas\games\roms` read-only and `\\nas\games\saves`
    /// read-write, `Z:` its spelling of `\\nas\games`.
    fn store() -> (tempfile::TempDir, AccessStore) {
        use super::super::netpath::{Drive, FakeNet};
        let dir = tempfile::tempdir().unwrap();
        let net = FakeNet::default();
        net.map('Z', Drive::Share(r"\\nas\games".into()));
        for unc in [r"\\nas\games\roms", r"\\nas\games\saves"] {
            net.answer(unc, Ok(unc));
        }
        let store = AccessStore::open(dir.path().to_path_buf()).with_net(std::sync::Arc::new(net));
        store
            .grant("demo", Path::new(r"\\nas\games\roms"), false, "cli")
            .unwrap();
        store
            .grant("demo", Path::new(r"Z:\saves"), true, "cli")
            .unwrap();
        (dir, store)
    }

    #[test]
    fn a_path_resolves_only_into_the_plugin_s_own_grants() {
        let (_dir, s) = store();
        let held = target(&s, "demo", r"\\NAS\games\roms\snes\a.sfc", false).unwrap();
        assert_eq!(held.path, PathBuf::from(r"\\NAS\games\roms\snes\a.sfc"));
        assert_eq!(held.root, PathBuf::from(r"\\nas\games\roms"));
        let linked = target(&s, "demo", r"Z:\saves\slot1", true).unwrap();
        assert_eq!(linked.path, PathBuf::from(r"\\nas\games\saves\slot1"));
        for (id, raw, write) in [
            ("demo", r"\\nas\games\private\a", false),
            ("demo", r"\\nas\games\roms\..\private\a", false),
            ("demo", r"\\nas\games\roms\*.sfc", false),
            ("demo", r"\\nas\games\roms\a.sfc", true),
            ("demo", r"Y:\saves\slot1", false),
            ("other", r"\\nas\games\roms\a.sfc", false),
        ] {
            assert!(
                matches!(target(&s, id, raw, write), Err(NetError::NotGranted)),
                "{id} {raw} {write}"
            );
        }
        for raw in [
            "relative/a.sfc",
            "",
            r"\\?\GLOBALROOT\Device\Mup\nas\games\roms",
        ] {
            assert!(
                matches!(target(&s, "demo", raw, false), Err(NetError::Invalid(_))),
                "{raw}"
            );
        }
    }

    #[test]
    fn an_io_error_reads_as_what_it_means_to_the_plugin() {
        use io::ErrorKind as K;
        let of = |kind: K| NetError::from(io::Error::from(kind));
        assert!(matches!(of(K::NotFound), NetError::Missing));
        assert!(matches!(of(K::PermissionDenied), NetError::Denied));
        assert!(matches!(of(K::TimedOut), NetError::Offline));
        assert!(matches!(of(K::HostUnreachable), NetError::Offline));
        assert!(matches!(of(K::StorageFull), NetError::Failed(_)));
    }
}
