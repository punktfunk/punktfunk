//! A plugin's files in its network folders, which the host opens for it as the desk user.
//!
//! Each operation takes a [`NetTarget`] that [`target`] resolved by its spelling into one of the
//! plugin's own network grants, and runs as the desk user on the calling thread. That thread is
//! never an async worker: a silent share holds a call for tens of seconds. What the OS opened is
//! judged, not what was asked: a file's handle, or the folder an operation lands in, resolves
//! inside the grant's root, or the operation is refused as not granted. A listing neither lists
//! nor enters a link or other reparse point. A link the file server resolves itself never shows
//! here: the granted folder is what the share presents under it.
//!
//! What only Windows answers (a reparse point, a handle's final path) sits in small functions
//! with a portable twin, so the tests run every decision against a temp folder.

use super::access::{AccessStore, NetTarget};
use super::netpath;
use serde::Serialize;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use utoipa::ToSchema;

/// The most one read or write carries.
pub const MAX_CHUNK: usize = 8 * 1024 * 1024;
/// The deepest a listing goes below its folder.
pub const MAX_DEPTH: u32 = 32;
/// The most entries one listing holds before it answers `truncated`.
pub const MAX_ENTRIES: usize = 200_000;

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
    /// missing file, path or share (2, 3, 67) is missing.
    fn from(e: io::Error) -> Self {
        use io::ErrorKind as K;
        let missing = match e.raw_os_error() {
            Some(code) if cfg!(windows) => matches!(code, 2 | 3 | 67),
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
    /// The listing stopped at its 200 000 entries.
    pub truncated: bool,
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

/// `path` itself and, when it is a folder, what lies `depth` levels below it, at most
/// [`MAX_DEPTH`]. A folder below that can't be read lists nothing; past [`MAX_ENTRIES`] the
/// listing stops as `truncated`.
pub fn tree(target: &NetTarget, depth: u32) -> Result<NetTree, NetError> {
    tree_within(target, depth, MAX_ENTRIES)
}

fn tree_within(target: &NetTarget, depth: u32, cap: usize) -> Result<NetTree, NetError> {
    desk(|| {
        let real = resolve(&target.path, &target.root)?;
        let meta = std::fs::metadata(&real)?;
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
        let truncated = dir && walk(&real, "", depth, cap, &mut entries)?;
        Ok(NetTree {
            root,
            entries,
            truncated,
        })
    })
}

/// Lists folder `dir`, at `rel` below the listed one, `depth` levels deep into `entries`. True
/// once the listing stops at `cap` entries. A subfolder that can't be read, or is gone, lists
/// nothing; a share that stops answering fails the whole listing, never shortens it.
fn walk(
    dir: &Path,
    rel: &str,
    depth: u32,
    cap: usize,
    entries: &mut Vec<NetEntry>,
) -> Result<bool, NetError> {
    if depth == 0 {
        return Ok(false);
    }
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) => {
            return match NetError::from(e) {
                NetError::Denied | NetError::Missing if !rel.is_empty() => Ok(false),
                e => Err(e),
            }
        }
    };
    for item in listing {
        let item = item?;
        // A name that isn't Unicode can't be asked for again; an entry gone before its stat
        // is left out.
        let (Ok(name), Ok(meta)) = (item.file_name().into_string(), item.metadata()) else {
            continue;
        };
        if link(&meta) || !(meta.is_file() || meta.is_dir()) {
            continue;
        }
        if entries.len() >= cap {
            return Ok(true);
        }
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let folder = meta.is_dir();
        entries.push(NetEntry {
            path: path.clone(),
            dir: folder,
            size: if folder { 0 } else { meta.len() },
            mtime_ms: mtime_ms(&meta),
        });
        if folder && walk(&item.path(), &path, depth - 1, cap, entries)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Up to `length` bytes of the file at `target` from `offset`, at most [`MAX_CHUNK`], and the
/// file's size. From the end on it reads nothing.
pub fn read(target: &NetTarget, offset: u64, length: u64) -> Result<(Vec<u8>, u64), NetError> {
    desk(|| {
        let mut f = File::open(&target.path)?;
        held(&f, &target.root)?;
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
        held(&f, &target.root)?;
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

/// Removes the file or the folder at `target`, with everything in it; nothing there is done. A
/// link goes itself, never what it points at. The grant's root itself stays.
pub fn remove(target: &NetTarget) -> Result<(), NetError> {
    desk(|| {
        match resolve(parent(&target.path)?, &target.root) {
            Ok(_) => {}
            Err(NetError::Missing) => return Ok(()),
            Err(e) => return Err(e),
        }
        let gone = match std::fs::symlink_metadata(&target.path) {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&target.path),
            Ok(_) => std::fs::remove_file(&target.path),
            Err(e) => Err(e),
        };
        match gone.map_err(NetError::from) {
            Ok(()) | Err(NetError::Missing) => Ok(()),
            Err(e) => Err(e),
        }
    })
}

/// Moves the file or folder at `from` to `to`, replacing a file there. Both ends' folders
/// resolve inside their grants, and neither end is a grant's root.
pub fn rename(from: &NetTarget, to: &NetTarget) -> Result<(), NetError> {
    desk(|| {
        for end in [from, to] {
            resolve(parent(&end.path)?, &end.root)?;
        }
        std::fs::rename(&from.path, &to.path)?;
        Ok(())
    })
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

/// Refused unless the file `f` is open on lies inside `root`, whatever path opened it.
fn held(f: &File, root: &Path) -> Result<(), NetError> {
    match crate::hostsys::files::final_path_of(f) {
        Some(real) if inside(&real, root) => Ok(()),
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
/// directory entry's own, never what it points at.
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A grant's root as a canonical temp folder, so it compares as the OS resolves it.
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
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
        let full = tree_within(&at(&root, ""), 2, 6).unwrap();
        assert_eq!((full.entries.len(), full.truncated), (6, false));
        let cut = tree_within(&at(&root, ""), 2, 4).unwrap();
        assert_eq!((cut.entries.len(), cut.truncated), (4, true));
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
