//! The operator's folder-access records for plugins: grants and pending requests.
//!
//! `plugin-run/plugin-grants.json` holds what the operator allowed (`{id: {grants, denied}}`; the
//! v1 `{id: [path]}` shape still parses, each string a read-only grant).
//! `plugin-access-pending.json` holds requests a plugin posted that await a decision. Both are
//! written tmp+rename and re-read on every operation, so a CLI write is never stale here. A
//! grants file that can't be read is never replaced: every write and listing fails, naming it.
//! Each read-modify-write holds `plugin-access.lock`, so the service and the CLI lose no update.
//!
//! The runner binds these roots (read-only unless `write`); a plugin can ask, never grant —
//! every request is validated against the real filesystem before it is stored. On Linux the
//! runner's unit must see a root too: [`AccessStore::runner_roots`] feeds its drop-in.
//! A network folder on a Windows host ([`netpath`]) is judged by its spelling alone until the
//! operator allows it. Its grant gets no ACE and no runner root: only the host reaches it, as
//! the desk user, the person signed in on the host's own session.

use super::manifest::PluginManifest;
use super::netpath::{self, Class, DeskNet, Drive, NetRefusal};
use super::walks::{self, AccessFailure, AccessWalk};
use crate::hostsys::files::path_eq;
#[cfg(windows)]
use crate::hostsys::files::windows_path;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use utoipa::ToSchema;

/// Pending rows kept per plugin; a plugin re-asks on every scan, so past this the extra
/// rows are noise, not backlog.
pub const MAX_PENDING: usize = 16;
/// Granted roots kept per plugin.
pub const MAX_GRANTS: usize = 64;
/// Granted ports kept per plugin.
pub const MAX_PORTS: usize = 16;
/// Punktfunk's own TCP ports: the API, the console, each seat's API and GameStream. They trust
/// a caller on loopback, so no plugin is ever let onto one.
const OWN_PORTS: std::ops::RangeInclusive<u16> = 47980..=48010;

/// Whether a granted port on this computer reaches a network plugin: the Linux runner forwards it
/// into the plugin's namespace, the macOS profile allows it. Windows has no such grant.
pub const FORWARDS_PORTS: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// How a port on this computer is spelled in a row and an answer: where the plugin connects.
/// The address and never `localhost`, which a sandbox may not resolve and which may lead to
/// `::1`, where the forward only answers if the server listens there too.
pub fn port_path(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

/// The port [`port_path`] spelled as `path`. No folder is spelled so: its path is absolute.
pub fn port_of(path: &str) -> Option<u16> {
    path.strip_prefix("127.0.0.1:")?.parse().ok()
}

/// `snap` with each pending port row saying what listens there now, so the operator sees what
/// a yes would open. Only the operator's lanes call this: told to the plugin, it would be a
/// way to probe this computer's loopback, which its sandbox hides.
pub fn with_listeners(mut snap: PluginAccessSnapshot) -> PluginAccessSnapshot {
    for row in &mut snap.pending {
        if let Some((listening, name)) = row.port.and_then(listener) {
            row.listening = Some(listening);
            row.listener = name;
        }
    }
    snap
}

/// Whether a program listens on TCP `port` of this computer, and its name when this host's
/// account may read it. `None` where the host can't tell: it reads Linux's `/proc` tables.
fn listener(port: u16) -> Option<(bool, Option<String>)> {
    #[cfg(target_os = "linux")]
    {
        let tables = ["/proc/net/tcp", "/proc/net/tcp6"];
        let inode =
            (tables.iter()).find_map(|t| listening_inode(&std::fs::read_to_string(t).ok()?, port));
        let Some(inode) = inode else {
            return Some((false, None));
        };
        let socket = format!("socket:[{inode}]");
        let holder = std::fs::read_dir("/proc").ok().and_then(|procs| {
            procs.flatten().find_map(|p| {
                let mut fds = std::fs::read_dir(p.path().join("fd")).ok()?.flatten();
                let held = |fd: std::fs::DirEntry| {
                    std::fs::read_link(fd.path()).is_ok_and(|l| l.as_os_str() == socket.as_str())
                };
                fds.any(held)
                    .then(|| std::fs::read_to_string(p.path().join("comm")).ok())?
            })
        });
        let name = holder.map(|n| {
            n.chars()
                .filter(|c| !c.is_control())
                .take(32)
                .collect::<String>()
        });
        Some((true, name.filter(|n| !n.trim().is_empty())))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = port;
        None
    }
}

/// The inode of a socket listening on `port` in a `/proc/net/tcp` table: the line whose local
/// port is `port` and whose state is `0A`, listening.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
fn listening_inode(table: &str, port: u16) -> Option<String> {
    table.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let local = u16::from_str_radix(fields.get(1)?.rsplit(':').next()?, 16).ok()?;
        (local == port && fields.get(3) == Some(&"0A"))
            .then(|| fields.get(9).map(|i| i.to_string()))?
    })
}

/// Whether `port` is one no plugin may be granted: none at all, or one this host serves.
fn own_port(port: u16, mgmt: u16) -> bool {
    port == 0 || port == mgmt || OWN_PORTS.contains(&port)
}

/// One root the operator granted, as recorded on disk. `at`/`by` are audit fields:
/// RFC3339 and `console`/`cli`/`legacy`/`form` (a v1 entry has neither).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Grant {
    pub path: String,
    pub write: bool,
    pub at: String,
    pub by: String,
    /// The plugin forms that handed this path over (`config`, `game:<entry id>`). A grant
    /// with `by: "form"` goes when the last of them lets go.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forms: Vec<String>,
    /// The folder and the files directly in it, nothing below. Its ACE lands at once however
    /// large the tree under it is, where a recursive one rewrites every file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub files: bool,
    /// A network folder, `path` its plain UNC spelling. Only the host reaches it, as the person
    /// signed in on the host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network: bool,
}

/// `by` on a grant only plugin forms made.
const BY_FORM: &str = "form";

/// A path a plugin asked for that the operator has not answered yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PendingRequest {
    pub path: String,
    pub write: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub at: String,
    /// An emulator to install into `path` first: the operator's yes installs, then grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emulator: Option<String>,
    /// A libretro core to install into `path` (RetroArch's cores folder) first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    /// The plugin asks to read and restore emulator saves; `path` is the folder that grant lands on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saves: bool,
    /// The folder and the files directly in it, nothing below. See [`Grant::files`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub files: bool,
    /// How the plugin spelled `path` when that goes through a link, through a mapped drive for a
    /// network folder, or through a share name that leads to `path`. An allow records it in
    /// [`PluginAccess::links`]: on Windows a local link itself needs the runner's ACE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spelled: Option<String>,
    /// The plugin asks to connect to this TCP port on this computer's loopback, not for a
    /// folder; `path` then spells it ([`port_path`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = u16, required = false)]
    pub port: Option<u16>,
    /// For a port row the operator lists: whether a program listens on that port right now.
    /// Read at listing ([`with_listeners`]), never stored, and never told to the plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = bool, required = false)]
    pub listening: Option<bool>,
    /// That program's name, when it runs as this host's account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = String, required = false)]
    pub listener: Option<String>,
    /// A network folder. See [`Grant::network`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network: bool,
}

/// One plugin's entry in `plugin-grants.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PluginAccess {
    #[serde(default)]
    pub grants: Vec<Grant>,
    #[serde(default)]
    pub denied: Vec<String>,
    /// A path the plugin asked for through a link → the granted path it resolves to. The Linux
    /// sandbox binds only the latter, so the runner recreates each link inside; on Windows each
    /// link on the way gets its own ACE, since a DACL set by name lands on the target. A mapped
    /// drive's spelling of a network grant gets none: it keeps the share it stood for at the yes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, String>,
    /// TCP ports on this computer's loopback the operator let the plugin connect to. A network
    /// plugin reaches nothing else here: the Linux runner forwards exactly these into its
    /// network namespace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
    /// Ports the operator said no to; a repeat of the request answers `denied`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denied_ports: Vec<u16>,
}

/// What an API read returns for one plugin: its entry plus its pending rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct PluginAccessSnapshot {
    pub plugin: String,
    pub grants: Vec<Grant>,
    pub pending: Vec<PendingRequest>,
    pub denied: Vec<String>,
    /// Granted ports on this computer. See [`PluginAccess::ports`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub ports: Vec<u16>,
    /// Denied ports on this computer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub denied_ports: Vec<u16>,
    /// Folders whose access is changing for this plugin right now.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub walks: Vec<AccessWalk>,
    /// Pending rows whose install failed, each until its next try.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub failed: Vec<AccessFailure>,
}

/// One folder a plugin asks for. `files` means nothing with `write`, which takes the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskedPath {
    pub path: String,
    pub write: bool,
    pub files: bool,
}

/// The operator's answer to a pending request. `Forget` removes a grant or denial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    Forget,
}

/// Per-path answer to a `request` batch: `granted`, `pending`, `denied`, `refused:<rule>`
/// naming the rule that refused it, or `unreachable`, a drive letter nobody is signed in to
/// resolve. `network` marks a network folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestOutcome {
    pub path: String,
    pub outcome: String,
    pub network: bool,
}

/// A path inside one of a plugin's network grants ([`AccessStore::net_grant_for`]), both plain
/// UNC spellings: `path` itself and `root`, the grant that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetTarget {
    pub path: PathBuf,
    pub root: PathBuf,
}

/// A real path the plugin runner must see for a sandbox to bind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunnerRoot {
    pub path: PathBuf,
    pub write: bool,
    /// The folder and the files directly in it. See [`Grant::files`].
    #[cfg_attr(not(windows), allow(dead_code, reason = "a bind costs no walk"))]
    pub files: bool,
    /// A junction or symbolic link on the way to a root, as spelled: the link object alone,
    /// nothing it points at. Windows only; bwrap follows a link.
    #[cfg_attr(not(windows), allow(dead_code, reason = "bwrap follows a link"))]
    pub link: bool,
    /// Reached through a link another account owns while nobody is signed in to say whether that
    /// account is the operator. The converge keeps what it recorded here and places nothing new.
    #[cfg(windows)]
    pub undecided: bool,
}

/// `changed` is what the caller emits `plugins.changed` on; `value` is the payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutation<T> {
    pub value: T,
    pub changed: bool,
}

const GRANTS_FILE: &str = "plugin-grants.json";
const PENDING_FILE: &str = "plugin-access-pending.json";
/// Beside the pending file. Empty: only its lock matters ([`AccessStore::exclusive`]).
const LOCK_FILE: &str = "plugin-access.lock";
pub(super) const MAX_PATH: usize = 4096;
/// How long an operator's yes waits for a network folder to answer: less than the console's
/// decision wait, so a silent share answers `net_unreachable` and never a 202.
const PROBE_WAIT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(4)
};

/// The v1 entry was a bare path list; those grants were read-write in the runner, so on
/// read they become read-only and carry `by: "legacy"` rather than a guessed stamp.
#[derive(Deserialize)]
#[serde(untagged)]
enum AccessEntry {
    V1(Vec<String>),
    V2(PluginAccess),
}

impl AccessEntry {
    fn into_access(self) -> PluginAccess {
        match self {
            AccessEntry::V1(paths) => PluginAccess {
                grants: paths
                    .into_iter()
                    .map(|path| Grant {
                        path,
                        write: false,
                        at: String::new(),
                        by: "legacy".into(),
                        forms: Vec::new(),
                        files: false,
                        network: false,
                    })
                    .collect(),
                denied: Vec::new(),
                links: BTreeMap::new(),
                ..Default::default()
            },
            AccessEntry::V2(a) => a,
        }
    }
}

/// What a request is checked against. Injected in tests so no path under the real home or
/// config dir is ever touched.
#[derive(Clone)]
struct PathPolicy {
    home: PathBuf,
    config_dir: PathBuf,
    runtime_dir: Option<PathBuf>,
    /// `/tmp` as it resolves (`/private/tmp` on macOS), the one tree a manifest's write binds in
    /// without a grant. The rules compare canonical paths. A test's own files sit under `/tmp` on
    /// Linux, so a test moves it.
    tmp: PathBuf,
    /// Folders any account may write ([`SHARED`]): a link in one leads wherever its maker chose
    /// ([`AccessStore::trusted_real`]). A test moves them, as it moves `tmp`.
    shared: Vec<PathBuf>,
}

/// `/tmp`, `/var/tmp` and macOS's `/Users/Shared`. The SDK's `SHARED` is the same list. Windows
/// has none.
#[cfg(unix)]
const SHARED: &[&str] = &[
    "/tmp",
    "/var/tmp",
    #[cfg(target_os = "macos")]
    "/Users/Shared",
];
#[cfg(not(unix))]
const SHARED: &[&str] = &[];

impl PathPolicy {
    /// The rules compare canonical paths, so the roots they protect are canonical too: on Fedora
    /// Atomic `/home` is a link to `/var/home`, and `~/.ssh` is only ever seen as the latter.
    fn resolved(home: PathBuf, config_dir: PathBuf, runtime_dir: Option<PathBuf>) -> Self {
        let real = |p: PathBuf| p.canonicalize().unwrap_or(p);
        Self {
            home: if home.as_os_str().is_empty() {
                home
            } else {
                real(home)
            },
            config_dir: real(config_dir),
            runtime_dir: runtime_dir.map(real),
            tmp: real(PathBuf::from("/tmp")),
            shared: SHARED.iter().map(PathBuf::from).collect(),
        }
    }
}

/// Filesystem facts gathered once so the rule itself is pure.
#[derive(Clone, Copy)]
struct PathFacts {
    is_dir: bool,
    #[cfg_attr(windows, allow(dead_code, reason = "Windows has no owner uid"))]
    owner_uid: Option<u32>,
}

fn path_facts(canonical: &Path) -> PathFacts {
    PathFacts {
        is_dir: canonical.is_dir(),
        #[cfg(unix)]
        owner_uid: {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(canonical).ok().map(|m| m.uid())
        },
        #[cfg(not(unix))]
        owner_uid: None,
    }
}

/// Why a seat host refuses to grant `path`: its runner runs as the seat's account, so a folder
/// that account can't list would promise more than the system gives. Only a seat host asks, and
/// it lists as that account ([`super::as_seat_account`]). A pattern grant is judged by its
/// base, the part before `*`.
fn seat_refusal(path: &Path) -> Option<io::Error> {
    if !pf_paths::seat::role().is_seat_host() {
        return None;
    }
    let base: PathBuf = path
        .components()
        .take_while(|c| c.as_os_str() != "*")
        .collect();
    let listed = super::as_seat_account(|| {
        std::fs::read_dir(&base).is_ok() && std::fs::metadata(base.join(".")).is_ok()
    });
    (!listed.unwrap_or(false)).then(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("'{}' can't be granted (not_readable)", base.display()),
        )
    })
}

fn same_path(a: &str, b: &str) -> bool {
    path_eq(Path::new(a), Path::new(b))
}

/// `path` with its nearest folder that exists resolved: a folder an install has yet to make
/// keeps one spelling through a linked home (`/home` → `/var/home` on Fedora Atomic).
pub(crate) fn resolve_unmade(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|a| Some((a.canonicalize().ok()?, path.strip_prefix(a).ok()?)))
        .map_or_else(
            || path.to_path_buf(),
            |(real, rest)| match rest.as_os_str().is_empty() {
                true => real,
                false => real.join(rest),
            },
        )
}

/// Is `path` at or below `base`? On Windows the `\\?\` a canonical grant carries, the slash
/// direction, and the case do not count.
#[cfg(windows)]
pub(crate) fn within(path: &Path, base: &Path) -> bool {
    let (path, base) = (windows_path(path), windows_path(base));
    path == base || path.starts_with(&format!("{base}\\"))
}

#[cfg(not(windows))]
pub(crate) fn within(path: &Path, base: &Path) -> bool {
    path.starts_with(base)
}

/// The part of `path` below `base`, with `within`'s case rules applied.
fn rel_after(path: &Path, base: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        let norm = |p: &Path| {
            let s = p.to_string_lossy();
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_ascii_lowercase()
        };
        norm(path)
            .strip_prefix(&format!("{}\\", norm(base)))
            .map(str::to_string)
    }
    #[cfg(not(windows))]
    {
        path.strip_prefix(base)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    }
}

/// Whether the host may resolve `p` itself: a path on a local disk. A share or a device
/// spelling would send the host's own account to a server.
fn local_spelling(p: &Path) -> bool {
    !netpath::device_path(&p.to_string_lossy()) && super::manifest::on_local_disk(p)
}

/// A grant or manifest path: `~/x` expands against the policy home, a `%ProgramData%`-style
/// prefix against the machine's root it names, anything else is as stored.
fn home_path(p: &str, policy: &PathPolicy) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) if !policy.home.as_os_str().is_empty() => policy.home.join(rest),
        _ => super::manifest::expand_env_prefix(p),
    }
}

/// `raw` → `canon` when the plugin reached `canon` through a link: a plain absolute spelling
/// that differs from where it resolves. A drive is plain; a verbatim or UNC prefix is not.
fn link_of(raw: &str, canon: &str) -> Option<(String, String)> {
    let p = Path::new(raw);
    let plain = p.is_absolute()
        && p.components().all(|c| match c {
            Component::RootDir | Component::Normal(_) => true,
            Component::Prefix(prefix) => matches!(prefix.kind(), std::path::Prefix::Disk(_)),
            Component::CurDir | Component::ParentDir => false,
        });
    let spelled: PathBuf = p.components().collect();
    (plain && !path_eq(&spelled, Path::new(canon)))
        .then(|| (spelled.to_string_lossy().into_owned(), canon.to_string()))
}

/// The reparse points on the way to `spelled`, nearest the leaf first: the runner opens through
/// each, so each needs an ACE of its own. A drive root is never one. Spelled with one separator:
/// a manifest path keeps the `/` that followed its `%Variable%`.
#[cfg(windows)]
fn link_components(spelled: &Path) -> Vec<PathBuf> {
    spelled
        .ancestors()
        .filter(|a| a.parent().is_some())
        .filter(|a| std::fs::symlink_metadata(a).is_ok_and(|m| m.file_type().is_symlink()))
        .map(|a| a.components().collect())
        .collect()
}

/// A path with one `*` component: `base\*\tail` names each folder one level under `base` that
/// holds `tail`, which may be empty, and `base` itself, whose listing is what the pattern is
/// about. Always a files pattern, whatever flag came with it: a plugin on a kit that predates
/// `files` asks with a plain string. One whole `*`, at least one real component before it, no
/// other component carrying one.
struct Pattern {
    base: PathBuf,
    tail: PathBuf,
}

fn pattern_of(p: &Path) -> Option<Pattern> {
    let comps: Vec<Component> = p.components().collect();
    let star = comps
        .iter()
        .position(|c| matches!(c, Component::Normal(n) if *n == "*"))?;
    let (base, tail) = (&comps[..star], &comps[star + 1..]);
    let starry =
        |c: &Component| matches!(c, Component::Normal(n) if n.to_string_lossy().contains('*'));
    if base.iter().any(starry) || tail.iter().any(starry) {
        return None;
    }
    if !base.iter().any(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    if tail.iter().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(Pattern {
        base: base.iter().collect(),
        tail: tail.iter().collect(),
    })
}

/// One folder a pattern names: as listed, where it resolves, and whether it may be followed
/// there for sure. `false` when nobody can tell yet ([`follows`]).
type Named = (PathBuf, PathBuf, bool);

impl Pattern {
    /// The folders the pattern names today, sorted, listed and resolved as the seat's account on
    /// a seat host ([`super::as_seat_account`]): a link the seat made names nothing that account
    /// can't see. A missing base names none. A folder that resolves outside `base`, the base's
    /// real path, stays only where [`follows`] lets it.
    fn expand(&self, base: &Path) -> Vec<Named> {
        let listed = || {
            let Ok(listed) = std::fs::read_dir(&self.base) else {
                return Vec::new();
            };
            let mut out: Vec<(PathBuf, PathBuf)> = listed
                .flatten()
                .map(|entry| {
                    let dir = entry.path();
                    if self.tail.as_os_str().is_empty() {
                        dir
                    } else {
                        dir.join(&self.tail)
                    }
                })
                .filter(|p| p.is_dir())
                .map(|p| {
                    let real = p.canonicalize().unwrap_or_else(|_| p.clone());
                    (p, real)
                })
                .collect();
            out.sort();
            out
        };
        let listed = super::as_seat_account(listed).unwrap_or_default();
        (listed.into_iter())
            .filter_map(|(spelled, real)| {
                #[cfg(windows)]
                let trusted = || links_trusted(&spelled, &self.base);
                #[cfg(not(windows))]
                let trusted = || Some(true);
                match follows(&real, base, trusted) {
                    Some(false) => {
                        tracing::debug!(
                            path = %spelled.display(),
                            leads = %real.display(),
                            "pattern folder behind another account's link is not followed"
                        );
                        None
                    }
                    sure => Some((spelled, real, sure.is_some())),
                }
            })
            .collect()
    }

    /// Is `canonical` one of the folders this pattern names: the canonical base, or one
    /// component under it and then the tail?
    fn names(&self, canonical: &Path) -> bool {
        let Ok(base) = self.base.canonicalize() else {
            return false;
        };
        if path_eq(canonical, &base) {
            return true;
        }
        let Some(rest) = rel_after(canonical, &base) else {
            return false;
        };
        let mut comps = Path::new(&rest).components();
        comps
            .next()
            .is_some_and(|c| matches!(c, Component::Normal(_)))
            && path_eq(&comps.collect::<PathBuf>(), &self.tail)
    }
}

/// Whether a folder a pattern names may be followed to `real`: inside the pattern's `base`, or
/// through links `trusted` vouches for. `None` when nobody can tell yet.
fn follows(real: &Path, base: &Path, trusted: impl FnOnce() -> Option<bool>) -> Option<bool> {
    match within(real, base) {
        true => Some(true),
        false => trusted(),
    }
}

/// Whether every link between `base` and `spelled` is owned by SYSTEM, Administrators,
/// TrustedInstaller or the operator ([`crate::windows::folder_ace::operator_sid`]). `None` when
/// one has another owner and nobody is signed in to say whether that is the operator.
#[cfg(windows)]
fn links_trusted(spelled: &Path, base: &Path) -> Option<bool> {
    use crate::windows::folder_ace;
    let operator = folder_ace::operator_sid();
    let mut verdict = Some(true);
    for link in link_components(spelled) {
        if !within(&link, base) || path_eq(&link, base) {
            continue;
        }
        match folder_ace::link_owned(&link, operator.as_deref()) {
            Some(false) => return Some(false),
            None => verdict = None,
            Some(true) => {}
        }
    }
    verdict
}

/// Where a stored grant path resolves now, or its spelling when it doesn't. A grant is stored by
/// the real path judged when it was given, so on Windows one that resolves elsewhere now names a
/// folder put in place of that one: `Err` with where it leads, warned once per run. Linux and
/// macOS follow it, and bind what they judge there.
fn stored_real(stored: &Path) -> Result<PathBuf, PathBuf> {
    let real = stored
        .canonicalize()
        .unwrap_or_else(|_| stored.to_path_buf());
    if cfg!(windows) && !path_eq(&real, stored) {
        static WARNED: Mutex<std::collections::BTreeSet<PathBuf>> =
            Mutex::new(std::collections::BTreeSet::new());
        let mut warned = WARNED.lock().unwrap_or_else(|poison| poison.into_inner());
        if warned.insert(stored.to_path_buf()) {
            tracing::warn!(
                path = %stored.display(),
                leads = %real.display(),
                "granted folder resolves elsewhere now and gets nothing"
            );
        }
        return Err(real);
    }
    Ok(real)
}

/// `act` on stored `dir`, or on its pattern's base and each folder the pattern names today, each
/// by its real path. A stored path that resolves elsewhere now ([`stored_real`]) is an error, and
/// a named folder nobody can vouch for yet ([`Pattern::expand`]) is left as it is.
fn each_named(dir: &Path, act: &mut dyn FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
    let judged = |stored: &Path| {
        stored_real(stored).map_err(|_| {
            let why = format!("'{}' names another folder now", stored.display());
            io::Error::new(io::ErrorKind::InvalidInput, why)
        })
    };
    match pattern_of(dir) {
        Some(pattern) => {
            let base = judged(&pattern.base)?;
            act(&base)?;
            (pattern.expand(&base).into_iter())
                .filter(|(_, _, sure)| *sure)
                .try_for_each(|(_, real, _)| act(&real))
        }
        None => act(&judged(dir)?),
    }
}

/// A root a request is checked against: `(path, writable, files)`.
type Declared = (PathBuf, bool, bool);

/// Does this root answer for `canonical`? A read-only root never answers a write. A files root
/// answers a files request, for itself alone or for each folder its pattern names; a tree root
/// answers both below it.
fn answers(
    root: &Path,
    writable: bool,
    own_files: bool,
    canonical: &Path,
    write: bool,
    files: bool,
) -> bool {
    (writable || !write)
        && if own_files {
            files
                && match pattern_of(root) {
                    Some(pattern) => pattern.names(canonical),
                    None => path_eq(canonical, root),
                }
        } else {
            within(canonical, root)
        }
}

/// What holds `canonical`: a tree root, declared or granted, outranks a files root that is it
/// or whose pattern names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cover {
    None,
    Files,
    Tree,
}

