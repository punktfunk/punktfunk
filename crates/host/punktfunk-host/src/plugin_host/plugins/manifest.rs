//! What an installed plugin declares about itself: the paths it reads, whether it needs the
//! network, and the commands the host may run on its behalf.
//!
//! The manifest is a `punktfunk` block in the package's own `package.json`, so it is part of the
//! reviewed, hash-pinned tarball rather than something a running plugin can choose. It is the only
//! source of a plugin-owned command: the host builds every argv from a template here, with the
//! parameters validated per launch, instead of running a string the plugin answers with.
//!
//! Pin: `manifest_tests` below, and `library::launch::exec` for the launch half.

use super::access::AccessStore;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One argv template the host may run for this plugin.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ExecTemplate {
    /// A bare program name resolved from `PATH`, or an absolute path under a declared root.
    pub exe: String,
    /// argv after the program. `{param}` is replaced by a validated value, never by a shell.
    #[serde(default)]
    pub args: Vec<String>,
    /// Parameter name → what a value may look like. Anything not listed cannot be passed.
    #[serde(default)]
    pub params: BTreeMap<String, ParamKind>,
    /// Working directory, if the program needs one. Absolute, under a declared root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// The shapes a template parameter may take. Deliberately a closed set of character classes
/// rather than plugin-supplied patterns: a regex from a package is a validator nobody reviewed.
///
/// No value may begin with `-`: it becomes one argv element, and a program that reads it as a
/// flag is the one way a validated value still changes what runs.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ParamKind {
    /// Printable text — a game or bottle name, which legitimately carries punctuation. Safe
    /// because it is quoted into exactly one argv element, never parsed as syntax.
    Name,
    /// `[A-Za-z0-9._-]`, for ids and core names.
    Id,
    /// ASCII digits.
    Digits,
    /// An absolute path on a local disk, checked against the plugin's roots at launch.
    Path,
    /// Extra argv elements — the operator's own flags for this program, each its own element.
    /// The one kind that may start with `-`, because flags are what it is for, and the one that
    /// may be given more than once. The program itself still comes from the template.
    Args,
}

/// A plugin's `punktfunk` block.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct PluginManifest {
    /// Must be 1. A later schema is refused rather than guessed at.
    #[serde(default)]
    pub schema: u32,
    /// The id the plugin registers under (`definePlugin({ name })`), which is also its provider
    /// id in the library. How a launch finds the templates it may use.
    #[serde(default)]
    pub id: String,
    /// Paths the plugin reads. Absolute, or `~`-rooted.
    #[serde(default)]
    pub reads: Vec<String>,
    /// Folders it reads the files of, nothing below: a Windows library folder holds a game tree
    /// that a `reads` entry would rewrite file by file. Bound like `reads` on Linux. Outside
    /// [`Self::roots`]: a path below one is not the plugin's to hand a launch.
    #[serde(default)]
    pub files: Vec<String>,
    /// Paths it also writes.
    #[serde(default)]
    pub writes: Vec<String>,
    /// Whether it needs to reach the network at all.
    #[serde(default)]
    pub network: bool,
    /// Windows registry keys it reads, `HKLM\…` or `HKCU\…`. An ACE per key once the plugin
    /// runs in its own AppContainer; a Linux sandbox has nothing to bind for them.
    #[serde(default)]
    pub registry: Vec<String>,
    /// Templates the host may run, by name.
    #[serde(default)]
    pub exec: BTreeMap<String, ExecTemplate>,
}

impl PluginManifest {
    /// Whether what it lists belongs to one account: a path under `~` or a key under `HKCU`.
    /// Such a source answers for whoever the runner is, so a seat reading the box's catalog
    /// leaves it out.
    #[cfg_attr(not(windows), allow(dead_code, reason = "a Windows seat reads it"))]
    pub fn per_account(&self) -> bool {
        self.reads
            .iter()
            .chain(self.files.iter())
            .chain(self.writes.iter())
            .any(|p| home_spelled(p))
            || self
                .registry
                .iter()
                .any(|k| k.to_ascii_uppercase().starts_with("HKCU\\"))
    }

    /// Every root the runner binds for this plugin, and whether it binds it writable: its
    /// declared `reads`, a declared write that binds with no grant (under `/tmp`), and the
    /// operator's grants. Each passes the runner's own refusal ([`AccessStore::may_bind`]), so a
    /// manifest that names `~/.config/punktfunk` reaches nothing there, and none is a share. A
    /// `files` root is the runner's alone: a path below it is not the plugin's to hand a launch.
    ///
    /// A package cannot know where someone keeps their ROMs or installs their games, so the
    /// grants are how those paths become usable without the package asking for the whole disk.
    pub fn roots(&self) -> Vec<(PathBuf, bool)> {
        self.roots_in(&AccessStore::open(home_of(&self.id)), true)
    }

    /// [`Self::roots`] with the grants in `store`. Without `homes`, a declared root spelled
    /// under `~` counts for nothing: on Windows it names every profile, and the runner binds
    /// none of them.
    fn roots_in(&self, store: &AccessStore, homes: bool) -> Vec<(PathBuf, bool)> {
        (self.entries_in(store, homes).into_iter())
            .filter(|(root, _, _)| on_local_disk(root))
            .filter(|(root, write, operator)| {
                let real = root.canonicalize().unwrap_or_else(|_| root.clone());
                store.may_bind(root, &real, *write, *operator)
            })
            .map(|(root, write, _)| (root, write))
            .collect()
    }

