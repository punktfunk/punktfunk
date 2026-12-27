//! The FUSE folder: its tree in memory, and each open file's reads off one stream.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fuser::{
    Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo,
    InitFlags, KernelConfig, LockOwner, MountOption, OpenFlags, ReplyAttr, ReplyData,
    ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, Request, SessionACL,
};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;

use crate::{is_plain_name, Bytes, Entry, Remote};

/// How long the kernel keeps what it was told about an entry. A copy never changes.
const TTL: Duration = Duration::from_secs(60);

/// The other side this long without an answer or a byte fails the read.
const WAIT: Duration = Duration::from_secs(60);

/// Bytes the kernel reads ahead of a reader. The default is a few pages, and a copy asked
/// for in pieces that small spends its time on the asking.
const READ_AHEAD: u32 = 1 << 20;

/// The folder's own inode.
const ROOT: u64 = 1;

/// What every call on a mount says once the process that served it is gone.
const ENOTCONN: i32 = 107;

/// A mounted folder. Dropping it unmounts.
pub struct Mount {
    dir: PathBuf,
    tree: Arc<Mutex<Tree>>,
    _session: fuser::BackgroundSession,
}

impl Mount {
    /// Mounts at `dir`, which is created. `runtime` runs what the folder asks of the other
    /// side. Blocking: it starts the mount helper. Fails where FUSE or the helper is missing.
    pub fn open(dir: &Path, runtime: tokio::runtime::Handle) -> io::Result<Mount> {
        // A process that crashed left a dead mount here: every call on it fails until it goes.
        let dead = std::fs::metadata(dir).is_err_and(|e| e.raw_os_error() == Some(ENOTCONN));
        if dead {
            let mut unmount = std::process::Command::new("fusermount3");
            let _ = unmount.args(["-u", "-z"]).arg(dir).status();
        }
        std::fs::create_dir_all(dir)?;
        let meta = std::fs::metadata(dir)?;
        let tree = Arc::new(Mutex::new(Tree::new((meta.uid(), meta.gid()))));
        let mut config = Config::default();
        config.acl = SessionACL::Owner;
        config.mount_options = vec![
            MountOption::AutoUnmount,
            MountOption::RO,
            MountOption::NoSuid,
            MountOption::NoDev,
            MountOption::NoExec,
            MountOption::NoAtime,
            MountOption::DefaultPermissions,
            MountOption::FSName("punktfunk".into()),
            MountOption::Subtype("punktfunk".into()),
        ];
        let files = |tree: &Arc<Mutex<Tree>>| Files {
            tree: tree.clone(),
            runtime: runtime.clone(),
        };
        let session = fuser::spawn_mount(files(&tree), dir, &config).or_else(|_| {
            // A helper before 3.15 refuses to unmount by itself for a mount only its owner sees.
            config.mount_options.remove(0);
            fuser::spawn_mount(files(&tree), dir, &config)
        })?;
        Ok(Mount {
            dir: dir.to_owned(),
            tree,
            _session: session,
        })
    }

    /// Shows one copy as a folder of its own: `items` are the copied items, and what is in
    /// them comes from `remote`. An item whose name is no plain name is left out.
    pub fn show(&self, items: Vec<Entry>, remote: Arc<dyn Remote>) -> Shown {
        let mut tree = lock(&self.tree);
        let copy = tree.take_ino();
        let entry = Entry {
            name: copy.to_string(),
            folder: true,
            size: 0,
            modified: now(),
        };
        let dir = self.dir.join(&entry.name);
        tree.nodes.insert(
            copy,
            Node {
                parent: ROOT,
                entry,
                path: String::new(),
                copy,
                below: Some(Vec::new()),
            },
        );
        tree.remotes.insert(copy, remote);
        let below = tree.add(copy, copy, "", items);
        let name = |ino: &u64| tree.nodes.get(ino).map(|node| node.entry.name.clone());
        let names = below.iter().filter_map(name).collect();
        tree.set_below(copy, below);
        if let Some(Some(root)) = tree.nodes.get_mut(&ROOT).map(|root| root.below.as_mut()) {
            root.push(copy);
        }
        Shown {
            dir,
            names,
            copy,
            tree: self.tree.clone(),
        }
    }
}