/// Declared roots are canonicalized when they resolve so both sides speak the same spelling.
/// One off a local disk ([`local_spelling`]) covers nothing and is never resolved.
fn covers(
    declared: &[Declared],
    grants: &[Grant],
    canonical: &Path,
    write: bool,
    files: bool,
    policy: &PathPolicy,
) -> Cover {
    let declared = declared.iter().filter(|(r, _, _)| local_spelling(r));
    let declared = declared.map(|(r, writable, own_files)| {
        (
            r.canonicalize().unwrap_or_else(|_| r.clone()),
            *writable,
            *own_files,
        )
    });
    let granted = grants
        .iter()
        .map(|g| (home_path(&g.path, policy), g.write, g.files));
    let mut cover = Cover::None;
    for (root, writable, own_files) in declared.chain(granted) {
        if !answers(&root, writable, own_files, canonical, write, files) {
            continue;
        }
        if !own_files {
            return Cover::Tree;
        }
        cover = Cover::Files;
    }
    cover
}

/// Windows-only refusals: `C:\Users`, the profile roots directly under it, `C:\Windows` and
/// everything inside, and the sensitive dirs inside any profile root: keys, the punktfunk config,
/// and [`PROFILE_SECRETS`] or a parent of one. Drive roots are already refused as filesystem roots.
#[cfg(windows)]
fn windows_protected(canonical: &Path) -> bool {
    let users = Path::new(r"C:\Users");
    if path_eq(canonical, users) || canonical.parent().is_some_and(|p| path_eq(p, users)) {
        return true;
    }
    if within(canonical, Path::new(r"C:\Windows")) {
        return true;
    }
    if let Some(rel) = rel_after(canonical, users) {
        let mut it = rel.split('\\');
        let _profile = it.next();
        if let Some(first) = it.next() {
            if first == ".ssh" || first == ".gnupg" {
                return true;
            }
            if first == ".config" && it.next().is_some_and(|n| n.starts_with("punktfunk")) {
                return true;
            }
        }
        let inner = rel.split_once('\\').map_or("", |(_profile, inner)| inner);
        let below = |p: &str, base: &str| p == base || p.starts_with(&format!("{base}\\"));
        if PROFILE_SECRETS
            .iter()
            .any(|s| below(inner, s) || below(s, inner))
        {
            return true;
        }
    }
    false
}

/// Under the home: what the user's login, session, desktop or compositor runs. A writable bind of
/// one, or of a parent, escapes the sandbox; a read-only one is fine. The SDK's `STARTUP` is the
/// same list.
#[cfg(unix)]
const STARTUP_PATHS: &[&str] = &[
    ".config/systemd",
    ".local/share/systemd",
    ".config/autostart",
    ".config/environment.d",
    ".config/fish",
    ".local/bin",
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".profile",
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".zlogin",
    ".pam_environment",
    ".xprofile",
    ".xinitrc",
    ".bashrc.d",
    ".config/nushell",
    ".config/plasma-workspace",
    ".config/autostart-scripts",
    ".config/user-tmpfiles.d",
    ".config/uwsm",
    ".config/pipewire",
    ".config/wireplumber",
    ".local/share/applications",
    ".local/share/gnome-shell",
    ".local/share/dbus-1",
    ".local/share/kwin",
    ".local/share/plasma",
    ".local/share/user-tmpfiles.d",
    ".local/share/wireplumber",
    ".local/lib",
    ".config/hypr",
    ".config/sway",
    ".config/i3",
    ".config/labwc",
    ".config/niri",
    ".config/river",
    ".config/mango",
    ".config/aqueous",
    ".config/cosmic",
    ".config/xfce4",
    ".config/omarchy",
    ".config/waybar",
    ".xsession",
    "Library/LaunchAgents",
    "Library/Preferences",
    "Library/Application Support/com.apple.backgroundtaskmanagementagent",
];

/// Under the home: browser profiles, keyrings, other apps' containers, macOS's privacy grants,
/// cloud credentials and the display's cookies. No root holds one or a parent of one. The SDK's
/// `SECRETS` is the same list.
#[cfg(unix)]
const SECRET_PATHS: &[&str] = &[
    ".Xauthority",
    ".ICEauthority",
    ".mozilla",
    ".config/mozilla",
    ".config/google-chrome",
    ".config/chromium",
    ".config/BraveSoftware",
    ".config/microsoft-edge",
    ".config/vivaldi",
    ".var/app/org.mozilla.firefox",
    ".var/app/com.google.Chrome",
    ".var/app/org.chromium.Chromium",
    ".var/app/com.brave.Browser",
    ".var/app/com.microsoft.Edge",
    ".var/app/com.vivaldi.Vivaldi",
    "snap/firefox",
    "snap/chromium",
    ".local/share/keyrings",
    ".local/share/kwalletd",
    ".password-store",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".config/gcloud",
    ".config/gh",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Safari",
    "Library/Containers",
    "Library/Group Containers",
    "Library/Application Support/com.apple.TCC",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Chromium",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Vivaldi",
    "Library/Application Support/Firefox",
];

/// Names directly under `/tmp` that hold a desktop's display, session, agent or terminal sockets,
/// an X cookie, or the macOS runner's plugin views (`punktfunk`); a trailing `*` matches any rest.
/// A read-only bind still lets `connect` through, so no root holds one, nor `/tmp` itself. The
/// SDK's `TMP_SOCKETS` is the same list.
#[cfg(unix)]
const TMP_SOCKETS: &[&str] = &[
    "punktfunk",
    ".X11-unix",
    ".ICE-unix",
    ".XIM-unix",
    ".font-unix",
    "tmux-*",
    "zellij-*",
    "screens",
    "uscreens",
    "nvim.*",
    "ssh-*",
    "dbus-*",
    "pulse-*",
    "fcitx-socket-*",
    "orbit-*",
    ".wine-*",
    "emacs*",
    "xauth*",
    ".Xauth*",
    "com.apple.launchd.*",
];

/// macOS's per-user temp roots, where the runner keeps each plugin's token and host socket. No
/// root lies in one or holds one. The SDK's `PRIVATE_TEMP` is the same list.
#[cfg(unix)]
const PRIVATE_TEMP: &[&str] = &["/var/folders", "/private/var/folders"];

/// `p` is `tmp` itself or lies in one of its [`TMP_SOCKETS`].
#[cfg(unix)]
fn tmp_socket(p: &Path, tmp: &Path) -> bool {
    let Ok(rest) = p.strip_prefix(tmp) else {
        return false;
    };
    let Some(first) = rest.components().next() else {
        return true;
    };
    let name = first.as_os_str().to_string_lossy();
    TMP_SOCKETS.iter().any(|s| match s.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *s,
    })
}

/// Inside any Windows profile, folded: browser profiles and credential stores. No root holds one
/// or a parent of one.
#[cfg(windows)]
const PROFILE_SECRETS: &[&str] = &[
    r"appdata\roaming\mozilla\firefox\profiles",
    r"appdata\local\google\chrome\user data",
    r"appdata\local\chromium\user data",
    r"appdata\local\bravesoftware\brave-browser\user data",
    r"appdata\local\microsoft\edge\user data",
    r"appdata\local\vivaldi\user data",
    r"appdata\roaming\microsoft\credentials",
    r"appdata\local\microsoft\credentials",
    r"appdata\roaming\microsoft\protect",
    r".aws",
    r".azure",
    r".kube",
];

/// Inside any Windows profile, folded: what the login and the shell run. A writable root at one,
/// or at a parent of one, escapes the sandbox; a read-only one is fine.
#[cfg(windows)]
const WINDOWS_STARTUP: &[&str] = &[
    r"appdata\roaming\microsoft\windows\start menu",
    r"appdata\local\microsoft\windowsapps",
    r"appdata\roaming\microsoft\internet explorer\quick launch",
];

/// Is `canonical` a [`WINDOWS_STARTUP`] folder, inside one or a parent of one, in any profile
/// under `C:\Users` or in `home`, which may sit on another drive? Every profile counts:
/// [`write_owned`] lets the operator write in another account's profile.
#[cfg(windows)]
fn windows_startup(canonical: &Path, home: &Path) -> bool {
    let in_profile = rel_after(canonical, Path::new(r"C:\Users")).and_then(|rel| {
        rel.split_once('\\')
            .map(|(_profile, inner)| inner.to_string())
    });
    let in_home = rel_after(canonical, home).filter(|_| !home.as_os_str().is_empty());
    let below = |p: &str, base: &str| p == base || p.starts_with(&format!("{base}\\"));
    [in_profile, in_home].into_iter().flatten().any(|inner| {
        WINDOWS_STARTUP
            .iter()
            .any(|s| below(&inner, s) || below(s, &inner))
    })
}

/// The safety refusals for a path, in order; `None` means the path is a directory the host
/// could in principle grant. `operator` is true for a grant the operator makes (CLI, console)
/// and false for a plugin's request or manifest. `write` also refuses what the session runs and
/// its parents. Coverage, sticky denial, and caps are the caller's business and are checked after
/// this.
fn refusal_rule(
    raw: &Path,
    canonical: &Path,
    write: bool,
    operator: bool,
    policy: &PathPolicy,
    facts: PathFacts,
) -> Option<&'static str> {
    if !raw.is_absolute() {
        return Some("not_absolute");
    }
    if raw.components().any(|c| matches!(c, Component::ParentDir)) {
        return Some("parent_traversal");
    }
    if raw.as_os_str().len() > MAX_PATH {
        return Some("too_long");
    }
    if !facts.is_dir {
        return Some("not_directory");
    }
    // Broad root: the filesystem root, the operator's home or anything above it, the punktfunk
    // config dir or anything above it. A plugin may ask for `~/Games`, never for `~`.
    if canonical.parent().is_none()
        || (!policy.home.as_os_str().is_empty() && within(&policy.home, canonical))
        || (!policy.config_dir.as_os_str().is_empty() && within(&policy.config_dir, canonical))
    {
        return Some("broad_root");
    }
    let home = &policy.home;
    let mut protected = (!policy.config_dir.as_os_str().is_empty()
        && within(canonical, &policy.config_dir))
        || policy
            .runtime_dir
            .as_ref()
            .is_some_and(|r| within(canonical, r));
    if !home.as_os_str().is_empty() {
        protected = protected
            || within(canonical, &home.join(".ssh"))
            || within(canonical, &home.join(".gnupg"))
            || punktfunk_dot_config(home, canonical);
    }
    #[cfg(unix)]
    {
        // udisks mounts second drives and SD cards below `/run/media`: volumes, like `/mnt/x`.
        let volume = canonical
            .parent()
            .is_some_and(|p| within(p, Path::new("/run/media")));
        let homed = !home.as_os_str().is_empty();
        let near = |list: &[&str]| {
            homed
                && list.iter().any(|d| {
                    let d = home.join(d);
                    within(canonical, &d) || within(&d, canonical)
                })
        };
        protected = protected
            || (!volume
                && ["/proc", "/sys", "/dev", "/run"]
                    .iter()
                    .any(|r| within(canonical, Path::new(r))))
            || PRIVATE_TEMP.iter().map(Path::new).any(|t| {
                [raw, canonical]
                    .iter()
                    .any(|p| within(p, t) || within(t, p))
            })
            || near(SECRET_PATHS)
            || (write && near(STARTUP_PATHS))
            || [raw, canonical].iter().any(|p| tmp_socket(p, &policy.tmp));
    }
    #[cfg(windows)]
    {
        protected = protected
            || windows_protected(canonical)
            || (write && windows_startup(canonical, home));
    }
    if protected {
        return Some("protected_path");
    }
    if write && !write_owned(canonical, operator, policy, facts) {
        return Some("write_not_owned");
    }
    None
}

/// What a runner may bind: [`refusal_rule`], and a write only through the operator's grant,
/// except under `/tmp` (VirtualHere's client FIFOs). A manifest's other `writes` become requests
/// ([`AccessStore::request_declared_writes`]). The SDK's `refusedRoot` is this rule's twin.
fn bind_refusal(
    spelled: &Path,
    canonical: &Path,
    write: bool,
    operator: bool,
    policy: &PathPolicy,
    facts: PathFacts,
) -> Option<&'static str> {
    refusal_rule(spelled, canonical, write, operator, policy, facts).or_else(|| {
        (write && !operator && !within(canonical, &policy.tmp)).then_some("not_granted")
    })
}

/// `~/.config/<anything starting with punktfunk>` — the host's own dir and any sibling a
/// future component adds there stay ungrantable.
fn punktfunk_dot_config(home: &Path, canonical: &Path) -> bool {
    let cfg_root = home.join(".config");
    let Some(rel) = rel_after(canonical, &cfg_root) else {
        return false;
    };
    rel.split(std::path::MAIN_SEPARATOR)
        .next()
        .is_some_and(|n| n.starts_with("punktfunk"))
}

/// May a plugin hold WRITE on `canonical`? On Windows only the operator grants it, and never in
/// a tree Windows or installed software runs from: every plugin shares the LocalService ACE.
#[cfg(windows)]
fn write_owned(canonical: &Path, operator: bool, _policy: &PathPolicy, _facts: PathFacts) -> bool {
    operator
        && ![
            r"C:\Program Files",
            r"C:\Program Files (x86)",
            r"C:\ProgramData",
        ]
        .iter()
        .any(|root| within(canonical, Path::new(root)))
}

/// The operator's own tree, or a mount they own — either means no one else's files change.
#[cfg(unix)]
fn write_owned(canonical: &Path, _operator: bool, policy: &PathPolicy, facts: PathFacts) -> bool {
    if !policy.home.as_os_str().is_empty() && within(canonical, &policy.home) {
        return true;
    }
    facts.owner_uid == Some(crate::geteuid())
}

#[cfg(not(any(unix, windows)))]
fn write_owned(canonical: &Path, _operator: bool, policy: &PathPolicy, _facts: PathFacts) -> bool {
    !policy.home.as_os_str().is_empty() && within(canonical, &policy.home)
}

fn now_rfc3339() -> String {
    jiff::Timestamp::now().to_string()
}

