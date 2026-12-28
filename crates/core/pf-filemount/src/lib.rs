//! A folder whose files are on the other side of a session.
//!
//! A file manager that pastes copied files wants paths at once: a Qt app gives a clipboard
//! read one second, and KDE's clipboard history reads the list at every copy. So the paths
//! exist before any byte does. [`Mount`] is a read-only FUSE folder. Each copy shows as a
//! folder of its own in it ([`Mount::show`]), and what is in a file or a folder is asked of
//! the other side ([`Remote`]) when something opens it. The file manager's own copy then
//! shows progress, and its cancel closes the file, which ends the read.
//!
//! [`uri_list`] and [`paths_of`] are the clipboard's side of it: the `text/uri-list` a copy
//! of files is on a Linux desktop.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;

#[cfg(target_os = "linux")]
mod mount;
#[cfg(target_os = "linux")]
pub use mount::{Mount, Shown};

/// One entry of a folder on the other side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    /// A file's bytes.
    pub size: u64,
    /// Seconds since 1970, 0 for unknown.
    pub modified: u64,
}

/// A file's bytes from some offset on, as they arrive.
pub type Bytes = Box<dyn tokio::io::AsyncRead + Send + Unpin>;

pub type Asked<T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send>>;

/// One copy on the other side. A path is a copied item's name, then the names below it,
/// `/` between them.
pub trait Remote: Send + Sync + 'static {
    /// The entries of the folder at `path`.
    fn list(&self, path: &str) -> Asked<Vec<Entry>>;
    /// The bytes of the file at `path` from `offset` to its end. Dropping them ends the read.
    fn read(&self, path: &str, offset: u64) -> Asked<Bytes>;
}

/// Whether `name` can be one entry of a folder. The other side chose it.
pub fn is_plain_name(name: &str) -> bool {
    !(name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']))
}

/// `paths` as a `text/uri-list`, one `file://` line each. No comment line: Qt reads one as
/// a file.
pub fn uri_list(paths: &[PathBuf]) -> String {
    let mut list = String::new();
    for path in paths {
        // A Windows path becomes `file:///C%3A/…`: no slash leads it, and `\` parts it.
        list.push_str(if cfg!(windows) { "file:///" } else { "file://" });
        for byte in path.as_os_str().as_encoded_bytes() {
            match byte {
                b'\\' if cfg!(windows) => list.push('/'),
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                    list.push(char::from(*byte));
                }
                _ => list.push_str(&format!("%{byte:02X}")),
            }
        }
        list.push_str("\r\n");
    }
    list
}

/// The files of this machine a `text/uri-list` names. A line that names anything else, such
/// as a web address or another machine's file, is left out.
pub fn paths_of(uri_list: &str) -> Vec<PathBuf> {
    let local = |line: &str| {
        let rest = line.trim().strip_prefix("file://")?;
        // `file://host/path`: only this machine's files are here to read.
        let path = match rest.find('/')? {
            0 => rest,
            at if &rest[..at] == "localhost" => &rest[at..],
            _ => return None,
        };
        let mut bytes = Vec::with_capacity(path.len());
        let mut rest = path.as_bytes();
        while let [byte, later @ ..] = rest {
            rest = later;
            if *byte != b'%' {
                bytes.push(*byte);
                continue;
            }
            let hex = std::str::from_utf8(rest.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &rest[2..];
        }
        let path = String::from_utf8(bytes).ok()?;
        let path = PathBuf::from(match cfg!(windows) {
            true => path.trim_start_matches('/'),
            false => &path,
        });
        Some(path).filter(|path| path.is_absolute() && !path.as_os_str().is_empty())
    };
    uri_list.lines().filter_map(local).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where an absolute path starts, and the same in a `text/uri-list`.
    const ROOT: (&str, &str) = if cfg!(windows) {
        ("C:\\", "/C%3A/")
    } else {
        ("/", "/")
    };

    #[test]
    fn a_path_survives_the_uri_list_and_back() {
        let (root, in_uri) = ROOT;
        let paths = [
            PathBuf::from(format!("{root}run")).join("Über uns (1).pdf"),
            PathBuf::from(format!("{root}a%b#c?d")),
        ];
        let list = uri_list(&paths);
        assert_eq!(
            list,
            format!(
                "file://{in_uri}run/%C3%9Cber%20uns%20%281%29.pdf\r\n\
                 file://{in_uri}a%25b%23c%3Fd\r\n"
            )
        );
        assert_eq!(paths_of(&list), paths);
    }

    #[test]
    fn only_this_machines_files_are_read_from_a_uri_list() {
        let (root, in_uri) = ROOT;
        let list = format!(
            "# a comment\r\n\
             file://{in_uri}ada/a.txt\r\n\
             \r\n\
             file://localhost{in_uri}ada/b.txt\n\
             file://nas/share/c.txt\r\n\
             https://example.org/d.txt\r\n\
             file://{in_uri}ada/%zz.txt\r\n\
             file://\r\n"
        );
        let paths = ["a.txt", "b.txt"].map(|name| PathBuf::from(format!("{root}ada/{name}")));
        assert_eq!(paths_of(&list), paths);
    }

    #[test]
    fn a_name_from_the_other_side_is_one_entry_or_nothing() {
        for bad in ["", ".", "..", "a/b", "/etc", "a\0b"] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
        for good in ["a", "..a", "a b.txt", "ü", "con"] {
            assert!(is_plain_name(good), "{good:?}");
        }
    }
}