/// One copy in the folder. Dropping it takes the copy out: a file of it that is open
/// reads on, and nothing of it opens any more.
pub struct Shown {
    dir: PathBuf,
    names: Vec<String>,
    copy: u64,
    tree: Arc<Mutex<Tree>>,
}

impl Shown {
    /// Where the copied items are, in the order they were given.
    pub fn paths(&self) -> Vec<PathBuf> {
        self.names.iter().map(|name| self.dir.join(name)).collect()
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        let mut tree = lock(&self.tree);
        tree.nodes.retain(|_, node| node.copy != self.copy);
        tree.remotes.remove(&self.copy);
        if let Some(Some(root)) = tree.nodes.get_mut(&ROOT).map(|root| root.below.as_mut()) {
            root.retain(|copy| *copy != self.copy);
        }
    }
}

fn lock(tree: &Mutex<Tree>) -> MutexGuard<'_, Tree> {
    tree.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

struct Node {
    parent: u64,
    entry: Entry,
    /// What the other side knows it by. Empty for the folder itself and for a copy's folder.
    path: String,
    /// The inode of the copy's folder it is in. The folder itself is in none.
    copy: u64,
    /// A folder's entries, once the other side listed them.
    below: Option<Vec<u64>>,
}

struct Tree {
    nodes: HashMap<u64, Node>,
    /// The other side of each copy, by the inode of the copy's folder.
    remotes: HashMap<u64, Arc<dyn Remote>>,
    next_ino: u64,
    /// The reads of each open file, by its handle.
    handles: HashMap<u64, mpsc::UnboundedSender<Read>>,
    next_handle: u64,
    /// The user and group every entry belongs to: the folder's own.
    owner: (u32, u32),
}

impl Tree {
    fn new(owner: (u32, u32)) -> Tree {
        let root = Node {
            parent: ROOT,
            entry: Entry {
                name: String::new(),
                folder: true,
                size: 0,
                modified: now(),
            },
            path: String::new(),
            copy: 0,
            below: Some(Vec::new()),
        };
        Tree {
            nodes: HashMap::from([(ROOT, root)]),
            remotes: HashMap::new(),
            next_ino: ROOT + 1,
            handles: HashMap::new(),
            next_handle: 1,
            owner,
        }
    }

    fn take_ino(&mut self) -> u64 {
        self.next_ino += 1;
        self.next_ino - 1
    }

    /// Adds `entries` below the node `parent`, which the other side knows as `parent_path`.
    /// The first entry of a name stands, and a name that is no plain name is left out.
    fn add(&mut self, parent: u64, copy: u64, parent_path: &str, entries: Vec<Entry>) -> Vec<u64> {
        let mut taken = HashSet::new();
        let mut below = Vec::new();
        for entry in entries {
            if !is_plain_name(&entry.name) || !taken.insert(entry.name.clone()) {
                continue;
            }
            let path = match parent_path {
                "" => entry.name.clone(),
                parent_path => format!("{parent_path}/{}", entry.name),
            };
            let ino = self.take_ino();
            below.push(ino);
            self.nodes.insert(
                ino,
                Node {
                    parent,
                    entry,
                    path,
                    copy,
                    below: None,
                },
            );
        }
        below
    }

    fn set_below(&mut self, ino: u64, below: Vec<u64>) {
        if let Some(node) = self.nodes.get_mut(&ino) {
            node.below = Some(below);
        }
    }