    /// Every declared root and every grant in `store`, expanded and unfiltered, as `(root,
    /// write, operator)`. `operator` marks a grant: only the operator's yes makes one.
    fn entries_in(&self, store: &AccessStore, homes: bool) -> Vec<(PathBuf, bool, bool)> {
        let grants = store.grants_for(&self.id);
        let declared = (self.reads.iter().map(|p| (p.as_str(), false, false)))
            .chain(self.writes.iter().map(|p| (p.as_str(), true, false)))
            .filter(|(p, _, _)| homes || !home_spelled(p));
        let granted =
            (grants.iter().filter(|g| !g.files)).map(|g| (g.path.as_str(), g.write, true));
        declared
            .chain(granted)
            .flat_map(|(p, write, operator)| {
                expand_home(p)
                    .into_iter()
                    .map(move |r| (r, write, operator))
            })
            .collect()
    }

    /// Whether a launch may run `candidate` as its program or start in it: a path on a local
    /// disk that no network spelling names, the desk user's drive table included; inside a root
    /// ([`Self::roots`]); and outside every declared `writes` root, as spelled and where it
    /// resolves. The package declared that write, so it may have filled it. A write grant is the
    /// operator's yes, and a title installed into one runs from it. A path not there yet is
    /// judged through its nearest existing folder. At `launch` no link may dangle on the way: the
    /// plugin can still aim one into a write before the spawn.
    pub fn launches_from(&self, candidate: &Path, launch: bool) -> bool {
        self.launches_from_in(candidate, launch, &AccessStore::open(home_of(&self.id)))
    }

    /// [`Self::launches_from`] with the grants and the desk's network in `store`.
    fn launches_from_in(&self, candidate: &Path, launch: bool, store: &AccessStore) -> bool {
        let raw = candidate.to_string_lossy();
        // `\\?\Z:\` reaches a mapped drive as `Z:\` does.
        let plain = raw.strip_prefix(r"\\?\");
        if !on_local_disk(candidate)
            || store.names_network(&self.id, &raw)
            || plain.is_some_and(|p| store.names_network(&self.id, p))
        {
            return false;
        }
        // A part that doesn't resolve yet exists is a link to nothing.
        let dangles = || {
            (candidate.ancestors())
                .take_while(|a| a.canonicalize().is_err())
                .any(|a| a.symlink_metadata().is_ok())
        };
        let real =
            canonical_prefix(candidate).or_else(|| (!launch).then(|| candidate.to_path_buf()));
        let Some(real) = real.filter(|_| !(launch && dangles())) else {
            return false;
        };
        // A share is never opened to learn where it leads.
        let unbidden: Vec<PathBuf> = (self.entries_in(store, true).into_iter())
            .filter(|(_, write, operator)| *write && !*operator)
            .flat_map(|(w, _, _)| {
                let resolved = on_local_disk(&w).then(|| w.canonicalize().ok()).flatten();
                [Some(w), resolved]
            })
            .flatten()
            .collect();
        let within = super::access::within;
        let roots: Vec<PathBuf> = (self.roots_in(store, true).into_iter())
            .map(|(r, _)| r)
            .collect();
        root_in(candidate, &roots).is_some()
            && !(unbidden.iter()).any(|w| within(candidate, w) || within(&real, w))
    }

    /// Is `candidate` inside one of the roots? See [`Self::root_of`].
    pub fn confines(&self, candidate: &Path) -> bool {
        self.root_of(candidate).is_some()
    }

    /// The most specific root ([`Self::roots`]) that holds `candidate`, spelled as `candidate`
    /// spells it, or the network grant that holds it, as its plain UNC path. Both are judged
    /// before anything opens the path, a network one by its spelling alone; another path off a
    /// local disk (a device) holds nothing. See [`root_in`].
    pub fn root_of(&self, candidate: &Path) -> Option<PathBuf> {
        self.root_of_in(candidate, &AccessStore::open(home_of(&self.id)))
    }

    /// [`Self::root_of`] with the network grants in `store`.
    fn root_of_in(&self, candidate: &Path, store: &AccessStore) -> Option<PathBuf> {
        let raw = candidate.to_string_lossy();
        if let Some(net) = store.net_grant_for(&self.id, &raw, false) {
            return Some(net.root);
        }
        if !on_local_disk(candidate) {
            return None;
        }
        let roots: Vec<PathBuf> = self.roots().into_iter().map(|(r, _)| r).collect();
        root_in(candidate, &roots)
    }

    /// Where the host may open `candidate` itself for this plugin: the outermost root, bound
    /// writable when `write`, that holds its real path, and that path, both canonical. The path
    /// as spelled lies in such a root too. The host opens it beneath that root without following
    /// a link ([`crate::emulators::handover`]): one the plugin plants reaches nothing. Only roots
    /// the runner binds count, so on Windows a declared root under `~` is none, nor is a network
    /// grant.
    pub fn reaches(&self, candidate: &Path, write: bool) -> Option<(PathBuf, PathBuf)> {
        if !on_local_disk(candidate) {
            return None;
        }
        let bound = self.roots_in(&AccessStore::open(home_of(&self.id)), !cfg!(windows));
        let roots: Vec<PathBuf> = (bound.into_iter())
            .filter(|(_, writable)| *writable || !write)
            .map(|(r, _)| r)
            .collect();
        root_in(candidate, &roots)?;
        let real = canonical_prefix(candidate)?;
        let root = (roots.iter().filter_map(|r| r.canonicalize().ok()))
            .filter(|r| super::access::within(&real, r))
            .min_by_key(|r| r.as_os_str().len())?;
        Some((root, real))
    }
}

/// A manifest path spelled under the runner's home: `~`, `~/…` or `~\…`.
fn home_spelled(p: &str) -> bool {
    p == "~" || p.starts_with("~/") || p.starts_with("~\\")
}

/// A path on a local disk: on Windows a drive prefix (`C:`, `\\?\C:`), never a share or a
/// device, which the host would reach over the network as itself; elsewhere any absolute path.
pub(crate) fn on_local_disk(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    match p.components().next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        Some(Component::RootDir) => cfg!(not(windows)),
        _ => false,
    }
}

