//! Network paths on a Windows host: a UNC path, or a drive letter the desk user mapped to a share.
//!
//! The host process is SYSTEM, which sees neither. The desk user, the person signed in on the
//! host's own session, sees both. Everything here is lexical and runs on every OS: the spelling a
//! path normalizes to, the refusals a network request meets before it becomes a row,
//! containment, and [`classify`]. The two facts only Windows knows, the desk user's drive table
//! and whether a folder answers, come through [`DeskNet`], which the store's tests replace. Off
//! Windows the store holds none, so no path is a network path there.
//!
//! A normalized spelling has backslashes, no empty or `.` segment and no trailing separator:
//! `\\server\share\dir` or `X:\dir`. A `..` segment stays, so a refusal sees it. Comparisons
//! ignore ASCII case only: a name that differs past ASCII counts as another folder.

#[cfg(windows)]
use std::sync::Arc;

/// Why an operator's network grant stored nothing. The console words each one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows probes a folder"))]
pub enum NetRefusal {
    SignedOut,
    Offline,
    NotFolder,
}

impl std::fmt::Display for NetRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SignedOut => "nobody is signed in",
            Self::Offline => "the network folder did not answer",
            Self::NotFolder => "not a folder on that share",
        })
    }
}

impl std::error::Error for NetRefusal {}

/// One drive letter in the desk user's drive table.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows reads a drive table"))]
pub enum Drive {
    /// Mapped to this share, `\\server\share` or a folder in it.
    Share(String),
    /// Not mapped: one of the host's disks, or no drive at all.
    Local,
    /// Nobody is signed in to ask. `host_has`: the letter exists for the host itself.
    SignedOut { host_has: bool },
}

/// What only Windows answers, as the desk user. The store's tests replace it.
pub trait DeskNet: Send + Sync {
    /// This computer's own name, which a network path may not name as its server.
    fn computer(&self) -> String;
    /// `letter` in the desk user's drive table: a local lookup, no network I/O.
    fn drive(&self, letter: char) -> Drive;
    /// The plain UNC path the folder at `unc` resolves to, opened as the desk user. Blocks for
    /// as long as a silent share keeps the call.
    fn probe(&self, unc: &str) -> Result<String, NetRefusal>;
}

/// What a path names. `Unknown` can't be told until someone signs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    Local,
    Network(String),
    Unknown,
}

/// `raw` normalized: a UNC path as `\\server\share\…`, from either slash or from `\\?\UNC\…` and
/// `\\.\UNC\…`; a drive path as `X:\…`. `None` for anything else: a relative path, another
/// device or verbatim path (`\\.\pipe\x`, `\\?\C:\x`).
pub fn spelled(raw: &str) -> Option<String> {
    let b = raw.as_bytes();
    let sep = |c: u8| c == b'\\' || c == b'/';
    let (root, rest) = if b.len() >= 2 && sep(b[0]) && sep(b[1]) {
        match (b.get(2), b.get(3)) {
            (Some(b'.' | b'?'), Some(&c)) if sep(c) => {
                // The device and verbatim namespaces name a share only through their `UNC` link.
                let link = raw.get(4..8)?.as_bytes();
                if !(link[..3].eq_ignore_ascii_case(b"UNC") && sep(link[3])) {
                    return None;
                }
                (String::from(r"\\"), &raw[8..])
            }
            (Some(b'.' | b'?'), None) => return None,
            _ => (String::from(r"\\"), &raw[2..]),
        }
    } else if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && sep(b[2]) {
        let letter = char::from(b[0].to_ascii_uppercase());
        (format!("{letter}:\\"), &raw[3..])
    } else {
        return None;
    };
    let segments: Vec<&str> = rest
        .split(['\\', '/'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    Some(format!("{root}{}", segments.join("\\")))
}

/// `raw` as a plain UNC path when it is spelled as one.
pub fn unc(raw: &str) -> Option<String> {
    spelled(raw).filter(|s| s.starts_with(r"\\"))
}

/// A Windows device or NT-namespace spelling the host must not resolve for a plugin: anything
/// under `\\?\`, `\\.\` or `\??\` but a drive or a volume (`\\?\X:\…`, `\\?\Volume{…}\…`). Such
/// a path can name a redirector: `\\?\GLOBALROOT\Device\Mup\server\share`.
pub fn device_path(raw: &str) -> bool {
    let b = raw.as_bytes();
    let sep = |c: u8| c == b'\\' || c == b'/';
    let namespace = b.len() >= 4
        && sep(b[0])
        && sep(b[3])
        && ((sep(b[1]) && matches!(b[2], b'?' | b'.')) || (b[1] == b'?' && b[2] == b'?'));
    if !namespace {
        return false;
    }
    let rest = &b[4..];
    let drive = rest.len() >= 3 && rest[0].is_ascii_alphabetic() && rest[1] == b':' && sep(rest[2]);
    let volume = rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"Volume{");
    !(drive || volume)
}

/// The part of normalized `path` below normalized `root`, `""` for `root` itself.
fn below<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let head = path.get(..root.len())?;
    if !head.eq_ignore_ascii_case(root) {
        return None;
    }
    let rest = &path[root.len()..];
    if rest.is_empty() || root.ends_with('\\') {
        return Some(rest);
    }
    rest.strip_prefix('\\')
}