    fn attr(&self, ino: u64) -> Option<FileAttr> {
        let node = self.nodes.get(&ino)?;
        let at = UNIX_EPOCH + Duration::from_secs(node.entry.modified);
        let folder = node.entry.folder;
        Some(FileAttr {
            ino: INodeNo(ino),
            size: node.entry.size,
            blocks: node.entry.size.div_ceil(512),
            atime: at,
            mtime: at,
            ctime: at,
            crtime: at,
            kind: kind(node),
            perm: if folder { 0o555 } else { 0o444 },
            nlink: if folder { 2 } else { 1 },
            uid: self.owner.0,
            gid: self.owner.1,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        })
    }
}

fn kind(node: &Node) -> FileType {
    if node.entry.folder {
        FileType::Directory
    } else {
        FileType::RegularFile
    }
}

/// One read the kernel asks of an open file.
struct Read {
    offset: u64,
    size: u32,
    reply: ReplyData,
}

struct Files {
    tree: Arc<Mutex<Tree>>,
    runtime: tokio::runtime::Handle,
}

impl Files {
    /// Runs `then` with the entries of the folder `ino`, asked of the other side first if
    /// nobody listed it yet. `then` gets the reason when there are none to give.
    fn with_listed(
        &self,
        ino: u64,
        then: impl FnOnce(&Tree, Result<&[u64], Errno>) + Send + 'static,
    ) {
        let (remote, path, copy) = {
            let tree = lock(&self.tree);
            let Some(node) = tree.nodes.get(&ino) else {
                return then(&tree, Err(Errno::ENOENT));
            };
            if !node.entry.folder {
                return then(&tree, Err(Errno::ENOTDIR));
            }
            if let Some(below) = &node.below {
                return then(&tree, Ok(below));
            }
            let Some(remote) = tree.remotes.get(&node.copy) else {
                return then(&tree, Err(Errno::ESTALE));
            };
            (remote.clone(), node.path.clone(), node.copy)
        };
        let tree = self.tree.clone();
        self.runtime.spawn(async move {
            let listed = tokio::time::timeout(WAIT, remote.list(&path)).await;
            let mut tree = lock(&tree);
            let Ok(Ok(entries)) = listed else {
                return then(&tree, Err(Errno::EIO));
            };
            // Two readers may have asked at once: the first answer stands.
            if tree
                .nodes
                .get(&ino)
                .is_some_and(|node| node.below.is_none())
            {
                let below = tree.add(ino, copy, &path, entries);
                tree.set_below(ino, below);
            }
            let below = tree.nodes.get(&ino).and_then(|node| node.below.as_deref());
            then(&tree, below.ok_or(Errno::ESTALE));
        });
    }
}

impl Filesystem for Files {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        // Then an open file gets one read at a time, in order: what one stream can answer.
        config.remove_capabilities(InitFlags::FUSE_ASYNC_READ);
        let _ = config.set_max_readahead(READ_AHEAD);
        Ok(())
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let Some(name) = name.to_str().map(str::to_owned) else {
            return reply.error(Errno::ENOENT);
        };
        self.with_listed(parent.0, move |tree, below| {
            let named = |ino: &&u64| tree.nodes.get(*ino).is_some_and(|n| n.entry.name == name);
            let found = below.and_then(|below| below.iter().find(named).ok_or(Errno::ENOENT));
            match found.and_then(|ino| tree.attr(*ino).ok_or(Errno::ENOENT)) {
                Ok(attr) => reply.entry(&TTL, &attr, Generation(0)),
                Err(e) => reply.error(e),
            }
        });
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match lock(&self.tree).attr(ino.0) {
            Some(attr) => reply.attr(&TTL, &attr),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        self.with_listed(ino.0, move |tree, below| {
            let below = match below {
                Ok(below) => below,
                Err(e) => return reply.error(e),
            };
            let parent = tree.nodes.get(&ino.0).map_or(ROOT, |node| node.parent);
            let dots = [
                (ino.0, FileType::Directory, "."),
                (parent, FileType::Directory, ".."),
            ];
            let named = below.iter().filter_map(|ino| {
                let node = tree.nodes.get(ino)?;
                Some((*ino, kind(node), node.entry.name.as_str()))
            });
            let entries = dots.into_iter().chain(named).enumerate();
            for (at, (ino, kind, name)) in entries.skip(offset as usize) {
                // The offset an entry carries is where the entry after it starts.
                if reply.add(INodeNo(ino), at as u64 + 1, kind, name) {
                    break;
                }
            }
            reply.ok();
        });
    }