fn to_io(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

fn write_json_atomic<T: Serialize>(dir: &Path, name: &str, value: &T) -> io::Result<()> {
    let body = serde_json::to_vec_pretty(value).map_err(to_io)?;
    replace(&dir.join(name), &body)
}

/// The one writer for both files: a per-process synced temp and a rename, so the CLI and the
/// service never publish each other's half-written temp. Owner-only on Unix. Windows keeps the
/// directory's inherited ACL: an owner-only DACL would strip the runner's read ACE.
fn replace(path: &Path, body: &[u8]) -> io::Result<()> {
    if cfg!(unix) {
        pf_paths::replace_secret_file(path, body)
    } else {
        pf_paths::replace_file(path, body)
    }
}

/// The ACL half of a grant, mapped into `io::Error` for the store's signatures: the runner's
/// ACE, and `plugin`'s capability ACE when named. Runs only once a grant is certain to be
/// recorded — a cap refusal never leaves an unrecorded ACE. Called with no lock held: a large
/// tree takes minutes, and every reader of this store would wait. A pattern lands on each
/// folder it names today; the converge places the ones that appear later.
fn apply_acl(plugin: Option<&str>, dir: &Path, write: bool, files: bool) -> io::Result<()> {
    #[cfg(test)]
    ACL_CALLS.with(|calls| calls.set(calls.get() + 1));
    each_named(dir, &mut |d| super::grant_acl(plugin, d, write, files))
}

/// Match the ACL on `path` to the grants left after `plugin`'s came off. Every Windows plugin
/// shares the runner's account, so its ACE goes, with `plugin`'s capability ACE, only when no
/// plugin holds the folder, and a write ACE falls back to read when only read grants remain.
/// `files` is the kind that came off. Best-effort: the record is already written.
fn settle_acl(access: &BTreeMap<String, PluginAccess>, plugin: &str, path: &str, files: bool) {
    let held: Vec<&Grant> = access
        .values()
        .flat_map(|a| a.grants.iter())
        .filter(|g| same_path(&g.path, path))
        .collect();
    let dir = Path::new(path);
    let result = if held.is_empty() {
        #[cfg(test)]
        ACL_REMOVES.with(|calls| calls.set(calls.get() + 1));
        each_named(dir, &mut |d| super::revoke_acl(plugin, d, files))
    } else {
        let write = held.iter().any(|g| g.write);
        apply_acl(None, dir, write, held.iter().all(|g| g.files))
    };
    if let Err(e) = result {
        tracing::warn!(path, error = %e, "revoked folder keeps its runner ACE");
    }
}

#[cfg(test)]
thread_local! {
    static ACL_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ACL_REMOVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn acl_calls() -> usize {
    ACL_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
fn acl_removes() -> usize {
    ACL_REMOVES.with(std::cell::Cell::get)
}

/// [`DeskNet::probe`] on a thread of its own, waited on for [`PROBE_WAIT`]. A dead share holds
/// an SMB call for tens of seconds; the thread then ends on its own.
fn probe_net(net: &Arc<dyn DeskNet>, unc: &str) -> io::Result<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (net, unc) = (Arc::clone(net), unc.to_string());
    std::thread::Builder::new()
        .name("pf-net-probe".into())
        .spawn(move || drop(tx.send(net.probe(&unc))))?;
    let found = rx
        .recv_timeout(PROBE_WAIT)
        .unwrap_or(Err(NetRefusal::Offline));
    found.map_err(io::Error::other)
}

/// Does one of `grants`, a network grant writable when `write`, hold network path `unc`?
fn net_covers(grants: &[Grant], unc: &str, write: bool) -> bool {
    (grants.iter()).any(|g| g.network && (g.write || !write) && netpath::within(unc, &g.path))
}

/// The spellings that stand for a network folder: `entry`'s links into a network grant, and the
/// drive spelling of each pending network row in `pending`.
fn net_links<'a>(
    entry: &'a PluginAccess,
    pending: &'a [PendingRequest],
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let links = (entry.links.iter())
        .filter(|(_, to)| net_covers(&entry.grants, to, false))
        .map(|(from, to)| (from.as_str(), to.as_str()));
    let rows = (pending.iter().filter(|p| p.network))
        .filter_map(|p| Some((p.spelled.as_deref()?, p.path.as_str())));
    links.chain(rows)
}

/// Grants + denials in the runner-data directory, plus the pending queue under the config dir.
/// `net` answers what only Windows can about a network path; there is none elsewhere.
pub struct AccessStore {
    config_dir: PathBuf,
    runner_dir: PathBuf,
    policy: PathPolicy,
    net: Option<Arc<dyn DeskNet>>,
    lock: Mutex<()>,
}

impl AccessStore {
    /// The operator's real store: runner grants under `plugin-run`, pending requests under
    /// `config_dir`, and refusals checked against this host's real protected roots.
    pub fn open(config_dir: PathBuf) -> Self {
        let home = crate::plugins::manifest::home_dir().unwrap_or_default();
        #[cfg(unix)]
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        #[cfg(not(unix))]
        let runtime_dir = None;
        Self::open_with(
            config_dir.clone(),
            // The policy checks containment against the dir this store actually serves: the
            // management API passes a dedicated access dir, and its contents must refuse.
            PathPolicy::resolved(home, config_dir, runtime_dir),
        )
    }

    fn open_with(config_dir: PathBuf, policy: PathPolicy) -> Self {
        let runner_dir = config_dir.join(super::RUNNER_DATA_DIR);
        if let Err(e) = migrate_grants(&config_dir, &runner_dir) {
            tracing::warn!(error = %e, "plugin grants were not migrated to the runner directory");
        }
        Self {
            config_dir,
            runner_dir,
            policy,
            net: netpath::desk_net(),
            lock: Mutex::new(()),
        }
    }

    /// This store with `net` in place of the platform's.
    #[cfg(test)]
    pub(crate) fn with_net(mut self, net: Arc<dyn DeskNet>) -> Self {
        self.net = Some(net);
        self
    }

    /// One read-modify-write, alone: this store's mutex, then an exclusive lock on a sidecar
    /// file, which every store on this directory takes — the service's, a CLI `plugins
    /// grant`'s. Held until the pair drops; the OS frees it when a holder dies.
    #[allow(
        clippy::incompatible_msrv,
        reason = "`File::lock` is 1.89; rust-toolchain.toml pins 1.96"
    )]
    fn exclusive(&self) -> io::Result<(std::sync::MutexGuard<'_, ()>, std::fs::File)> {
        let guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.config_dir.join(LOCK_FILE);
        let open = || {
            std::fs::File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        };
        let file = match open() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                pf_paths::create_private_dir(&self.config_dir)?;
                open()
            }
            opened => opened,
        };
        let file = file
            .and_then(|f| f.lock().map(|()| f))
            .map_err(|e| io::Error::other(format!("lock {}: {e}", path.display())))?;
        Ok((guard, file))
    }

    /// The grants file, fresh — a `plugins grant` from another process must be seen. No file
    /// is no grants. One that can't be read or parsed is an error naming it, so a caller that
    /// writes stops before it replaces the file.
    fn load_access(&self) -> io::Result<BTreeMap<String, PluginAccess>> {
        let path = self.runner_dir.join(GRANTS_FILE);
        let unreadable = |what: &str, e: &dyn std::fmt::Display| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{what} {}: {e}", path.display()),
            )
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(unreadable("read", &e)),
        };
        let map: BTreeMap<String, AccessEntry> =
            serde_json::from_str(&text).map_err(|e| unreadable("parse", &e))?;
        Ok(map
            .into_iter()
            .map(|(id, e)| (id, e.into_access()))
            .collect())
    }

    /// [`Self::load_access`] for a caller that binds or checks and never writes: an unreadable
    /// file grants nothing.
    fn granted(&self) -> BTreeMap<String, PluginAccess> {
        self.load_access().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "plugin grants unreadable, none apply");
            BTreeMap::new()
        })
    }

    fn load_pending(&self) -> BTreeMap<String, Vec<PendingRequest>> {
        let path = self.config_dir.join(PENDING_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return BTreeMap::new();
        };
        match serde_json::from_str::<BTreeMap<String, Vec<PendingRequest>>>(&text) {
            Ok(mut map) => {
                // Read at listing only: nothing the file says about a listener counts.
                for row in map.values_mut().flatten() {
                    (row.listening, row.listener) = (None, None);
                }
                map
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "plugin access requests: unreadable");
                BTreeMap::new()
            }
        }
    }

    fn write_access(&self, map: &BTreeMap<String, PluginAccess>) -> io::Result<()> {
        prepare_runner_dir(&self.runner_dir)?;
        write_json_atomic(&self.runner_dir, GRANTS_FILE, map)
    }

    fn write_pending(&self, map: &BTreeMap<String, Vec<PendingRequest>>) -> io::Result<()> {
        pf_paths::create_private_dir(&self.config_dir)?;
        write_json_atomic(&self.config_dir, PENDING_FILE, map)
    }

    /// Record a batch of requests from `id`. A path already reachable, already pending, or
    /// sticky-denied is answered without a new row; anything the host would never grant is
    /// `refused:<rule>` here rather than offered to the operator. A granted path asked for
    /// through a link records that link for the runner.
    pub fn request_paths(
        &self,
        id: &str,
        paths: &[AskedPath],
        reason: Option<String>,
    ) -> io::Result<Mutation<Vec<RequestOutcome>>> {
        let _guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let declared: Vec<Declared> = crate::plugins::manifest::for_provider(id)
            .map(|m| {
                let root = |p: &String, w, f| (home_path(p, &self.policy), w, f);
                let reads = m.reads.iter().map(|p| root(p, false, false));
                let files = m.files.iter().map(|p| root(p, false, true));
                let writes = self.bound_writes(&m).map(|r| (r, true, false));
                reads.chain(files).chain(writes).collect()
            })
            .unwrap_or_default();
        let entry = access.get(id).cloned().unwrap_or_default();
        let mut pending = pending_all.remove(id).unwrap_or_default();
        let mut changed = false;
        let outcomes: Vec<RequestOutcome> = paths
            .iter()
            .map(|asked| {
                self.request_one(
                    id,
                    &asked.path,
                    asked.write,
                    asked.files && !asked.write,
                    &reason,
                    &declared,
                    &entry,
                    &mut pending,
                    &mut changed,
                )
            })
            .collect();
        // The console lists only pending rows; a refusal is visible nowhere else.
        for o in &outcomes {
            if let Some(rule) = o.outcome.strip_prefix("refused:") {
                tracing::info!(plugin = id, path = %o.path, rule, "plugin folder request refused");
            }
        }
        if changed {
            pending_all.insert(id.to_string(), pending);
            self.write_pending(&pending_all)?;
        }
        // A network folder's spelling is recorded by the operator's yes alone.
        let links: Vec<(String, String)> = paths
            .iter()
            .zip(&outcomes)
            .filter(|(_, o)| o.outcome == "granted" && !o.network)
            .filter_map(|(asked, o)| link_of(&asked.path, &o.path))
            .filter(|(k, v)| entry.links.get(k) != Some(v))
            .collect();
        if !links.is_empty() {
            let e = access.entry(id.to_string()).or_default();
            for (raw, target) in links {
                if e.links.len() < MAX_GRANTS || e.links.contains_key(&raw) {
                    e.links.insert(raw, target);
                }
            }
            // Only links into a grant still held: a manifest root binds at its own spelling.
            e.links.retain(|_, target| {
                net_covers(&e.grants, target, false)
                    || (e.grants.iter())
                        .any(|g| within(Path::new(target), &home_path(&g.path, &self.policy)))
            });
            // A new link is a new root for the runner, so the caller converges on it.
            if e.links != entry.links {
                self.write_access(&access)?;
                changed = true;
            }
        }
        Ok(Mutation {
            value: outcomes,
            changed,
        })
    }

    /// [`Self::request_paths`] for folders asked for whole.
    pub fn request(
        &self,
        id: &str,
        paths: &[(String, bool)],
        reason: Option<String>,
    ) -> io::Result<Mutation<Vec<RequestOutcome>>> {
        let asked: Vec<AskedPath> = paths
            .iter()
            .map(|(path, write)| AskedPath {
                path: path.clone(),
                write: *write,
                files: false,
            })
            .collect();
        self.request_paths(id, &asked, reason)
    }

    /// Each declared write outside `/tmp` as the plugin's own write request: a pending row the
    /// operator answers, unless the path is refused, granted, pending or denied, or a cap is
    /// reached. Writes the pending file only when a row is new. `true` then.
    #[cfg_attr(
        not(unix),
        allow(dead_code, reason = "a POSIX sandbox binds declared writes")
    )]
    pub fn request_declared_writes(
        &self,
        manifests: &BTreeMap<String, PluginManifest>,
    ) -> io::Result<bool> {
        let _guard = self.exclusive()?;
        let access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let mut changed = false;
        for (id, m) in manifests {
            let entry = access.get(id).cloned().unwrap_or_default();
            let mut pending = pending_all.remove(id).unwrap_or_default();
            for p in &m.writes {
                let spelled = home_path(p, &self.policy);
                if spelled
                    .canonicalize()
                    .is_ok_and(|c| within(&c, &self.policy.tmp))
                {
                    continue;
                }
                let raw = spelled.to_string_lossy();
                self.request_one(
                    id,
                    &raw,
                    true,
                    false,
                    &None,
                    &[],
                    &entry,
                    &mut pending,
                    &mut changed,
                );
            }
            if !pending.is_empty() {
                pending_all.insert(id.clone(), pending);
            }
        }
        if changed {
            self.write_pending(&pending_all)?;
        }
        Ok(changed)
    }

    /// The manifest's `writes` that bind with no grant: those under `/tmp`, on a local disk. Any
    /// other binds once the operator allows the request it files.
    fn bound_writes<'a>(&'a self, m: &'a PluginManifest) -> impl Iterator<Item = PathBuf> + 'a {
        m.writes
            .iter()
            .map(|p| home_path(p, &self.policy))
            .filter(|r| local_spelling(r))
            .filter(|r| {
                within(
                    &r.canonicalize().unwrap_or_else(|_| r.clone()),
                    &self.policy.tmp,
                )
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn request_one(
        &self,
        id: &str,
        raw: &str,
        write: bool,
        files: bool,
        reason: &Option<String>,
        declared: &[Declared],
        entry: &PluginAccess,
        pending: &mut Vec<PendingRequest>,
        changed: &mut bool,
    ) -> RequestOutcome {
        // A network path never reaches the filesystem here: its spelling decides.
        match self.net_class(raw, entry, pending) {
            Class::Local => {}
            Class::Network(unc) => {
                return self.request_net(raw, unc, write, reason, entry, pending, changed);
            }
            Class::Unknown => {
                return RequestOutcome {
                    path: raw.to_string(),
                    outcome: "unreachable".into(),
                    network: true,
                };
            }
        }
        let outcome = |path: String, outcome: &str| RequestOutcome {
            path,
            outcome: outcome.into(),
            network: false,
        };
        // A device spelling can name a redirector, so nothing resolves one for a plugin.
        if self.net.is_some() && netpath::device_path(raw) {
            return outcome(raw.to_string(), "refused:not_absolute");
        }
        let raw_path = Path::new(raw);
        // Shape first: a malformed string is refused before it touches the filesystem. A pattern
        // is a files request however it was asked, judged by its base; the `*` and the tail stay
        // as written.
        let pattern = pattern_of(raw_path).filter(|_| !write);
        let files = files || pattern.is_some();
        // A seat host looks as the seat's account: a plugin learns nothing of a path its runner
        // can't reach.
        let resolved = super::as_seat_account(|| {
            match &pattern {
                Some(pattern) => pattern.base.canonicalize(),
                None => raw_path.canonicalize(),
            }
            .map(|c| {
                let facts = path_facts(&c);
                (c, facts)
            })
        })
        .and_then(|r| r);
        let (canonical, facts) = match resolved {
            Ok(c) => c,
            Err(_) if raw_path.is_absolute() => {
                // The refusal rule still applies its string checks; a path that does not
                // resolve is simply not a directory.
                let facts = PathFacts {
                    is_dir: false,
                    owner_uid: None,
                };
                let reason_str =
                    refusal_rule(raw_path, raw_path, write, false, &self.policy, facts)
                        .unwrap_or("not_directory");
                return outcome(raw.to_string(), &format!("refused:{reason_str}"));
            }
            Err(_) => return outcome(raw.to_string(), "refused:not_absolute"),
        };
        // The rules judge `canonical`; the row and the grant carry `stored`, a pattern's base
        // with its `*` and tail put back.
        let stored = match &pattern {
            Some(pattern) => canonical.join("*").join(&pattern.tail),
            None => canonical.clone(),
        };
        let canon = stored.to_string_lossy().into_owned();
        // A repost returns pending even at the cap — but a stale row under a path that is
        // refused today answers refused, never pending.
        if let Some(row) = pending.iter().find(|p| same_path(&p.path, &canon)) {
            return match refusal_rule(raw_path, &canonical, row.write, false, &self.policy, facts) {
                Some(rule) => outcome(canon, &format!("refused:{rule}")),
                None => outcome(canon, "pending"),
            };
        }
        if let Some(rule) = refusal_rule(raw_path, &canonical, write, false, &self.policy, facts) {
            return outcome(canon, &format!("refused:{rule}"));
        }
        match covers(declared, &entry.grants, &stored, write, files, &self.policy) {
            Cover::None => {}
            Cover::Tree => return outcome(canon, "granted"),
            Cover::Files => {
                // A folder a pattern names, or one reached through a link, gets its ACE now, so
                // the scan this answer goes back to can read it.
                if pattern.is_none() {
                    if let Err(e) = apply_acl(Some(id), &stored, false, true) {
                        tracing::warn!(plugin = id, path = %canon, error = %e, "covered folder not opened");
                    }
                }
                return outcome(canon, "granted");
            }
        }
        if entry.denied.iter().any(|d| same_path(d, &canon)) {
            return outcome(canon, "denied");
        }
        if entry.grants.len() >= MAX_GRANTS {
            return outcome(canon, "refused:grant_limit");
        }
        if pending.len() >= MAX_PENDING {
            return outcome(canon, "refused:pending_limit");
        }
        pending.push(PendingRequest {
            listening: None,
            listener: None,
            port: None,
            spelled: match pattern {
                Some(_) => None,
                None => link_of(raw, &canon).map(|(spelled, _)| spelled),
            },
            path: canon.clone(),
            write,
            reason: reason.clone(),
            at: now_rfc3339(),
            emulator: None,
            core: None,
            saves: false,
            files,
            network: false,
        });
        *changed = true;
        outcome(canon, "pending")
    }

    /// What `raw` names for a plugin with `entry` and `pending`, with no network I/O. Off Windows
    /// every path is `Local`.
    fn net_class(&self, raw: &str, entry: &PluginAccess, pending: &[PendingRequest]) -> Class {
        let Some(net) = &self.net else {
            return Class::Local;
        };
        netpath::classify(raw, net_links(entry, pending), |letter| net.drive(letter))
    }

    /// The network folder `raw` names by a UNC spelling or one of the links, never through the
    /// drive table: a granted `Z:\` keeps the server it was granted on.
    fn net_spelled(
        &self,
        raw: &str,
        entry: &PluginAccess,
        pending: &[PendingRequest],
    ) -> Option<String> {
        self.net.as_ref()?;
        match netpath::classify(raw, net_links(entry, pending), |_| Drive::Local) {
            Class::Network(unc) => Some(unc),
            Class::Local | Class::Unknown => None,
        }
    }

    /// `raw` as the records of `id` key a network folder, with no I/O: [`Self::net_spelled`],
    /// or `raw` itself where a record holds exactly that spelling and it is not the plain one
    /// (a local grant stored `\\?\UNC\…`). `None` for any other path. A row asked again under
    /// the share a name leads to keeps that UNC name as `spelled`, which never keys the row: the
    /// operator's yes names the share itself.
    fn net_key(&self, id: &str, raw: &str) -> Option<String> {
        self.net.as_ref()?;
        let entry = self.granted().remove(id).unwrap_or_default();
        let pending = self.load_pending().remove(id).unwrap_or_default();
        let drive_rows: Vec<_> = (pending.iter())
            .filter(|p| !p.spelled.as_deref().is_some_and(|s| s.starts_with(r"\\")))
            .cloned()
            .collect();
        let unc = self.net_spelled(raw, &entry, &drive_rows)?;
        let mut records = (entry.grants.iter().map(|g| g.path.as_str()))
            .chain(entry.denied.iter().map(String::as_str))
            .chain(pending.iter().map(|p| p.path.as_str()));
        let exact = records.any(|r| r != unc && same_path(r, raw));
        Some(if exact { raw.to_string() } else { unc })
    }

    /// Plugin `id`'s network folder that holds `raw`, lexically: a UNC spelling, or one of its
    /// links. Never the drive table, so a mapping changed since the grant changes nothing. A
    /// climbing or pattern path holds nothing, and `write` needs a write grant.
    pub fn net_grant_for(&self, id: &str, raw: &str, write: bool) -> Option<NetTarget> {
        let entry = {
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            self.granted().remove(id)?
        };
        let path = self.net_spelled(raw, &entry, &[])?;
        if netpath::unsafe_path(&path) {
            return None;
        }
        let root = (entry.grants.iter())
            .filter(|g| g.network && (g.write || !write) && netpath::within(&path, &g.path))
            .max_by_key(|g| g.path.len())?;
        Some(NetTarget {
            path: PathBuf::from(path),
            root: PathBuf::from(netpath::spelled(&root.path)?),
        })
    }

    /// Whether `raw`, posted to `id`'s decision, may name a network folder: one is never stat'ed
    /// as this host. Off Windows no path does, and no record is read.
    pub fn names_network(&self, id: &str, raw: &str) -> bool {
        if self.net.is_none() {
            return false;
        }
        let entry = self.granted().remove(id).unwrap_or_default();
        let pending = self.load_pending().remove(id).unwrap_or_default();
        self.net_class(raw, &entry, &pending) != Class::Local
    }

    /// [`Self::request_one`] for network folder `unc`, which `raw` spelled: refused by its shape,
    /// or answered from the rows and grants, or a new row. `files` does not apply: the folder is
    /// asked for whole.
    #[allow(clippy::too_many_arguments)]
    fn request_net(
        &self,
        raw: &str,
        unc: String,
        write: bool,
        reason: &Option<String>,
        entry: &PluginAccess,
        pending: &mut Vec<PendingRequest>,
        changed: &mut bool,
    ) -> RequestOutcome {
        let answer = |outcome: &str| RequestOutcome {
            path: unc.clone(),
            outcome: outcome.into(),
            network: true,
        };
        let computer = self.net.as_ref().map(|n| n.computer()).unwrap_or_default();
        if let Some(rule) = netpath::refusal(raw, &unc, &computer) {
            return answer(&format!("refused:{rule}"));
        }
        if pending
            .iter()
            .any(|p| p.network && netpath::same(&p.path, &unc))
        {
            return answer("pending");
        }
        if net_covers(&entry.grants, &unc, write) {
            return answer("granted");
        }
        if entry.denied.iter().any(|d| netpath::same(d, &unc)) {
            return answer("denied");
        }
        if entry.grants.len() >= MAX_GRANTS {
            return answer("refused:grant_limit");
        }
        if pending.len() >= MAX_PENDING {
            return answer("refused:pending_limit");
        }
        pending.push(PendingRequest {
            path: unc.clone(),
            write,
            reason: reason.clone(),
            at: now_rfc3339(),
            emulator: None,
            core: None,
            saves: false,
            files: false,
            // A drive spelling becomes a link at the yes, which pins the share it stands for.
            spelled: netpath::spelled(raw).filter(|s| !s.starts_with(r"\\")),
            port: None,
            listening: None,
            listener: None,
            network: true,
        });
        *changed = true;
        answer("pending")
    }

    /// A plugin asks for an emulator. The row carries the folder the install lands in, so the
    /// operator's yes installs first and then grants it like any folder; the folder need not
    /// exist yet, which is why this skips the path rules a plain request goes through. The grant
    /// outlives a removal, so it answers only while the emulator is `installed`.
    pub fn request_emulator(
        &self,
        id: &str,
        emulator: &str,
        installed: bool,
        path: &Path,
        reason: Option<String>,
    ) -> io::Result<Mutation<RequestOutcome>> {
        self.request_managed(id, path, reason, Some(emulator), None, false, installed)
    }

    /// A plugin asks for a libretro core that isn't there: the row's folder is RetroArch's cores
    /// folder, whose grant says nothing about this core.
    pub fn request_core(
        &self,
        id: &str,
        core: &str,
        path: &Path,
        reason: Option<String>,
    ) -> io::Result<Mutation<RequestOutcome>> {
        self.request_managed(id, path, reason, None, Some(core), false, false)
    }

    /// A plugin asks to move emulator saves: one row on the folder the grant lands on.
    pub fn request_saves(
        &self,
        id: &str,
        path: &Path,
        reason: Option<String>,
    ) -> io::Result<Mutation<RequestOutcome>> {
        self.request_managed(id, path, reason, None, None, true, true)
    }

    /// `granted` is whether a grant on `path` answers the request.
    #[allow(clippy::too_many_arguments, reason = "one row's fields")]
    fn request_managed(
        &self,
        id: &str,
        path: &Path,
        reason: Option<String>,
        emulator: Option<&str>,
        core: Option<&str>,
        saves: bool,
        granted: bool,
    ) -> io::Result<Mutation<RequestOutcome>> {
        let _guard = self.exclusive()?;
        let access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let canon = resolve_unmade(path).to_string_lossy().into_owned();
        let same = |p: &str| same_path(&resolve_unmade(Path::new(p)).to_string_lossy(), &canon);
        let entry = access.get(id).cloned().unwrap_or_default();
        let mut pending = pending_all.remove(id).unwrap_or_default();
        // A row kept under another spelling of this folder is this one: the first stays.
        let (before, mut seen) = (pending.len(), false);
        pending.retain(|p| {
            let this = same(&p.path) && p.core.as_deref() == core;
            let keep = !(this && seen);
            seen |= this;
            keep
        });
        let respelled = pending.len() != before;
        let outcome = |o: &str| RequestOutcome {
            path: canon.clone(),
            outcome: o.into(),
            network: false,
        };
        let holds = entry.grants.iter().any(|g| same(&g.path));
        let answer = if holds && granted {
            outcome("granted")
        } else if entry.denied.iter().any(|d| same(d)) {
            outcome("denied")
        } else if seen {
            outcome("pending")
        } else if !holds && entry.grants.len() >= MAX_GRANTS {
            outcome("refused:grant_limit")
        } else if pending.len() >= MAX_PENDING {
            outcome("refused:pending_limit")
        } else {
            pending.push(PendingRequest {
                listening: None,
                listener: None,
                port: None,
                path: canon.clone(),
                write: false,
                reason,
                at: now_rfc3339(),
                emulator: emulator.map(str::to_string),
                core: core.map(str::to_string),
                saves,
                files: false,
                spelled: None,
                network: false,
            });
            pending_all.insert(id.to_string(), pending);
            self.write_pending(&pending_all)?;
            return Ok(Mutation {
                value: outcome("pending"),
                changed: true,
            });
        };
        if respelled {
            pending_all.insert(id.to_string(), pending);
            self.write_pending(&pending_all)?;
        }
        Ok(Mutation {
            value: answer,
            changed: respelled,
        })
    }

    /// A plugin asks to connect to TCP `port` on this computer's loopback: one row, spelled as
    /// [`port_path`]. `networked` is its manifest's `network`, without which it has no network
    /// to forward a port into; `mgmt` is this host's API port, refused like every port of
    /// Punktfunk's own.
    pub fn request_port(
        &self,
        id: &str,
        port: u16,
        networked: bool,
        mgmt: u16,
        reason: Option<String>,
    ) -> io::Result<Mutation<RequestOutcome>> {
        let _guard = self.exclusive()?;
        let access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let entry = access.get(id).cloned().unwrap_or_default();
        let mut pending = pending_all.remove(id).unwrap_or_default();
        let outcome = |o: &str| RequestOutcome {
            path: port_path(port),
            outcome: o.into(),
            network: false,
        };
        let answer = if own_port(port, mgmt) {
            outcome("refused:host_port")
        } else if !networked {
            outcome("refused:no_network")
        } else if entry.ports.contains(&port) {
            outcome("granted")
        } else if entry.denied_ports.contains(&port) {
            outcome("denied")
        } else if pending.iter().any(|p| p.port == Some(port)) {
            outcome("pending")
        } else if entry.ports.len() >= MAX_PORTS {
            outcome("refused:grant_limit")
        } else if pending.len() >= MAX_PENDING {
            outcome("refused:pending_limit")
        } else {
            pending.push(PendingRequest {
                listening: None,
                listener: None,
                port: Some(port),
                path: port_path(port),
                write: false,
                reason,
                at: now_rfc3339(),
                emulator: None,
                core: None,
                saves: false,
                files: false,
                spelled: None,
                network: false,
            });
            pending_all.insert(id.to_string(), pending);
            self.write_pending(&pending_all)?;
            return Ok(Mutation {
                value: outcome("pending"),
                changed: true,
            });
        };
        Ok(Mutation {
            value: answer,
            changed: false,
        })
    }

    /// The operator's answer for `port`: allow grants it, with or without a pending row, deny
    /// remembers the no, forget drops either. The pending row goes in each case. The runner
    /// reads the grants file and restarts the plugin onto the new set.
    pub fn decide_port(
        &self,
        id: &str,
        port: u16,
        decision: Decision,
        mgmt: u16,
    ) -> io::Result<Mutation<PluginAccessSnapshot>> {
        let invalid = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, why.to_string());
        let _guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let mut entry = access.get(id).cloned().unwrap_or_default();
        let was = entry.clone();
        entry.ports.retain(|p| *p != port);
        entry.denied_ports.retain(|p| *p != port);
        match decision {
            Decision::Allow if own_port(port, mgmt) => {
                return Err(invalid("that port is one of this host's own"));
            }
            Decision::Allow if entry.ports.len() >= MAX_PORTS => {
                return Err(invalid("the port limit is reached"));
            }
            Decision::Allow => entry.ports.push(port),
            Decision::Deny => entry.denied_ports.push(port),
            Decision::Forget => {}
        }
        entry.ports.sort_unstable();
        entry.denied_ports.sort_unstable();
        let answered = pending_all.get_mut(id).is_some_and(|rows| {
            let before = rows.len();
            rows.retain(|p| p.port != Some(port));
            rows.len() != before
        });
        if answered {
            pending_all.retain(|_, rows| !rows.is_empty());
            self.write_pending(&pending_all)?;
        }
        let changed = entry != was;
        if changed {
            if entry == PluginAccess::default() {
                access.remove(id);
            } else {
                access.insert(id.to_string(), entry);
            }
            self.write_access(&access)?;
        }
        Ok(Mutation {
            value: snapshot_of(id, &access, &pending_all),
            changed: changed || answered,
        })
    }

    /// Whether plugin `id` may write `path`: under a write grant, or a declared write that binds
    /// with none ([`Self::bound_writes`]). A path that doesn't resolve is checked as given. A
    /// network path is checked by its spelling and never resolved; a device spelling is never
    /// writable.
    pub fn may_write(&self, id: &str, path: &Path) -> bool {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let entry = self.granted().remove(id).unwrap_or_default();
        if let Some(unc) = self.net_spelled(&path.to_string_lossy(), &entry, &[]) {
            return net_covers(&entry.grants, &unc, true);
        }
        if !local_spelling(path) {
            return false;
        }
        let declared: Vec<Declared> = crate::plugins::manifest::for_provider(id)
            .map(|m| self.bound_writes(&m).map(|r| (r, true, false)).collect())
            .unwrap_or_default();
        let grants = entry.grants;
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        covers(&declared, &grants, &canonical, true, false, &self.policy) != Cover::None
    }

    /// The emulator a pending row asks for, when it is one.
    pub fn pending_emulator(&self, id: &str, path: &str) -> Option<String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.load_pending()
            .get(id)?
            .iter()
            .find(|p| same_path(&p.path, path))
            .and_then(|p| p.emulator.clone())
    }

    /// The cores the pending rows for `path` ask for: several cores share one folder.
    pub fn pending_cores(&self, id: &str, path: &str) -> Vec<String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.load_pending()
            .get(id)
            .map(|rows| {
                rows.iter()
                    .filter(|p| same_path(&p.path, path))
                    .filter_map(|p| p.core.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The operator's answer. `allow` needs a matching pending row and applies the platform
    /// ACL before anything is stored, so a failed grant never lands in the file. A row answers
    /// to `path` as sent or as [`Self::stored_key`] names it: an entry stored under `path`
    /// itself, else `path` resolved now, as a home behind a link (`/home` → `/var/home`). A
    /// network folder is matched by its spelling and never resolved.
    pub fn decide(
        &self,
        id: &str,
        path: &str,
        decision: Decision,
        by: &str,
    ) -> io::Result<Mutation<PluginAccessSnapshot>> {
        let stored_path = match self.net_key(id, path) {
            Some(key) => key,
            None => self.stored_key(id, path).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the path must be absolute with no '..' component",
                )
            })?,
        };
        let asked = |p: &PendingRequest| {
            same_path(&p.path, &stored_path)
                || same_path(&p.path, path)
                || (p.network && netpath::same(&p.path, &stored_path))
        };
        match decision {
            Decision::Allow => self.allow(id, &stored_path, &asked, by),
            Decision::Deny => self.deny(id, &stored_path, &asked),
            Decision::Forget => self.forget(id, &stored_path),
        }
    }

    /// The yes on the row `asked` finds. A folder's grant lands on the path the row holds, the
    /// one the operator saw. An install's row was asked before its folder existed, so it
    /// resolves now. A path through a link a plugin or another account can change grants
    /// nothing ([`Self::grant_path`]), and its row stays.
    fn allow(
        &self,
        id: &str,
        stored_path: &str,
        asked: &dyn Fn(&PendingRequest) -> bool,
        by: &str,
    ) -> io::Result<Mutation<PluginAccessSnapshot>> {
        let no_row = || io::Error::new(io::ErrorKind::NotFound, "no pending request for that path");
        // The cap is checked before the ACL and before the pending row moves: a refused allow
        // leaves no ACE on disk and the request stays actionable.
        let row = {
            let _guard = self.exclusive()?;
            let access = self.load_access()?;
            let row = self
                .load_pending()
                .get(id)
                .and_then(|rows| rows.iter().find(|p| asked(p)).cloned());
            let mut row = row.ok_or_else(no_row)?;
            if row.network {
                row.path = stored_path.to_string();
            } else {
                let placed = self.grant_path(Path::new(&row.path))?;
                if row.emulator.is_some() || row.core.is_some() || row.saves {
                    row.path = placed.to_string_lossy().into_owned();
                }
            }
            let grants = access.get(id).map_or(&[][..], |e| &e.grants);
            if !grants.iter().any(|g| same_path(&g.path, &row.path)) && grants.len() >= MAX_GRANTS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the grant limit is reached",
                ));
            }
            row
        };
        if row.network {
            let spelled = row.spelled.as_deref();
            let found = Some(asked);
            let access = self.store_net(id, &row.path, spelled, row.write, by, None, found)?;
            return Ok(Mutation {
                value: snapshot_of(id, &access, &self.load_pending()),
                changed: true,
            });
        }
        if let Some(refused) = seat_refusal(Path::new(&row.path)) {
            return Err(refused);
        }
        apply_acl(Some(id), Path::new(&row.path), row.write, row.files)?;
        let guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let answered = pending_all.get_mut(id).is_some_and(|rows| {
            let before = rows.len();
            rows.retain(|p| !asked(p));
            rows.len() != before
        });
        // A no that landed during the walk stands, and the ACE comes back off.
        if !answered {
            drop(guard);
            settle_acl(&access, id, &row.path, row.files);
            return Err(no_row());
        }
        let entry = access.entry(id.to_string()).or_default();
        if let Some(g) = entry
            .grants
            .iter_mut()
            .find(|g| same_path(&g.path, &row.path))
        {
            g.write = row.write;
            g.files = row.files;
            g.at = now_rfc3339();
            g.by = by.to_string();
        } else {
            entry.grants.push(Grant {
                path: row.path.clone(),
                write: row.write,
                at: now_rfc3339(),
                by: by.to_string(),
                forms: Vec::new(),
                files: row.files,
                network: false,
            });
        }
        if let Some(spelled) = row.spelled {
            if entry.links.len() < MAX_GRANTS || entry.links.contains_key(&spelled) {
                entry.links.insert(spelled, row.path);
            }
        }
        self.write_access(&access)?;
        self.write_pending(&pending_all)?;
        Ok(Mutation {
            value: snapshot_of(id, &access, &pending_all),
            changed: true,
        })
    }

    /// Every row on the folder goes, as an allow takes them all: RetroArch's cores share one.
    fn deny(
        &self,
        id: &str,
        stored_path: &str,
        asked: &dyn Fn(&PendingRequest) -> bool,
    ) -> io::Result<Mutation<PluginAccessSnapshot>> {
        let _guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let found = pending_all.get_mut(id).is_some_and(|rows| {
            let before = rows.len();
            rows.retain(|p| !asked(p));
            rows.len() != before
        });
        if !found {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no pending request for that path",
            ));
        }
        let entry = access.entry(id.to_string()).or_default();
        if !entry.denied.iter().any(|d| same_path(d, stored_path)) {
            entry.denied.push(stored_path.to_string());
        }
        self.write_access(&access)?;
        self.write_pending(&pending_all)?;
        Ok(Mutation {
            value: snapshot_of(id, &access, &pending_all),
            changed: true,
        })
    }

    fn forget(&self, id: &str, stored_path: &str) -> io::Result<Mutation<PluginAccessSnapshot>> {
        let guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let pending = self.load_pending();
        let (mut changed, mut ungranted, mut files) = (false, false, false);
        let this = |g: &Grant| {
            same_path(&g.path, stored_path) || (g.network && netpath::same(&g.path, stored_path))
        };
        if let Some(entry) = access.get_mut(id) {
            let before = entry.grants.len() + entry.denied.len();
            files = entry.grants.iter().any(|g| g.files && this(g));
            // A network grant has no ACE to settle.
            ungranted = entry.grants.iter().any(|g| !g.network && this(g));
            entry.grants.retain(|g| !this(g));
            entry.denied.retain(|d| !same_path(d, stored_path));
            changed = entry.grants.len() + entry.denied.len() != before;
        }
        if changed {
            self.write_access(&access)?;
        }
        drop(guard);
        if ungranted {
            settle_acl(&access, id, stored_path, files);
        }
        Ok(Mutation {
            value: snapshot_of(id, &access, &pending),
            changed,
        })
    }

    /// Every plugin with a recorded entry or pending row.
    pub fn snapshot(&self) -> io::Result<Vec<PluginAccessSnapshot>> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let access = self.load_access()?;
        let pending = self.load_pending();
        let mut ids: Vec<String> = access
            .keys()
            .chain(pending.keys())
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        ids.sort();
        Ok(ids
            .into_iter()
            .map(|id| snapshot_of(&id, &access, &pending))
            .collect())
    }

    /// One plugin's grants, pending rows, and denials.
    pub fn snapshot_for(&self, id: &str) -> io::Result<PluginAccessSnapshot> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(snapshot_of(id, &self.load_access()?, &self.load_pending()))
    }

    /// The grants the runner binds for `id` — empty when the file is absent or unreadable. A
    /// network grant is never one: only the host reaches it ([`Self::net_grant_for`]).
    pub fn grants_for(&self, id: &str) -> Vec<Grant> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let grants = self.granted().remove(id).map(|a| a.grants);
        (grants.into_iter().flatten())
            .filter(|g| !g.network)
            .collect()
    }

    /// Every real path some sandbox binds: manifest `reads`/`writes` plus all grants, each
    /// judged on its real path by [`bind_refusal`], so a link cannot bring in `~/.ssh` and a
    /// declared write outside `/tmp` waits for its grant. A path spelled through a
    /// link adds the real directory holding that link, which bwrap follows in the runner.
    /// A root inside a plugin-writable root is dropped: that plugin could swap it for a link.
    /// A network grant and its links are no root.
    pub fn runner_roots(&self, manifests: &BTreeMap<String, PluginManifest>) -> Vec<RunnerRoot> {
        let access = {
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            self.granted()
        };
        let declared = manifests.values().flat_map(declared_entries);
        let granted = access.values().flat_map(local_grants);
        let links = access.values().flat_map(local_links);
        self.resolve_roots(declared.chain(granted), links)
    }

    /// [`Self::runner_roots`] for one plugin: what its manifest declares plus its own grants,
    /// which is what its own account or capability gets an ACE for. A network grant gets none.
    #[cfg_attr(not(windows), allow(dead_code, reason = "Windows grants per plugin"))]
    pub fn plugin_roots(&self, id: &str, manifest: &PluginManifest) -> Vec<RunnerRoot> {
        let access = {
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            self.granted()
        };
        let granted = access.get(id).into_iter().flat_map(local_grants);
        let links = access.get(id).into_iter().flat_map(local_links);
        self.resolve_roots(declared_entries(manifest).chain(granted), links)
    }

    /// What `manifest` declares, resolved as [`Self::plugin_roots`] resolves it, without grants.
    #[cfg(windows)]
    pub fn declared_roots(&self, manifest: &PluginManifest) -> Vec<RunnerRoot> {
        self.resolve_roots(declared_entries(manifest), std::iter::empty())
    }

    /// May the runner see `real`, asked for as `spelled`, by [`bind_refusal`]? A missing root is
    /// the drop-in's `-` prefix's business, and a root may be a file.
    pub(crate) fn may_bind(
        &self,
        spelled: &Path,
        real: &Path,
        write: bool,
        operator: bool,
    ) -> bool {
        let facts = PathFacts {
            is_dir: true,
            ..path_facts(real)
        };
        bind_refusal(spelled, real, write, operator, &self.policy, facts).is_none()
    }

    /// The links on the way to `spelled` when it resolves elsewhere, each a root of its own,
    /// judged as a folder would be. Each is spelled by its parent's real path, which is what a
    /// handle on the link reports: a link under a linked parent lies there.
    #[cfg(windows)]
    fn link_roots(&self, spelled: &Path, real: &Path, operator: bool) -> Vec<RunnerRoot> {
        if path_eq(real, spelled) {
            return Vec::new();
        }
        link_components(spelled)
            .into_iter()
            .map(|link| match (link.parent(), link.file_name()) {
                (Some(parent), Some(name)) => crate::hostsys::files::real(parent).join(name),
                _ => link,
            })
            .filter(|link| self.may_bind(link, link, false, operator))
            .map(|path| RunnerRoot {
                path,
                write: false,
                files: false,
                link: true,
                undecided: false,
            })
            .collect()
    }

    /// One spelled root into `roots` where it resolves ([`Self::bind_at`]), which it returns. An
    /// operator's grant is stored by its real path: one that resolves elsewhere now binds
    /// nothing and returns `None` ([`stored_real`]).
    fn bind(
        &self,
        roots: &mut Vec<RunnerRoot>,
        spelled: PathBuf,
        write: bool,
        files: bool,
        operator: bool,
    ) -> Option<PathBuf> {
        let real = match operator {
            true => stored_real(&spelled).ok()?,
            false => spelled.canonicalize().unwrap_or_else(|_| spelled.clone()),
        };
        self.bind_at(roots, spelled, real.clone(), write, files, operator);
        Some(real)
    }

    /// `spelled` into `roots` at `real`, where it resolves: its real path, the links on the way to
    /// it on Windows, and on Linux the real directory holding a link, which bwrap follows in the
    /// runner.
    fn bind_at(
        &self,
        roots: &mut Vec<RunnerRoot>,
        spelled: PathBuf,
        real: PathBuf,
        write: bool,
        files: bool,
        operator: bool,
    ) {
        if !self.may_bind(&spelled, &real, write, operator) {
            return;
        }
        #[cfg(windows)]
        roots.extend(self.link_roots(&spelled, &real, operator));
        if real != spelled {
            let holder = spelled
                .ancestors()
                .skip(1)
                .find(|a| a.canonicalize().is_ok_and(|c| c == *a));
            if let Some(dir) = holder.filter(|d| self.may_bind(d, d, false, operator)) {
                roots.push(RunnerRoot {
                    path: dir.to_path_buf(),
                    write: false,
                    files: false,
                    link: false,
                    #[cfg(windows)]
                    undecided: false,
                });
            }
        }
        roots.push(RunnerRoot {
            path: real,
            write,
            files,
            link: false,
            #[cfg(windows)]
            undecided: false,
        });
    }

    /// `(spelled, write, files, operator)` entries into the real roots a runner may see, plus
    /// the links a plugin asked through, which Windows binds as roots of their own. A manifest
    /// entry off a local disk ([`local_spelling`]) is none, and is never resolved.
    fn resolve_roots<'a>(
        &self,
        entries: impl Iterator<Item = (&'a str, bool, bool, bool)>,
        links: impl Iterator<Item = &'a str>,
    ) -> Vec<RunnerRoot> {
        let mut roots = Vec::new();
        for (p, write, files, operator) in entries {
            let spelled = home_path(p, &self.policy);
            if !operator && !local_spelling(&spelled) {
                continue;
            }
            // A pattern binds its base and each folder it names today, all by their own files;
            // the next converge sees new ones. A base that resolves elsewhere now names none.
            match pattern_of(&spelled).filter(|_| !write) {
                Some(pattern) => {
                    let base = pattern.base.clone();
                    let Some(base) = self.bind(&mut roots, base, false, true, operator) else {
                        continue;
                    };
                    for (dir, real, sure) in pattern.expand(&base) {
                        let from = roots.len();
                        self.bind_at(&mut roots, dir, real, false, true, operator);
                        #[cfg(windows)]
                        roots[from..].iter_mut().for_each(|r| r.undecided = !sure);
                        #[cfg(not(windows))]
                        let _ = (from, sure);
                    }
                }
                None => {
                    self.bind(&mut roots, spelled, write, files, operator);
                }
            }
        }
        #[cfg(windows)]
        for spelled in links.map(PathBuf::from) {
            let real = spelled.canonicalize().unwrap_or_else(|_| spelled.clone());
            roots.extend(self.link_roots(&spelled, &real, true));
        }
        #[cfg(not(windows))]
        let _ = links;
        // Strongest first, so the dedup keeps it: a write, then a tree, then a folder's own
        // files, then a link.
        let strength = |r: &RunnerRoot| match (r.write, r.files, r.link) {
            (true, _, _) => 3,
            (false, _, true) => 0,
            (false, true, false) => 1,
            (false, false, false) => 2,
        };
        roots.sort_by(|a, b| a.path.cmp(&b.path).then(strength(b).cmp(&strength(a))));
        roots.dedup_by(|later, kept| {
            let same = later.path == kept.path;
            // Kept for sure when any entry for the path is.
            #[cfg(windows)]
            if same {
                kept.undecided &= later.undecided;
            }
            same
        });
        let writable: Vec<PathBuf> = roots
            .iter()
            .filter(|r| r.write)
            .map(|r| r.path.clone())
            .collect();
        roots.retain(|r| !writable.iter().any(|w| *w != r.path && within(&r.path, w)));
        roots
    }

    /// The operator's direct grant (CLI, access page): an existing directory the host would
    /// grant on request, ACL applied before it is recorded. Re-granting updates it and makes it
    /// the operator's own, so no form's release takes it away. A pending request for the same
    /// path is answered by it.
    pub fn grant(&self, id: &str, dir: &Path, write: bool, by: &str) -> io::Result<Vec<Grant>> {
        self.record(id, dir, write, by, None)
    }

    /// A grant a plugin form hands over: `form` joins the grant's holders and never narrows
    /// what is there. A new grant is `by: "form"` and goes with its last holder.
    pub fn hand(&self, id: &str, dir: &Path, write: bool, form: &str) -> io::Result<Vec<Grant>> {
        self.record(id, dir, write, BY_FORM, Some(form))
    }

    /// `form` now hands over only `keep`; it lets go of every other grant it holds. A grant
    /// only forms made goes with its last holder, and the operator's own grant stays. A kept
    /// file keeps its folder's grant.
    pub fn release(
        &self,
        id: &str,
        form: &str,
        keep: &[String],
    ) -> io::Result<Mutation<Vec<Grant>>> {
        let guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let held = access.get(id).cloned().unwrap_or_default();
        // A network path is kept by its spelling and its folder's, never stat'ed.
        let kept: Vec<String> = (keep.iter())
            .flat_map(|p| match self.net_spelled(p, &held, &[]) {
                Some(unc) => {
                    let folder = unc.rsplit_once('\\').map(|(dir, _)| dir.to_string());
                    [Some(unc), folder].into_iter().flatten().collect()
                }
                None => grant_keys(Path::new(p)),
            })
            .collect();
        let Some(entry) = access.get_mut(id) else {
            return Ok(Mutation {
                value: Vec::new(),
                changed: false,
            });
        };
        let mut changed = false;
        let mut gone = Vec::new();
        let kept_grant = |g: &Grant| {
            (kept.iter()).any(|k| same_path(k, &g.path) || (g.network && netpath::same(k, &g.path)))
        };
        entry.grants.retain_mut(|g| {
            if !g.forms.iter().any(|f| f == form) || kept_grant(g) {
                return true;
            }
            g.forms.retain(|f| f != form);
            changed = true;
            let last = g.forms.is_empty() && g.by == BY_FORM;
            // A network grant has no ACE to settle.
            if last && !g.network {
                gone.push((g.path.clone(), g.files));
            }
            !last
        });
        let grants = entry.grants.clone();
        if changed {
            self.write_access(&access)?;
            drop(guard);
            for (path, files) in &gone {
                settle_acl(&access, id, path, *files);
            }
        }
        Ok(Mutation {
            value: grants,
            changed,
        })
    }

    /// A network folder goes to [`Self::store_net`] before anything here stats it. A form's
    /// folder is judged as named: where a pending row says it leads is no yes for that place.
    /// The grant lands where [`Self::trusted_real`] resolves `dir`; a path through a link a
    /// plugin or another account can change grants nothing (`untrusted_link`).
    fn record(
        &self,
        id: &str,
        dir: &Path,
        write: bool,
        by: &str,
        form: Option<&str>,
    ) -> io::Result<Vec<Grant>> {
        let raw = dir.to_string_lossy();
        let entry = self.granted().remove(id).unwrap_or_default();
        let pending = match form {
            Some(_) => Vec::new(),
            None => self.load_pending().remove(id).unwrap_or_default(),
        };
        match self.net_class(&raw, &entry, &pending) {
            Class::Local => {}
            Class::Unknown => return Err(io::Error::other(NetRefusal::SignedOut)),
            Class::Network(unc) => {
                let spelled = netpath::spelled(&raw).filter(|s| !netpath::same(s, &unc));
                let access = self.store_net(id, &unc, spelled.as_deref(), write, by, form, None)?;
                return Ok(access.get(id).map(|e| e.grants.clone()).unwrap_or_default());
            }
        }
        // First, so a seat host says nothing of a folder its account can't see.
        if let Some(refused) = seat_refusal(dir) {
            return Err(refused);
        }
        if !dir.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("'{}' is not a directory", dir.display()),
            ));
        }
        let canonical = match self.trusted_real(dir) {
            Trusted::Real(real) => real,
            Trusted::Missing => {
                let why = format!("resolve {}", dir.display());
                return Err(io::Error::new(io::ErrorKind::NotFound, why));
            }
            Trusted::Crossed(_) => return Err(untrusted_link(dir)),
        };
        let facts = path_facts(&canonical);
        if let Some(rule) = refusal_rule(&canonical, &canonical, write, true, &self.policy, facts) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("'{}' can't be granted ({rule})", canonical.display()),
            ));
        }
        if let Some(refused) = seat_refusal(&canonical) {
            return Err(refused);
        }
        let path = canonical.to_string_lossy().into_owned();
        let write = {
            let _guard = self.exclusive()?;
            let access = self.load_access()?;
            let grants = access.get(id).map_or(&[][..], |e| &e.grants);
            let existing = grants.iter().find(|g| same_path(&g.path, &path));
            // Cap before ACL: a refused grant must not leave an ACE on the directory.
            if existing.is_none() && grants.len() >= MAX_GRANTS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the grant limit is reached",
                ));
            }
            match (existing, form) {
                (Some(g), Some(_)) => write || g.write,
                _ => write,
            }
        };
        apply_acl(Some(id), &canonical, write, false)?;
        let _guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let entry = access.entry(id.to_string()).or_default();
        let existing = entry.grants.iter().position(|g| same_path(&g.path, &path));
        match (existing, form) {
            (Some(i), Some(form)) => {
                let g = &mut entry.grants[i];
                g.write = write;
                g.files = false;
                if !g.forms.iter().any(|f| f == form) {
                    g.forms.push(form.to_string());
                }
            }
            (Some(i), None) => {
                let g = &mut entry.grants[i];
                g.write = write;
                g.files = false;
                g.at = now_rfc3339();
                g.by = by.to_string();
            }
            (None, _) => entry.grants.push(Grant {
                path: path.clone(),
                write,
                at: now_rfc3339(),
                by: by.to_string(),
                forms: form.map(|f| vec![f.to_string()]).unwrap_or_default(),
                files: false,
                network: false,
            }),
        }
        let grants = entry.grants.clone();
        self.write_access(&access)?;
        let mut pending = self.load_pending();
        if let Some(rows) = pending.get_mut(id) {
            let before = rows.len();
            rows.retain(|p| !same_path(&p.path, &path));
            if rows.len() != before {
                self.write_pending(&pending)?;
            }
        }
        Ok(grants)
    }

    /// Grant network folder `unc` once a probe as the desk user finds it, at the UNC path it
    /// resolves to, with `spelled` as its link. No ACE and no seat check: the host alone reaches
    /// it. With `asked`, a pending row must still match once the probe is back, so a no given
    /// meanwhile stands; without, the grant answers the rows on its folder. Records as
    /// [`Self::record`] does for a form, and as `allow` does without.
    ///
    /// A row or a form's folder that resolves to another path grants nothing: its row comes back
    /// naming where it leads, asked for as `spelled` or `unc`, for another yes. The operator's
    /// own grant goes where the name they typed leads.
    #[allow(clippy::too_many_arguments)]
    fn store_net(
        &self,
        id: &str,
        unc: &str,
        spelled: Option<&str>,
        write: bool,
        by: &str,
        form: Option<&str>,
        asked: Option<&dyn Fn(&PendingRequest) -> bool>,
    ) -> io::Result<BTreeMap<String, PluginAccess>> {
        let net = (self.net.as_ref()).ok_or_else(|| io::Error::other("no network folders here"))?;
        let refused = |path: &str| {
            let rule = netpath::refusal(path, path, &net.computer())?;
            let why = format!("'{path}' can't be granted ({rule})");
            Some(io::Error::new(io::ErrorKind::InvalidInput, why))
        };
        if let Some(e) = refused(unc) {
            return Err(e);
        }
        let path = probe_net(net, unc)?;
        if let Some(e) = refused(&path) {
            return Err(e);
        }
        let _guard = self.exclusive()?;
        let mut access = self.load_access()?;
        let mut pending_all = self.load_pending();
        let this = |p: &PendingRequest| match asked {
            Some(asked) => asked(p),
            None => p.network && (netpath::same(&p.path, unc) || netpath::same(&p.path, &path)),
        };
        if (asked.is_some() || form.is_some()) && !netpath::same(unc, &path) {
            let rows = pending_all.entry(id.to_string()).or_default();
            let at = rows.iter().position(&this);
            if at.is_none() && (asked.is_some() || rows.len() >= MAX_PENDING) {
                let why = match asked {
                    Some(_) => (io::ErrorKind::NotFound, "no pending request for that path"),
                    None => (io::ErrorKind::InvalidInput, "the pending limit is reached"),
                };
                return Err(io::Error::new(why.0, why.1));
            }
            let gone = |p: &PendingRequest| this(p) || (p.network && netpath::same(&p.path, &path));
            let row = PendingRequest {
                path: path.clone(),
                write: write || rows.iter().any(|p| gone(p) && p.write),
                reason: at.and_then(|i| rows[i].reason.clone()),
                at: now_rfc3339(),
                emulator: None,
                core: None,
                saves: false,
                files: false,
                spelled: Some(spelled.unwrap_or(unc).to_string()),
                port: None,
                listening: None,
                listener: None,
                network: true,
            };
            rows.retain(|p| !gone(p));
            rows.insert(at.unwrap_or(rows.len()).min(rows.len()), row);
            self.write_pending(&pending_all)?;
            return Ok(access);
        }
        let answered = pending_all.get_mut(id).is_some_and(|rows| {
            let before = rows.len();
            rows.retain(|p| !this(p));
            rows.len() != before
        });
        if asked.is_some() && !answered {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no pending request for that path",
            ));
        }
        let entry = access.entry(id.to_string()).or_default();
        let existing =
            (entry.grants.iter()).position(|g| g.network && netpath::same(&g.path, &path));
        if existing.is_none() && entry.grants.len() >= MAX_GRANTS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the grant limit is reached",
            ));
        }
        match (existing, form) {
            (Some(i), Some(form)) => {
                let g = &mut entry.grants[i];
                g.write |= write;
                if !g.forms.iter().any(|f| f == form) {
                    g.forms.push(form.to_string());
                }
            }
            (Some(i), None) => {
                let g = &mut entry.grants[i];
                (g.write, g.at, g.by) = (write, now_rfc3339(), by.to_string());
            }
            (None, _) => entry.grants.push(Grant {
                path: path.clone(),
                write,
                at: now_rfc3339(),
                by: by.to_string(),
                forms: form.map(|f| vec![f.to_string()]).unwrap_or_default(),
                files: false,
                network: true,
            }),
        }
        // Each spelling that isn't the stored path stands for it: a drive letter, and a UNC path
        // the share resolved elsewhere (a DFS name).
        let resolved_from = (!netpath::same(unc, &path)).then_some(unc);
        for from in spelled.into_iter().chain(resolved_from) {
            if entry.links.len() < MAX_GRANTS || entry.links.contains_key(from) {
                entry.links.insert(from.to_string(), path.clone());
            }
        }
        self.write_access(&access)?;
        if answered {
            pending_all.retain(|_, rows| !rows.is_empty());
            self.write_pending(&pending_all)?;
        }
        Ok(access)
    }

    /// Remove a grant by the path [`Self::stored_key`] names, so the grant of an unplugged
    /// drive, or of a folder swapped for a link, still comes off, and never the grant the link
    /// leads to. A no-op revoke writes nothing. A network grant has no ACE to settle.
    pub fn revoke(&self, id: &str, path: &Path) -> io::Result<Vec<Grant>> {
        let raw = path.to_string_lossy();
        let net = self.net_key(id, &raw);
        let guard = self.exclusive()?;
        let stored = net.or_else(|| self.stored_key(id, &raw)).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path must be absolute with no '..' component",
            )
        })?;
        let mut access = self.load_access()?;
        let this = |g: &Grant| {
            same_path(&g.path, &stored) || (g.network && netpath::same(&g.path, &stored))
        };
        let (mut changed, mut files, mut local) = (false, false, false);
        let grants = match access.get_mut(id) {
            Some(entry) => {
                let before = entry.grants.len();
                files = entry.grants.iter().any(|g| g.files && this(g));
                local = entry.grants.iter().any(|g| !g.network && this(g));
                entry.grants.retain(|g| !this(g));
                changed = entry.grants.len() != before;
                entry.grants.clone()
            }
            None => Vec::new(),
        };
        if changed {
            self.write_access(&access)?;
            drop(guard);
            if local {
                settle_acl(&access, id, &stored, files);
            }
        }
        Ok(grants)
    }
}

