//! Landing a file a device sent, in a folder of the person whose desktop is streamed.
//!
//! The device's name is a suggestion: [`safe_path`] turns it into components that mean the
//! same on every host, or refuses it. The bytes go to a file in a folder of ours inside the
//! target ([`PARTIAL_DIR`]) and get their final name only once complete, by a call that fails
//! if that name exists. So a full disk, a reset or a crash leaves the target as it was, and
//! nothing there is ever replaced.
//!
//! A dropped folder lands as one new folder ([`Folder::new_folder`]), so no file of it joins
//! a folder that was there before.
//!
//! Blocking. The caller runs one file on one thread, as that person where the host process
//! runs as someone else.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use punktfunk_core::quic::FILE_PATH_PARTS_MAX;

/// Bytes a landed name may have. A file name holds 255 on every host; the rest is room for the
/// ` (9999)` a taken name gets.
pub const NAME_MAX: usize = 240;

/// The folder inside the target that holds files still arriving. Nothing but this module
/// writes there.
const PARTIAL_DIR: &str = ".punktfunk-partial";

/// Names tried for one file before the landing gives up: `name`, then `name (1)` and on.
const NAME_TRIES: u32 = 10_000;

/// The path a file from a device gets inside the target, its name last: `sent` split on `/`,
/// each component through [`safe_name`]. `None` if a component names nothing or there are
/// more than [`FILE_PATH_PARTS_MAX`], so an absolute path and one with `..` are refused.
pub fn safe_path(sent: &str) -> Option<Vec<String>> {
    let parts: Vec<String> = sent.split('/').map(safe_name).collect::<Option<_>>()?;
    (parts.len() <= FILE_PATH_PARTS_MAX).then_some(parts)
}

/// The name a file from a device gets on this host, or `None` for one that names nothing.
/// Only the last component counts, so no name reaches outside the target folder.
pub fn safe_name(sent: &str) -> Option<String> {
    let last = sent.rsplit(['/', '\\']).next()?;
    if last.chars().any(char::is_control) {
        return None;
    }
    // `:` opens a second stream of a file on NTFS; the rest are not names on Windows. A bidi
    // override shows `exe.fdp` for `pdf.exe`.
    let mut name: String = last
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '_',
            c => c,
        })
        .collect();
    // Windows drops trailing dots and spaces, so two names would be one file there.
    name.truncate(name.trim_end_matches(['.', ' ']).len());
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    if name.is_empty() {
        return None;
    }
    if is_device_name(&name) {
        name.insert(0, '_');
    }
    Some(shorten(name))
}

/// Whether Windows reads `name` as a device, whatever its extension: `NUL.txt` is `NUL`.
fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

/// `name` cut to [`NAME_MAX`] bytes on a character boundary, keeping a short extension.
fn shorten(name: String) -> String {
    if name.len() <= NAME_MAX {
        return name;
    }
    let (stem, ext) = match split_ext(&name) {
        (stem, ext) if ext.len() <= 32 => (stem, ext),
        _ => (name.as_str(), ""),
    };
    let mut cut = NAME_MAX - ext.len();
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{ext}", &stem[..cut])
}

/// `name` as its stem and its extension with the dot; a name without one has an empty second.
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// A target folder ready to take files.
pub struct Folder {
    dir: PathBuf,
    partial: PathBuf,
}