    fn open(
        &self,
        _req: &Request,
        ino: INodeNo,
        _flags: OpenFlags,
        _kill_suid_gid: bool,
        reply: ReplyOpen,
    ) {
        let mut tree = lock(&self.tree);
        let Some(node) = tree.nodes.get(&ino.0) else {
            return reply.error(Errno::ENOENT);
        };
        if node.entry.folder {
            return reply.error(Errno::EISDIR);
        }
        let Some(remote) = tree.remotes.get(&node.copy).cloned() else {
            return reply.error(Errno::ESTALE);
        };
        let (reads_tx, reads) = mpsc::unbounded_channel();
        let file = (remote, node.path.clone(), node.entry.size);
        self.runtime.spawn(serve(file, reads));
        let handle = tree.next_handle;
        tree.next_handle += 1;
        tree.handles.insert(handle, reads_tx);
        reply.opened(FileHandle(handle), FopenFlags::empty());
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let reads = lock(&self.tree).handles.get(&fh.0).cloned();
        match reads {
            // A read its file's task no longer takes is dropped, which answers it with an error.
            Some(reads) => drop(reads.send(Read {
                offset,
                size,
                reply,
            })),
            None => reply.error(Errno::EIO),
        }
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        // The file's task ends with its reads, and the bytes it held end the read over there.
        lock(&self.tree).handles.remove(&fh.0);
        reply.ok();
    }
}

/// Answers the reads of one open file, in the order they come, off one run of bytes from
/// the other side. A read anywhere but where that run stands asks for a new one from there.
async fn serve(
    (remote, path, size): (Arc<dyn Remote>, String, u64),
    mut reads: mpsc::UnboundedReceiver<Read>,
) {
    let mut run: Option<(Bytes, u64)> = None;
    while let Some(read) = reads.recv().await {
        let want = u64::from(read.size).min(size.saturating_sub(read.offset));
        let mut bytes = vec![0; want as usize];
        match fill(&mut run, &*remote, &path, read.offset, &mut bytes).await {
            Ok(()) => read.reply.data(&bytes),
            Err(_) => read.reply.error(Errno::EIO),
        }
    }
}

