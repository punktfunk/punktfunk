//! Files one side copied, read by the other (`design/clipboard-and-file-transfer.md`).
//!
//! A copy of files announces [`CLIP_MIME_FILES`](crate::quic::CLIP_MIME_FILES) and nothing
//! else about them. The side that pastes asks ([`FileAsk`]): a list for the copied items and
//! for the entries of a folder, a read for a file's bytes from an offset. So a folder is
//! walked only as far as something opens it, and a file crosses only when something reads it.
//!
//! [`Copied`] is the holder's end: the paths of one copy, and what a path from the other
//! side may reach. [`tell`] answers one ask on a stream, a file's bytes at the rate of a
//! [`SharedPace`]. [`told`] and [`entries`] read an answer, and [`pull`] copies an item to
//! this disk for a desktop that pastes into a place it names. Host and client share all
//! of it. Each runs its own streams.

use std::collections::VecDeque;
use std::future::Future;
use std::io::{self, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::sync::mpsc;

use crate::files::{read_file, Pace, Source};
use crate::quic::v2::io as v2io;
use crate::quic::v2::msg::{self, V2Message as _};
use crate::quic::v2::registry::STREAM_TRANSFER;
use crate::quic::{
    clipstream, FileAsk, FileEntry, FileTell, CLIP_FETCH_OK, CLIP_FETCH_STALE,
    CLIP_FETCH_UNAVAILABLE, FILE_ASK_LIST, FILE_ASK_READ, FILE_KIND_FILE, FILE_KIND_FOLDER,
    FILE_LIST_MAX, FILE_NAME_MAX, FILE_SEND_MAX,
};

/// An answer the asker takes no byte of for this long is given up. The asker asks again from
/// where it stood when its reader comes back.
const STALL: Duration = Duration::from_secs(60);

/// Copies a side still answers for. A paste that runs when the next copy is made reads on.
const KEPT: usize = 4;

/// Bytes of a pulled file read from the stream at a time.
const PULL_CHUNK: usize = 256 * 1024;

/// Whether `name` can be one entry of a folder on this disk. The other side chose it.
pub fn plain_name(name: &str) -> bool {
    let odd = name.is_empty() || name == "." || name == "..";
    !(odd || name.contains(['/', '\\', '\0']) || (cfg!(windows) && name.contains(':')))
}

/// One connection's [`Pace`], for every answer that travels on it at once.
pub type SharedPace = Arc<tokio::sync::Mutex<Pace>>;

/// The items of one copy, each under the name it is listed by.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Copied {
    items: Vec<(String, PathBuf)>,
}