/// The most specific of `roots` that holds `candidate`, spelled as `candidate` spells it. A `..`
/// segment is refused outright. Lexical first; then through the canonical form of its nearest
/// existing ancestor, because `/home` may be a link (`/var/home` on Fedora Atomic), grants are
/// stored canonical, and a rom may not be downloaded yet. A Flatpak `--filesystem=` recreates
/// only the links in the spelling it is given. Windows compares the way grants are stored
/// (`\\?\`, either slash, any case).
fn root_in(candidate: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    if !candidate.is_absolute()
        || candidate
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let longest = |hits: Vec<PathBuf>| hits.into_iter().max_by_key(|r| r.as_os_str().len());
    let lexical: Vec<PathBuf> = roots
        .iter()
        .filter(|root| super::access::within(candidate, root))
        .cloned()
        .collect();
    if !lexical.is_empty() {
        return longest(lexical);
    }
    let real = canonical_prefix(candidate)?;
    let root = longest(
        roots
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .filter(|root| super::access::within(&real, root))
            .collect(),
    )?;
    let spelled = candidate
        .ancestors()
        .find(|a| canonical_prefix(a).as_deref() == Some(root.as_path()));
    Some(spelled.map_or(root.clone(), Path::to_path_buf))
}

/// `p` with its nearest existing ancestor canonicalized and the rest appended as written.
fn canonical_prefix(p: &Path) -> Option<PathBuf> {
    p.ancestors().find_map(|a| {
        let (real, rest) = (a.canonicalize().ok()?, p.strip_prefix(a).ok()?);
        Some(if rest.as_os_str().is_empty() {
            real
        } else {
            real.join(rest)
        })
    })
}

/// `~/x` under every home it may mean ([`plugin_homes`]); `%ProgramData%/x` and the other
/// machine-wide Windows roots through their variable; any other path as written.
fn expand_home(p: &str) -> Vec<PathBuf> {
    if let Some(rest) = p.strip_prefix("~/") {
        return plugin_homes().into_iter().map(|h| h.join(rest)).collect();
    }
    vec![expand_env_prefix(p)]
}

/// `%NAME%/rest` with the variable's value, when the name is one of the machine-wide roots a
/// Windows launcher installs under. Anything else, or an unset variable, stays as written.
pub(super) fn expand_env_prefix(p: &str) -> PathBuf {
    const ROOTS: [&str; 4] = [
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "SystemDrive",
    ];
    let expanded = p.strip_prefix('%').and_then(|after| {
        let (name, rest) = after.split_once('%')?;
        let name = ROOTS.iter().find(|r| r.eq_ignore_ascii_case(name))?;
        let value = std::env::var(name).ok()?;
        Some(format!("{value}{rest}"))
    });
    PathBuf::from(expanded.unwrap_or_else(|| p.to_string()))
}

/// The homes a manifest's `~` names. The Windows host is a service whose own profile is
/// `systemprofile`, where no launcher is ever installed, so there it is every real user profile;
/// on a Windows seat host, the seat account's alone.
fn plugin_homes() -> Vec<PathBuf> {
    #[cfg(windows)]
    if pf_paths::seat::role().is_seat_host() {
        return seat_home().into_iter().collect();
    }
    #[cfg(windows)]
    {
        // `C:` joined with `Users` is drive-relative, so the separator is spelled out.
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let base = PathBuf::from(format!("{drive}\\Users"));
        let people = std::fs::read_dir(&base)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                !matches!(
                    name.as_str(),
                    "public" | "default" | "default user" | "all users"
                )
            })
            .map(|e| e.path());
        let mut homes: Vec<PathBuf> = people.chain(home_dir()).collect();
        homes.dedup();
        homes
    }
    #[cfg(not(windows))]
    home_dir().into_iter().collect()
}

/// The profile folder of the account signed in to this seat host's session, which stays the
/// same for the host's life.
#[cfg(windows)]
fn seat_home() -> Option<PathBuf> {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(home) = HOME.get() {
        return Some(home.clone());
    }
    let home = crate::windows::interactive::session_user_var("USERPROFILE")?;
    Some(HOME.get_or_init(|| PathBuf::from(home)).clone())
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    // The service's profile on Windows, whoever runs this: an elevated `plugins grant` from the
    // operator's prompt must resolve roots as the service does, or its converge drops a grant
    // in the operator's own profile.
    #[cfg(windows)]
    let home = std::env::var_os("SystemRoot")
        .filter(|s| !s.is_empty())
        .map(|root| PathBuf::from(root).join(r"System32\config\systemprofile"));
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(PathBuf::from);
    home.filter(|p| !p.as_os_str().is_empty())
}

/// Does `value` match `kind`? Length is capped here too: every value ends up as one argv element.
/// A path is absolute and on a local disk ([`on_local_disk`]), or a share in its plain spelling
/// (`\\server\share\…`), judged before anything opens it. A share passes by shape alone: only a
/// network grant confines it ([`PluginManifest::root_of`]), and this host never opens it.
pub fn param_ok(kind: ParamKind, value: &str) -> bool {
    if value.is_empty() || value.chars().any(char::is_control) {
        return false;
    }
    if kind == ParamKind::Args {
        return value.len() <= 256;
    }
    if value.starts_with('-') {
        return false;
    }
    match kind {
        ParamKind::Name => value.len() <= 128,
        ParamKind::Id => {
            value.len() <= 128
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        }
        ParamKind::Digits => value.len() <= 32 && value.bytes().all(|b| b.is_ascii_digit()),
        ParamKind::Path => {
            let local = Path::new(value).is_absolute() && on_local_disk(Path::new(value));
            value.len() <= 4096 && (local || plain_share(value))
        }
        // Handled above, before the leading-dash refusal.
        ParamKind::Args => true,
    }
}