/// Fills `bytes` with the file's bytes from `offset`. A run that fails is asked for once
/// more: the other side gives up on one whose reader stood still for a minute.
async fn fill(
    run: &mut Option<(Bytes, u64)>,
    remote: &dyn Remote,
    path: &str,
    offset: u64,
    bytes: &mut [u8],
) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let late = |_| io::Error::from(io::ErrorKind::TimedOut);
    let mut failed = io::Error::from(io::ErrorKind::TimedOut);
    for _ in 0..2 {
        let (from, at) = match run.take().filter(|(_, at)| *at == offset) {
            Some(standing) => standing,
            None => {
                let asked = tokio::time::timeout(WAIT, remote.read(path, offset)).await;
                (asked.map_err(late)??, offset)
            }
        };
        let mut from = from;
        match tokio::time::timeout(WAIT, from.read_exact(bytes)).await {
            Ok(Ok(_)) => {
                *run = Some((from, at + bytes.len() as u64));
                return Ok(());
            }
            Ok(Err(e)) => failed = e,
            Err(_) => {}
        }
    }
    Err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Asked;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A copy held in memory: paths to bytes, a folder as its entries' names.
    struct Held {
        files: HashMap<String, Vec<u8>>,
        reads: AtomicUsize,
    }

    impl Held {
        fn entries(&self, folder: &str) -> Vec<Entry> {
            let prefix = match folder {
                "" => String::new(),
                folder => format!("{folder}/"),
            };
            let mut names: Vec<(String, bool, u64)> = Vec::new();
            for (path, bytes) in &self.files {
                let Some(rest) = path.strip_prefix(&prefix) else {
                    continue;
                };
                let (name, folder) = match rest.split_once('/') {
                    Some((name, _)) => (name, true),
                    None => (rest, false),
                };
                if !names.iter().any(|(taken, ..)| taken == name) {
                    names.push((name.to_owned(), folder, bytes.len() as u64));
                }
            }
            names.sort();
            let entry = |(name, folder, size): (String, bool, u64)| Entry {
                name,
                folder,
                size: if folder { 0 } else { size },
                modified: 1_700_000_000,
            };
            names.into_iter().map(entry).collect()
        }
    }

    impl Remote for Held {
        fn list(&self, path: &str) -> Asked<Vec<Entry>> {
            let entries = self.entries(path);
            Box::pin(async move { Ok(entries) })
        }

        fn read(&self, path: &str, offset: u64) -> Asked<Bytes> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let bytes = self.files.get(path).map(|b| b[offset as usize..].to_vec());
            Box::pin(async move {
                let bytes = bytes.ok_or(io::ErrorKind::NotFound)?;
                Ok(Box::new(io::Cursor::new(bytes)) as Bytes)
            })
        }
    }

    /// Needs `/dev/fuse` and `fusermount3`, which a build container has only when asked for.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs FUSE"]
    async fn a_shown_copy_reads_like_a_folder_and_asks_only_for_what_is_read() {
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        let held = Arc::new(Held {
            files: HashMap::from([
                ("note.txt".to_owned(), b"hello".to_vec()),
                ("Photos/2026/a.bin".to_owned(), big.clone()),
                ("Photos/b.txt".to_owned(), b"b".to_vec()),
            ]),
            reads: AtomicUsize::new(0),
        });
        let dir = std::env::temp_dir().join(format!("pf-filemount-{}", std::process::id()));
        let runtime = tokio::runtime::Handle::current();
        let at = dir.clone();
        let mount = tokio::task::spawn_blocking(move || Mount::open(&at, runtime))
            .await
            .unwrap()
            .expect("mount");
        let mut items = held.entries("");
        items.push(Entry {
            name: "../escape".into(),
            folder: false,
            size: 1,
            modified: 0,
        });
        let shown = mount.show(items, held.clone());
        let paths = shown.paths();
        assert_eq!(paths.len(), 2, "{paths:?}");

        let read = tokio::task::spawn_blocking(move || {
            let photos = &paths[0];
            let mut names: Vec<_> = std::fs::read_dir(photos)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            assert_eq!(names, ["2026", "b.txt"]);
            let meta = std::fs::metadata(photos.join("2026/a.bin")).unwrap();
            assert_eq!(meta.len(), 3_000_000);
            assert_eq!(meta.mtime(), 1_700_000_000);
            assert_eq!(meta.mode() & 0o777, 0o444);
            assert!(std::fs::write(photos.join("new.txt"), b"x").is_err());
            (
                std::fs::read(photos.join("2026/a.bin")).unwrap(),
                std::fs::read(&paths[1]).unwrap(),
            )
        })
        .await
        .unwrap();
        assert!(read.0 == big, "the big file's bytes");
        assert_eq!(read.1, b"hello");
        // Listing and stat asked for no byte, and each file read in one run.
        assert_eq!(held.reads.load(Ordering::SeqCst), 2);

        // The kernel may still know the name for a while. Nothing opens under it.
        let gone = shown.paths();
        drop(shown);
        assert!(std::fs::read(&gone[1]).is_err());
        tokio::task::spawn_blocking(move || drop(mount))
            .await
            .unwrap();
    }
}