/// Is `path` at or below `root`? Both in any spelling [`spelled`] reads.
pub fn within(path: &str, root: &str) -> bool {
    match (spelled(path), spelled(root)) {
        (Some(path), Some(root)) => below(&path, &root).is_some(),
        _ => false,
    }
}

/// Are `a` and `b` one path?
pub fn same(a: &str, b: &str) -> bool {
    match (spelled(a), spelled(b)) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(&b),
        _ => false,
    }
}

/// `path` moved from below `from` to below `to`, normalized: `Z:\roms\snes` from `Z:\roms` to
/// `\\nas\games\roms` is `\\nas\games\roms\snes`.
pub fn rebase(path: &str, from: &str, to: &str) -> Option<String> {
    let path = spelled(path)?;
    let rest = below(&path, &spelled(from)?)?;
    let to = spelled(to)?;
    Some(match (rest.is_empty(), to.ends_with('\\')) {
        (true, _) => to,
        (false, true) => format!("{to}{rest}"),
        (false, false) => format!("{to}\\{rest}"),
    })
}

/// A segment the host never resolves: `..` and any other run of dots, which Windows trims to
/// nothing or to a parent.
fn dots(segment: &str) -> bool {
    segment.len() >= 2 && segment.bytes().all(|b| b == b'.')
}

/// The normalized segments below a UNC path's leading `\\`.
fn unc_segments(unc: &str) -> Vec<&str> {
    unc.trim_start_matches('\\').split('\\').collect()
}

/// Does `path` climb or carry a pattern? Such a path never names a folder inside a grant.
pub fn unsafe_path(path: &str) -> bool {
    path.split('\\').any(|s| dots(s) || s.contains(['*', '?']))
}

/// The rule that refuses network path `unc`, which `raw` spelled, before any row exists: `..`,
/// `too_long`, the share root or the server itself (`broad_root`), a server that is this computer
/// or an administrative `$` share (`protected_path`), a `*` pattern (`unsupported`).
pub fn refusal(raw: &str, unc: &str, computer: &str) -> Option<&'static str> {
    let segments = unc_segments(unc);
    if segments.iter().any(|s| dots(s)) {
        return Some("parent_traversal");
    }
    if raw.len() > super::access::MAX_PATH {
        return Some("too_long");
    }
    let [server, share, _, ..] = segments.as_slice() else {
        return Some("broad_root");
    };
    if this_computer(server, computer) || share.ends_with('$') {
        return Some("protected_path");
    }
    if segments.iter().any(|s| s.contains(['*', '?'])) {
        return Some("unsupported");
    }
    None
}

/// Is `server` this computer: a loopback or unspecified address, `localhost`, or its own name,
/// bare or with a domain?
fn this_computer(server: &str, computer: &str) -> bool {
    let address = server.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = address.parse::<std::net::IpAddr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    let host = server.split('.').next().unwrap_or(server);
    host.eq_ignore_ascii_case("localhost")
        || server.eq_ignore_ascii_case("0--1.ipv6-literal.net")
        || (!computer.is_empty() && host.eq_ignore_ascii_case(computer))
}