/// `\\server\share\…` with a folder or file below the share, in backslashes: never the device
/// forms (`\\?\UNC\…`, `\\.\…`), a climbing segment or a pattern.
fn plain_share(value: &str) -> bool {
    use super::netpath;
    value.starts_with(r"\\")
        && !value.starts_with(r"\\?")
        && !value.starts_with(r"\\.")
        && !value.contains('/')
        && netpath::unc(value).is_some_and(|unc| {
            !netpath::unsafe_path(&unc) && unc.trim_start_matches('\\').split('\\').count() >= 3
        })
}

/// [`granted_roots`] against a chosen store dir, so a test never opens the real config.
/// `~/` spells in a v1 grant expand through [`expand_home`], the same rule declared roots
/// follow.
#[cfg(test)]
pub(crate) fn granted_roots_in(id: &str, config_dir: PathBuf) -> Vec<PathBuf> {
    crate::plugins::access::AccessStore::open(config_dir)
        .grants_for(id)
        .into_iter()
        .filter(|g| !g.files)
        .flat_map(|g| expand_home(&g.path))
        .collect()
}

/// Extra roots granted a plugin, by id: `plugin-run/plugin-grants.json` under [`home_of`] `id`,
/// via [`crate::plugins::access::AccessStore`].
///
/// Written by `punktfunk-host plugins grant` or an `allow` decision, never by a plugin — the
/// file is the answer to "this package may also reach here", so nothing in the plugin lane may
/// edit it. [`PluginManifest::roots`] reads the same file.
#[cfg(test)]
pub fn granted_roots(id: &str) -> Vec<PathBuf> {
    granted_roots_in(id, home_of(id))
}

/// Whether `id` is a plugin of this seat's own runner, installed in its own `plugins/`
/// ([`runner_plugins`]): its manifest and grants are the seat's, never the box's copy of a
/// plugin of that id.
pub fn seat_owns(id: &str) -> bool {
    seat_runs_its_own() && runner_plugins().contains_key(id)
}

/// Whether this is a seat host reading the box's library: its runner runs as the seat's account,
/// and what its plugins publish is the seat's.
pub fn seat_runs_its_own() -> bool {
    pf_paths::seat::role().is_seat_host() && pf_paths::seat::box_library_dir().is_some()
}

/// Where plugin `id`'s manifest and grants live: this seat's own config dir for [`seat_owns`],
/// else the library dir, which is the box's copy on a seat and this host's own elsewhere.
pub fn home_of(id: &str) -> PathBuf {
    if seat_owns(id) {
        pf_paths::config_dir()
    } else {
        pf_paths::seat::library_dir()
    }
}

/// The plugins this host's runner starts, each manifest keyed by the id it declares. A seat's are
/// its own, never the box's. On a person's own account only those their own lane installed
/// ([`person_plugins`]).
///
/// Installed means what the runner discovers: the dependencies of `<config>/plugins/package.json`,
/// not every package under `node_modules`, where a plugin's own libraries live too. Without that
/// file the tree is scanned. An id is one lowercase path component, and an id two packages claim
/// is refused for both. Read fresh: installs and updates land between launches.
pub fn runner_plugins() -> BTreeMap<String, PluginManifest> {
    let config = pf_paths::config_dir();
    let theirs = pf_paths::seat::own_account().then(|| person_plugins(&config));
    installed_in(&config.join("plugins"), theirs.as_ref())
}

/// What the person's own lane installed, under a config dir.
const PERSON_PLUGINS: &str = "person-plugins.json";

/// On a person's own account, the plugin packages their own lane installed, in
/// `plugin-run/person-plugins.json`. Their runner starts these alone (`PUNKTFUNK_PERSON_PLUGINS`)
/// and can't write the list. A missing or unreadable list names none.
pub(crate) fn person_plugins(config: &Path) -> BTreeSet<String> {
    std::fs::read(config.join(super::RUNNER_DATA_DIR).join(PERSON_PLUGINS))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Puts package `pkg` on [`person_plugins`] (`theirs`) or takes it off. The store's jobs call
/// this on a person's own account, where the store answers their lane alone.
pub(crate) fn mark_person(config: &Path, pkg: &str, theirs: bool) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let mut marks = person_plugins(config);
    let changed = match theirs {
        true => marks.insert(pkg.to_string()),
        false => marks.remove(pkg),
    };
    if !changed {
        return Ok(());
    }
    let dir = config.join(super::RUNNER_DATA_DIR);
    pf_paths::create_private_dir(&dir).with_context(|| format!("create {}", dir.display()))?;
    let path = dir.join(PERSON_PLUGINS);
    pf_paths::replace_file(&path, &serde_json::to_vec(&marks)?)
        .with_context(|| format!("replace {}", path.display()))
}