impl Folder {
    /// Creates `dir` and the partial folder inside it if they are missing, and removes what
    /// an earlier run left arriving. A link or a file where the partial folder belongs is
    /// refused: bytes would follow it out of the target.
    pub fn open(dir: &Path) -> io::Result<Folder> {
        fs::create_dir_all(dir)?;
        let partial = dir.join(PARTIAL_DIR);
        match private_dir().create(&partial) {
            Ok(()) => hide(&partial),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        if !fs::symlink_metadata(&partial)?.file_type().is_dir() {
            return Err(io::Error::other("the partial folder is not a folder"));
        }
        // A partial file carries its writer's process id. This process's are arriving now.
        let ours = format!("{}-", std::process::id());
        for entry in fs::read_dir(&partial)?.flatten() {
            if !entry.file_name().to_string_lossy().starts_with(&ours) {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(Folder {
            dir: dir.to_path_buf(),
            partial,
        })
    }

    /// The folder's own name, for a person to read: `Downloads`.
    pub fn name(&self) -> String {
        let name = self.dir.file_name().unwrap_or(self.dir.as_os_str());
        name.to_string_lossy().into_owned()
    }

    /// Bytes the disk under the folder has free for this user.
    pub fn free_bytes(&self) -> io::Result<u64> {
        free_bytes(&self.dir)
    }

    /// Makes a new folder in the target for a dropped folder `name`, and returns the name it
    /// got: `name`, or `name (1)` and on while one is taken. `name` comes from [`safe_path`].
    pub fn new_folder(&self, name: &str) -> io::Result<String> {
        for n in 0..NAME_TRIES {
            let candidate = match n {
                0 => name.to_string(),
                n => format!("{name} ({n})"),
            };
            match fs::create_dir(self.dir.join(&candidate)) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("every name for the folder is taken"))
    }

    /// Starts a file of `size` bytes. Dropping the [`Partial`] before [`Partial::land`]
    /// removes it.
    pub fn begin(&self, size: u64) -> io::Result<Partial> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = self
                .partial
                .join(format!("{}-{n}.part", std::process::id()));
            // `create_new` never opens through a link and never reuses a file.
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Partial {
                        file: Some(file),
                        path,
                        dir: self.dir.clone(),
                        size,
                        written: 0,
                    })
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// A builder for the partial folder: only its owner enters it on Unix.
fn private_dir() -> fs::DirBuilder {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// Keeps the partial folder out of Explorer's view. A leading dot hides it everywhere else.
fn hide(_dir: &Path) {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN};
        // SAFETY: the `HSTRING` is a valid path that outlives the call, which keeps nothing.
        let _ =
            unsafe { SetFileAttributesW(&HSTRING::from(_dir.as_os_str()), FILE_ATTRIBUTE_HIDDEN) };
    }
}

#[cfg(unix)]
fn free_bytes(dir: &Path) -> io::Result<u64> {
    let fs = rustix::fs::statvfs(dir)?;
    Ok(fs.f_bavail.saturating_mul(fs.f_frsize))
}

#[cfg(windows)]
fn free_bytes(dir: &Path) -> io::Result<u64> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut free = 0u64;
    // SAFETY: the `HSTRING` is a valid path and `free` a live local, both for the call only.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), None, None) }
        .map_err(io::Error::other)?;
    Ok(free)
}

/// A file still arriving. It has no name in the target folder yet.
pub struct Partial {
    /// `None` once landed.
    file: Option<File>,
    path: PathBuf,
    dir: PathBuf,
    size: u64,
    written: u64,
}

impl Partial {
    /// Appends `bytes`. A file that grows past the size it announced fails here.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.written += bytes.len() as u64;
        if self.written > self.size {
            return Err(io::Error::other("more bytes than the file announced"));
        }
        match &mut self.file {
            Some(file) => file.write_all(bytes),
            None => Err(io::Error::other("the file has landed")),
        }
    }