/// Seed the directory-bound grants file from the pre-directory location. The old copy stays as
/// rollback data. Two stats when there is nothing to move: `open` runs on every launch check.
fn migrate_grants(config_dir: &Path, runner_dir: &Path) -> io::Result<()> {
    let target = runner_dir.join(GRANTS_FILE);
    let legacy = config_dir.join(GRANTS_FILE);
    if target.exists() || !legacy.exists() {
        return Ok(());
    }
    prepare_runner_dir(runner_dir)?;
    replace(&target, &std::fs::read(legacy)?)
}

/// Harden the runner directory, then hand the Windows runner its read ACE back.
fn prepare_runner_dir(dir: &Path) -> io::Result<()> {
    pf_paths::create_private_dir(dir)?;
    crate::plugins::converge_runner_data_dir(dir).map_err(to_io)
}

/// Where a path leads for a grant ([`AccessStore::trusted_real`]).
enum Trusted {
    /// Every link on the way was followed: the canonical path.
    Real(PathBuf),
    /// Some part of it does not exist.
    Missing,
    /// A link on the way is, or sits in, a folder a plugin or another account writes. Holds the
    /// path resolved up to that folder or link, and as spelled from there on.
    Crossed(PathBuf),
}

/// One entry on a walk, never what a link there leads to: who it is, whether it is a link, and
/// on Windows its long name.
struct Entry {
    id: EntryId,
    link: bool,
    name: Option<std::ffi::OsString>,
}

/// Unix knows an entry by device and inode.
#[cfg(unix)]
type EntryId = (u64, u64);

/// Windows knows an entry by its own final path, folded ([`windows_path`]): an 8.3 name and
/// every case of a name lead to one.
#[cfg(windows)]
type EntryId = String;

/// The entry at `p`, or with `follow` the one a link there leads to.
#[cfg(unix)]
fn entry_at(p: &Path, follow: bool) -> io::Result<Entry> {
    use std::os::unix::fs::MetadataExt;
    let m = match follow {
        true => std::fs::metadata(p)?,
        false => std::fs::symlink_metadata(p)?,
    };
    Ok(Entry {
        id: (m.dev(), m.ino()),
        link: m.file_type().is_symlink(),
        name: None,
    })
}

#[cfg(windows)]
fn entry_at(p: &Path, follow: bool) -> io::Result<Entry> {
    use ::windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    use std::os::windows::fs::OpenOptionsExt;
    let flags = match follow {
        true => FILE_FLAG_BACKUP_SEMANTICS,
        false => FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
    };
    // No data access: the open meets no sharing violation.
    let f = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(flags.0)
        .open(p)?;
    let link = f.metadata()?.file_type().is_symlink();
    let real = crate::hostsys::files::final_path_of(&f).unwrap_or_else(|| p.to_path_buf());
    Ok(Entry {
        id: windows_path(&real),
        link,
        name: real.file_name().map(Into::into),
    })
}

/// `p`'s root (a drive and its root on Windows) and its names, `..` kept. Empty for a relative
/// path.
fn split_root(p: &Path) -> (PathBuf, Vec<std::ffi::OsString>) {
    let (mut root, mut names) = (PathBuf::new(), Vec::new());
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => root.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir | Component::Normal(_) => names.push(c.as_os_str().into()),
        }
    }
    (root, names)
}

/// Each name a walk passed below a written folder: as given, and as found there.
type Below = Vec<(std::ffi::OsString, std::ffi::OsString)>;