/// The plugins installed under `plugins`, of the top-level packages `only` names when given.
fn installed_in(
    plugins: &Path,
    only: Option<&BTreeSet<String>>,
) -> BTreeMap<String, PluginManifest> {
    let modules = plugins.join("node_modules");
    let dirs = match top_level_packages(plugins) {
        Some(names) => names
            .iter()
            .filter(|n| only.is_none_or(|only| only.contains(*n)))
            .map(|n| modules.join(n))
            .collect(),
        None if only.is_some() => Vec::new(),
        None => package_dirs(&modules),
    };
    let mut out = BTreeMap::new();
    let mut claimed_twice = std::collections::BTreeSet::new();
    for dir in dirs {
        let Some(manifest) = read_package(&dir) else {
            continue;
        };
        if manifest.schema != 1 || !valid_id(&manifest.id) {
            tracing::warn!(
                package = %dir.display(),
                schema = manifest.schema,
                id = %manifest.id,
                "plugin manifest unusable: schema must be 1 and the id one lowercase path component"
            );
            continue;
        }
        if out.contains_key(&manifest.id) {
            claimed_twice.insert(manifest.id.clone());
            continue;
        }
        out.insert(manifest.id.clone(), manifest);
    }
    for id in claimed_twice {
        tracing::warn!(%id, "plugin manifest refused: two installed packages claim this id");
        out.remove(&id);
    }
    out
}

/// The id rule the runner, the catalog and plugin registration share ([`crate::slug::plugin_id`]):
/// the id names a state dir and a socket, and registers as the plugin.
pub(crate) fn valid_id(id: &str) -> bool {
    crate::slug::plugin_id(id)
}

/// The plugins dir's own `dependencies`, or `None` when it has no readable `package.json`.
fn top_level_packages(plugins: &Path) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct Root {
        #[serde(default)]
        dependencies: BTreeMap<String, serde_json::Value>,
    }
    let text = std::fs::read_to_string(plugins.join("package.json")).ok()?;
    let root = serde_json::from_str::<Root>(&text).ok()?;
    let plain = |n: &String| {
        Path::new(n)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    };
    Some(root.dependencies.into_keys().filter(plain).collect())
}

/// The manifest declaring `id`, if one is installed where it lives ([`home_of`]).
pub fn for_provider(id: &str) -> Option<PluginManifest> {
    installed_in(&home_of(id).join("plugins"), None).remove(id)
}

/// The provider id package `pkg` declares in `plugins`, read before an uninstall takes its
/// files away. A bare name is the runner's first-party shorthand: `playnite` is
/// `@punktfunk/plugin-playnite`.
pub fn id_of_package(plugins: &Path, pkg: &str) -> Option<String> {
    let pkg = match pkg.trim() {
        p if p.starts_with('@') || p.contains('/') || p.starts_with("punktfunk-plugin-") => {
            p.to_string()
        }
        bare => format!("@punktfunk/plugin-{bare}"),
    };
    read_package(&plugins.join("node_modules").join(pkg))
        .map(|m| m.id)
        .filter(|id| valid_id(id))
}

/// `node_modules/<name>` plus `node_modules/@scope/<name>`.
fn package_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let scoped = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('@'));
        if scoped {
            out.extend(
                std::fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        p.is_dir().then_some(p)
                    }),
            );
        } else {
            out.push(path);
        }
    }
    out
}

#[derive(Deserialize)]
struct PackageJson {
    #[serde(default)]
    punktfunk: Option<PluginManifest>,
}

fn read_package(dir: &Path) -> Option<PluginManifest> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    match serde_json::from_str::<PackageJson>(&text) {
        Ok(pkg) => pkg.punktfunk,
        Err(e) => {
            tracing::warn!(package = %dir.display(), error = %e, "plugin manifest: unreadable");
            None
        }
    }
}

#[cfg(test)]
mod manifest_tests {
    use super::*;
    use crate::test_support::abs;

    fn manifest(reads: &[&str]) -> PluginManifest {
        PluginManifest {
            schema: 1,
            // An id no grants file in a test environment carries.
            id: "demo-no-grants".into(),
            reads: reads.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        }
    }

    fn package(modules: &Path, name: &str, id: &str) {
        let dir = modules.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let body = serde_json::json!({ "name": name, "punktfunk": { "schema": 1, "id": id } });
        std::fs::write(dir.join("package.json"), body.to_string()).unwrap();
    }

    #[test]
    fn installed_means_what_the_runner_discovers() {
        let tmp = crate::test_support::tempdir().unwrap();
        let plugins = tmp.path();
        let modules = plugins.join("node_modules");
        package(&modules, "@punktfunk/plugin-steam", "steam");
        package(&modules, "@punktfunk/plugin-kit", "kit-library");
        package(&modules, "plugin-twin-a", "twin");
        package(&modules, "plugin-twin-b", "twin");
        package(&modules, "plugin-bad", "../plugins");
        let deps = serde_json::json!({ "dependencies": {
            "@punktfunk/plugin-steam": "0.2.2",
            "plugin-twin-a": "1", "plugin-twin-b": "1", "plugin-bad": "1",
        }});
        std::fs::write(plugins.join("package.json"), deps.to_string()).unwrap();
        // A library is not a plugin, a claimed-twice id is nobody's, a path is not an id.
        assert_eq!(
            installed_in(plugins, None).into_keys().collect::<Vec<_>>(),
            vec!["steam"]
        );
        // Without the root package.json the tree is scanned, as the runner does.
        std::fs::remove_file(plugins.join("package.json")).unwrap();
        assert!(installed_in(plugins, None).contains_key("kit-library"));
    }