    /// Gives the complete file the first free name from `name` on, in the folder `under`
    /// inside the target, and returns that name. `under` is empty for the target itself;
    /// folders of it that are missing are made. Both come from [`safe_path`], `under` below a
    /// [`Folder::new_folder`]. A short file fails and is removed.
    pub fn land(mut self, under: &Path, name: &str) -> io::Result<String> {
        if self.written != self.size {
            return Err(io::Error::other("fewer bytes than the file announced"));
        }
        let file = self.file.take().expect("a partial lands once");
        let dir = self.dir.join(under);
        let landed = file.sync_all().and_then(|()| {
            drop(file);
            fs::create_dir_all(&dir)?;
            first_free_name(&self.path, &dir, name)
        });
        if landed.is_err() {
            let _ = fs::remove_file(&self.path);
        }
        landed
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Moves `partial` into `dir` as `name`, or as `name (1)` and on while a name is taken.
fn first_free_name(partial: &Path, dir: &Path, name: &str) -> io::Result<String> {
    let (stem, ext) = split_ext(name);
    for n in 0..NAME_TRIES {
        let candidate = match n {
            0 => name.to_string(),
            n => format!("{stem} ({n}){ext}"),
        };
        match place(partial, &dir.join(&candidate)) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("every name for the file is taken"))
}

/// Gives `partial` the name `to`, failing with `AlreadyExists` if something has it.
fn place(partial: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(partial, to) {
        Ok(()) => fs::remove_file(partial),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        // A file system without hard links (FAT, exFAT): take the name with an empty file,
        // then rename over it. A crash between the two leaves that empty file.
        Err(_) => {
            OpenOptions::new().write(true).create_new(true).open(to)?;
            fs::rename(partial, to).inspect_err(|_| {
                let _ = fs::remove_file(to);
            })
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A new empty folder under the temp folder, removed when dropped.
    pub(crate) struct Scratch(pub(crate) PathBuf);

    impl Scratch {
        pub(crate) fn new(tag: &str) -> Scratch {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("pf-landing-{}-{tag}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        /// The names in the folder, sorted, without the partial folder.
        pub(crate) fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| n != PARTIAL_DIR)
                .collect();
            names.sort();
            names
        }

        /// Files still arriving. None before the first file opened the folder.
        pub(crate) fn arriving(&self) -> usize {
            fs::read_dir(self.0.join(PARTIAL_DIR)).map_or(0, Iterator::count)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn send(folder: &Folder, name: &str, bytes: &[u8]) -> io::Result<String> {
        let mut partial = folder.begin(bytes.len() as u64)?;
        partial.write(bytes)?;
        partial.land(Path::new(""), name)
    }

    #[test]
    fn a_name_from_a_device_stays_one_safe_component() {
        let cases = [
            ("report.pdf", Some("report.pdf")),
            ("../../etc/passwd", Some("passwd")),
            ("/etc/shadow", Some("shadow")),
            ("C:\\Users\\x\\run.bat", Some("run.bat")),
            ("a/b\\c.txt", Some("c.txt")),
            ("..", None),
            (".", None),
            ("", None),
            ("dir/", None),
            ("   ", None),
            ("...", None),
            ("evil\0.txt", None),
            ("line\nbreak", None),
            (".bashrc", Some("_bashrc")),
            ("note.txt.", Some("note.txt")),
            ("note.txt  ", Some("note.txt")),
            ("a.txt:stream", Some("a.txt_stream")),
            ("what?*.txt", Some("what__.txt")),
            ("CON", Some("_CON")),
            ("nul.txt", Some("_nul.txt")),
            ("com1.log", Some("_com1.log")),
            ("LPT9", Some("_LPT9")),
            ("console.log", Some("console.log")),
            ("com10.txt", Some("com10.txt")),
            ("invoice\u{202E}fdp.exe", Some("invoice_fdp.exe")),
            ("Größe 5 ‒ ünï.txt", Some("Größe 5 ‒ ünï.txt")),
        ];
        for (sent, want) in cases {
            assert_eq!(safe_name(sent).as_deref(), want, "{sent:?}");
        }
    }

    #[test]
    fn a_long_name_is_cut_on_a_character_and_keeps_its_extension() {
        let long = format!("{}.tar", "ü".repeat(200));
        let name = safe_name(&long).unwrap();
        assert!(name.len() <= NAME_MAX, "{}", name.len());
        assert!(name.ends_with(".tar") && name.starts_with('ü'));
        let no_ext = safe_name(&"x".repeat(300)).unwrap();
        assert_eq!(no_ext.len(), NAME_MAX);
    }

    #[test]
    fn a_taken_name_gets_a_number_and_nothing_is_replaced() {
        let scratch = Scratch::new("taken");
        fs::write(scratch.0.join("a.txt"), b"theirs").unwrap();
        let folder = Folder::open(&scratch.0).unwrap();
        assert_eq!(send(&folder, "a.txt", b"one").unwrap(), "a (1).txt");
        assert_eq!(send(&folder, "a.txt", b"two").unwrap(), "a (2).txt");
        assert_eq!(send(&folder, "README", b"r").unwrap(), "README");
        assert_eq!(send(&folder, "README", b"r").unwrap(), "README (1)");
        assert_eq!(fs::read(scratch.0.join("a.txt")).unwrap(), b"theirs");
        assert_eq!(fs::read(scratch.0.join("a (1).txt")).unwrap(), b"one");
        assert_eq!(scratch.arriving(), 0);
    }

    #[test]
    fn a_file_that_does_not_finish_leaves_the_folder_as_it_was() {
        let scratch = Scratch::new("unfinished");
        let folder = Folder::open(&scratch.0).unwrap();
        // The stream dropped mid-file.
        let mut dropped = folder.begin(10).unwrap();
        dropped.write(b"half").unwrap();
        assert_eq!(scratch.arriving(), 1);
        drop(dropped);
        // It sent more than it announced.
        let mut long = folder.begin(2).unwrap();
        assert!(long.write(b"three").is_err());
        drop(long);
        // It ended short.
        let mut short = folder.begin(10).unwrap();
        short.write(b"half").unwrap();
        assert!(short.land(Path::new(""), "short.bin").is_err());
        assert_eq!(scratch.names(), [""; 0]);
        assert_eq!(scratch.arriving(), 0);
    }

    #[test]
    fn opening_removes_what_an_earlier_run_left_and_keeps_what_arrives_now() {
        let scratch = Scratch::new("sweep");
        let folder = Folder::open(&scratch.0).unwrap();
        fs::write(scratch.0.join(PARTIAL_DIR).join("1-0.part"), b"half").unwrap();
        let mut arriving = folder.begin(4).unwrap();
        assert_eq!(scratch.arriving(), 2);
        let again = Folder::open(&scratch.0).unwrap();
        assert_eq!(scratch.arriving(), 1);
        arriving.write(b"full").unwrap();
        assert_eq!(arriving.land(Path::new(""), "a").unwrap(), "a");
        assert!(again.free_bytes().unwrap() > 0);
        assert_eq!(
            again.name(),
            scratch.0.file_name().unwrap().to_str().unwrap()
        );
    }

    #[test]
    fn a_path_from_a_device_stays_inside_the_folder() {
        let path = |sent: &str| safe_path(sent).map(|p| p.join("/"));
        assert_eq!(path("a.txt").as_deref(), Some("a.txt"));
        assert_eq!(
            path("Photos/2026/a.jpg").as_deref(),
            Some("Photos/2026/a.jpg")
        );
        assert_eq!(path("Photos/.git/CON").as_deref(), Some("Photos/_git/_CON"));
        assert_eq!(path("a/b\\c.txt").as_deref(), Some("a/c.txt"));
        for refused in ["/etc/passwd", "a/../b", "a//b", "a/./b", "a/", "", "a/b\0"] {
            assert_eq!(path(refused), None, "{refused:?}");
        }
        let deep = vec!["d"; FILE_PATH_PARTS_MAX].join("/");
        assert!(safe_path(&deep).is_some());
        assert!(safe_path(&format!("{deep}/d")).is_none());
    }

    #[test]
    fn a_dropped_folder_lands_as_a_new_folder_beside_one_of_its_name() {
        let scratch = Scratch::new("folder");
        fs::create_dir(scratch.0.join("Photos")).unwrap();
        fs::write(scratch.0.join("Photos/a.jpg"), b"theirs").unwrap();
        let folder = Folder::open(&scratch.0).unwrap();
        let top = folder.new_folder("Photos").unwrap();
        assert_eq!(top, "Photos (1)");
        assert_eq!(folder.new_folder("v1.2").unwrap(), "v1.2");
        assert_eq!(folder.new_folder("v1.2").unwrap(), "v1.2 (1)");
        let under = Path::new(&top).join("2026");
        for _ in 0..2 {
            let mut partial = folder.begin(3).unwrap();
            partial.write(b"new").unwrap();
            partial.land(&under, "a.jpg").unwrap();
        }
        assert_eq!(fs::read(scratch.0.join("Photos/a.jpg")).unwrap(), b"theirs");
        assert_eq!(
            fs::read(scratch.0.join("Photos (1)/2026/a.jpg")).unwrap(),
            b"new"
        );
        assert!(scratch.0.join("Photos (1)/2026/a (1).jpg").exists());
        assert_eq!(scratch.arriving(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_landed_file_cannot_run_and_the_partial_folder_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("mode");
        let folder = Folder::open(&scratch.0).unwrap();
        let name = send(&folder, "run.sh", b"#!/bin/sh\n").unwrap();
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode();
        assert_eq!(mode(scratch.0.join(name)) & 0o111, 0);
        assert_eq!(mode(scratch.0.join(PARTIAL_DIR)) & 0o077, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_where_the_partial_folder_belongs_is_refused() {
        let scratch = Scratch::new("link");
        let elsewhere = Scratch::new("elsewhere");
        std::os::unix::fs::symlink(&elsewhere.0, scratch.0.join(PARTIAL_DIR)).unwrap();
        assert!(Folder::open(&scratch.0).is_err());
        assert_eq!(elsewhere.names(), [""; 0]);
    }
}