impl Copied {
    /// A second item of a name is left out, as is one whose name is no text: a path from
    /// the other side names one item.
    pub fn new(paths: Vec<PathBuf>) -> Copied {
        let mut items: Vec<(String, PathBuf)> = Vec::new();
        for path in paths {
            let name = path.file_name().and_then(|name| name.to_str());
            let Some(name) = name.filter(|name| name.len() <= FILE_NAME_MAX) else {
                continue;
            };
            if !items.iter().any(|(taken, _)| taken == name) {
                items.push((name.to_owned(), path));
            }
        }
        Copied { items }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// How many items it holds.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Where `path` is on this disk: a copied item, or something below one. `None` for a
    /// path that leaves the item. A link below an item is not followed, since it can point
    /// anywhere on this disk. The item itself may be one: the person copied what it names.
    fn find(&self, path: &str) -> Option<PathBuf> {
        let mut parts = path.split('/');
        let top = parts.next()?;
        let mut at = self.items.iter().find(|(name, _)| name == top)?.1.clone();
        for part in parts {
            if !plain_name(part) {
                return None;
            }
            at.push(part);
            if std::fs::symlink_metadata(&at)
                .ok()?
                .file_type()
                .is_symlink()
            {
                return None;
            }
        }
        Some(at)
    }

    /// The copied items for no `path`, else the entries of the folder there, by name.
    /// Blocking.
    pub fn list(&self, path: &str) -> io::Result<Vec<FileEntry>> {
        if path.is_empty() {
            let listed = |(name, at): &(String, PathBuf)| entry(name, &std::fs::metadata(at).ok()?);
            return Ok(self.items.iter().filter_map(listed).collect());
        }
        let dir = self.find(path).ok_or(io::ErrorKind::NotFound)?;
        let mut entries = Vec::new();
        for child in std::fs::read_dir(dir)? {
            let child = child?;
            // `DirEntry::metadata` does not follow a link, so one is neither file nor folder.
            let listed = child.metadata().ok();
            let listed = listed.and_then(|meta| entry(child.file_name().to_str()?, &meta));
            entries.extend(listed);
            if entries.len() > FILE_LIST_MAX {
                return Err(io::Error::other("too many entries"));
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    /// The file at `path`, open, with its length. Blocking.
    pub fn open(&self, path: &str) -> io::Result<(std::fs::File, u64)> {
        let at = self.find(path).ok_or(io::ErrorKind::NotFound)?;
        let file = std::fs::File::open(at)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok((file, meta.len()))
    }
}

/// A file or a folder as a list names it. `None` for anything else, and for a name the
/// frame has no room for.
fn entry(name: &str, meta: &std::fs::Metadata) -> Option<FileEntry> {
    let kind = match (meta.is_file(), meta.is_dir()) {
        (true, _) => FILE_KIND_FILE,
        (_, true) => FILE_KIND_FOLDER,
        _ => return None,
    };
    let since = |at: std::time::SystemTime| at.duration_since(UNIX_EPOCH).ok();
    Some(FileEntry {
        name: name.to_owned(),
        kind,
        size: if meta.is_file() { meta.len() } else { 0 },
        modified: meta
            .modified()
            .ok()
            .and_then(since)
            .map_or(0, |d| d.as_secs()),
    })
    .filter(|e| e.name.len() <= FILE_NAME_MAX)
}

/// The copies a side answers for, by the offer that announced each: the newest [`KEPT`].
#[derive(Default)]
pub struct Copies(VecDeque<(u32, Arc<Copied>)>);

impl Copies {
    pub fn keep(&mut self, seq: u32, copied: Copied) {
        self.0.retain(|(kept, _)| *kept != seq);
        self.0.push_back((seq, Arc::new(copied)));
        while self.0.len() > KEPT {
            self.0.pop_front();
        }
    }

    pub fn of(&self, seq: u32) -> Option<Arc<Copied>> {
        let found = self.0.iter().find(|(kept, _)| *kept == seq);
        found.map(|(_, copied)| copied.clone())
    }

    /// The number of the newest copy, when it holds the same items as `copied`.
    pub fn newest_is(&self, copied: &Copied) -> Option<u32> {
        let (seq, newest) = self.0.back()?;
        (**newest == *copied).then_some(*seq)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Answers `ask` on `send`: the status, then the list or the file's bytes, then FIN.
/// `copied` is the copy the ask names, `None` when this side holds it no longer. `go` is
/// read before every piece of a file, and false resets the stream.
pub async fn tell(
    send: &mut quinn::SendStream,
    ask: &FileAsk,
    copied: Option<Arc<Copied>>,
    pace: &SharedPace,
    go: impl Fn() -> bool,
) -> io::Result<()> {
    let status = |status: u8, size: u64| FileTell {
        ask: ask.ask,
        status,
        size,
    };
    let Some(copied) = copied else {
        return finish(send, &status(CLIP_FETCH_STALE, 0)).await;
    };
    let path = ask.path.clone();
    match ask.what {
        FILE_ASK_LIST => {
            let listing = tokio::task::spawn_blocking(move || copied.list(&path));
            let Ok(Ok(entries)) = listing.await else {
                return finish(send, &status(CLIP_FETCH_UNAVAILABLE, 0)).await;
            };
            let head = status(CLIP_FETCH_OK, entries.len() as u64);
            v2io::write_frame(send, &head.encode_v2()).await?;
            for entry in &entries {
                v2io::write_frame(send, &entry.encode_v2()).await?;
            }
            send.finish().map_err(io::Error::other)
        }
        FILE_ASK_READ => {
            let offset = ask.offset;
            let opening = tokio::task::spawn_blocking(move || {
                let (mut file, len) = copied.open(&path)?;
                file.seek(SeekFrom::Start(offset.min(len)))?;
                io::Result::Ok((file, len.saturating_sub(offset)))
            });
            let Ok(Ok((file, size))) = opening.await else {
                return finish(send, &status(CLIP_FETCH_UNAVAILABLE, 0)).await;
            };
            v2io::write_frame(send, &status(CLIP_FETCH_OK, size).encode_v2()).await?;
            let sent = send_bytes(send, file, size, pace, go).await;
            if sent.is_err() {
                let _ = send.reset(clipstream::cancelled_code());
            }
            sent
        }
        _ => finish(send, &status(CLIP_FETCH_UNAVAILABLE, 0)).await,
    }
}

/// Ends an answer that carries nothing after its status.
async fn finish(send: &mut quinn::SendStream, tell: &FileTell) -> io::Result<()> {
    v2io::write_frame(send, &tell.encode_v2()).await?;
    send.finish().map_err(io::Error::other)
}

/// Writes the next `size` bytes of `file` at the pace, then FIN.
async fn send_bytes(
    send: &mut quinn::SendStream,
    file: std::fs::File,
    size: u64,
    pace: &SharedPace,
    go: impl Fn() -> bool,
) -> io::Result<()> {
    let (chunk_tx, mut chunks) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || read_file(Source::Open(file), size, &chunk_tx));
    while let Some(chunk) = chunks.recv().await {
        let chunk = chunk?;
        let mut rest = &chunk[..];
        while !rest.is_empty() {
            if !go() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let piece = pace.lock().await.piece().min(rest.len());
            let (piece, later) = rest.split_at(piece);
            let written = tokio::time::timeout(STALL, send.write_all(piece)).await;
            written.map_err(|_| io::ErrorKind::TimedOut)??;
            // Held across the wait, so answers on one connection share its rate.
            pace.lock().await.wrote(piece.len()).await;
            rest = later;
        }
    }
    send.finish().map_err(io::Error::other)
}

/// The first frame of an answer.
pub async fn told(recv: &mut quinn::RecvStream) -> io::Result<FileTell> {
    let (ty, body) = v2io::read_one_frame(recv).await?;
    msg::decode::<FileTell>(ty, &body).map_err(|_| io::ErrorKind::InvalidData.into())
}

/// The entries of a list, after a [`FileTell`] that says how many follow.
pub async fn entries(recv: &mut quinn::RecvStream, tell: &FileTell) -> io::Result<Vec<FileEntry>> {
    let count = usize::try_from(tell.size)
        .ok()
        .filter(|n| *n <= FILE_LIST_MAX);
    let count = count.ok_or(io::ErrorKind::InvalidData)?;
    let mut entries = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let (ty, body) = v2io::read_one_frame(recv).await?;
        let entry = msg::decode::<FileEntry>(ty, &body);
        entries.push(entry.map_err(|_| io::ErrorKind::InvalidData)?);
    }
    Ok(entries)
}

/// Asks on a stream of `conn` and reads the answer's first frame off the same stream, as
/// a device asks on its file connection. An answer that is no [`CLIP_FETCH_OK`] is an
/// error.
pub async fn ask(
    conn: &quinn::Connection,
    ask: FileAsk,
) -> io::Result<(FileTell, quinn::RecvStream)> {
    let (mut send, mut recv) = conn.open_bi().await.map_err(io::Error::other)?;
    v2io::write_stream_type(&mut send, STREAM_TRANSFER).await?;
    v2io::write_frame(&mut send, &ask.encode_v2()).await?;
    send.finish().map_err(io::Error::other)?;
    let tell = tokio::time::timeout(STALL, told(&mut recv)).await;
    let tell = tell.map_err(|_| io::ErrorKind::TimedOut)??;
    match tell.status {
        CLIP_FETCH_OK => Ok((tell, recv)),
        _ => Err(io::ErrorKind::NotFound.into()),
    }
}

/// Fills `chunk` from `from`, and tells `heard` how much of it is there. [`STALL`] counts
/// from the last byte that came: beside a video that fills the link a file crosses at 4 KiB
/// a second, and one chunk takes longer than that.
async fn fill(
    from: &mut (impl AsyncRead + Unpin),
    chunk: &mut [u8],
    mut heard: impl FnMut(usize),
) -> io::Result<()> {
    let mut here = 0;
    while here < chunk.len() {
        let read = tokio::time::timeout(STALL, from.read(&mut chunk[here..])).await;
        match read.map_err(|_| io::ErrorKind::TimedOut)?? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            read => here += read,
        }
        heard(here);
    }
    Ok(())
}

/// What grows beside a pull's destination, removed again unless the pull ends well.
struct Part(PathBuf);

impl Part {
    /// `None` for a destination with no name of its own.
    fn beside(dest: &Path) -> Option<Part> {
        let name = dest.file_name()?.to_str()?;
        Some(Part(dest.with_file_name(format!(".{name}.punktfunk-part"))))
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let part = std::mem::take(&mut self.0);
        // Off the task. Once more a little later: a writer may still hold a file open.
        std::thread::spawn(move || {
            for _ in 0..2 {
                let _ = std::fs::remove_file(&part);
                let _ = std::fs::remove_dir_all(&part);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }
}

/// Copies what the other side has at `path` to `dest` on this disk: a file, or a folder
/// with what is in it. `ask` asks the other side for a list or a file's bytes. `on_got`
/// hears the bytes that came so far and the bytes of the whole pull.
///
/// Nothing is at `dest` unless the pull ends well: the copy grows beside it under another
/// name. A `dest` that exists fails the pull, as does a tree of more files than a send may
/// hold. A name below `path` that is no [`plain_name`] is left out.
pub async fn pull<A>(
    ask: impl Fn(u8, String, u64) -> A,
    path: &str,
    dest: &Path,
    mut on_got: impl FnMut(u64, u64),
) -> io::Result<()>
where
    A: Future<Output = io::Result<(FileTell, quinn::RecvStream)>>,
{
    let list = async |path: &str| {
        let (tell, mut recv) = ask(FILE_ASK_LIST, path.to_owned(), 0).await?;
        let listed = tokio::time::timeout(STALL, entries(&mut recv, &tell)).await;
        listed.map_err(|_| io::ErrorKind::TimedOut)?
    };
    // What to write, each by its path over there and its place below `dest`.
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    let mut open = Vec::new();
    // Most pulls are of one file, whose folder may hold thousands more. So its bytes are asked
    // for first, and only a folder, which has none, is listed.
    let mut answer = match ask(FILE_ASK_READ, path.to_owned(), 0).await {
        Ok(answer) => {
            files.push((path.to_owned(), PathBuf::new(), answer.0.size));
            Some(answer)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            open.push((path.to_owned(), PathBuf::new()));
            None
        }
        Err(e) => return Err(e),
    };
    while let Some((remote, below)) = open.pop() {
        for entry in list(&remote).await? {
            if !plain_name(&entry.name) {
                continue;
            }
            let (remote, below) = (format!("{remote}/{}", entry.name), below.join(&entry.name));
            match entry.kind {
                FILE_KIND_FOLDER => open.push((remote, below)),
                _ => files.push((remote, below, entry.size)),
            }
        }
        folders.push(below);
        if files.len() + folders.len() + open.len() > FILE_SEND_MAX as usize {
            return Err(io::Error::other("too many files"));
        }
    }

    let part = Part::beside(dest).ok_or(io::ErrorKind::InvalidInput)?;
    if std::fs::symlink_metadata(dest).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    for folder in &folders {
        std::fs::create_dir_all(part.0.join(folder))?;
    }
    let total: u64 = files.iter().map(|(_, _, size)| size).sum();
    let mut got = 0;
    for (remote, below, _) in files {
        // An empty `below` is the pulled file itself, and joining it would add a slash.
        let at = match below.as_os_str().is_empty() {
            true => part.0.clone(),
            false => part.0.join(below),
        };
        let (tell, mut recv) = match answer.take() {
            Some(answer) => answer,
            None => ask(FILE_ASK_READ, remote, 0).await?,
        };
        let (chunk_tx, mut chunks) = mpsc::channel::<Vec<u8>>(4);
        let writing = tokio::task::spawn_blocking(move || {
            // A new file is no program: it gets no executable bit.
            let mut file = std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(at)?;
            while let Some(chunk) = chunks.blocking_recv() {
                file.write_all(&chunk)?;
            }
            file.sync_all()
        });
        let mut left = tell.size;
        while left > 0 {
            let mut chunk = vec![0; left.min(PULL_CHUNK as u64) as usize];
            let heard = |bytes: usize| on_got(got + bytes as u64, total.max(got + bytes as u64));
            fill(&mut recv, &mut chunk, heard).await?;
            left -= chunk.len() as u64;
            got += chunk.len() as u64;
            // A writer that stopped says why below.
            if chunk_tx.send(chunk).await.is_err() {
                break;
            }
        }
        drop(chunk_tx);
        writing.await.map_err(io::Error::other)??;
    }
    // `dest` is checked above and not at the rename. The desktop that named the place
    // made the name free, so only a second paste to the same place in that instant loses.
    std::fs::rename(&part.0, dest)
}

/// The first frame of a transfer stream whose type is read, as the ask it is.
pub fn asked(ty: u64, body: &[u8]) -> Option<FileAsk> {
    msg::decode::<FileAsk>(ty, body).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt as _;

    /// A chunk may take longer than [`STALL`] as long as bytes come. Silence for that long
    /// ends the read, and so does a sender that leaves early.
    #[tokio::test(start_paused = true)]
    async fn a_slow_chunk_fills_and_a_silent_one_ends() {
        let (mut from, mut to) = tokio::io::duplex(64);
        let sending = tokio::spawn(async move {
            for byte in 0..4 {
                tokio::time::sleep(STALL * 2 / 3).await;
                to.write_all(&[byte]).await.unwrap();
            }
            to
        });
        let (mut chunk, mut heard) = ([9; 4], Vec::new());
        let filled = fill(&mut from, &mut chunk, |here| heard.push(here)).await;
        filled.expect("bytes came all the time");
        assert_eq!((chunk, heard), ([0, 1, 2, 3], vec![1, 2, 3, 4]));

        let to = sending.await.unwrap();
        let silent = fill(&mut from, &mut chunk, |_| {}).await.unwrap_err();
        assert_eq!(silent.kind(), io::ErrorKind::TimedOut);
        drop(to);
        let left = fill(&mut from, &mut chunk, |_| {}).await.unwrap_err();
        assert_eq!(left.kind(), io::ErrorKind::UnexpectedEof);
    }

    /// A folder to copy from, removed when the test ends.
    struct Disk(PathBuf);

    impl Disk {
        fn new(tag: &str) -> Disk {
            let dir = std::env::temp_dir().join(format!("pf-copied-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("Photos/2026")).unwrap();
            std::fs::write(dir.join("Photos/2026/a.jpg"), b"picture").unwrap();
            std::fs::write(dir.join("Photos/note.txt"), b"hello").unwrap();
            std::fs::write(dir.join("secret.txt"), b"secret").unwrap();
            Disk(dir)
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(entries: &[FileEntry]) -> Vec<(&str, u8, u64)> {
        let mut rows = Vec::new();
        for e in entries {
            rows.push((e.name.as_str(), e.kind, e.size));
        }
        rows
    }

    #[test]
    fn a_copy_lists_its_items_and_what_is_below_them() {
        let disk = Disk::new("list");
        let copied = Copied::new(vec![disk.0.join("Photos"), disk.0.join("secret.txt")]);
        let top = copied.list("").unwrap();
        assert_eq!(
            names(&top),
            [
                ("Photos", FILE_KIND_FOLDER, 0),
                ("secret.txt", FILE_KIND_FILE, 6)
            ]
        );
        assert!(top.iter().all(|e| e.modified > 0));
        let below = copied.list("Photos").unwrap();
        assert_eq!(
            names(&below),
            [
                ("2026", FILE_KIND_FOLDER, 0),
                ("note.txt", FILE_KIND_FILE, 5)
            ]
        );
        let (_, len) = copied.open("Photos/2026/a.jpg").unwrap();
        assert_eq!(len, 7);
    }

    #[test]
    fn a_path_from_the_other_side_stays_below_a_copied_item() {
        let disk = Disk::new("escape");
        let copied = Copied::new(vec![disk.0.join("Photos")]);
        // The folder beside the copied one holds a file nobody copied.
        for path in [
            "secret.txt",
            "Photos/../secret.txt",
            "Photos/./note.txt",
            "Photos//note.txt",
            "../secret.txt",
            "/etc/passwd",
            "Photos/2026/../../secret.txt",
            "Photos\\..\\secret.txt",
            "",
        ] {
            assert!(copied.open(path).is_err(), "{path:?}");
        }
        assert!(copied.list("Photos/..").is_err());
        assert!(copied.open("Photos").is_err(), "a folder has no bytes");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_below_a_copied_item_leads_nowhere() {
        let disk = Disk::new("link");
        std::os::unix::fs::symlink(disk.0.join("secret.txt"), disk.0.join("Photos/link.txt"))
            .unwrap();
        std::os::unix::fs::symlink(&disk.0, disk.0.join("Photos/up")).unwrap();
        let copied = Copied::new(vec![disk.0.join("Photos")]);
        let below = copied.list("Photos").unwrap();
        assert_eq!(names(&below).len(), 2, "links are not listed: {below:?}");
        assert!(copied.open("Photos/link.txt").is_err());
        assert!(copied.open("Photos/up/secret.txt").is_err());
        assert!(copied.list("Photos/up").is_err());
    }

    #[test]
    fn a_side_answers_for_its_newest_copies_only() {
        let mut copies = Copies::default();
        for seq in 1..=6 {
            copies.keep(seq, Copied::default());
        }
        assert!(copies.of(2).is_none());
        assert!(copies.of(3).is_some() && copies.of(6).is_some());
        copies.clear();
        assert!(copies.of(6).is_none());
    }
}