/// What `raw` names, with no network I/O, in this order: through one of `links` (a spelling and
/// the network folder it stands for, the longest that covers `raw`), as a UNC spelling, or
/// through `drive`, the desk user's drive table. Anything else is `Local`.
pub fn classify<'a>(
    raw: &str,
    links: impl IntoIterator<Item = (&'a str, &'a str)>,
    drive: impl FnOnce(char) -> Drive,
) -> Class {
    let Some(path) = spelled(raw) else {
        return Class::Local;
    };
    let linked = links
        .into_iter()
        .filter_map(|(from, to)| Some((spelled(from)?.len(), rebase(&path, from, to)?)))
        .filter(|(_, target)| target.starts_with(r"\\"))
        .max_by_key(|(len, _)| *len);
    if let Some((_, target)) = linked {
        return Class::Network(target);
    }
    if path.starts_with(r"\\") {
        return Class::Network(path);
    }
    let letter = char::from(path.as_bytes()[0]);
    match drive(letter) {
        Drive::Share(share) => match rebase(&path, &format!("{letter}:\\"), &share) {
            Some(target) if target.starts_with(r"\\") => Class::Network(target),
            _ => Class::Local,
        },
        Drive::Local | Drive::SignedOut { host_has: true } => Class::Local,
        Drive::SignedOut { host_has: false } => Class::Unknown,
    }
}

/// The real [`DeskNet`] on a Windows host; `None` elsewhere, where no path is a network path.
pub fn desk_net() -> Option<std::sync::Arc<dyn DeskNet>> {
    #[cfg(windows)]
    return Some(Arc::new(WindowsNet));
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
struct WindowsNet;

#[cfg(windows)]
impl DeskNet for WindowsNet {
    fn computer(&self) -> String {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }

    fn drive(&self, letter: char) -> Drive {
        match super::as_desk_user(|| mapped_share(letter)) {
            Ok(Some(share)) => Drive::Share(share),
            Ok(None) => Drive::Local,
            Err(_) => Drive::SignedOut {
                host_has: host_has(letter),
            },
        }
    }

    fn probe(&self, unc: &str) -> Result<String, NetRefusal> {
        let found =
            super::as_desk_user(|| std::fs::canonicalize(unc).map(|real| (real.is_dir(), real)))
                .map_err(|_| NetRefusal::SignedOut)?;
        // The share answered: no such path (2, 3), no such share (67), not a folder (267).
        match found {
            Ok((true, real)) => unc_of(&real),
            Ok((false, _)) => Err(NetRefusal::NotFolder),
            Err(e) if matches!(e.raw_os_error(), Some(2 | 3 | 67 | 267)) => {
                Err(NetRefusal::NotFolder)
            }
            Err(_) => Err(NetRefusal::Offline),
        }
    }
}

/// The plain UNC spelling of a canonical `\\?\UNC\…` path.
#[cfg(windows)]
fn unc_of(real: &std::path::Path) -> Result<String, NetRefusal> {
    unc(&real.to_string_lossy()).ok_or(NetRefusal::NotFolder)
}

/// The share the calling thread's user mapped `letter` to, also while it is disconnected.
#[cfg(windows)]
fn mapped_share(letter: char) -> Option<String> {
    use windows::Win32::Foundation::{ERROR_CONNECTION_UNAVAIL, NO_ERROR};
    use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    let local = windows::core::HSTRING::from(format!("{letter}:"));
    let mut name = vec![0u16; 1024];
    let mut len = name.len() as u32;
    // SAFETY: `local` is NUL-terminated and `name` is writable for `len` UTF-16 units; both
    // outlive the call, which keeps neither.
    let status = unsafe {
        WNetGetConnectionW(
            &local,
            Some(windows::core::PWSTR(name.as_mut_ptr())),
            &mut len,
        )
    };
    if status != NO_ERROR && status != ERROR_CONNECTION_UNAVAIL {
        return None;
    }
    let end = name.iter().position(|&u| u == 0).unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..end])).filter(|s| !s.is_empty())
}