/// A [`Trusted::Crossed`] for `p`: the real path of the written folder the walk stood in (or of
/// `at`, the folder holding the link), then the names below it and `rest` as given.
fn crossed(
    p: &Path,
    at: &Path,
    inside: Option<&(PathBuf, Below)>,
    rest: &std::collections::VecDeque<std::ffi::OsString>,
) -> Trusted {
    let (from, below) = match inside {
        Some((walked, below)) => (walked.as_path(), below.as_slice()),
        None => (at, &[][..]),
    };
    let given = below.iter().map(|(given, _)| given).chain(rest);
    let key = from
        .canonicalize()
        .map(|real| given.fold(real, |k, n| k.join(n)));
    Trusted::Crossed(key.unwrap_or_else(|_| p.to_path_buf()))
}

/// Whether `real` is `root` with the names `below` found: `root`'s bytes alike, and the names
/// in any case where `root`'s volume folds case ([`folds_case`]). Windows compares as
/// [`path_eq`] does.
fn below_as_walked(real: &Path, root: &Path, below: &Below) -> bool {
    let expected = (below.iter()).fold(root.to_path_buf(), |p, (_, found)| p.join(found));
    #[cfg(target_os = "macos")]
    if let (Ok(have), Ok(want)) = (real.strip_prefix(root), expected.strip_prefix(root)) {
        if folds_case(root) {
            let fold = |p: &Path| p.to_string_lossy().to_lowercase();
            return fold(have) == fold(want);
        }
    }
    path_eq(real, &expected)
}

/// Whether `dir` spelled with its ASCII case swapped is the same entry: macOS's default APFS.
#[cfg(target_os = "macos")]
fn folds_case(dir: &Path) -> bool {
    let text = dir.to_string_lossy();
    let swapped: String = (text.chars())
        .map(|c| match c.is_ascii_lowercase() {
            true => c.to_ascii_uppercase(),
            false => c.to_ascii_lowercase(),
        })
        .collect();
    swapped != text
        && matches!(
            (entry_at(dir, false), entry_at(Path::new(&swapped), false)),
            (Ok(a), Ok(b)) if a.id == b.id
        )
}

/// The refusal of a grant through a link a plugin or another account can change, shaped as
/// [`refusal_rule`]'s are.
fn untrusted_link(p: &Path) -> io::Error {
    let why = format!("'{}' can't be granted (untrusted_link)", p.display());
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

impl AccessStore {
    /// Folders a plugin or another account may have put a link in: [`PathPolicy::shared`] and
    /// every plugin's write grant. A grant counts by its own entry, so one swapped for a link
    /// names that link.
    fn written(&self) -> Vec<EntryId> {
        let grants = self.granted().into_values().flat_map(|a| a.grants);
        let own = (grants.filter(|g| g.write && !g.network))
            .filter_map(|g| entry_at(&home_path(&g.path, &self.policy), false).ok());
        let shared = (self.policy.shared.iter()).filter_map(|p| entry_at(p, true).ok());
        own.chain(shared).map(|e| e.id).collect()
    }

    /// Where `p` leads, judged as the plugin runner judges a bind (`followTrusted` in
    /// sdk/src/sandbox.ts): through no link that is, or sits in, a folder [`Self::written`]
    /// names, since whoever writes there chose its target. A link's `..` steps back from the
    /// folder the link sits in, as the kernel's does; a `..` below a written folder crosses.
    /// More than 40 links is a loop. Below a written folder the end must be that folder's real
    /// path plus the names found on the way ([`below_as_walked`]), else a link came in meanwhile.
    fn trusted_real(&self, p: &Path) -> Trusted {
        let written = self.written();
        let (mut at, names) = split_root(p);
        if !p.has_root() {
            return Trusted::Missing;
        }
        let mut rest: std::collections::VecDeque<_> = names.into();
        let mut inside: Option<(PathBuf, Below)> = None;
        let mut last: Option<EntryId> = None;
        let mut links = 0;
        while let Some(name) = rest.front().cloned() {
            if name == ".." {
                if inside.is_some() {
                    return crossed(p, &at, inside.as_ref(), &rest);
                }
                at.pop();
                last = None;
                rest.pop_front();
                continue;
            }
            let next = at.join(&name);
            let Ok(entry) = entry_at(&next, false) else {
                break;
            };
            if entry.link {
                if inside.is_some() || written.contains(&entry.id) {
                    return crossed(p, &at, inside.as_ref(), &rest);
                }
                links += 1;
                let Some(to) = (links <= 40)
                    .then(|| std::fs::read_link(&next).ok())
                    .flatten()
                else {
                    return Trusted::Missing;
                };
                let (root, names) = split_root(&to);
                if !root.as_os_str().is_empty() {
                    (at, last) = (root, None);
                }
                rest.pop_front();
                names.into_iter().rev().for_each(|n| rest.push_front(n));
                continue;
            }
            match &mut inside {
                Some((_, below)) => below.push((name.clone(), entry.name.unwrap_or(name))),
                None if written.contains(&entry.id) => inside = Some((next.clone(), Vec::new())),
                None => {}
            }
            last = Some(entry.id);
            at = next;
            rest.pop_front();
        }
        if rest.iter().any(|n| n == "..") {
            return Trusted::Missing;
        }
        let Ok(real) = at.canonicalize() else {
            return Trusted::Missing;
        };
        // The entry the walk ended on, still where the walk found it.
        let moved =
            last.is_some_and(|last| entry_at(&real, false).ok().map(|e| e.id) != Some(last));
        let swapped = (inside.as_ref()).is_some_and(|(walked, below)| {
            !(walked.canonicalize()).is_ok_and(|root| below_as_walked(&real, &root, below))
        });
        if moved || swapped {
            return crossed(p, &at, inside.as_ref(), &rest);
        }
        match rest.is_empty() {
            true => Trusted::Real(real),
            false => Trusted::Missing,
        }
    }

    /// `path` as the files record it: [`Self::trusted_real`]'s canonical path, or as spelled
    /// when part of it doesn't exist, so a decision can still name an unplugged drive. A path
    /// through a link a plugin or another account can change is named as spelled below the
    /// folder that link sits in, or as `path` when that spelling has a `..`. `None` for a
    /// relative path, or one with a `..` that names no real folder.
    fn resolve_stored(&self, path: &str) -> Option<String> {
        let p = Path::new(path);
        let dotted = |p: &Path| p.components().any(|c| matches!(c, Component::ParentDir));
        let key = match self.trusted_real(p) {
            Trusted::Real(real) => real,
            Trusted::Crossed(key) if !dotted(&key) => key,
            Trusted::Crossed(_) | Trusted::Missing if p.is_absolute() && !dotted(p) => {
                p.to_path_buf()
            }
            Trusted::Crossed(_) | Trusted::Missing => return None,
        };
        Some(key.to_string_lossy().into_owned())
    }

    /// The key a decision or a revoke on `path` names: the grant, denial or pending row of `id`
    /// stored under `path` itself, else [`Self::resolve_stored`]. A stored folder swapped for a
    /// link to another grant names its own entry, never the other grant. A port row's
    /// `host:port` is no absolute path, so it never answers here.
    fn stored_key(&self, id: &str, path: &str) -> Option<String> {
        let p = Path::new(path);
        if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
            return self.resolve_stored(path);
        }
        let access = self.load_access().unwrap_or_default();
        let pending = self.load_pending();
        let entry = access.get(id);
        let grants = entry
            .into_iter()
            .flat_map(|e| e.grants.iter().map(|g| &g.path));
        let denied = entry.into_iter().flat_map(|e| &e.denied);
        let rows = pending.get(id).into_iter().flatten().map(|r| &r.path);
        let held = grants
            .chain(denied)
            .chain(rows)
            .find(|p| same_path(p, path));
        held.cloned().or_else(|| self.resolve_stored(path))
    }

    /// Where a new grant on `p` lands: [`Self::trusted_real`]'s canonical path, or `p` as spelled
    /// when part of it doesn't exist. A path through a link a plugin or another account can
    /// change is refused ([`untrusted_link`]).
    fn grant_path(&self, p: &Path) -> io::Result<PathBuf> {
        match self.trusted_real(p) {
            Trusted::Real(real) => Ok(real),
            Trusted::Missing => Ok(p.to_path_buf()),
            Trusted::Crossed(_) => Err(untrusted_link(p)),
        }
    }
}

/// The grants a handed path may stand on: its own, and its folder's for a file. A path that no
/// longer resolves keeps both, so a deleted file never costs the folder it comes back to. A
/// path off a local disk is kept as written and never resolved.
fn grant_keys(p: &Path) -> Vec<String> {
    if !local_spelling(p) {
        return vec![p.to_string_lossy().into_owned()];
    }
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let own = real(p);
    let folder = (own.is_file() || !own.exists())
        .then(|| own.parent().map(real))
        .flatten();
    [Some(own), folder]
        .into_iter()
        .flatten()
        .map(|k| k.to_string_lossy().into_owned())
        .collect()
}

/// A manifest's roots as [`AccessStore::resolve_roots`] takes them.
fn declared_entries(m: &PluginManifest) -> impl Iterator<Item = (&str, bool, bool, bool)> {
    let reads = m.reads.iter().map(|p| (p.as_str(), false, false, false));
    let files = m.files.iter().map(|p| (p.as_str(), false, true, false));
    let writes = m.writes.iter().map(|p| (p.as_str(), true, false, false));
    reads.chain(files).chain(writes)
}

fn grant_entry(g: &Grant) -> (&str, bool, bool, bool) {
    (g.path.as_str(), g.write, g.files, true)
}

/// `a`'s grants a runner binds, as [`AccessStore::resolve_roots`] takes them: no network grant.
fn local_grants(a: &PluginAccess) -> impl Iterator<Item = (&str, bool, bool, bool)> + '_ {
    a.grants.iter().filter(|g| !g.network).map(grant_entry)
}

/// `a`'s links a runner binds. A network folder's link targets its plain UNC spelling, which no
/// local link does: those are canonical.
fn local_links(a: &PluginAccess) -> impl Iterator<Item = &str> + '_ {
    (a.links.iter())
        .filter(|(_, to)| netpath::unc(to).as_deref() != Some(to.as_str()))
        .map(|(from, _)| from.as_str())
}