    /// On a person's own account only a package their lane marked counts, and only while it is
    /// a top-level install; the marks live where the runner reads and never writes.
    #[test]
    fn a_person_s_runner_counts_only_what_they_installed() {
        let tmp = crate::test_support::tempdir().unwrap();
        let config = tmp.path();
        let plugins = config.join("plugins");
        let modules = plugins.join("node_modules");
        package(&modules, "@punktfunk/plugin-steam", "steam");
        package(&modules, "@punktfunk/plugin-planted", "planted");
        let deps = serde_json::json!({ "dependencies": {
            "@punktfunk/plugin-steam": "1", "@punktfunk/plugin-planted": "1",
        }});
        std::fs::write(plugins.join("package.json"), deps.to_string()).unwrap();
        let ids = |config: &Path| {
            let marks = person_plugins(config);
            installed_in(&plugins, Some(&marks))
                .into_keys()
                .collect::<Vec<_>>()
        };
        assert!(ids(config).is_empty(), "nothing is theirs yet");
        mark_person(config, "@punktfunk/plugin-steam", true).unwrap();
        assert_eq!(ids(config), ["steam"]);
        let list = config.join("plugin-run").join(PERSON_PLUGINS);
        assert_eq!(
            std::fs::read_to_string(&list).unwrap(),
            r#"["@punktfunk/plugin-steam"]"#
        );
        mark_person(config, "@punktfunk/plugin-steam", false).unwrap();
        assert!(ids(config).is_empty());
        // A mark of a package that isn't a top-level install counts for nothing.
        mark_person(config, "@punktfunk/plugin-kit", true).unwrap();
        std::fs::remove_file(plugins.join("package.json")).unwrap();
        assert!(ids(config).is_empty());
    }

    /// The id comes from the dir the uninstall removes from, under every spelling of the name.
    #[test]
    fn a_package_id_is_read_from_the_dir_given() {
        let tmp = crate::test_support::tempdir().unwrap();
        let modules = tmp.path().join("node_modules");
        package(&modules, "@punktfunk/plugin-steam", "steam");
        package(&modules, "punktfunk-plugin-x", "x-games");
        for (pkg, id) in [
            ("steam", Some("steam")),
            ("@punktfunk/plugin-steam", Some("steam")),
            ("punktfunk-plugin-x", Some("x-games")),
            ("missing", None),
        ] {
            assert_eq!(id_of_package(tmp.path(), pkg).as_deref(), id, "{pkg}");
        }
        assert_eq!(id_of_package(&tmp.path().join("elsewhere"), "steam"), None);
    }

    #[test]
    fn params_take_only_their_own_shape() {
        assert!(param_ok(ParamKind::Name, "Hollow Knight: Silksong"));
        assert!(param_ok(ParamKind::Name, "Sam & Max #2"));
        // Shell syntax is harmless in one quoted argv element; a newline or a leading dash is not.
        assert!(param_ok(ParamKind::Name, "a; rm -rf /"));
        assert!(!param_ok(ParamKind::Name, "two\nlines"));
        assert!(!param_ok(ParamKind::Name, "--output=/etc/passwd"));
        assert!(!param_ok(ParamKind::Path, "-/games/x.sfc"));
        assert!(param_ok(ParamKind::Id, "snes9x_libretro"));
        assert!(!param_ok(ParamKind::Id, "../etc/passwd"));
        assert!(param_ok(ParamKind::Digits, "440"));
        assert!(!param_ok(ParamKind::Digits, "44 0"));
        assert!(param_ok(ParamKind::Args, "--fullscreen"));
        assert!(!param_ok(ParamKind::Args, "--x\ny"));
        assert!(param_ok(ParamKind::Path, &abs("/games/rom.sfc")));
        assert!(!param_ok(ParamKind::Path, "rom.sfc"));
        assert!(!param_ok(ParamKind::Path, ""));
    }

    #[test]
    fn confinement_refuses_traversal_and_foreign_roots() {
        let m = manifest(&[&abs("/games"), &abs("/opt/emu")]);
        let confines = |path: &str| m.confines(Path::new(&abs(path)));
        assert!(confines("/games/snes/rom.sfc"));
        assert!(confines("/opt/emu/cores/x.so"));
        assert!(!confines("/etc/shadow"));
        assert!(!confines("/games/../etc/shadow"));
        assert!(!m.confines(Path::new("relative/path")));
    }

    /// A root the runner refuses to bind confines nothing, and a declared write is no root until
    /// the operator grants it.
    #[test]
    fn confinement_counts_only_what_the_runner_binds() {
        let Some(home) = home_dir() else { return };
        let tmp = crate::test_support::tempdir().unwrap();
        let games = tmp.path().canonicalize().unwrap();
        let m = manifest(&["~/.config/punktfunk", "~/.ssh", games.to_str().unwrap()]);
        assert!(!m.confines(&home.join(".config/punktfunk/mgmt-token")));
        assert!(m
            .reaches(&home.join(".config/punktfunk/mgmt-token"), false)
            .is_none());
        assert!(!m.confines(&home.join(".ssh/id_ed25519")));
        assert!(m.reaches(&games.join("x.sav"), false).is_some());
        assert!(
            m.reaches(&games.join("x.sav"), true).is_none(),
            "a read root takes no write"
        );
        let m = PluginManifest {
            writes: vec!["/games/saves".into()],
            ..manifest(&[])
        };
        assert!(!m.confines(Path::new("/games/saves/x.sav")));

        let store = crate::test_support::tempdir().unwrap();
        let saves = crate::test_support::tempdir().unwrap();
        let saves = saves.path().canonicalize().unwrap();
        AccessStore::open(store.path().to_path_buf())
            .grant(&m.id, &saves, true, "cli")
            .unwrap();
        assert!(m
            .roots_in(&AccessStore::open(store.path().to_path_buf()), true)
            .contains(&(saves, true)));
    }