/// Does this process itself have drive `letter`? Reads its drive bitmask, nothing on a disk.
#[cfg(windows)]
fn host_has(letter: char) -> bool {
    // SAFETY: takes no arguments and only reads this process's drive letters.
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    let bit = u32::from(letter.to_ascii_uppercase()).wrapping_sub(u32::from('A'));
    bit < 26 && mask & (1 << bit) != 0
}

/// A desk user's network as a test poses it: a drive table, what each probed folder answers,
/// how long a probe stalls, and how many probes ran.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeNet {
    pub drives: std::sync::Mutex<std::collections::BTreeMap<char, Drive>>,
    pub folders: std::sync::Mutex<std::collections::BTreeMap<String, Result<String, NetRefusal>>>,
    pub stall: std::time::Duration,
    pub probes: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl FakeNet {
    pub fn map(&self, letter: char, drive: Drive) {
        self.drives.lock().unwrap().insert(letter, drive);
    }

    pub fn answer(&self, unc: &str, found: Result<&str, NetRefusal>) {
        let found = found.map(str::to_string);
        self.folders.lock().unwrap().insert(unc.to_string(), found);
    }

    pub fn probes(&self) -> usize {
        self.probes.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
impl DeskNet for FakeNet {
    fn computer(&self) -> String {
        "HOSTPC".into()
    }

    fn drive(&self, letter: char) -> Drive {
        let drives = self.drives.lock().unwrap();
        drives.get(&letter).cloned().unwrap_or(Drive::Local)
    }

    fn probe(&self, unc: &str) -> Result<String, NetRefusal> {
        self.probes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(self.stall);
        let folders = self.folders.lock().unwrap();
        folders
            .get(unc)
            .cloned()
            .unwrap_or(Err(NetRefusal::NotFolder))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_normalize_to_one_form() {
        for (raw, want) in [
            (r"\\nas\games\roms", r"\\nas\games\roms"),
            ("//nas/games/roms/", r"\\nas\games\roms"),
            (r"\\nas\\games\.\roms\", r"\\nas\games\roms"),
            (r"\\?\UNC\nas\games\roms", r"\\nas\games\roms"),
            (r"\\?\unc\nas\games", r"\\nas\games"),
            (r"\\.\UNC\nas\games\roms", r"\\nas\games\roms"),
            ("//./UNC/nas/games", r"\\nas\games"),
            (r"z:/roms\snes/", r"Z:\roms\snes"),
            (r"Z:\", r"Z:\"),
            (r"\\nas\games\..\x", r"\\nas\games\..\x"),
        ] {
            assert_eq!(spelled(raw).as_deref(), Some(want), "{raw}");
        }
        for raw in [
            r"\\.\pipe\x",
            r"\\?\C:\Games",
            r"\\?\Volume{1}\x",
            r"\\?",
            "Z:",
            "Z:roms",
            "/home/u",
            "relative",
        ] {
            assert_eq!(spelled(raw), None, "{raw}");
        }
        assert_eq!(unc(r"Z:\roms"), None);
    }

    /// A redirector is reachable through the device namespaces too; only a drive or a volume
    /// there is the host's to resolve.
    #[test]
    fn a_device_spelling_is_told_from_a_drive() {
        for raw in [
            r"\\?\GLOBALROOT\Device\Mup\evil\share\x",
            r"\\.\GLOBALROOT\Device\LanmanRedirector\evil\share",
            r"\??\UNC\evil\share\x",
            r"\\?\UNC",
            r"\\.\pipe\x",
            "//?/GLOBALROOT/Device/Mup/evil/share",
        ] {
            assert!(device_path(raw), "{raw}");
        }
        for raw in [
            r"\\?\C:\Games",
            r"\\?\Volume{6f1b}\Games",
            r"C:\Games",
            r"\\nas\games\roms",
            "/home/u/Games",
            r"\Windows",
        ] {
            assert!(!device_path(raw), "{raw}");
        }
    }

    #[test]
    fn containment_is_by_whole_segments_and_ascii_case() {
        assert!(within(r"\\NAS\Games\roms\x.sfc", r"\\nas\games\roms"));
        assert!(within("//nas/games/roms", r"\\nas\games\roms"));
        assert!(!within(r"\\nas\games\romsx", r"\\nas\games\roms"));
        assert!(!within(r"\\nas\games", r"\\nas\games\roms"));
        assert!(!within(r"Z:\roms", r"\\nas\games\roms"));
        assert!(within(r"Z:\roms", r"Z:\"));
        assert!(!within(
            "\\\\nas\\games\\R\u{d6}MS",
            "\\\\nas\\games\\r\u{f6}ms"
        ));
        assert!(same(r"\\?\UNC\nas\games\roms", r"\\NAS\games\roms\"));
        assert_eq!(
            rebase(r"z:\roms\snes", r"Z:\roms", r"\\nas\games\roms").as_deref(),
            Some(r"\\nas\games\roms\snes")
        );
        assert_eq!(
            rebase(r"Z:\roms", r"Z:\", r"\\nas\games").as_deref(),
            Some(r"\\nas\games\roms")
        );
        assert_eq!(rebase(r"Z:\other", r"Z:\roms", r"\\nas\g\r"), None);
    }

    #[test]
    fn a_network_path_is_refused_by_its_shape() {
        let rule = |raw: &str| refusal(raw, &unc(raw).unwrap(), "HOSTPC");
        assert_eq!(rule(r"\\nas\games\roms"), None);
        assert_eq!(
            rule(r"\\nas\games\roms\..\private"),
            Some("parent_traversal")
        );
        assert_eq!(rule(r"\\nas\games\...\x"), Some("parent_traversal"));
        assert_eq!(rule(r"\\nas\games"), Some("broad_root"));
        assert_eq!(rule(r"\\nas"), Some("broad_root"));
        for own in [
            r"\\localhost\games\roms",
            r"\\LOCALHOST.lan\games\roms",
            r"\\127.0.0.1\games\roms",
            r"\\127.1.2.3\games\roms",
            r"\\[::1]\games\roms",
            r"\\0--1.ipv6-literal.net\games\roms",
            r"\\hostpc\games\roms",
            r"\\HostPC.home.arpa\games\roms",
            r"\\nas\c$\Users",
            r"\\nas\ADMIN$\x",
        ] {
            assert_eq!(rule(own), Some("protected_path"), "{own}");
        }
        assert_eq!(rule(r"\\nas\games\roms\*"), Some("unsupported"));
        let long = format!(
            r"\\nas\games\{}",
            "x".repeat(super::super::access::MAX_PATH)
        );
        assert_eq!(rule(&long), Some("too_long"));
        assert!(unsafe_path(r"\\nas\games\roms\..\x"));
        assert!(unsafe_path(r"\\nas\games\roms\*.sfc"));
        assert!(!unsafe_path(r"\\nas\games\roms\a.b.sfc"));
    }

    #[test]
    fn classify_reads_links_then_the_spelling_then_the_drive_table() {
        let links = [(r"Z:\roms", r"\\nas\games\roms")];
        let never = |_| panic!("the drive table is not asked");
        assert_eq!(
            classify(r"Z:\roms\snes", links, never),
            Class::Network(r"\\nas\games\roms\snes".into())
        );
        assert_eq!(
            classify("//nas/games/roms", [], never),
            Class::Network(r"\\nas\games\roms".into())
        );
        assert_eq!(classify("/home/u/Games", [], never), Class::Local);
        assert_eq!(classify(r"\\?\C:\Games", [], never), Class::Local);
        let share = |_| Drive::Share(r"\\nas\games".into());
        assert_eq!(
            classify(r"Y:\roms", [], share),
            Class::Network(r"\\nas\games\roms".into())
        );
        assert_eq!(classify(r"C:\Games", [], |_| Drive::Local), Class::Local);
        let signed_out = |host_has| move |_| Drive::SignedOut { host_has };
        assert_eq!(classify(r"D:\Games", [], signed_out(true)), Class::Local);
        assert_eq!(classify(r"Y:\roms", [], signed_out(false)), Class::Unknown);
        // A local link target never makes a path a network one.
        let local = [(r"C:\Games\Lib", r"\\?\D:\Lib")];
        assert_eq!(
            classify(r"C:\Games\Lib", local, |_| Drive::Local),
            Class::Local
        );
    }
}