fn snapshot_of(
    id: &str,
    access: &BTreeMap<String, PluginAccess>,
    pending: &BTreeMap<String, Vec<PendingRequest>>,
) -> PluginAccessSnapshot {
    let entry = access.get(id).cloned().unwrap_or_default();
    PluginAccessSnapshot {
        plugin: id.to_string(),
        grants: entry.grants,
        pending: pending.get(id).cloned().unwrap_or_default(),
        denied: entry.denied,
        ports: entry.ports,
        denied_ports: entry.denied_ports,
        walks: walks::of(id),
        failed: walks::failures_of(id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::abs;

    /// A pattern's folders are listed through the seat's hand, so a Windows seat host names only
    /// what the seat's account can list.
    #[test]
    fn a_pattern_lists_its_folders_through_the_seat_s_hand() {
        let base = crate::test_support::tempdir().unwrap();
        for dir in ["a/covers", "b"] {
            std::fs::create_dir_all(base.path().join(dir)).unwrap();
        }
        let pattern = pattern_of(&base.path().join("*").join("covers")).expect("a pattern");
        let before = crate::plugins::SEAT_HAND.with(std::cell::Cell::get);
        let covers = base.path().join("a").join("covers");
        let real = covers.canonicalize().unwrap();
        let base_real = base.path().canonicalize().unwrap();
        assert_eq!(pattern.expand(&base_real), [(covers, real, true)]);
        assert_eq!(
            crate::plugins::SEAT_HAND.with(std::cell::Cell::get),
            before + 1
        );
    }

    /// A named folder inside its pattern's base is followed without asking who owns the way
    /// there; one outside asks, and nobody knowing yet is no answer.
    #[test]
    fn a_named_folder_outside_its_base_asks_who_owns_the_links() {
        let base = Path::new("/games");
        let ask = |answer: Option<bool>| move || answer;
        assert_eq!(
            follows(Path::new("/games/a"), base, || unreachable!()),
            Some(true)
        );
        let out = Path::new("/elsewhere/a");
        assert_eq!(follows(out, base, ask(Some(true))), Some(true));
        assert_eq!(follows(out, base, ask(Some(false))), Some(false));
        assert_eq!(follows(out, base, ask(None)), None);
    }

    /// A folder a pattern names through a link is acted on by its real path, after the base.
    #[cfg(unix)]
    #[test]
    fn a_pattern_folder_through_a_link_is_acted_on_by_its_real_path() {
        let tmp = crate::test_support::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (base, elsewhere) = (root.join("base"), root.join("elsewhere"));
        std::fs::create_dir_all(base.join("plain")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, base.join("linked")).unwrap();
        let mut seen = Vec::new();
        each_named(&base.join("*"), &mut |d| {
            seen.push(d.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [base.clone(), elsewhere, base.join("plain")]);
    }

    /// A granted folder renamed away and replaced by a junction binds nothing, and an allow or
    /// a revoke on it fails: the grant names the folder judged when it was given.
    #[cfg(windows)]
    #[test]
    fn a_granted_folder_swapped_for_a_junction_binds_nothing() {
        let f = fixture();
        let plain = |p: &Path| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"));
        let games = f.dir("data/games");
        let other = f.dir("data/other");
        f.store().grant("demo", &games, false, "cli").unwrap();
        std::fs::rename(&games, f.dir("data").join("games.old")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(plain(&games))
            .arg(plain(&other))
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let roots = f.store().runner_roots(&BTreeMap::new());
        let named = |p: &Path| roots.iter().any(|r| path_eq(&r.path, p));
        assert!(!named(&games) && !named(&other), "{roots:?}");
        assert!(each_named(&games, &mut |_| Ok(())).is_err());
    }

    /// A pattern follows a link that stays in its base, or one an administrator owns, but not
    /// one that leads out and that another account owns. Makes junctions and sets an owner, so
    /// an elevated `--ignored` run.
    #[cfg(windows)]
    #[test]
    #[ignore = "sets an owner; run elevated on a Windows box"]
    fn a_pattern_follows_only_links_it_can_vouch_for() {
        let tmp = crate::test_support::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let plain = |p: &Path| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"));
        let (base, out) = (plain(&root.join("base")), plain(&root.join("out")));
        std::fs::create_dir_all(base.join("x")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let cmd = |program: &str, args: &[&std::ffi::OsStr]| {
            let ran = std::process::Command::new(program)
                .args(args)
                .output()
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
        };
        let junction = |name: &str, target: &Path| {
            let link = base.join(name);
            cmd(
                "cmd",
                &[
                    "/C".as_ref(),
                    "mklink".as_ref(),
                    "/J".as_ref(),
                    link.as_ref(),
                    target.as_ref(),
                ],
            );
        };
        junction("in", &base.join("x"));
        junction("out_admin", &out);
        junction("out_users", &out);
        let users = base.join("out_users");
        cmd(
            "icacls",
            &[
                users.as_ref(),
                "/setowner".as_ref(),
                "*S-1-5-32-545".as_ref(),
                "/L".as_ref(),
            ],
        );
        let pattern = pattern_of(&base.join("*")).expect("a pattern");
        let named: Vec<(String, bool)> = (pattern.expand(&root.join("base")).into_iter())
            .map(|(spelled, _, sure)| {
                (
                    spelled.file_name().unwrap().to_string_lossy().into_owned(),
                    sure,
                )
            })
            .collect();
        let want = [("in", true), ("out_admin", true), ("x", true)];
        assert_eq!(named, want.map(|(n, sure)| (n.to_string(), sure)));
    }

    /// A sandboxed view of the host: temp home/config/runtime so the real ones never match.
    struct Fixture {
        _tmp: tempfile::TempDir,
        store_dir: PathBuf,
        policy: PathPolicy,
    }

    fn fixture() -> Fixture {
        let tmp = crate::test_support::tempdir().unwrap();
        // Canonicalize once: on macOS `/tmp` is a link to `/private/tmp`, and the policy
        // compares canonical paths.
        let root = tmp.path().canonicalize().unwrap();
        for d in ["home", "config", "runtime", "store", "home/.config", "tmp"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        Fixture {
            store_dir: root.join("store"),
            policy: PathPolicy {
                home: root.join("home"),
                config_dir: root.join("config"),
                runtime_dir: Some(root.join("runtime")),
                tmp: root.join("tmp"),
                shared: vec![root.join("tmp")],
            },
            _tmp: tmp,
        }
    }

    impl Fixture {
        fn store(&self) -> AccessStore {
            AccessStore::open_with(self.store_dir.clone(), self.policy.clone())
        }
        fn dir(&self, rel: &str) -> PathBuf {
            let p = self
                .store_dir
                .parent()
                .unwrap()
                .join(rel)
                .canonicalize()
                .unwrap_or_else(|_| self.store_dir.parent().unwrap().join(rel));
            std::fs::create_dir_all(&p).unwrap();
            p.canonicalize().unwrap()
        }
        fn request(&self, raw: &str) -> String {
            self.request_w(raw, false)
        }
        fn request_w(&self, raw: &str, write: bool) -> String {
            self.store()
                .request("demo", &[(raw.to_string(), write)], Some("needs it".into()))
                .unwrap()
                .value
                .remove(0)
                .outcome
        }
    }

    #[test]
    fn shape_rules_refuse_before_the_filesystem() {
        let f = fixture();
        assert_eq!(f.request("relative/dir"), "refused:not_absolute");
        assert_eq!(f.request(&abs("/tmp/../etc")), "refused:parent_traversal");
        let long = abs(&format!("/{}", "x".repeat(MAX_PATH)));
        assert_eq!(f.request(&long), "refused:too_long");
        assert_eq!(
            f.request(&abs("/definitely/missing/punktfunk-test")),
            "refused:not_directory"
        );
        let file = f._tmp.path().join("a-file");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(f.request(file.to_str().unwrap()), "refused:not_directory");
    }

    /// Fedora Atomic spells `$HOME` under `/home`, a link to `/var/home`, while a request only
    /// ever arrives canonical. The rules must still see the home and its `.ssh`.
    #[cfg(unix)]
    #[test]
    fn a_home_behind_a_link_keeps_its_refusals() {
        let f = fixture();
        let root = f.policy.home.parent().unwrap().to_path_buf();
        let real = root.join("var/home/u");
        std::fs::create_dir_all(real.join(".ssh")).unwrap();
        std::fs::create_dir_all(real.join("Games")).unwrap();
        std::os::unix::fs::symlink(root.join("var/home"), root.join("linkhome")).unwrap();
        let policy =
            PathPolicy::resolved(root.join("linkhome/u"), f.policy.config_dir.clone(), None);
        let store = AccessStore::open_with(f.store_dir.clone(), policy);
        let ask = |p: &Path| {
            store
                .request("demo", &[(p.to_string_lossy().into_owned(), false)], None)
                .unwrap()
                .value
                .remove(0)
                .outcome
        };
        assert_eq!(ask(&real), "refused:broad_root");
        assert_eq!(ask(&real.join(".ssh")), "refused:protected_path");
        assert_eq!(ask(&real.join("Games")), "pending");
    }

    /// An emulator row is stored before its install makes the folder. Behind a linked home the
    /// folder then resolves to the other spelling; the yes still finds the row and grants that.
    #[cfg(unix)]
    #[test]
    fn an_install_row_answers_once_its_folder_resolves_behind_a_link() {
        let f = fixture();
        let root = f.policy.home.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(root.join("var/home/u/.local/share")).unwrap();
        std::os::unix::fs::symlink(root.join("var/home"), root.join("linkhome")).unwrap();
        let app = root.join("linkhome/u/.local/share/punktfunk/emulators/azahar/app");
        let store = f.store();
        store
            .request_emulator("demo", "azahar", false, &app, None)
            .unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let snap = store
            .decide("demo", &app.to_string_lossy(), Decision::Allow, "console")
            .unwrap()
            .value;
        assert!(snap.pending.is_empty());
        let real = app.canonicalize().unwrap();
        assert_eq!(snap.grants[0].path, real.to_string_lossy());
        // The grant answers while the emulator is there, and a removed one is asked for again.
        let ask = |installed| {
            let asked = store.request_emulator("demo", "azahar", installed, &app, None);
            asked.unwrap().value.outcome
        };
        assert_eq!(
            (ask(true), ask(false)),
            ("granted".into(), "pending".into())
        );
        let core = store.request_core("demo", "snes9x", &app, None).unwrap();
        assert_eq!(core.value.outcome, "pending");
    }

    /// One emulator asked for under both spellings of a linked home is one row, and a second
    /// row a store kept from before goes on the next ask.
    #[cfg(unix)]
    #[test]
    fn an_install_asked_under_two_spellings_of_its_home_is_one_row() {
        let f = fixture();
        let root = f.policy.home.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(root.join("var/home/u/.local/share")).unwrap();
        std::os::unix::fs::symlink(root.join("var/home"), root.join("linkhome")).unwrap();
        let tail = "u/.local/share/punktfunk/emulators/cemu/app";
        let (linked, real) = (
            root.join("linkhome").join(tail),
            root.join("var/home").join(tail),
        );
        let store = f.store();
        let ask = |p: &Path| {
            let asked = store.request_emulator("demo", "cemu", false, p, None);
            asked.unwrap()
        };
        assert!(ask(&linked).changed);
        let again = ask(&real);
        assert_eq!(
            (again.value.outcome.as_str(), again.changed),
            ("pending", false)
        );
        assert_eq!(store.snapshot_for("demo").unwrap().pending.len(), 1);
        // A store from before kept the other spelling as its own row.
        let mut kept = store.load_pending();
        let mut twin = kept["demo"][0].clone();
        twin.path = linked.to_string_lossy().into_owned();
        kept.get_mut("demo").unwrap().push(twin);
        store.write_pending(&kept).unwrap();
        assert!(ask(&real).changed);
        assert_eq!(store.snapshot_for("demo").unwrap().pending.len(), 1);
    }

    #[test]
    fn broad_and_protected_roots_are_refused() {
        let f = fixture();
        assert_eq!(f.request(&abs("/")), "refused:broad_root");
        let home = f.policy.home.to_str().unwrap().to_string();
        assert_eq!(f.request(&home), "refused:broad_root");
        // An ancestor of home is as broad as home itself.
        let ancestor = f
            .policy
            .home
            .parent()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(f.request(&ancestor), "refused:broad_root");
        let cfg_parent = f
            .policy
            .config_dir
            .parent()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(f.request(&cfg_parent), "refused:broad_root");
        // The config dir itself is broad_root; only inside it is protected.
        assert_eq!(
            f.request(f.policy.config_dir.to_str().unwrap()),
            "refused:broad_root"
        );
        let inside_cfg = f.dir("config/nested");
        assert_eq!(
            f.request(inside_cfg.to_str().unwrap()),
            "refused:protected_path"
        );
        for rel in [
            "home/.ssh",
            "home/.gnupg",
            "home/.config/punktfunk",
            "home/.config/punktfunk-extra",
            "runtime",
        ] {
            let p = f.dir(rel);
            assert_eq!(
                f.request(p.to_str().unwrap()),
                "refused:protected_path",
                "{rel}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_system_dirs_are_protected() {
        let f = fixture();
        for p in ["/proc", "/sys", "/dev", "/run"] {
            if Path::new(p).is_dir() {
                assert_eq!(f.request(p), "refused:protected_path", "{p}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn removable_volumes_under_run_media_are_grantable() {
        let f = fixture();
        let dir = PathFacts {
            is_dir: true,
            owner_uid: None,
        };
        let rule = |p: &str| refusal_rule(Path::new(p), Path::new(p), false, false, &f.policy, dir);
        assert_eq!(rule("/run/media/deck/SD/Emulation/roms"), None);
        assert_eq!(rule("/run/media/mmcblk0p1"), None);
        assert_eq!(rule("/run/media"), Some("protected_path"));
        assert_eq!(rule("/run/user/1000"), Some("protected_path"));
        assert_eq!(rule("/run/mediax/games"), Some("protected_path"));
    }

    /// The bind rule the runner's sandbox twins (`refusedRoot` in sdk/src/sandbox.ts), on
    /// canonical absolute paths: the shape rules (`..`, length, not a directory) stay host-only.
    #[cfg(unix)]
    fn path_refusal_vectors() -> String {
        const HOME: &str = "/home/u";
        const USER_CONFIG: &str = "/home/u/.config/punktfunk";
        const SYSTEM_CONFIG: &str = "/var/lib/punktfunk";
        // `(config dir, read-only roots, the operator's read-write roots, a manifest's read-write
        // roots)`; every start-up location, credential store and `/tmp` socket joins the first two
        // lists below, and each `/tmp` socket the last.
        type Row<'a> = (&'a str, &'a [&'a str], &'a [&'a str], &'a [&'a str]);
        let rows: &[Row] = &[
            (
                USER_CONFIG,
                &[
                    "/",
                    "/home",
                    "/home/u",
                    "/proc",
                    "/proc/1/root",
                    "/sys/kernel",
                    "/dev/shm",
                    "/run",
                    "/run/media",
                    "/run/user/1000",
                    "/run/mediax/games",
                    "/home/u/.ssh",
                    "/home/u/.gnupg/private-keys-v1.d",
                    "/home/u/.config",
                    "/home/u/.config/punktfunk",
                    "/home/u/.config/punktfunk/plugin-run",
                    "/home/u/.config/punktfunk-extra",
                    "/home/u/.local",
                    "/home/u/.local/share",
                    "/home/u/.local/share/systemd/user",
                    "/home/u/.config/systemd/user",
                    "/home/u/.config/fish/conf.d",
                    "/home/u/.config/plasma-workspace",
                    "/home/u/.config/plasma-workspace/shutdown",
                    "/home/u/.local/share/Steam",
                    "/home/u/.local/share/lutris",
                    "/home/u/.local/share/systemd-extra",
                    "/home/u/.local/binx",
                    "/home/u/.config/retroarch",
                    "/home/u/.config/heroic",
                    "/home/u/.config/autostartx",
                    "/home/u/.config/plasma-workspace-extra",
                    "/home/u/Emu",
                    "/run/media/u/SD",
                    "/run/media/deck/SD/Emulation/roms",
                    "/mnt/games1",
                    "/tmp/vhclient_response",
                    "/tmp",
                    "/tmp/.X11-unix/X0",
                    "/tmp/tmux-1000/default",
                    "/tmp/.X11-unixx",
                    "/tmp/tmuxx",
                    "/usr/share/applications",
                    "/home/u/.var",
                    "/home/u/.var/app",
                    "/home/u/snap",
                    "/home/u/.awsx",
                    "/home/u/.config/hydralauncher/hydra-db",
                    "/home/u/snap/hydralauncher/current/.config/hydralauncher/hydra-db",
                    "/home/u/.config/retroarch/cores",
                    "/home/u/.var/app/org.libretro.RetroArch",
                    "/home/u/.var/app/org.libretro.RetroArch/config/retroarch/cores",
                    "/home/u/.local/share/flatpak/app",
                    "/home/u/.local/share/flatpak/app/org.libretro.RetroArch",
                    "/var/lib/flatpak/app/org.libretro.RetroArch",
                    "/home/u/.local/share/punktfunk/emulators/ryujinx/app",
                    "/var",
                    "/private",
                    "/private/var",
                    "/var/folders",
                    "/private/var/folders/xy/abc/T/punktfunk/p-1",
                    "/var/foldersx",
                ],
                &[
                    "/home/u/.ssh",
                    "/home/u/.config",
                    "/home/u/.config/punktfunk",
                    "/home/u/.local",
                    "/home/u/.local/share",
                    "/home/u/.local/share/systemd/user",
                    "/home/u/.config/systemd/user",
                    "/home/u/.config/fish/conf.d",
                    "/home/u/.config/plasma-workspace",
                    "/home/u/.config/plasma-workspace/shutdown",
                    "/home/u/.local/share/Steam",
                    "/home/u/.local/share/lutris",
                    "/home/u/.local/share/systemd-extra",
                    "/home/u/.local/binx",
                    "/home/u/.config/retroarch",
                    "/home/u/.config/heroic",
                    "/home/u/.config/autostartx",
                    "/home/u/.config/plasma-workspace-extra",
                    "/home/u/Emu",
                    "/home/u/Games",
                    "/home/u/.local/share/punktfunk",
                    "/home/u/.local/share/punktfunk/emulators/ryujinx/app",
                    "/home/u/.local/state/punktfunk",
                    "/home/u/.local/share/punktfunk-extra",
                    "/mnt/games1",
                    "/run/media/u/SD",
                    "/tmp/vhclient",
                    "/tmp",
                    "/tmp/.X11-unix",
                ],
                &[
                    "/home/u/Games",
                    "/home/u/.local/share/punktfunk/emulators/ryujinx/app",
                    "/home/u/.config/hypr",
                    "/tmp/vhclient",
                    "/tmp/vhclient_response",
                    "/tmp",
                    "/tmpx/games",
                    "/mnt/games1",
                    "/run/media/u/SD",
                ],
            ),
            (
                SYSTEM_CONFIG,
                &[
                    "/var",
                    "/var/lib",
                    "/var/lib/punktfunk",
                    "/var/lib/punktfunk/plugin-run",
                    "/var/lib/punktfunk-other",
                    "/var/lib/flatpak",
                    "/home/u",
                    "/home/u/.ssh",
                    "/home/u/.config",
                    "/home/u/.config/punktfunk",
                    "/home/u/.config/punktfunk-extra",
                    "/home/u/.config/systemd/user",
                    "/home/u/.local/share",
                    "/home/u/.local/share/Steam",
                    "/home/u/.config/retroarch",
                    "/home/u/Games",
                ],
                &[
                    "/home/u/.config",
                    "/home/u/.config/systemd/user",
                    "/home/u/.local/share",
                    "/home/u/.local/share/Steam",
                    "/home/u/.config/retroarch",
                    "/home/u/Games",
                    "/home/u/.local/share/punktfunk/emulators/ryujinx/app",
                ],
                &["/home/u/Games", "/mnt/games1"],
            ),
        ];
        // Every root is the operator's own: what ownership refuses, the SDK can't see.
        let facts = PathFacts {
            is_dir: true,
            owner_uid: Some(crate::geteuid()),
        };
        let mut lines = Vec::new();
        for (config_dir, reads, owned, declared) in rows {
            let policy = PathPolicy {
                home: HOME.into(),
                config_dir: (*config_dir).into(),
                runtime_dir: Some("/run/user/1000".into()),
                tmp: "/tmp".into(),
                shared: Vec::new(),
            };
            let sockets = || {
                TMP_SOCKETS
                    .iter()
                    .map(|s| format!("/tmp/{}", s.replace('*', "1000")))
            };
            let listed = || {
                STARTUP_PATHS
                    .iter()
                    .chain(SECRET_PATHS)
                    .map(|d| format!("{HOME}/{d}"))
                    .chain(sockets())
            };
            let row = |write, operator| move |p: &&str| (write, operator, (*p).to_string());
            let rows = reads
                .iter()
                .map(row(false, false))
                .chain(listed().map(|p| (false, false, p)))
                .chain(owned.iter().map(row(true, true)))
                .chain(listed().map(|p| (true, true, p)))
                .chain(declared.iter().map(row(true, false)))
                .chain(sockets().map(|p| (true, false, p)));
            for (write, operator, path) in rows {
                let p = Path::new(&path);
                let rule = bind_refusal(p, p, write, operator, &policy, facts);
                assert!(
                    matches!(
                        rule,
                        None | Some("broad_root" | "protected_path" | "not_granted")
                    ),
                    "{path}: {rule:?}"
                );
                lines.push(format!(
                    "    {{\"path\": \"{path}\", \"home\": \"{HOME}\", \"config_dir\": \"{config_dir}\", \
                     \"write\": {write}, \"operator\": {operator}, \"refused\": {}}}",
                    rule.is_some()
                ));
            }
        }
        format!(
            "{{\n  \"$comment\": \"Generated from punktfunk-host plugin_host access::bind_refusal by \
             path_refusal_vectors_are_checked_in (UPDATE_VECTORS=1 rewrites it). The SDK's sandbox \
             replays it; `write` is a read-write bind, `operator` the operator's grant.\",\n  \
             \"vectors\": [\n{}\n  ]\n}}\n",
            lines.join(",\n")
        )
    }

    /// The file at `rel`, under this crate, holds `fresh`. `UPDATE_VECTORS=1` rewrites it first.
    #[cfg(unix)]
    fn assert_checked_in(rel: &str, fresh: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        if std::env::var_os("UPDATE_VECTORS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, fresh).unwrap();
        }
        let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            on_disk == fresh,
            "{} is stale: rerun with UPDATE_VECTORS=1",
            path.display()
        );
    }

    /// The `/proc`, `/sys`, `/dev` and `/run` rules are Unix-only, so the file is too.
    #[cfg(unix)]
    #[test]
    fn path_refusal_vectors_are_checked_in() {
        assert_checked_in(
            "testdata/path-refusal-vectors.json",
            &path_refusal_vectors(),
        );
    }

    /// The grants file as the store's own writer leaves it: one plugin with every kind of row,
    /// one with no grant.
    #[cfg(unix)]
    fn grants_file_sample() -> String {
        let f = fixture();
        let s = f.store();
        let grant = |path: &str, write: bool, by: &str, forms: &[&str]| Grant {
            path: path.into(),
            write,
            at: if by == "legacy" {
                String::new()
            } else {
                "2026-01-01T00:00:00Z".into()
            },
            by: by.into(),
            forms: forms.iter().map(|form| (*form).to_string()).collect(),
            files: false,
            network: false,
        };
        let demo = PluginAccess {
            grants: vec![
                grant("/mnt/roms", false, "console", &[]),
                grant("/mnt/saves", true, BY_FORM, &["config", "game:steam:440"]),
                grant("/mnt/old", false, "legacy", &[]),
            ],
            denied: vec!["/mnt/private".into()],
            links: BTreeMap::from([("/home/u/Games".into(), "/mnt/roms/games".into())]),
            ..Default::default()
        };
        let quiet = PluginAccess {
            denied: vec!["/mnt/private".into()],
            ..Default::default()
        };
        let map = BTreeMap::from([("demo".to_string(), demo), ("quiet".to_string(), quiet)]);
        s.write_access(&map).unwrap();
        std::fs::read_to_string(s.runner_dir.join(GRANTS_FILE)).unwrap()
    }

    /// The runner's `grantedRoots` parses this file strictly and grants nothing on a row it
    /// can't read. The SDK's tests replay the checked-in copy.
    #[cfg(unix)]
    #[test]
    fn the_grants_file_the_runner_reads_is_checked_in() {
        let dir = crate::plugins::RUNNER_DATA_DIR;
        assert_checked_in(
            &format!("../../../sdk/test/host-config/{dir}/{GRANTS_FILE}"),
            &grants_file_sample(),
        );
    }

    fn manifest(reads: &[&str], writes: &[&str]) -> BTreeMap<String, PluginManifest> {
        let m = PluginManifest {
            schema: 1,
            id: "demo".into(),
            reads: reads.iter().map(|s| (*s).to_string()).collect(),
            writes: writes.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        };
        BTreeMap::from([("demo".to_string(), m)])
    }

    fn targets(roots: &[RunnerRoot]) -> Vec<(String, bool)> {
        let s = |p: &Path| p.to_string_lossy().into_owned();
        roots.iter().map(|r| (s(&r.path), r.write)).collect()
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_link_brings_the_links_directory() {
        let f = fixture();
        let lib = f.dir("home/.local/share/Steam");
        f.dir("home/.steam");
        std::os::unix::fs::symlink(&lib, f.policy.home.join(".steam/steam")).unwrap();
        std::os::unix::fs::symlink(&lib, f.policy.home.join("steam-at-home")).unwrap();
        let roots = f
            .store()
            .runner_roots(&manifest(&["~/.steam/steam", "~/steam-at-home"], &[]));
        let h = |rel: &str| f.policy.home.join(rel).to_string_lossy().into_owned();
        // The home itself never holds a link for the runner: the second link reaches only `lib`.
        assert_eq!(
            targets(&roots),
            vec![(h(".local/share/Steam"), false), (h(".steam"), false)]
        );
    }

    #[test]
    fn runner_roots_join_manifests_and_grants() {
        let f = fixture();
        let home = f.policy.home.clone();
        let rom = f.dir("home/Emu");
        let games = f.dir("data/games");
        f.store().grant("demo", &rom, false, "cli").unwrap();
        f.store().grant("demo", &games, false, "cli").unwrap();
        // `~/rw` is a declared write under the home: it binds once the operator allows it.
        let roots = f
            .store()
            .runner_roots(&manifest(&["~/.config/retroarch", "relative"], &["~/rw"]));
        let h = |rel: &str| home.join(rel).to_string_lossy().into_owned();
        assert_eq!(
            targets(&roots),
            vec![
                (games.to_string_lossy().into_owned(), false),
                (h(".config/retroarch"), false),
                (h("Emu"), false),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn runner_roots_refuse_protected_paths_and_links_to_them() {
        let f = fixture();
        f.dir("home/.ssh");
        std::os::unix::fs::symlink(f.policy.home.join(".ssh"), f.policy.home.join("keys")).unwrap();
        let roots = f.store().runner_roots(&manifest(
            &["~/.ssh", "~/keys", "~", "~/.config/punktfunk"],
            &[],
        ));
        assert_eq!(targets(&roots), vec![]);
    }

    /// A launcher reads the start-up locations (the desktop-entry plugin scans
    /// `~/.local/share/applications`); only a read-write bind of one, or of a parent, escapes.
    #[cfg(unix)]
    #[test]
    fn start_up_locations_are_readable_and_never_writable() {
        let f = fixture();
        let apps = f.dir("home/.local/share/applications");
        let local = f.dir("home/.local");
        f.dir("home/.local/bin");
        f.dir("home/.config/systemd/user");
        let games = f.dir("home/Games");
        f.store().grant("demo", &games, true, "cli").unwrap();
        let h = |rel: &str| f.policy.home.join(rel).to_string_lossy().into_owned();
        let roots = f.store().runner_roots(&manifest(
            &["~/.local/share/applications", "~/.local/bin"],
            &[
                "~/.local/share/applications",
                "~/.config/systemd/user",
                "~/.local",
                "~/Games",
            ],
        ));
        assert_eq!(
            targets(&roots),
            vec![
                (h(".local/bin"), false),
                (h(".local/share/applications"), false),
                (h("Games"), true),
            ]
        );
        for dir in [&apps, &local] {
            let p = dir.to_str().unwrap();
            assert_eq!(f.request_w(p, true), "refused:protected_path", "{p}");
            let err = f.store().grant("demo", dir, true, "cli").unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{p}");
        }
        assert_eq!(f.request(apps.to_str().unwrap()), "pending");
        f.store().grant("demo", &apps, false, "cli").unwrap();
        assert_eq!(f.store().grants_for("demo").len(), 2);
    }

    /// A declared write binds nothing by itself, in the home or on a second drive: it files one
    /// pending write request, the operator's yes binds it read-write, and a no sticks. A second
    /// pass files none. One under `/tmp` binds as declared and files nothing.
    #[cfg(unix)]
    #[test]
    fn a_declared_write_waits_for_the_operators_yes() {
        let f = fixture();
        let path = |d: &Path| d.to_string_lossy().into_owned();
        let emu = f.dir("home/.local/share/punktfunk/emulators/ryujinx/app");
        let saves = f.dir("home/Saves");
        let drive = f.dir("data/games");
        let fifo = f.dir("tmp/vhclient");
        f.dir("home/.config/hypr");
        let declared = manifest(
            &[],
            &[
                "~/.local/share/punktfunk/emulators/ryujinx/app",
                "~/Saves",
                &path(&drive),
                &path(&fifo),
                "~/.config/hypr",
            ],
        );
        let s = f.store();
        assert_eq!(
            targets(&s.runner_roots(&declared)),
            vec![(path(&fifo), true)]
        );
        assert!(s.request_declared_writes(&declared).unwrap());
        assert!(
            !s.request_declared_writes(&declared).unwrap(),
            "a second pass files no row"
        );
        let rows = s.snapshot_for("demo").unwrap().pending;
        let asked: Vec<(String, bool)> = rows.iter().map(|r| (r.path.clone(), r.write)).collect();
        assert_eq!(
            asked,
            vec![
                (path(&emu), true),
                (path(&saves), true),
                (path(&drive), true)
            ]
        );
        s.decide("demo", &path(&emu), Decision::Allow, "console")
            .unwrap();
        s.decide("demo", &path(&drive), Decision::Allow, "console")
            .unwrap();
        s.decide("demo", &path(&saves), Decision::Deny, "console")
            .unwrap();
        assert!(
            !s.request_declared_writes(&declared).unwrap(),
            "a no sticks"
        );
        assert!(s.snapshot_for("demo").unwrap().pending.is_empty());
        let mut bound = vec![
            (path(&drive), true),
            (path(&emu), true),
            (path(&fifo), true),
        ];
        bound.sort();
        assert_eq!(targets(&s.runner_roots(&declared)), bound);
    }

    /// `/tmp` itself, a desktop's sockets there and the X cookie bind for no manifest and no
    /// grant, read or write; a plugin's own FIFO under `/tmp` still binds read-write.
    #[cfg(unix)]
    #[test]
    fn tmp_sockets_and_tmp_itself_never_bind() {
        let f = fixture();
        let path = |d: &Path| d.to_string_lossy().into_owned();
        let tmp = f.policy.tmp.clone();
        let x11 = f.dir("tmp/.X11-unix");
        let tmux = f.dir("tmp/tmux-1000");
        let fifo = f.dir("tmp/vhclient");
        std::fs::write(f.policy.home.join(".Xauthority"), b"cookie").unwrap();
        let declared = manifest(
            &[&path(&tmp), &path(&x11), &path(&tmux), "~/.Xauthority"],
            &[&path(&tmp), &path(&x11), &path(&fifo)],
        );
        let s = f.store();
        assert_eq!(
            targets(&s.runner_roots(&declared)),
            vec![(path(&fifo), true)]
        );
        for dir in [&tmp, &x11, &tmux] {
            assert_eq!(f.request(&path(dir)), "refused:protected_path", "{dir:?}");
            let err = s.grant("demo", dir, false, "cli").unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{dir:?}");
        }
    }

    /// Browser profiles, keyrings and cloud credentials never bind, nor does a parent of one; a
    /// launcher's folder beside them does.
    #[cfg(unix)]
    #[test]
    fn credential_stores_and_their_parents_are_never_bound() {
        let f = fixture();
        f.dir("home/.local/share/keyrings");
        f.dir("home/.var/app/org.mozilla.firefox");
        let retroarch = f.dir("home/.var/app/org.libretro.RetroArch");
        let roots = f.store().runner_roots(&manifest(
            &[
                "~/.local/share/keyrings",
                "~/.local/share",
                "~/.var/app",
                "~/.var/app/org.mozilla.firefox",
                "~/.var/app/org.libretro.RetroArch",
            ],
            &[],
        ));
        assert_eq!(
            targets(&roots),
            vec![(retroarch.to_string_lossy().into_owned(), false)]
        );
        let aws = f.dir("home/.aws");
        assert_eq!(f.request(aws.to_str().unwrap()), "refused:protected_path");
        assert!(f.store().grant("demo", &aws, false, "cli").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn runner_roots_drop_a_root_a_plugin_can_rewrite() {
        let f = fixture();
        f.dir("home/rw/inner");
        f.dir("home/ro/rw");
        for rel in ["home/rw", "home/ro/rw", "home/dup"] {
            f.store().grant("demo", &f.dir(rel), true, "cli").unwrap();
        }
        let roots = f
            .store()
            .runner_roots(&manifest(&["~/rw/inner", "~/ro", "~/dup"], &[]));
        let h = |rel: &str| f.policy.home.join(rel).to_string_lossy().into_owned();
        // `~/rw/inner` sits in a writable root; a write root inside a read-only one stays.
        assert_eq!(
            targets(&roots),
            vec![
                (h("dup"), true),
                (h("ro"), false),
                (h("ro/rw"), true),
                (h("rw"), true),
            ]
        );
    }

    #[test]
    fn cli_grant_refuses_what_a_request_would() {
        let f = fixture();
        let ssh = f.dir("home/.ssh");
        let err = f.store().grant("demo", &ssh, false, "cli").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(f.store().grants_for("demo").is_empty());
    }

    /// A link in a folder a plugin writes, or in a shared temp folder, leads where its maker
    /// chose: a grant through one lands nowhere, a real folder beside it is granted, and a row
    /// whose folder became one waits for a no.
    #[cfg(unix)]
    #[test]
    fn a_grant_through_a_link_in_a_written_folder_is_refused() {
        let f = fixture();
        let s = f.store();
        let w = f.dir("home/ROMs");
        s.grant("rw", &w, true, "cli").unwrap();
        let elsewhere = f.dir("data/elsewhere");
        std::os::unix::fs::symlink(&elsewhere, w.join("x")).unwrap();
        let untrusted = |e: io::Error| e.to_string().contains("(untrusted_link)");
        assert!(untrusted(
            s.grant("demo", &w.join("x"), false, "cli").unwrap_err()
        ));
        assert!(untrusted(
            s.hand("demo", &w.join("x"), true, "config").unwrap_err()
        ));
        assert!(s.grants_for("demo").is_empty());
        let z = f.dir("home/ROMs/z");
        let granted = s.grant("demo", &z, false, "cli").unwrap();
        assert_eq!(granted[0].path, z.to_string_lossy());

        let y = f.dir("home/ROMs/y");
        let raw = y.to_string_lossy().into_owned();
        assert_eq!(f.request(&raw), "pending");
        std::fs::remove_dir(&y).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &y).unwrap();
        let allow = s.decide("demo", &raw, Decision::Allow, "console");
        assert!(untrusted(allow.unwrap_err()));
        assert_eq!(s.snapshot_for("demo").unwrap().pending[0].path, raw);
        s.decide("demo", &raw, Decision::Deny, "console").unwrap();
        assert_eq!(s.load_access().unwrap()["demo"].denied, [raw]);

        let tmp = f.dir("tmp");
        std::os::unix::fs::symlink(&elsewhere, tmp.join("l")).unwrap();
        assert!(untrusted(
            s.grant("demo", &tmp.join("l"), false, "cli").unwrap_err()
        ));
        assert_eq!(s.grants_for("demo").len(), 1);
    }

    /// A link to `..` at the end of a path leads to the folder above it. A path that steps out
    /// of a written folder through a `..` is keyed as spelled, never by a key holding the `..`.
    #[cfg(unix)]
    #[test]
    fn a_link_to_dotdot_resolves_and_no_key_keeps_a_dotdot() {
        let f = fixture();
        let s = f.store();
        let d = f.dir("data/p/d");
        std::os::unix::fs::symlink("..", d.join("up")).unwrap();
        let above = f.dir("data/p").canonicalize().unwrap();
        assert!(matches!(s.trusted_real(&d.join("up")), Trusted::Real(r) if r == above));
        let w = f.dir("home/ROMs");
        s.grant("rw", &w, true, "cli").unwrap();
        f.dir("home/ROMs/a");
        let l = f.dir("data").join("l");
        std::os::unix::fs::symlink(w.join("a/../b"), &l).unwrap();
        let spelled = l.to_string_lossy().into_owned();
        assert_eq!(s.resolve_stored(&spelled), Some(spelled.clone()));
    }

    /// On a volume that folds case, a folder below a written one, spelled in another case, is
    /// that folder, and its grant lands on the name on disk. The written folder's own path
    /// never folds.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_spelled_in_another_case_below_a_written_one_is_granted() {
        let below = vec![("a".into(), "a".into())];
        assert!(!below_as_walked(
            Path::new("/x/roms/a"),
            Path::new("/x/ROMs"),
            &below
        ));
        let f = fixture();
        let s = f.store();
        let w = f.dir("home/ROMs");
        if !folds_case(&w) {
            return;
        }
        s.grant("rw", &w, true, "cli").unwrap();
        let snes = f.dir("home/ROMs/Snes");
        let granted = s.hand("demo", &w.join("snes"), false, "config").unwrap();
        assert_eq!(granted[0].path, snes.to_string_lossy());
    }

    /// The Unix refusal through a junction, with the written folder spelled by its long name and
    /// by its 8.3 name where the volume makes them. `mklink /J` needs no privilege.
    #[cfg(windows)]
    #[test]
    fn a_grant_through_a_junction_in_a_written_folder_is_refused() {
        use std::os::windows::process::CommandExt;
        let f = fixture();
        let s = f.store();
        let plain = |p: &Path| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"));
        let w = plain(&f.dir("home/ROMs Library"));
        s.grant("rw", &w, true, "cli").unwrap();
        let elsewhere = plain(&f.dir("data/elsewhere"));
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(w.join("x"))
            .arg(&elsewhere)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let untrusted = |e: io::Error| e.to_string().contains("(untrusted_link)");
        assert!(untrusted(
            s.hand("demo", &w.join("x"), true, "config").unwrap_err()
        ));
        let short = std::process::Command::new("cmd")
            .raw_arg("/C for %I in (.) do @echo %~sI")
            .current_dir(&w)
            .output()
            .unwrap();
        let short = PathBuf::from(String::from_utf8_lossy(&short.stdout).trim());
        if short.file_name() != w.file_name() {
            assert!(untrusted(
                s.hand("demo", &short.join("x"), true, "config")
                    .unwrap_err()
            ));
        }
        assert!(s.grants_for("demo").is_empty());
    }

    #[test]
    fn covered_paths_answer_granted_without_a_row() {
        let f = fixture();
        let games = f.dir("data/games");
        let s = f.store();
        s.grant("demo", &games, false, "cli").unwrap();
        let sub = f.dir("data/games/snes");
        let m = s
            .request("demo", &[(sub.to_str().unwrap().to_string(), false)], None)
            .unwrap();
        assert_eq!(m.value[0].outcome, "granted");
        assert!(!m.changed, "an already-reachable path stores no row");
        // The pure rule knows the manifest-declared half of the same check, and its mode.
        let declared = vec![(f.policy.home.join("Games"), false, false)];
        let x = f.policy.home.join("Games/x");
        assert_eq!(
            covers(&declared, &[], &x, false, false, &f.policy),
            Cover::Tree
        );
        assert_eq!(
            covers(&declared, &[], &x, true, false, &f.policy),
            Cover::None,
            "a read root"
        );
        // A write request over a read grant is a new request, not "granted". On Windows a
        // plugin asks for no write at all.
        let w = s
            .request("demo", &[(sub.to_str().unwrap().to_string(), true)], None)
            .unwrap();
        let asked = match cfg!(windows) {
            true => "refused:write_not_owned",
            false => "pending",
        };
        assert_eq!(w.value[0].outcome, asked);
        // A v1 `~/x` grant covers through the policy home even though it is stored raw.
        let mut access = BTreeMap::new();
        access.insert(
            "demo".to_string(),
            PluginAccess {
                grants: vec![Grant {
                    path: "~/gcov".into(),
                    write: false,
                    at: String::new(),
                    by: "legacy".into(),
                    forms: Vec::new(),
                    files: false,
                    network: false,
                }],
                denied: Vec::new(),
                links: BTreeMap::new(),
                ..Default::default()
            },
        );
        s.write_access(&access).unwrap();
        let inside = f.dir("home/gcov/sub");
        let m = s
            .request(
                "demo",
                &[(inside.to_str().unwrap().to_string(), false)],
                None,
            )
            .unwrap();
        assert_eq!(m.value[0].outcome, "granted");
    }

    #[cfg(unix)]
    #[test]
    fn a_granted_path_asked_for_through_a_link_records_the_link() {
        let f = fixture();
        let games = f.dir("data/ssd/games");
        let other = f.dir("data/other");
        let s = f.store();
        s.grant("demo", &games, false, "cli").unwrap();
        let home_games = f.dir("home/Games");
        std::os::unix::fs::symlink(&games, home_games.join("SteamLibrary")).unwrap();
        std::os::unix::fs::symlink(&other, home_games.join("Other")).unwrap();
        let raw = |p: &Path| p.to_str().unwrap().to_string();
        let asked = [
            (raw(&home_games.join("SteamLibrary")), false),
            (raw(&games), false),
            (raw(&home_games.join("Other")), false),
        ];
        let m = s.request("demo", &asked, None).unwrap();
        let outcomes: Vec<&str> = m.value.iter().map(|o| o.outcome.as_str()).collect();
        assert_eq!(outcomes, ["granted", "granted", "pending"]);
        // Only the link into a grant; the canonical spelling needs none.
        assert_eq!(
            s.load_access().unwrap()["demo"].links,
            BTreeMap::from([(asked[0].0.clone(), raw(&games))])
        );
    }

    #[test]
    fn a_request_pends_reposts_and_survives_reload() {
        let f = fixture();
        let dir = f.dir("data/roms");
        let raw = dir.to_str().unwrap().to_string();
        assert_eq!(f.request(&raw), "pending");
        let m = f
            .store()
            .request("demo", &[(raw.clone(), true)], Some("other reason".into()))
            .unwrap();
        assert_eq!(m.value[0].outcome, "pending");
        assert!(!m.changed, "a repost writes nothing");
        // Fresh store over the same dir: the row persists, original fields intact.
        let snap = f.store().snapshot_for("demo").unwrap();
        assert_eq!(snap.pending.len(), 1);
        assert!(
            !snap.pending[0].write,
            "a repost does not widen the request"
        );
        assert_eq!(snap.pending[0].reason.as_deref(), Some("needs it"));
    }

    #[test]
    fn denial_sticks_across_a_new_store() {
        let f = fixture();
        let dir = f.dir("data/roms");
        let raw = dir.to_str().unwrap().to_string();
        assert_eq!(f.request(&raw), "pending");
        let m = f
            .store()
            .decide("demo", &raw, Decision::Deny, "console")
            .unwrap();
        assert!(m.changed);
        // A new AccessStore over the same dir still says denied, with no pending row.
        let s2 = f.store();
        assert_eq!(
            s2.request("demo", &[(raw.clone(), false)], None)
                .unwrap()
                .value[0]
                .outcome,
            "denied"
        );
        let snap = s2.snapshot_for("demo").unwrap();
        assert!(snap.pending.is_empty());
        assert_eq!(snap.denied, vec![raw.clone()]);
    }

    #[test]
    fn one_no_on_the_cores_folder_takes_every_core_asked_there() {
        let f = fixture();
        let cores = f.dir("data/retroarch/cores");
        let s = f.store();
        for core in ["snes9x", "mgba"] {
            assert_eq!(
                s.request_core("demo", core, &cores, None)
                    .unwrap()
                    .value
                    .outcome,
                "pending"
            );
        }
        s.decide("demo", cores.to_str().unwrap(), Decision::Deny, "console")
            .unwrap();
        assert!(s.snapshot_for("demo").unwrap().pending.is_empty());
    }

    #[test]
    fn legacy_grants_migrate_and_parse_as_read_only() {
        let f = fixture();
        std::fs::create_dir_all(&f.store_dir).unwrap();
        std::fs::write(
            f.store_dir.join(GRANTS_FILE),
            r#"{"demo":["/mnt/old","/mnt/older"]}"#,
        )
        .unwrap();
        let grants = f.store().grants_for("demo");
        assert!(f
            .store_dir
            .join(crate::plugins::RUNNER_DATA_DIR)
            .join(GRANTS_FILE)
            .is_file());
        assert_eq!(
            grants,
            vec![
                Grant {
                    path: "/mnt/old".into(),
                    write: false,
                    at: String::new(),
                    by: "legacy".into(),
                    forms: Vec::new(),
                    files: false,
                    network: false,
                },
                Grant {
                    path: "/mnt/older".into(),
                    write: false,
                    at: String::new(),
                    by: "legacy".into(),
                    forms: Vec::new(),
                    files: false,
                    network: false,
                },
            ]
        );
    }

    /// The pending queue is rebuilt by the plugins' next scan, so a damaged one reads empty.
    #[test]
    fn a_corrupt_pending_file_reads_empty() {
        let f = fixture();
        std::fs::write(f.store_dir.join(PENDING_FILE), "[nope").unwrap();
        assert!(f.store().snapshot().unwrap().is_empty());
    }

    /// A grants file that does not parse stays byte for byte: every call that would write it,
    /// and every listing, stops with an error naming it. What binds or checks sees no grant.
    #[test]
    fn an_unreadable_grants_file_is_kept_and_named() {
        let f = fixture();
        let (roms, saves) = (f.dir("data/roms"), f.dir("data/saves"));
        let (roms_s, saves_s) = (roms.to_str().unwrap(), saves.to_str().unwrap());
        let s = f.store();
        s.grant("demo", &roms, true, "cli").unwrap();
        assert_eq!(f.request(saves_s), "pending");
        assert!(s.may_write("demo", &roms));
        let file = s.runner_dir.join(GRANTS_FILE);
        let damaged = std::fs::read(&file).unwrap()[..20].to_vec();
        std::fs::write(&file, &damaged).unwrap();
        let acl = acl_calls();

        let ask = [(roms_s.to_string(), false)];
        let refused = [
            ("request", s.request("demo", &ask, None).map(drop)),
            (
                "request_core",
                s.request_core("demo", "snes9x", &roms, None).map(drop),
            ),
            (
                "allow",
                s.decide("demo", saves_s, Decision::Allow, "console")
                    .map(drop),
            ),
            (
                "deny",
                s.decide("demo", saves_s, Decision::Deny, "console")
                    .map(drop),
            ),
            (
                "forget",
                s.decide("demo", roms_s, Decision::Forget, "console")
                    .map(drop),
            ),
            ("grant", s.grant("demo", &saves, false, "cli").map(drop)),
            ("hand", s.hand("demo", &saves, true, "config").map(drop)),
            ("release", s.release("demo", "config", &[]).map(drop)),
            ("revoke", s.revoke("demo", &roms).map(drop)),
            ("snapshot", s.snapshot().map(drop)),
            ("snapshot_for", s.snapshot_for("demo").map(drop)),
        ];
        for (call, result) in refused {
            let err = result.expect_err(call);
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{call}");
            assert!(
                err.to_string().contains(file.to_str().unwrap()),
                "{call}: {err}"
            );
        }
        assert_eq!(std::fs::read(&file).unwrap(), damaged, "kept as found");
        assert_eq!(acl_calls(), acl, "no ACE for a grant that was not recorded");
        assert!(s.grants_for("demo").is_empty());
        assert!(!s.may_write("demo", &roms));
        assert!(s.runner_roots(&BTreeMap::new()).is_empty());
    }

    /// Each store has a mutex of its own, as each process does; the file lock is what they
    /// share. Eight granting at once into a directory none has made yet lose no grant.
    #[test]
    fn stores_on_one_directory_lose_no_grant() {
        let f = fixture();
        let root = f.store_dir.join("fresh");
        let dirs: Vec<PathBuf> = (0..8).map(|i| f.dir(&format!("grants/g{i}"))).collect();
        std::thread::scope(|scope| {
            for dir in &dirs {
                let store = AccessStore::open_with(root.clone(), f.policy.clone());
                scope.spawn(move || store.grant("demo", dir, false, "cli").map(drop).unwrap());
            }
        });
        let store = AccessStore::open_with(root.clone(), f.policy.clone());
        assert_eq!(store.grants_for("demo").len(), dirs.len());
        assert!(root.join(LOCK_FILE).is_file());
    }

    #[test]
    fn allow_turns_pending_into_a_grant() {
        let f = fixture();
        let dir = f.dir("data/roms");
        let raw = dir.to_str().unwrap().to_string();
        assert_eq!(f.request(&raw), "pending");
        let m = f
            .store()
            .decide("demo", &raw, Decision::Allow, "console")
            .unwrap();
        assert!(m.changed);
        assert_eq!(m.value.grants.len(), 1);
        assert_eq!(m.value.grants[0].by, "console");
        assert!(m.value.pending.is_empty());
        // What the runner binds: `granted_roots` maps these through `grants_for`.
        assert_eq!(f.store().grants_for("demo"), m.value.grants);
        assert!(
            crate::plugins::manifest::granted_roots_in("demo", f.store_dir.clone()).contains(&dir)
        );
        // Allow without a pending row is a 404-class error.
        let err = f
            .store()
            .decide("demo", &raw, Decision::Allow, "console")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_direct_grant_answers_the_pending_request() {
        let f = fixture();
        let dir = f.dir("home/Games/celeste");
        let raw = dir.to_str().unwrap().to_string();
        assert_eq!(f.request(&raw), "pending");
        let grants = f.store().grant("demo", &dir, true, "console").unwrap();
        assert!(grants[0].write);
        let snap = f.store().snapshot_for("demo").unwrap();
        assert!(snap.pending.is_empty());
        assert_eq!(snap.grants.len(), 1);
    }

    #[test]
    fn a_handed_grant_goes_with_its_last_form() {
        let f = fixture();
        let saves = f.dir("home/Saves");
        let ini = saves.join("game.ini");
        std::fs::write(&ini, "x").unwrap();
        let s = f.store();
        s.hand("demo", &saves, true, "game:a").unwrap();
        let grants = s.hand("demo", &saves, false, "game:b").unwrap();
        assert!(
            grants[0].write,
            "a read-only form never narrows a write grant"
        );
        assert_eq!(grants[0].by, "form");
        // Game a still holds a file in the folder: the folder's grant stays.
        let kept = [ini.to_string_lossy().into_owned()];
        assert!(!s.release("demo", "game:a", &kept).unwrap().changed);
        let m = s.release("demo", "game:a", &[]).unwrap();
        assert!(m.changed);
        assert_eq!(m.value[0].forms, vec!["game:b"]);
        let removes = acl_removes();
        assert!(s.release("demo", "game:b", &[]).unwrap().value.is_empty());
        assert_eq!(acl_removes(), removes + 1, "the last form takes the ACE");
    }

    #[test]
    fn the_operators_own_grant_outlives_every_form() {
        let f = fixture();
        let s = f.store();
        let games = f.dir("home/Games");
        s.grant("demo", &games, false, "console").unwrap();
        s.hand("demo", &games, true, "config").unwrap();
        let m = s.release("demo", "config", &[]).unwrap();
        assert!(m.changed);
        assert_eq!((m.value.len(), m.value[0].by.as_str()), (1, "console"));
        // Granted by hand after a form handed it: the operator's now.
        let other = f.dir("home/Other");
        s.hand("demo", &other, false, "config").unwrap();
        s.grant("demo", &other, false, "cli").unwrap();
        assert_eq!(s.release("demo", "config", &[]).unwrap().value.len(), 2);
    }

    #[test]
    fn forget_removes_grants_and_denials_even_unplugged() {
        let f = fixture();
        let gone = &*abs("/mnt/unplugged-pf-test");
        let mut access = BTreeMap::new();
        access.insert(
            "demo".to_string(),
            PluginAccess {
                grants: vec![Grant {
                    path: gone.into(),
                    write: false,
                    at: "x".into(),
                    by: "cli".into(),
                    forms: Vec::new(),
                    files: false,
                    network: false,
                }],
                denied: vec![gone.into()],
                links: BTreeMap::new(),
                ..Default::default()
            },
        );
        f.store().write_access(&access).unwrap();
        let m = f
            .store()
            .decide("demo", gone, Decision::Forget, "console")
            .unwrap();
        assert!(m.changed);
        assert!(m.value.grants.is_empty() && m.value.denied.is_empty());
        let m = f
            .store()
            .decide("demo", gone, Decision::Forget, "console")
            .unwrap();
        assert!(!m.changed, "a second forget is a no-op");
    }

    #[test]
    fn a_shared_folder_keeps_its_ace_until_the_last_grant_goes() {
        let f = fixture();
        let games = f.dir("data/games");
        f.store().grant("demo", &games, true, "cli").unwrap();
        f.store().grant("other", &games, false, "cli").unwrap();
        let (calls, removes) = (acl_calls(), acl_removes());
        // One plugin still reads it: the ACE stays, down to read.
        f.store().revoke("demo", &games).unwrap();
        assert_eq!((acl_calls(), acl_removes()), (calls + 1, removes));
        f.store()
            .decide(
                "other",
                &games.to_string_lossy(),
                Decision::Forget,
                "console",
            )
            .unwrap();
        assert_eq!(
            acl_removes(),
            removes + 1,
            "the last grant takes the ACE with it"
        );
    }

    #[test]
    fn caps_refuse_new_rows_only() {
        let f = fixture();
        let s = f.store();
        let mk = |i: usize| {
            let d = f.dir(&format!("data/d{i}"));
            d.to_str().unwrap().to_string()
        };
        let paths: Vec<(String, bool)> = (0..MAX_PENDING).map(|i| (mk(i), false)).collect();
        let m = s.request("demo", &paths, None).unwrap();
        assert!(m.value.iter().all(|o| o.outcome == "pending"));
        // At the cap a new path is refused; a repost still answers pending.
        assert_eq!(f.request(&mk(MAX_PENDING)), "refused:pending_limit");
        assert_eq!(
            s.request("demo", &[paths[0].clone()], None).unwrap().value[0].outcome,
            "pending"
        );
        // Grant cap: fill via direct grants, then the next is refused — without an ACL call.
        for i in 0..MAX_GRANTS {
            s.grant("demo", &f.dir(&format!("grants/g{i}")), false, "cli")
                .unwrap();
        }
        let acl_before = acl_calls();
        let err = s
            .grant("demo", &f.dir("grants/one-more"), false, "cli")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            acl_calls(),
            acl_before,
            "an over-cap grant never touches the platform ACL"
        );
    }

    /// Rows written straight to the fixture files — no ACL, no policy — so a test can pose
    /// states the public API would refuse.
    fn write_state(f: &Fixture, access: PluginAccess, pending: Vec<PendingRequest>) -> AccessStore {
        let s = f.store();
        let mut map = BTreeMap::new();
        map.insert("demo".to_string(), access);
        s.write_access(&map).unwrap();
        let mut pm = BTreeMap::new();
        pm.insert("demo".to_string(), pending);
        s.write_pending(&pm).unwrap();
        s
    }

    fn filler_grant(i: usize) -> Grant {
        Grant {
            path: format!("/cap-filler/g{i}"),
            write: false,
            at: String::new(),
            by: "cli".into(),
            forms: Vec::new(),
            files: false,
            network: false,
        }
    }

    fn ask_files(s: &AccessStore, path: &Path) -> String {
        let asked = AskedPath {
            path: path.to_str().unwrap().to_string(),
            write: false,
            files: true,
        };
        s.request_paths("demo", &[asked], None).unwrap().value[0]
            .outcome
            .clone()
    }

    #[test]
    fn a_files_grant_answers_for_its_folder_alone() {
        let f = fixture();
        let lib = f.dir("data/lib");
        let below = f.dir("data/lib/common");
        let s = f.store();
        assert_eq!(ask_files(&s, &lib), "pending");
        let path = lib.to_str().unwrap();
        s.decide("demo", path, Decision::Allow, "console").unwrap();
        assert!(s.grants_for("demo")[0].files);
        assert_eq!(ask_files(&s, &lib), "granted");
        // What it does not reach is asked for, and the operator can widen it.
        assert_eq!(ask_files(&s, &below), "pending");
        assert_eq!(f.request(path), "pending");
        s.decide("demo", path, Decision::Allow, "console").unwrap();
        assert!(!s.grants_for("demo")[0].files);
        assert_eq!(ask_files(&s, &lib), "granted");
    }

    /// A `files` pattern: one prompt for a library folder answers each game folder under it,
    /// new ones included, and the runner binds what the pattern names today.
    #[test]
    fn a_files_pattern_answers_each_folder_it_names() {
        let f = fixture();
        let lib = f.dir("data/lib");
        let a = f.dir("data/lib/GameA/__Installer");
        f.dir("data/lib/GameB");
        std::fs::write(lib.join("notes.txt"), "x").unwrap();
        let s = f.store();
        let pattern = lib.join("*").join("__Installer");
        assert_eq!(ask_files(&s, &pattern), "pending");
        let row = s.snapshot_for("demo").unwrap().pending.remove(0);
        assert!(row.files && row.spelled.is_none());
        assert_eq!(row.path, pattern.to_string_lossy());
        s.decide("demo", &row.path, Decision::Allow, "console")
            .unwrap();
        let grant = &s.grants_for("demo")[0];
        assert!(grant.files && grant.path.contains('*'));
        assert_eq!(ask_files(&s, &a), "granted");
        assert_eq!(ask_files(&s, &lib), "granted", "the base lists its names");
        assert_eq!(
            ask_files(&s, &lib.join("GameB")),
            "pending",
            "the tail is part of the name"
        );
        assert_eq!(ask_files(&s, &pattern), "granted", "the same pattern again");
        let b = f.dir("data/lib/GameB/__Installer");
        assert_eq!(ask_files(&s, &b), "granted", "a folder that appeared later");
        let roots = s.runner_roots(&BTreeMap::new());
        let bound: Vec<&Path> = roots
            .iter()
            .filter(|r| r.files)
            .map(|r| r.path.as_path())
            .collect();
        assert_eq!(bound, vec![lib.as_path(), a.as_path(), b.as_path()]);
        assert!(!s.may_write("demo", &a));
    }

    /// A pattern is judged by the folder its base names, and needs exactly one whole `*`.
    #[test]
    fn a_pattern_needs_a_real_base_and_one_star() {
        let f = fixture();
        let s = f.store();
        let x = f.dir("data/x");
        assert_eq!(
            ask_files(&s, &f.policy.home.join("*")),
            "refused:broad_root"
        );
        assert_eq!(
            ask_files(&s, &x.join("*").join("*")),
            "refused:not_directory"
        );
        assert_eq!(
            ask_files(&s, &x.join("goggame-*.info")),
            "refused:not_directory"
        );
        // A kit that predates `files` asks with a plain string: a `*` is a files pattern anyway.
        let whole = s
            .request(
                "demo",
                &[(x.join("*").to_string_lossy().into_owned(), false)],
                None,
            )
            .unwrap();
        assert_eq!(whole.value[0].outcome, "pending");
        assert!(s.snapshot_for("demo").unwrap().pending[0].files);
    }

    #[test]
    fn a_whole_folder_answers_a_files_request_below_it() {
        let f = fixture();
        let lib = f.dir("data/lib");
        let below = f.dir("data/lib/steamapps");
        let s = f.store();
        s.grant("demo", &lib, false, "cli").unwrap();
        assert_eq!(ask_files(&s, &below), "granted");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_write_asks_for_the_tree_not_the_files() {
        let f = fixture();
        let lib = f.dir("data/lib");
        let asked = AskedPath {
            path: lib.to_str().unwrap().to_string(),
            write: true,
            files: true,
        };
        let s = f.store();
        s.request_paths("demo", &[asked], None).unwrap();
        let row = s.snapshot_for("demo").unwrap().pending.remove(0);
        assert!(row.write && !row.files);
    }

    #[test]
    fn a_root_keeps_the_strongest_kind_any_plugin_asked() {
        let f = fixture();
        let lib = f.dir("data/lib");
        let spelled = lib.to_str().unwrap().to_string();
        let declared = |files: &[&str], reads: &[&str], writes: &[&str]| {
            let list = |v: &[&str]| v.iter().map(|p| (*p).to_string()).collect();
            [(
                "demo".to_string(),
                PluginManifest {
                    files: list(files),
                    reads: list(reads),
                    writes: list(writes),
                    ..Default::default()
                },
            )]
            .into()
        };
        let s = f.store();
        let kinds = |m: &BTreeMap<String, PluginManifest>| {
            let root = s.runner_roots(m).remove(0);
            (root.write, root.files)
        };
        let one = [spelled.as_str()];
        assert_eq!(kinds(&declared(&one, &[], &[])), (false, true));
        assert_eq!(kinds(&declared(&one, &one, &[])), (false, false));
        // A declared write binds through the operator's grant.
        assert_eq!(kinds(&declared(&one, &[], &one)), (false, true));
        s.grant("demo", &lib, true, "cli").unwrap();
        assert_eq!(kinds(&declared(&one, &[], &one)), (true, false));
    }

    #[test]
    fn a_denial_outranks_a_full_house() {
        let f = fixture();
        let denied = f.dir("data/den");
        let raw = denied.to_str().unwrap().to_string();
        let entry = PluginAccess {
            grants: (0..MAX_GRANTS).map(filler_grant).collect(),
            denied: vec![raw.clone()],
            links: BTreeMap::new(),
            ..Default::default()
        };
        let pending: Vec<PendingRequest> = (0..MAX_PENDING)
            .map(|i| PendingRequest {
                listening: None,
                listener: None,
                port: None,
                path: format!("/cap-filler/p{i}"),
                write: false,
                reason: None,
                at: "x".into(),
                emulator: None,
                core: None,
                saves: false,
                files: false,
                network: false,
                spelled: None,
            })
            .collect();
        let s = write_state(&f, entry, pending);
        assert_eq!(
            s.request("demo", &[(raw, false)], None).unwrap().value[0].outcome,
            "denied",
            "a sticky denial is answered before either cap"
        );
    }

    #[test]
    fn an_over_cap_allow_leaves_the_pending_row_and_no_acl() {
        let f = fixture();
        let dir = f.dir("data/late");
        let raw = dir.to_str().unwrap().to_string();
        let entry = PluginAccess {
            grants: (0..MAX_GRANTS).map(filler_grant).collect(),
            denied: Vec::new(),
            links: BTreeMap::new(),
            ..Default::default()
        };
        // The pending row is written directly: requesting it now would hit the grant cap.
        let s = write_state(
            &f,
            entry,
            vec![PendingRequest {
                listening: None,
                listener: None,
                port: None,
                path: raw.clone(),
                write: false,
                reason: None,
                at: "x".into(),
                emulator: None,
                core: None,
                saves: false,
                files: false,
                network: false,
                spelled: None,
            }],
        );
        let acl_before = acl_calls();
        let err = s
            .decide("demo", &raw, Decision::Allow, "console")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            acl_calls(),
            acl_before,
            "an over-cap allow never reaches the platform ACL"
        );
        let snap = s.snapshot_for("demo").unwrap();
        assert_eq!(
            snap.pending.len(),
            1,
            "the request survives for a later answer"
        );
    }

    #[test]
    fn the_opened_dir_is_its_own_protected_root() {
        let f = fixture();
        // `AccessStore::open` — the production constructor — must judge paths against the
        // dir it was given, not the process config dir.
        let s = AccessStore::open(f.store_dir.clone());
        let out = s
            .request(
                "demo",
                &[(f.store_dir.to_string_lossy().into_owned(), false)],
                None,
            )
            .unwrap();
        assert_eq!(out.value[0].outcome, "refused:broad_root");
        let inside = f.store_dir.join("inner");
        std::fs::create_dir_all(&inside).unwrap();
        let out = s
            .request(
                "demo",
                &[(
                    inside
                        .canonicalize()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    false,
                )],
                None,
            )
            .unwrap();
        assert_eq!(out.value[0].outcome, "refused:protected_path");
    }

    /// Revoking or forgetting a granted folder that now links to another grant takes its own
    /// grant and leaves the other. A Windows junction needs no privilege.
    #[test]
    fn removing_a_grant_swapped_for_a_link_to_another_leaves_the_other() {
        let f = fixture();
        let s = f.store();
        let dirs = [f.dir("data/a"), f.dir("data/b"), f.dir("data/c")];
        for d in &dirs {
            s.grant("demo", d, false, "cli").unwrap();
        }
        let stored: Vec<String> = s.grants_for("demo").into_iter().map(|g| g.path).collect();
        for at in [&dirs[0], &dirs[2]] {
            std::fs::remove_dir(at).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&dirs[1], at).unwrap();
            #[cfg(windows)]
            {
                let plain = |p: &Path| p.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
                let made = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .args([plain(at), plain(&dirs[1])])
                    .output()
                    .unwrap();
                assert!(made.status.success(), "{made:?}");
            }
        }
        s.revoke("demo", Path::new(&stored[0])).unwrap();
        s.decide("demo", &stored[2], Decision::Forget, "console")
            .unwrap();
        let left: Vec<String> = s.grants_for("demo").into_iter().map(|g| g.path).collect();
        assert_eq!(left, [stored[1].clone()]);
    }

    #[test]
    fn revoke_validates_and_a_no_op_writes_nothing() {
        let f = fixture();
        let s = f.store();
        let err = s.revoke("demo", Path::new("relative/dir")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        // A grant present but the revoked path absent: the file stays byte-identical.
        let games = f.dir("data/games");
        s.grant("demo", &games, false, "cli").unwrap();
        let grants_file = f
            .store_dir
            .join(crate::plugins::RUNNER_DATA_DIR)
            .join(GRANTS_FILE);
        let bytes_before = std::fs::read(&grants_file).unwrap();
        let grants = s
            .revoke("demo", Path::new(&abs("/mnt/never-granted-pf-test")))
            .unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(
            std::fs::read(grants_file).unwrap(),
            bytes_before,
            "a no-op revoke does not rewrite the file"
        );
    }

    /// Windows comparisons ignore case through the same helpers the rules use.
    #[cfg(windows)]
    #[test]
    fn windows_paths_compare_case_insensitively() {
        assert!(within(
            Path::new(r"C:\Users\Ann\.ssh"),
            Path::new(r"c:\users\ann")
        ));
        assert!(same_path(r"\\?\C:\Users\Ann\Games", r"c:\users\ann\games"));
        assert!(windows_protected(Path::new(r"c:\USERS")));
        assert!(windows_protected(Path::new(r"C:\users\ann")));
        assert!(windows_protected(Path::new(r"C:\Users\ann\.ssh\keys")));
        assert!(windows_protected(Path::new(
            r"C:\USERS\ann\.config\Punktfunk-x"
        )));
        assert!(windows_protected(Path::new(r"c:\windows\system32")));
        // Ordinary profile content is not protected — only the named roots are.
        assert!(!windows_protected(Path::new(r"C:\Users\ann\Games")));
        assert!(!windows_protected(Path::new(r"D:\data\games")));
    }

    /// Browser profiles and credential stores are refused in every profile, with their parents;
    /// a launcher's folder beside them is not.
    #[cfg(windows)]
    #[test]
    fn windows_credential_stores_and_their_parents_are_protected() {
        for p in [
            r"C:\Users\ann\AppData\Roaming\Mozilla\Firefox\Profiles\x.default",
            r"C:\Users\ann\AppData\Local\Google\Chrome\User Data",
            r"c:\users\bob\appdata\roaming\microsoft\protect",
            r"C:\Users\ann\AppData\Local\Microsoft\Credentials",
            r"C:\Users\ann\.aws",
            r"C:\Users\ann\AppData\Local",
            r"C:\Users\ann\AppData",
        ] {
            assert!(windows_protected(Path::new(p)), "{p}");
        }
        for p in [
            r"C:\Users\ann\AppData\Local\Amazon Games",
            r"C:\Users\ann\AppData\Roaming\itch",
            r"C:\Users\ann\.awsx",
        ] {
            assert!(!windows_protected(Path::new(p)), "{p}");
        }
    }

    /// What a login runs is refused for write, even through the operator's grant, in every
    /// profile under `C:\Users` and in a home on another drive, with its parents; reading it is
    /// fine, and so is writing a launcher's folder beside it.
    #[cfg(windows)]
    #[test]
    fn startup_folder_write_is_refused() {
        let policy = PathPolicy {
            home: r"D:\Profiles\ann".into(),
            config_dir: r"C:\ProgramData\punktfunk".into(),
            runtime_dir: None,
            tmp: r"C:\Windows\Temp".into(),
            shared: Vec::new(),
        };
        let facts = PathFacts {
            is_dir: true,
            owner_uid: None,
        };
        let rule = |p: &str, write| {
            let p = Path::new(p);
            refusal_rule(p, p, write, true, &policy, facts)
        };
        for p in [
            r"C:\Users\bob\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup",
            r"c:\users\bob\appdata\roaming\microsoft\windows",
            r"C:\Users\bob\AppData\Local\Microsoft\WindowsApps",
            r"C:\Users\bob\AppData\Roaming\Microsoft\Internet Explorer\Quick Launch\User Pinned",
            r"D:\Profiles\ann\AppData\Roaming\Microsoft\Windows\Start Menu",
            r"D:\Profiles\ann\AppData\Roaming\Microsoft\Internet Explorer",
        ] {
            assert_eq!(rule(p, true), Some("protected_path"), "{p}");
            assert_eq!(rule(p, false), None, "{p}");
        }
        for p in [
            r"C:\Users\bob\AppData\Roaming\itch",
            r"C:\Users\bob\AppData\Roaming\Microsoft\Windows Defender",
            r"D:\Profiles\ann\Games",
            r"D:\Profiles\annx\AppData\Roaming\Microsoft\Windows",
        ] {
            assert_eq!(rule(p, true), None, "{p}");
        }
    }

    /// A junction is a link the runner opens through, so the ACE must land on it as well as on
    /// its target: a request keeps its spelling, an allow records the link, and the link is a
    /// root of its own. `mklink /J` needs no privilege.
    #[cfg(windows)]
    #[test]
    fn a_path_through_a_junction_keeps_its_spelling_and_binds_the_link() {
        assert_eq!(
            link_of(r"C:\Games\Lib", r"\\?\D:\Lib"),
            Some((r"C:\Games\Lib".to_string(), r"\\?\D:\Lib".to_string()))
        );
        assert_eq!(link_of(r"C:\Games\Lib", r"\\?\c:\games\lib"), None);
        assert_eq!(link_of(r"\\?\C:\Games\Lib", r"\\?\D:\Lib"), None);
        assert_eq!(link_of(r"\\srv\share\Lib", r"\\?\UNC\srv\share\Lib"), None);

        let f = fixture();
        let plain = |p: &Path| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"));
        let target = plain(&f.dir("data/lib"));
        let link = plain(&f.dir("home/Games")).join("Lib");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let spelled = link.to_string_lossy().into_owned();
        let canon = link.canonicalize().unwrap().to_string_lossy().into_owned();
        assert_eq!(link_of(&spelled, &canon), Some((spelled.clone(), canon)));
        assert_eq!(link_components(&link.join("steamapps")), vec![link.clone()]);
        assert!(link_components(&target).is_empty());

        let s = f.store();
        assert_eq!(f.request(&spelled), "pending");
        let row = s.snapshot_for("demo").unwrap().pending.remove(0);
        assert_eq!(row.spelled.as_deref(), Some(spelled.as_str()));
        s.decide("demo", &row.path, Decision::Allow, "console")
            .unwrap();
        let entry = s.load_access().unwrap().remove("demo").unwrap();
        assert_eq!(entry.links.get(&spelled), Some(&row.path));
        let roots = s.runner_roots(&BTreeMap::new());
        assert!(roots.iter().any(|r| r.link && r.path == link), "{roots:?}");
        assert!(roots.iter().any(|r| !r.link && !r.files && !r.write));
    }

    #[test]
    fn write_requests_need_a_path_the_operator_owns() {
        let f = fixture();
        let inside = f.dir("home/Games");
        let inside_outcome = f.request_w(inside.to_str().unwrap(), true);
        #[cfg(not(windows))]
        assert_eq!(
            inside_outcome, "pending",
            "inside the operator's home may ask for write"
        );
        #[cfg(windows)]
        assert_eq!(inside_outcome, "refused:write_not_owned");
        let facts = PathFacts {
            is_dir: true,
            owner_uid: Some(9_999),
        };
        let outside = &abs("/mnt/elsewhere");
        let outside = Path::new(outside);
        // A foreign uid outside home fails the pure rule; the host's own uid passes.
        let rule = refusal_rule(outside, outside, true, false, &f.policy, facts);
        assert_eq!(rule, Some("write_not_owned"));
    }

    /// A port on this computer is asked for, answered and forgotten as a folder is, never for
    /// a plugin with no network, and never one of the host's own.
    #[test]
    fn a_port_on_this_computer_is_asked_for_and_answered() {
        const MGMT: u16 = 47990;
        let f = fixture();
        let s = f.store();
        let ask = |port, networked| {
            let asked = s.request_port("demo", port, networked, MGMT, None);
            asked.unwrap().value.outcome
        };
        assert_eq!(ask(8080, false), "refused:no_network");
        for own in [0, MGMT, 47992, 47995, 47984, 48010] {
            assert_eq!(ask(own, true), "refused:host_port", "{own}");
        }
        assert_eq!(ask(8080, true), "pending");
        assert_eq!(ask(8080, true), "pending");
        let snap = s.snapshot_for("demo").unwrap();
        let rows: Vec<_> = (snap.pending.iter().map(|p| (p.port, p.path.as_str()))).collect();
        assert_eq!(rows, [(Some(8080), "127.0.0.1:8080")]);
        assert_eq!(port_of("127.0.0.1:8080"), Some(8080));
        // A plugin's own listing never says what listens on a port; the operator's does, where
        // the host can tell.
        assert_eq!(snap.pending[0].listening, None);
        assert_eq!(
            with_listeners(snap.clone()).pending[0].listening.is_some(),
            cfg!(target_os = "linux")
        );
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
            0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0 100 0 0 10 0\n   \
            1: 0100007F:1F91 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 4343 1 0 20 4 30 10 -1";
        assert_eq!(listening_inode(table, 8080).as_deref(), Some("4242"));
        assert_eq!(
            listening_inode(table, 8081),
            None,
            "connected, not listening"
        );
        assert_eq!(port_of("/srv/127.0.0.1:8080"), None);
        assert_eq!(port_of("127.0.0.1:99999"), None);
        // A folder decision takes no port row.
        let as_folder = s.decide("demo", "127.0.0.1:8080", Decision::Allow, "console");
        assert!(as_folder.is_err());

        let allowed = s.decide_port("demo", 8080, Decision::Allow, MGMT).unwrap();
        assert!(allowed.changed);
        assert_eq!(allowed.value.ports, [8080]);
        assert!(allowed.value.pending.is_empty());
        assert_eq!(ask(8080, true), "granted");
        assert!(s.decide_port("demo", 47992, Decision::Allow, MGMT).is_err());
        // The runner reads the granted ports from the grants file.
        let grants = std::fs::read_to_string(s.runner_dir.join(GRANTS_FILE)).unwrap();
        assert!(grants.contains("\"ports\""), "{grants}");

        s.decide_port("demo", 8080, Decision::Deny, MGMT).unwrap();
        assert_eq!(ask(8080, true), "denied");
        let forgotten = s.decide_port("demo", 8080, Decision::Forget, MGMT).unwrap();
        assert!(forgotten.value.ports.is_empty() && forgotten.value.denied_ports.is_empty());
        assert!(
            !s.decide_port("demo", 8080, Decision::Forget, MGMT)
                .unwrap()
                .changed
        );
        assert_eq!(ask(8080, true), "pending");
    }

    use super::netpath::FakeNet;

    /// A store over `f` whose desk user has `Z:` mapped to `\\nas\games`, where `roms` and
    /// `saves` answer as folders.
    fn net_store(f: &Fixture) -> (AccessStore, Arc<FakeNet>) {
        net_store_with(f, FakeNet::default())
    }

    fn net_store_with(f: &Fixture, net: FakeNet) -> (AccessStore, Arc<FakeNet>) {
        net.map('Z', Drive::Share(r"\\nas\games".into()));
        for dir in [r"\\nas\games\roms", r"\\nas\games\saves"] {
            net.answer(dir, Ok(dir));
        }
        let net = Arc::new(net);
        (f.store().with_net(net.clone()), net)
    }

    fn ask_net(s: &AccessStore, raw: &str, write: bool) -> RequestOutcome {
        let asked = [(raw.to_string(), write)];
        s.request("demo", &asked, None).unwrap().value.remove(0)
    }

    /// The probe's answer inside a store error.
    fn refusal_of(e: &io::Error) -> Option<NetRefusal> {
        e.get_ref()?.downcast_ref::<NetRefusal>().copied()
    }

    /// A plugin's request for a share, by its UNC path or a mapped letter, becomes a row by its
    /// spelling alone: nothing opens the folder before the operator's yes.
    #[test]
    fn a_network_request_pends_without_touching_the_share() {
        let f = fixture();
        let (s, net) = net_store(&f);
        let acl = acl_calls();
        let unc = ask_net(&s, "//nas/games/roms/", false);
        let mapped = ask_net(&s, r"Z:\saves", true);
        assert_eq!(
            (unc.path.as_str(), unc.outcome.as_str(), unc.network),
            (r"\\nas\games\roms", "pending", true)
        );
        assert_eq!(
            (
                mapped.path.as_str(),
                mapped.outcome.as_str(),
                mapped.network
            ),
            (r"\\nas\games\saves", "pending", true)
        );
        assert_eq!(ask_net(&s, r"\\nas\games\roms", false).outcome, "pending");
        assert_eq!(net.probes(), 0, "no probe before the yes");
        assert_eq!(acl_calls(), acl);
        let rows = s.snapshot_for("demo").unwrap().pending;
        assert!(rows.iter().all(|r| r.network && !r.files));
        assert_eq!(rows[0].spelled, None);
        assert_eq!(rows[1].spelled.as_deref(), Some(r"Z:\saves"));
        assert!(rows[1].write);
    }

    #[test]
    fn a_network_path_is_refused_by_its_shape_before_any_row() {
        let f = fixture();
        let (s, net) = net_store(&f);
        for (raw, rule) in [
            (r"\\nas\games", "refused:broad_root"),
            (r"Z:\", "refused:broad_root"),
            (r"\\HOSTPC\games\roms", "refused:protected_path"),
            (r"\\localhost\games\roms", "refused:protected_path"),
            (r"\\nas\c$\Users", "refused:protected_path"),
            (r"\\nas\games\roms\..\private", "refused:parent_traversal"),
            (r"Z:\roms\..\..\x", "refused:parent_traversal"),
            (r"\\nas\games\roms\*", "refused:unsupported"),
        ] {
            let answer = ask_net(&s, raw, false);
            assert_eq!(
                (answer.outcome.as_str(), answer.network),
                (rule, true),
                "{raw}"
            );
        }
        assert!(s.snapshot_for("demo").unwrap().pending.is_empty());
        assert_eq!(net.probes(), 0);
    }

    /// A device spelling reaches a redirector as well as `\\server` does, so it is refused as
    /// written and leaves no row.
    #[test]
    fn a_device_spelling_is_refused_before_anything_resolves_it() {
        let f = fixture();
        let (s, net) = net_store(&f);
        for raw in [
            r"\\?\GLOBALROOT\Device\Mup\evil\share\x",
            r"\\.\GLOBALROOT\Device\LanmanRedirector\evil\share",
            r"\??\UNC\evil\share\x",
            r"\\.\pipe\x",
        ] {
            let answer = ask_net(&s, raw, false);
            assert_eq!(
                (answer.path.as_str(), answer.outcome.as_str()),
                (raw, "refused:not_absolute"),
                "{raw}"
            );
        }
        assert!(s.snapshot_for("demo").unwrap().pending.is_empty());
        assert_eq!(net.probes(), 0);
    }

    /// With nobody signed in, a letter the host lacks can't be told; a letter a stored link pins
    /// and a letter a pending row spells still can.
    #[test]
    fn a_signed_out_desk_answers_from_what_is_stored() {
        let f = fixture();
        let (s, net) = net_store(&f);
        net.map('X', Drive::Share(r"\\nas\other".into()));
        assert_eq!(ask_net(&s, r"Z:\roms", false).outcome, "pending");
        assert_eq!(ask_net(&s, r"X:\new", false).outcome, "pending");
        s.decide("demo", r"\\nas\games\roms", Decision::Allow, "console")
            .unwrap();
        let gone = Drive::SignedOut { host_has: false };
        for letter in ['X', 'Y', 'Z'] {
            net.map(letter, gone.clone());
        }
        let unknown = ask_net(&s, r"Y:\roms", false);
        assert_eq!(
            (unknown.outcome.as_str(), unknown.network),
            ("unreachable", true)
        );
        let linked = ask_net(&s, r"Z:\roms\snes", false);
        assert_eq!(
            (linked.path.as_str(), linked.outcome.as_str()),
            (r"\\nas\games\roms\snes", "granted")
        );
        assert_eq!(ask_net(&s, r"X:\new", false).outcome, "pending");
        net.map('D', Drive::SignedOut { host_has: true });
        assert!(
            !ask_net(&s, r"D:\Games", false).network,
            "the host's own disk"
        );
        let err = s
            .grant("demo", Path::new(r"Y:\roms"), false, "cli")
            .unwrap_err();
        assert_eq!(refusal_of(&err), Some(NetRefusal::SignedOut));
    }

    /// The yes probes the folder as the desk user, then stores its plain UNC path and the
    /// spelling the plugin used, with no ACE. A probe that fails stores nothing.
    #[test]
    fn allowing_a_network_folder_stores_its_unc_path_and_its_link() {
        let f = fixture();
        let (s, net) = net_store(&f);
        assert_eq!(ask_net(&s, r"z:/roms", true).outcome, "pending");
        let acl = acl_calls();
        let snap = s
            .decide("demo", r"\\nas\games\roms", Decision::Allow, "console")
            .unwrap()
            .value;
        assert_eq!(acl_calls(), acl, "a network grant gets no ACE");
        assert_eq!(net.probes(), 1);
        assert!(snap.pending.is_empty());
        let g = &snap.grants[0];
        assert_eq!(
            (g.path.as_str(), g.network, g.write, g.by.as_str()),
            (r"\\nas\games\roms", true, true, "console")
        );
        let links = s.load_access().unwrap()["demo"].links.clone();
        assert_eq!(
            links,
            BTreeMap::from([(r"Z:\roms".into(), r"\\nas\games\roms".into())])
        );

        for (found, want) in [
            (Err(NetRefusal::SignedOut), NetRefusal::SignedOut),
            (Err(NetRefusal::Offline), NetRefusal::Offline),
            (Err(NetRefusal::NotFolder), NetRefusal::NotFolder),
        ] {
            net.answer(r"\\nas\games\saves", found);
            assert_eq!(ask_net(&s, r"\\nas\games\saves", false).outcome, "pending");
            let err = s
                .decide("demo", r"\\nas\games\saves", Decision::Allow, "console")
                .unwrap_err();
            assert_eq!(refusal_of(&err), Some(want));
            let snap = s.snapshot_for("demo").unwrap();
            assert_eq!(snap.grants.len(), 1, "{want:?} stores nothing");
            assert_eq!(snap.pending.len(), 1, "the row waits for another yes");
        }
        // A folder that resolves onto this computer is refused once the probe says so.
        net.answer(r"\\nas\games\saves", Ok(r"\\localhost\c\saves"));
        let err = s
            .decide("demo", r"\\nas\games\saves", Decision::Allow, "console")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(s.snapshot_for("demo").unwrap().grants.len(), 1);
        assert_eq!(acl_calls(), acl);
    }

    /// A share that does not answer holds the probe, never the yes: it fails as offline in time.
    #[test]
    fn a_silent_share_fails_the_yes_in_time() {
        let f = fixture();
        let stall = PROBE_WAIT * 4;
        let (s, _) = net_store_with(
            &f,
            FakeNet {
                stall,
                ..Default::default()
            },
        );
        assert_eq!(ask_net(&s, r"\\nas\games\roms", false).outcome, "pending");
        let started = std::time::Instant::now();
        let err = s
            .decide("demo", r"\\nas\games\roms", Decision::Allow, "console")
            .unwrap_err();
        assert!(started.elapsed() < stall);
        assert_eq!(refusal_of(&err), Some(NetRefusal::Offline));
        assert!(s.snapshot_for("demo").unwrap().grants.is_empty());
    }

    /// A granted letter resolves through its stored link: mapping `Z:` elsewhere later sends no
    /// call to the new server.
    #[test]
    fn a_granted_letter_keeps_the_server_it_was_granted_on() {
        let f = fixture();
        let (s, net) = net_store(&f);
        s.grant("demo", Path::new(r"Z:\roms"), false, "cli")
            .unwrap();
        net.map('Z', Drive::Share(r"\\evil\games".into()));
        let target = s.net_grant_for("demo", r"Z:\roms\x.sfc", false).unwrap();
        assert_eq!(target.path, PathBuf::from(r"\\nas\games\roms\x.sfc"));
        assert_eq!(target.root, PathBuf::from(r"\\nas\games\roms"));
        let again = ask_net(&s, r"Z:\roms\snes", false);
        assert_eq!(
            (again.path.as_str(), again.outcome.as_str()),
            (r"\\nas\games\roms\snes", "granted")
        );
    }

    /// A share may lead a path to another one (a DFS name). A yes on the name grants nothing:
    /// the row comes back naming where it leads, and a second yes grants that, with the name as
    /// its link. A form's folder asks again too; the operator's own grant goes where it leads.
    #[test]
    fn a_share_that_leads_elsewhere_asks_again() {
        let f = fixture();
        let (s, net) = net_store(&f);
        for name in ["roms", "saves", "bios"] {
            let real = format!(r"\\real\share\{name}");
            net.answer(&format!(r"\\dfs\ns\{name}"), Ok(&real));
            net.answer(&real, Ok(&real));
        }
        assert_eq!(ask_net(&s, r"\\dfs\ns\roms", false).outcome, "pending");
        let snap = (s.decide("demo", r"\\dfs\ns\roms", Decision::Allow, "console"))
            .unwrap()
            .value;
        assert!(snap.grants.is_empty());
        let rows: Vec<_> = (snap.pending.iter())
            .map(|r| (r.path.as_str(), r.spelled.as_deref()))
            .collect();
        assert_eq!(rows, [(r"\\real\share\roms", Some(r"\\dfs\ns\roms"))]);
        let twice = s.decide("demo", r"\\dfs\ns\roms", Decision::Allow, "console");
        assert!(
            twice.map_or(true, |m| m.value.grants.is_empty()),
            "a second yes on the name grants nothing"
        );
        assert_eq!(ask_net(&s, r"\\dfs\ns\roms", false).outcome, "pending");
        assert_eq!(
            s.snapshot_for("demo").unwrap().pending.len(),
            1,
            "no second row"
        );
        assert!(s
            .net_grant_for("demo", r"\\dfs\ns\roms\a.sfc", false)
            .is_none());
        s.decide("demo", r"\\real\share\roms", Decision::Allow, "console")
            .unwrap();
        let target = s
            .net_grant_for("demo", r"\\dfs\ns\roms\a.sfc", false)
            .unwrap();
        assert_eq!(target.path, PathBuf::from(r"\\real\share\roms\a.sfc"));
        assert!(s.snapshot_for("demo").unwrap().pending.is_empty());

        s.hand("demo", Path::new(r"\\dfs\ns\saves"), true, "config")
            .unwrap();
        let snap = s.snapshot_for("demo").unwrap();
        assert_eq!(
            snap.grants.len(),
            1,
            "a form's yes on the name grants nothing"
        );
        assert_eq!(snap.pending[0].path, r"\\real\share\saves");
        s.hand("demo", Path::new(r"\\dfs\ns\saves"), true, "config")
            .unwrap();
        assert_eq!(
            s.snapshot_for("demo").unwrap().grants.len(),
            1,
            "nor a second"
        );
        s.grant("demo", Path::new(r"\\dfs\ns\bios"), false, "cli")
            .unwrap();
        assert!(s.net_grant_for("demo", r"\\dfs\ns\bios\x", false).is_some());
    }

    /// A device spelling names a redirector, so a write there is never the plugin's: nothing
    /// resolves it to find out.
    #[test]
    fn a_device_spelled_target_is_never_writable() {
        let f = fixture();
        let (s, _) = net_store(&f);
        s.grant("demo", Path::new(r"\\nas\games\roms"), true, "cli")
            .unwrap();
        assert!(s.may_write("demo", Path::new(r"\\nas\games\roms\x")));
        for raw in [
            r"\\?\GLOBALROOT\Device\Mup\nas\games\roms\x",
            r"\??\UNC\nas\games\roms\x",
        ] {
            assert!(!local_spelling(Path::new(raw)), "{raw}");
            assert!(!s.may_write("demo", Path::new(raw)), "{raw}");
        }
        assert!(local_spelling(&f.store_dir));
    }

    #[test]
    fn net_grant_for_holds_only_paths_inside_the_plugin_s_own_grants() {
        let f = fixture();
        let (s, _) = net_store(&f);
        s.grant("demo", Path::new(r"\\nas\games\roms"), false, "cli")
            .unwrap();
        let held = |id: &str, raw: &str, write: bool| s.net_grant_for(id, raw, write).is_some();
        assert!(held("demo", r"\\NAS\games\roms\snes\a.sfc", false));
        assert!(held("demo", "//nas/games/roms", false));
        assert!(!held("demo", r"\\nas\games\romsx\a.sfc", false));
        assert!(!held("demo", r"\\nas\games", false));
        assert!(!held("demo", r"\\nas\games\roms\..\saves\a", false));
        assert!(!held("demo", r"\\nas\games\roms\*.sfc", false));
        assert!(
            !held("demo", r"\\nas\games\roms\a.sfc", true),
            "a read grant"
        );
        assert!(!held("other", r"\\nas\games\roms\a.sfc", false));
        assert!(!s.may_write("demo", Path::new(r"\\nas\games\roms\a.sfc")));
        s.grant("demo", Path::new(r"\\nas\games\roms"), true, "cli")
            .unwrap();
        assert!(held("demo", r"\\nas\games\roms\a.sfc", true));
        assert!(s.may_write("demo", Path::new(r"\\nas\games\roms\a.sfc")));
    }

    /// A network grant binds nothing for a runner and settles no ACE when it goes.
    #[test]
    fn a_network_grant_is_no_runner_root() {
        let f = fixture();
        let (s, _) = net_store(&f);
        let games = f.dir("data/games");
        s.grant("demo", &games, false, "cli").unwrap();
        s.grant("demo", Path::new(r"Z:\roms"), true, "cli").unwrap();
        let local = vec![(games.to_string_lossy().into_owned(), false)];
        assert_eq!(targets(&s.runner_roots(&BTreeMap::new())), local);
        let roots = s.plugin_roots("demo", &PluginManifest::default());
        assert_eq!(targets(&roots), local);
        assert_eq!(s.grants_for("demo").len(), 1);
        assert_eq!(s.snapshot_for("demo").unwrap().grants.len(), 2);
        let removes = acl_removes();
        s.revoke("demo", Path::new(r"\\nas\games\roms")).unwrap();
        assert_eq!(acl_removes(), removes);
        assert_eq!(s.snapshot_for("demo").unwrap().grants.len(), 1);
    }
}