    /// A program runs from a root the plugin reads or the operator let it write, never from a
    /// write it declared: by spelling, through a link, or once the write is a link itself.
    #[test]
    fn a_program_never_runs_from_a_declared_write() {
        let tmp = crate::test_support::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (reads, granted) = (base.join("reads"), base.join("granted"));
        let declared = reads.join("downloads");
        for dir in [&declared, &granted] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for file in [
            reads.join("game"),
            declared.join("payload"),
            granted.join("run"),
        ] {
            std::fs::write(file, "x").unwrap();
        }
        let m = PluginManifest {
            writes: vec![declared.to_str().unwrap().into()],
            ..manifest(&[reads.to_str().unwrap()])
        };
        let store = AccessStore::open(base.join("store"));
        store.grant(&m.id, &granted, true, "cli").unwrap();
        let runs = |p: &Path, launch| m.launches_from_in(p, launch, &store);
        assert!(runs(&reads.join("game"), true));
        assert!(
            runs(&granted.join("run"), true),
            "an operator's write grant"
        );
        assert!(!runs(&declared.join("payload"), true));
        assert!(!runs(&declared, false), "a cwd follows the same rule");
        assert!(runs(&reads, false));
        assert!(
            runs(&reads.join("later"), true),
            "a title not installed yet"
        );
        assert!(runs(&reads.join("later"), false));
        assert!(!runs(Path::new(r"\\nas\games\x.exe"), false));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&declared, reads.join("link")).unwrap();
            assert!(!runs(&reads.join("link/payload"), true), "through a link");
            std::os::unix::fs::symlink(declared.join("later"), reads.join("dangling")).unwrap();
            assert!(
                !runs(&reads.join("dangling"), true),
                "a link to nothing yet"
            );
            assert!(!runs(&reads.join("dangling/x"), true));
            std::fs::remove_dir_all(&declared).unwrap();
            std::os::unix::fs::symlink(&granted, &declared).unwrap();
            assert!(
                !runs(&declared.join("run"), true),
                "a write swapped for a link"
            );
        }
    }

    /// The host only ever opens a file it may reach as the plugin: a link in a root the plugin
    /// writes counts at its real path.
    #[cfg(unix)]
    #[test]
    fn the_host_opens_only_what_a_link_leaves_inside_the_roots() {
        let tmp = crate::test_support::tempdir().unwrap();
        let (root, outside) = (tmp.path().join("root"), tmp.path().join("outside"));
        std::fs::create_dir_all(root.join("game")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let m = manifest(&[root.join("game").to_str().unwrap(), root.to_str().unwrap()]);
        let real = root.canonicalize().unwrap();
        assert_eq!(
            m.reaches(&root.join("game"), false),
            Some((real.clone(), real.join("game"))),
            "the outermost root holds it"
        );
        assert!(
            m.confines(&root.join("link")),
            "a launch only names the path"
        );
        assert!(m.reaches(&root.join("link"), false).is_none());
    }

    /// A share is a path by its plain spelling alone, and no manifest root confines one: only a
    /// network grant does. A device spelling, a share root, a climb or a pattern is no path.
    #[test]
    fn a_share_is_a_path_only_a_network_grant_confines() {
        let unc = r"\\attacker\share\g.sfc";
        assert!(param_ok(ParamKind::Path, unc));
        assert!(!manifest(&[r"\\attacker\share"]).confines(Path::new(unc)));
        for p in [
            r"\\?\UNC\attacker\share\g.sfc",
            r"\\.\pipe\g",
            r"\\?\GLOBALROOT\Device\Mup\attacker\share\g.sfc",
            r"\\attacker\share",
            r"\\attacker\share\..\other\g.sfc",
            r"\\attacker\share\*.sfc",
        ] {
            assert!(!param_ok(ParamKind::Path, p), "{p}");
        }
        #[cfg(windows)]
        {
            for p in [
                unc,
                r"\\?\UNC\attacker\share\g.sfc",
                r"\\.\pipe\g",
                r"\\?\GLOBALROOT\Device\Mup\attacker\share\g.sfc",
                r"\??\UNC\attacker\share\g.sfc",
            ] {
                assert!(!on_local_disk(Path::new(p)), "{p}");
            }
            assert!(on_local_disk(Path::new(r"C:\Games\g.sfc")));
            assert!(on_local_disk(Path::new(r"\\?\C:\Games\g.sfc")));
            assert!(param_ok(ParamKind::Path, r"C:\Games\g.sfc"));
        }
    }

    /// A launch path under a network grant is confined in the spelling the plugin used and in
    /// its UNC spelling, by spelling alone; the host never opens one for a plugin.
    #[test]
    fn a_network_grant_confines_a_launch_path_by_its_spelling() {
        use super::super::netpath::{Drive, FakeNet};
        let tmp = crate::test_support::tempdir().unwrap();
        let net = FakeNet::default();
        net.map('Z', Drive::Share(r"\\nas\games".into()));
        net.answer(r"\\nas\games\roms", Ok(r"\\nas\games\roms"));
        let store = AccessStore::open(tmp.path().to_path_buf()).with_net(std::sync::Arc::new(net));
        let m = manifest(&[]);
        store
            .grant(&m.id, Path::new(r"Z:\roms"), false, "cli")
            .unwrap();
        let root = Some(PathBuf::from(r"\\nas\games\roms"));
        for spelled in [r"Z:\roms\snes\x.sfc", r"\\nas\games\roms\snes\x.sfc"] {
            assert_eq!(m.root_of_in(Path::new(spelled), &store), root, "{spelled}");
            assert!(m.reaches(Path::new(spelled), false).is_none(), "{spelled}");
        }
        for outside in [r"\\nas\games\other\x.sfc", r"Z:\roms\..\other\x.sfc"] {
            assert_eq!(m.root_of_in(Path::new(outside), &store), None, "{outside}");
        }
    }

    /// A program on a drive the desk user mapped is on a share: the drive table decides before
    /// anything opens it, and a letter nobody can tell yet runs nothing.
    #[cfg(windows)]
    #[test]
    fn a_program_on_a_mapped_drive_never_runs() {
        use super::super::netpath::{Drive, FakeNet};
        let tmp = crate::test_support::tempdir().unwrap();
        let net = FakeNet::default();
        net.map('Z', Drive::Share(r"\\nas\games".into()));
        net.map('Y', Drive::SignedOut { host_has: false });
        let store = AccessStore::open(tmp.path().to_path_buf()).with_net(std::sync::Arc::new(net));
        let m = manifest(&[r"X:\games", r"Y:\games", r"Z:\games"]);
        let runs = |exe: &str| m.launches_from_in(Path::new(exe), false, &store);
        assert!(runs(r"X:\games\x.exe"), "a local drive");
        for exe in [r"Z:\games\x.exe", r"\\?\Z:\games\x.exe", r"Y:\games\x.exe"] {
            assert!(!runs(exe), "{exe}");
        }
    }

    /// Fedora Atomic: a root spelled under the `/home` link confines the canonical `/var/home`
    /// path a plugin reports, and a canonical grant confines the linked spelling.
    #[cfg(unix)]
    #[test]
    fn confinement_sees_through_a_linked_home() {
        let tmp = crate::test_support::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let roms = root.join("var/home/u/roms");
        std::fs::create_dir_all(&roms).unwrap();
        std::fs::write(roms.join("x.sfc"), "rom").unwrap();
        std::os::unix::fs::symlink(root.join("var/home"), root.join("home")).unwrap();
        let linked = root.join("home/u/roms");
        let m = manifest(&[linked.to_str().unwrap()]);
        assert!(m.confines(&roms.join("x.sfc")));
        let m = manifest(&[roms.to_str().unwrap()]);
        assert!(m.confines(&linked.join("x.sfc")));
        assert!(!m.confines(&root.join("var/home/u/other")));
        // A rom not downloaded yet, and the root as the launch path spells it (Flatpak's view).
        assert_eq!(m.root_of(&linked.join("snes/y.sfc")), Some(linked.clone()));
        assert_eq!(m.root_of(&roms.join("x.sfc")), Some(roms.clone()));
        assert_eq!(m.root_of(&root.join("home/u/other/y.sfc")), None);
    }

    #[test]
    fn a_files_root_hands_no_launch_a_path_below_it() {
        let m = PluginManifest {
            files: vec!["/games/steamapps".into()],
            ..manifest(&[])
        };
        assert!(!m.confines(Path::new("/games/steamapps/common/x.exe")));
        assert!(!m.confines(Path::new("/games/steamapps")));
    }

    #[test]
    fn per_account_is_a_home_path_or_an_hkcu_key() {
        assert!(!manifest(&["C:\\ProgramData\\Epic"]).per_account());
        assert!(manifest(&["~/AppData/Local/itch"]).per_account());
        let mut m = manifest(&["C:\\ProgramData\\Epic"]);
        m.registry = vec!["HKLM\\SOFTWARE\\WOW6432Node\\Valve\\Steam".into()];
        assert!(!m.per_account());
        m.registry.push("hkcu\\System\\GameConfigStore".into());
        assert!(m.per_account(), "the hive is read case-insensitively");
    }

    #[test]
    fn a_machine_root_variable_expands_only_when_it_is_one_of_the_known_roots() {
        // `ProgramData` is unset off Windows; the one variable every test host carries is PATH,
        // which is not a root, so both stay as written there.
        assert_eq!(
            expand_env_prefix("%PATH%/x"),
            PathBuf::from("%PATH%/x"),
            "only the launcher roots expand"
        );
        assert_eq!(
            expand_env_prefix("%NoSuchRoot%/x"),
            PathBuf::from("%NoSuchRoot%/x")
        );
        assert_eq!(expand_env_prefix("/plain"), PathBuf::from("/plain"));
        if let Ok(pd) = std::env::var("ProgramData") {
            assert_eq!(
                expand_env_prefix("%ProgramData%/Epic"),
                PathBuf::from(format!("{pd}/Epic"))
            );
            assert_eq!(
                expand_env_prefix("%programdata%/Epic"),
                PathBuf::from(format!("{pd}/Epic")),
                "the name is case-insensitive, as the variable is"
            );
        }
    }

    #[test]
    fn expand_home_roots_only_a_tilde_prefix() {
        if let Some(home) = home_dir() {
            assert!(expand_home("~/legacy").contains(&home.join("legacy")));
            assert_eq!(expand_home("/abs/path"), vec![PathBuf::from("/abs/path")]);
        }
    }

    #[test]
    fn a_package_block_round_trips() {
        let json = r#"{"name":"@punktfunk/plugin-bottles","punktfunk":{
            "schema":1,"id":"bottles","reads":["~/.local/share/bottles"],"network":false,
            "exec":{"run":{"exe":"flatpak","args":["run","com.usebottles.bottles","-b","{bottle}"],
                           "params":{"bottle":"name"}}}}}"#;
        let m: PluginManifest = serde_json::from_str::<PackageJson>(json)
            .unwrap()
            .punktfunk
            .unwrap();
        assert_eq!(m.id, "bottles");
        assert_eq!(m.exec["run"].exe, "flatpak");
        assert_eq!(m.exec["run"].params["bottle"], ParamKind::Name);
    }
}
