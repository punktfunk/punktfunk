//! The active OpenXR runtime of the host's account: the one its OpenXR games load.
//!
//! The OpenXR loader takes the runtime from `XR_RUNTIME_JSON` when that is set. Else it reads the
//! first `active_runtime` file of the account's configuration folder and then the system-wide
//! ones. With none of them a game finds no runtime and runs flat or not at all.
//!
//! While the driver serves a VR session, the host sets SteamVR's where none is set, with the
//! links that SteamVR's own setting makes, and takes those it made back afterwards. A record of
//! them outlives a host that dies. While a link stands, a Proton process that asks the runtime for
//! its Vulkan extensions starts SteamVR's server when none runs, and such a server ends with that
//! process. The host never changes another runtime that is set, nor a broken file: the client is
//! told instead.

use anyhow::{Context, Result};
use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The files of one folder that set a 64-bit game's runtime, in the loader's order.
const ACTIVE: [&str; 2] = [
    "openxr/1/active_runtime.x86_64.json",
    "openxr/1/active_runtime.json",
];
/// The file that sets a 32-bit game's.
const ACTIVE_32: &str = "openxr/1/active_runtime.i686.json";
/// SteamVR's manifests and its 64-bit runtime, in its install folder.
const MANIFEST: &str = "steamxr_linux64.json";
const MANIFEST_32: &str = "steamxr_linux32.json";
const LIBRARY: &str = "bin/linux64/vrclient.so";

/// Where the games of one Steam look for the runtime.
pub(super) struct Places {
    /// `XR_RUNTIME_JSON`.
    named: Option<PathBuf>,
    /// The account's configuration folder.
    own: PathBuf,
    /// The system-wide folders, in the loader's order.
    system: Vec<PathBuf>,
    /// The host's record of the links it made, one absolute path a line.
    record: PathBuf,
}

/// What [`Places::set_steamvr`] links, to the manifests of `steamvr`.
struct Wanted<'a> {
    /// The account's file for 64-bit games; `None` leaves it, and mends the 32-bit link alone.
    active: Option<PathBuf>,
    steamvr: &'a PathBuf,
}

impl Places {
    /// The places a Steam with the environment `var` looks in; `config` is its configuration
    /// folder when the environment names none, `record` the host's file of its links.
    pub(super) fn new(
        var: impl Fn(&str) -> Option<OsString>,
        config: PathBuf,
        record: PathBuf,
    ) -> Places {
        let var = |key| var(key).filter(|v| !v.is_empty());
        let own = var("XDG_CONFIG_HOME").map(PathBuf::from);
        let dirs = var("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
        let mut system: Vec<PathBuf> = std::env::split_paths(&dirs).collect();
        system.push("/etc".into());
        system.retain(|dir| dir.is_absolute());
        Places {
            named: var("XR_RUNTIME_JSON").map(PathBuf::from),
            own: own.filter(|dir| dir.is_absolute()).unwrap_or(config),
            system,
            record,
        }
    }

    /// The file that sets the runtime. A link counts whatever it leads to, and a file that can't
    /// be looked at counts too: the loader passes over both, but someone set them.
    fn active(&self) -> Option<PathBuf> {
        let folders = std::iter::once(&self.own).chain(&self.system);
        let mut files = folders.flat_map(|dir| ACTIVE.map(|file| dir.join(file)));
        let missing = |file: &PathBuf| {
            let found = file.symlink_metadata();
            found.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        self.named
            .clone()
            .or_else(|| files.find(|file| !missing(file)))
    }

    /// What to link so that SteamVR is the account's runtime; `installs` are the native Steam's
    /// SteamVRs, the first the one a session starts. A link is wanted where none is set, and in
    /// two more cases: SteamVR set system-wide, which Steam's container hides from Proton games,
    /// and a link to a SteamVR that has moved. An error says why OpenXR games may not use SteamVR.
    fn wanted<'a>(&self, installs: &'a [PathBuf]) -> Result<Wanted<'a>> {
        let first = installs.first().context("find steamvr's folder")?;
        let link = self.own.join(ACTIVE[1]);
        let to = |active: PathBuf, steamvr: &'a PathBuf| -> Result<Wanted<'a>> {
            names_steamvr(&steamvr.join(MANIFEST), installs)?;
            can_make(&self.own.join("openxr/1"))?;
            let active = Some(active);
            Ok(Wanted { active, steamvr })
        };
        let Some(file) = self.active() else {
            return to(link, first);
        };
        let own = self.named.is_none() && file.starts_with(&self.own);
        if own && moved(&file, MANIFEST) {
            return to(file, first);
        }
        let steamvr = names_steamvr(&file, installs)?;
        if self.named.is_none() && !own {
            return to(link, steamvr);
        }
        let active = None;
        Ok(Wanted { active, steamvr })
    }

    /// Whether OpenXR games use SteamVR once [`Self::set_steamvr`] ran. Writes nothing.
    pub(super) fn check(&self, installs: &[PathBuf]) -> Result<()> {
        self.wanted(installs).map(drop)
    }

    /// Make SteamVR the account's runtime unless one is set ([`Self::wanted`]), and record each
    /// link made. An error says why OpenXR games may not use SteamVR.
    pub(super) fn set_steamvr(&self, installs: &[PathBuf]) -> Result<()> {
        let Wanted { active, steamvr } = self.wanted(installs)?;
        if let Some(active) = active {
            return self.link_steamvr(&active, steamvr, installs);
        }
        let link_32 = self.own.join(ACTIVE_32);
        if moved(&link_32, MANIFEST_32) {
            self.link(&link_32, &steamvr.join(MANIFEST_32))?;
        }
        Ok(())
    }

    /// Remove each recorded path that is still a link to a SteamVR's manifest, then the record.
    /// Whatever else stands there now is somebody's and stays.
    pub(super) fn unset(&self) -> Result<()> {
        let at = || format!("remove {}", self.record.display());
        for file in self.recorded()? {
            let to = std::fs::read_link(&file).unwrap_or_default();
            let ours = to.file_name();
            if ours.is_some_and(|name| name == MANIFEST || name == MANIFEST_32) {
                std::fs::remove_file(&file)
                    .with_context(|| format!("remove {}", file.display()))?;
            }
        }
        match std::fs::remove_file(&self.record) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(at),
            _ => Ok(()),
        }
    }

    /// The paths the record names; none without one. Paths are read as bytes: a home's name need
    /// not be UTF-8.
    fn recorded(&self) -> Result<Vec<PathBuf>> {
        use std::os::unix::ffi::OsStrExt;
        let text = match std::fs::read(&self.record) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("read {}", self.record.display())),
        };
        let lines = text.split(|b| *b == b'\n').filter(|line| !line.is_empty());
        Ok(lines.map(|line| OsStr::from_bytes(line).into()).collect())
    }

    /// [`set_link`], recorded first when nothing stands at `at`: a host that dies between the two
    /// leaves no link unnamed, and [`Self::unset`] passes over a name with no link. A link that is
    /// mended is its owner's and is not recorded.
    fn link(&self, at: &Path, manifest: &Path) -> Result<bool> {
        if at.symlink_metadata().is_err() {
            self.record(at)?;
        }
        set_link(at, manifest)
    }

    /// Add `link` to the record, which is replaced whole.
    fn record(&self, link: &Path) -> Result<()> {
        let mut links = self.recorded()?;
        if links.iter().any(|known| known == link) {
            return Ok(());
        }
        links.push(link.to_owned());
        let mut text = Vec::new();
        for link in links {
            text.extend_from_slice(link.as_os_str().as_encoded_bytes());
            text.push(b'\n');
        }
        pf_paths::replace_file(&self.record, &text)
            .with_context(|| format!("write {}", self.record.display()))
    }

    /// Link `active`, a file of the account's, to `steamvr`'s manifest, and the 32-bit file to
    /// its 32-bit one, as SteamVR's setting does. A file somebody else made since the look stays,
    /// and decides whether this is an error.
    fn link_steamvr(&self, active: &Path, steamvr: &Path, installs: &[PathBuf]) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let (manifest, manifest_32) = (steamvr.join(MANIFEST), steamvr.join(MANIFEST_32));
        names_steamvr(&manifest, installs)?;
        let folder = self.own.join("openxr/1");
        // The mode the XDG specification asks for.
        let mut builder = std::fs::DirBuilder::new();
        let made = builder.recursive(true).mode(0o700).create(&folder);
        made.with_context(|| format!("create {}", folder.display()))?;
        // The 64-bit link is last: with it in place no later session adds the other one.
        if manifest_32.is_file() {
            self.link(&self.own.join(ACTIVE_32), &manifest_32)?;
        }
        if self.link(active, &manifest)? {
            tracing::info!(file = %active.display(), runtime = %manifest.display(),
                "steamvr set as the account's openxr runtime");
        }
        let now = self.active().context("find the runtime just set")?;
        names_steamvr(&now, installs).map(drop)
    }
}

/// An error when `folder` can't be made: the nearest thing there on its way is no folder, or a
/// link that leads to none.
fn can_make(folder: &Path) -> Result<()> {
    let mut there = folder.ancestors();
    let there = there.find(|at| at.symlink_metadata().is_ok());
    let there = there.context("find a folder for the openxr runtime")?;
    anyhow::ensure!(there.is_dir(), "{} is no folder", there.display());
    Ok(())
}

/// Whether the link `at` leads nowhere and once led to a SteamVR's `manifest`: Steam moved
/// SteamVR to another library, and the runtime somebody set is still SteamVR.
fn moved(at: &Path, manifest: &str) -> bool {
    let to = std::fs::read_link(at).unwrap_or_default();
    let gone = |e: std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    to.ends_with(manifest) && at.metadata().is_err_and(gone)
}

/// Link `at` to `manifest`, and say whether this call did: anything there but a link to a SteamVR
/// that has [`moved`] stays.
fn set_link(at: &Path, manifest: &Path) -> Result<bool> {
    let name = manifest.file_name().and_then(|name| name.to_str());
    let set = || {
        if name.is_some_and(|name| moved(at, name)) {
            std::fs::remove_file(at)?;
        }
        std::os::unix::fs::symlink(manifest, at)
    };
    match set() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        set => (set.map(|()| true)).with_context(|| format!("link {}", at.display())),
    }
}

/// The one of `installs` whose library the runtime manifest `file` names; an error when it is
/// none of them. The loader resolves a relative `library_path` from where the manifest itself is,
/// not from a link to it.
fn names_steamvr<'a>(file: &Path, installs: &'a [PathBuf]) -> Result<&'a PathBuf> {
    let read = || -> Result<PathBuf> {
        let manifest = file.canonicalize()?;
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest)?)?;
        let library = json["runtime"]["library_path"].as_str();
        let library = library.context("it names no library")?;
        Ok(manifest.with_file_name(library).canonicalize()?)
    };
    let library = read().with_context(|| format!("read openxr runtime {}", file.display()))?;
    let own = |dir: &&PathBuf| {
        let own = dir.join(LIBRARY).canonicalize();
        own.is_ok_and(|own| own == library)
    };
    let steamvr = installs.iter().find(own);
    steamvr.with_context(|| {
        let (file, library) = (file.display(), library.display());
        format!("{file} sets the openxr runtime {library}")
    })
}

/// What the client is told when OpenXR games may not use SteamVR. A client that shows launch
/// words mid-stream shows this kind's, and ends neither the stream nor a launch over it.
pub(super) fn notice() -> LaunchOutcome {
    LaunchOutcome::new(
        LaunchOutcomeKind::AdoptedUnknown,
        "OpenXR games on the host aren't set to use SteamVR, so they may not appear in the headset.",
    )
    .worded("launch_vr_openxr_not_steamvr", &[])
}

/// SteamVR as an install folder holds it, at `dir`.
#[cfg(test)]
pub(crate) fn steamvr_in(dir: &Path) {
    std::fs::create_dir_all(dir.join("bin/linux64")).unwrap();
    std::fs::write(dir.join("bin/linux64/vrserver"), "").unwrap();
    std::fs::write(dir.join(LIBRARY), "").unwrap();
    runtime_at(&dir.join(MANIFEST), LIBRARY);
    runtime_at(&dir.join(MANIFEST_32), "bin/vrclient.so");
}

/// A runtime manifest at `file` that names `library`.
#[cfg(test)]
pub(crate) fn runtime_at(file: &Path, library: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let runtime = serde_json::json!({ "name": "A runtime", "library_path": library });
    let manifest = serde_json::json!({ "file_format_version": "1.0.0", "runtime": runtime });
    std::fs::write(file, manifest.to_string()).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// An account's configuration folder, one system-wide folder and one SteamVR.
    struct Desk {
        dir: tempfile::TempDir,
        places: Places,
        steamvr: Vec<PathBuf>,
    }

    const MANIFEST_32_LINK: &str = "active_runtime.i686.json";

    /// The account's folder with both links to `steamvr`.
    fn links(steamvr: &Path) -> [(String, String); 2] {
        let link = |name: &str, to: &str| {
            let to = steamvr.join(to).to_str().unwrap().to_owned();
            (name.to_owned(), to)
        };
        [
            link(MANIFEST_32_LINK, MANIFEST_32),
            link("active_runtime.json", MANIFEST),
        ]
    }

    impl Desk {
        fn new() -> Desk {
            let dir = tempfile::tempdir().unwrap();
            let steamvr = dir.path().join("SteamVR");
            steamvr_in(&steamvr);
            let (own, system) = (dir.path().join("own"), dir.path().join("system"));
            let places = Places {
                named: None,
                own,
                system: vec![system],
                record: dir.path().join("record/links"),
            };
            Desk {
                dir,
                places,
                steamvr: vec![steamvr],
            }
        }

        fn at(&self, file: &str) -> PathBuf {
            let file = self.dir.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            file
        }

        fn set(&self) -> Result<()> {
            self.places.set_steamvr(&self.steamvr)
        }

        /// Every file and link in the account's OpenXR folder, with what it holds or leads to.
        fn held(&self) -> Vec<(String, String)> {
            let folder = std::fs::read_dir(self.places.own.join("openxr/1"));
            let mut held: Vec<_> = folder
                .into_iter()
                .flatten()
                .map(|e| e.unwrap().path())
                .map(|path| {
                    let to = path.read_link().map(|to| to.display().to_string());
                    let holds = to.unwrap_or_else(|_| std::fs::read_to_string(&path).unwrap());
                    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                    (name, holds)
                })
                .collect();
            held.sort();
            held
        }

        /// The files here stay as they are, and `set` answers `ok`, now and the next time. The
        /// check answers the same.
        fn stays(&self, ok: bool, what: &str) {
            let before = self.held();
            for _ in 0..2 {
                let checked = self.places.check(&self.steamvr);
                assert_eq!(checked.is_ok(), ok, "{what}: {checked:?}");
                assert_eq!(self.set().is_ok(), ok, "{what}");
                assert_eq!(self.held(), before, "{what}");
            }
        }
    }

    /// With no runtime set, both links are made as SteamVR's own setting makes them, and a second
    /// ask leaves them. Only the account reads the folders made for them.
    #[test]
    fn steamvr_is_set_where_no_runtime_is() {
        use std::os::unix::fs::MetadataExt;
        let desk = Desk::new();
        desk.set().unwrap();
        assert_eq!(desk.held(), links(&desk.steamvr[0]));
        for folder in ["", "openxr", "openxr/1"] {
            let mode = desk.places.own.join(folder).metadata().unwrap().mode();
            assert_eq!(mode & 0o777, 0o700, "{folder}");
        }
        desk.stays(true, "set by the host");
    }

    /// A SteamVR that is set system-wide is set for the account too, and the same one of two.
    #[test]
    fn a_steamvr_set_for_the_system_is_linked_for_the_account() {
        for file in ACTIVE {
            let mut desk = Desk::new();
            let second = desk.dir.path().join("second");
            steamvr_in(&second);
            let system = desk.at("system").join(file);
            std::fs::create_dir_all(system.parent().unwrap()).unwrap();
            symlink(second.join(MANIFEST), &system).unwrap();
            assert!(desk.set().is_err() && desk.held().is_empty(), "not known");
            desk.steamvr.push(second.clone());
            desk.set().unwrap();
            assert_eq!(desk.held(), links(&second));
            assert_eq!(system.read_link().unwrap(), second.join(MANIFEST));
            desk.stays(true, "both");
        }
    }

    /// A link to a SteamVR that is gone leads to the installed one afterwards, for each of the
    /// account's files by its own manifest. No other dangling link does.
    #[test]
    fn a_link_to_a_steamvr_that_moved_follows_it() {
        let [decorated, active] = ACTIVE.map(|file| file.rsplit('/').next().unwrap());
        for file in [decorated, active] {
            let desk = Desk::new();
            let own = |name: &str| desk.at(&format!("own/openxr/1/{name}"));
            symlink("/gone/SteamVR/steamxr_linux64.json", own(file)).unwrap();
            symlink("/gone/SteamVR/steamxr_linux32.json", own(MANIFEST_32_LINK)).unwrap();
            desk.set().unwrap();
            let mut both = links(&desk.steamvr[0]);
            both[1].0 = file.to_owned();
            assert_eq!(desk.held(), both);
            desk.stays(true, "moved");
        }
        let desk = Desk::new();
        let own = |name: &str| desk.at(&format!("own/openxr/1/{name}"));
        desk.set().unwrap();
        std::fs::remove_file(own(MANIFEST_32_LINK)).unwrap();
        symlink("/gone/SteamVR/steamxr_linux32.json", own(MANIFEST_32_LINK)).unwrap();
        desk.set().unwrap();
        assert_eq!(desk.held(), links(&desk.steamvr[0]), "the 32-bit one alone");

        let mut desk = Desk::new();
        let lost = "/gone/SteamVR/steamxr_linux64.json";
        symlink(lost, desk.at("system/openxr/1/active_runtime.json")).unwrap();
        desk.stays(false, "the system's is not the account's");
        let desk_2 = Desk::new();
        let own = desk_2.at("own/openxr/1/active_runtime.json");
        symlink("/gone/SteamVR/steamxr_linux32.json", &own).unwrap();
        desk_2.stays(false, "the other manifest");
        desk.places.named = Some(desk.at("own/named.json"));
        symlink(lost, desk.at("own/named.json")).unwrap();
        desk.stays(false, "a link the environment names");
    }

    /// A file that appears between the look and the link stays, and is judged as it is.
    #[test]
    fn a_runtime_set_meanwhile_stays_and_is_judged() {
        for (steamvrs, name) in [(true, MANIFEST), (false, "monado.json")] {
            let desk = Desk::new();
            let steamvr = &desk.steamvr[0];
            let to = steamvr.join(name);
            let active = desk.at("own/openxr/1/active_runtime.json");
            symlink(&to, &active).unwrap();
            let set = desk.places.link_steamvr(&active, steamvr, &desk.steamvr);
            assert_eq!(set.is_ok(), steamvrs, "{set:?}");
            assert_eq!(active.read_link().unwrap(), to);
        }
    }

    /// A 32-bit runtime that is set stays, and one that SteamVR has not is not linked.
    #[test]
    fn a_32_bit_runtime_stays() {
        let desk = Desk::new();
        let other = desk.at("own/openxr/1/active_runtime.i686.json");
        symlink("/gone/monado.json", &other).unwrap();
        desk.set().unwrap();
        assert_eq!(other.read_link().unwrap(), Path::new("/gone/monado.json"));
        assert_eq!(desk.held().len(), 2);

        let desk = Desk::new();
        std::fs::remove_file(desk.steamvr[0].join(MANIFEST_32)).unwrap();
        desk.set().unwrap();
        assert_eq!(desk.held().len(), 1);
    }

    /// SteamVR's runtime in the account's folder counts as a link to its manifest, and as a copy
    /// that names its library.
    #[test]
    fn a_steamvr_that_is_set_stays() {
        for file in [
            "own/openxr/1/active_runtime.x86_64.json",
            "own/openxr/1/active_runtime.json",
        ] {
            let desk = Desk::new();
            symlink(desk.steamvr[0].join(MANIFEST), desk.at(file)).unwrap();
            desk.stays(true, file);
            let desk = Desk::new();
            let library = desk.steamvr[0].join(LIBRARY);
            runtime_at(&desk.at(file), library.to_str().unwrap());
            desk.stays(true, file);
        }
    }

    /// Another runtime stays as it is, and so does a file or a link that sets a broken one.
    #[test]
    fn another_runtime_stays_and_is_an_error() {
        for file in [
            "own/openxr/1/active_runtime.x86_64.json",
            "own/openxr/1/active_runtime.json",
            "system/openxr/1/active_runtime.json",
        ] {
            let desk = Desk::new();
            let monado = desk.at("monado/libopenxr_monado.so");
            std::fs::write(&monado, "").unwrap();
            runtime_at(&desk.at(file), monado.to_str().unwrap());
            desk.stays(false, "another runtime");

            let desk = Desk::new();
            symlink("/gone/monado/openxr_monado.json", desk.at(file)).unwrap();
            desk.stays(false, "a dangling link");

            for text in ["", "{", "[]", r#"{"runtime":{}}"#] {
                let desk = Desk::new();
                std::fs::write(desk.at(file), text).unwrap();
                desk.stays(false, text);
            }

            let desk = Desk::new();
            runtime_at(&desk.at(file), LIBRARY);
            desk.stays(false, "a copy that leads to no library");
        }
    }

    /// The first file in the loader's order decides.
    #[test]
    fn the_loaders_order_decides() {
        let mut desk = Desk::new();
        let steamvr = desk.steamvr[0].join(MANIFEST);
        symlink(
            "/gone/monado.json",
            desk.at("system/openxr/1/active_runtime.json"),
        )
        .unwrap();
        desk.stays(false, "system-wide");
        symlink(&steamvr, desk.at("own/openxr/1/active_runtime.json")).unwrap();
        desk.stays(true, "the account's before the system's");
        let decorated = desk.at("own/openxr/1/active_runtime.x86_64.json");
        symlink("/gone/monado.json", decorated).unwrap();
        desk.stays(false, "the architecture's own file first");
        desk.places.named = Some(steamvr);
        desk.stays(true, "the environment's before any file");
        desk.places.named = Some("/gone/monado.json".into());
        desk.stays(false, "the environment's, though nothing is there");
        let clean = Desk::new();
        desk.places.own = clean.places.own.clone();
        assert!(desk.set().is_err() && clean.held().is_empty());
    }

    /// A folder that can't be read or made is an error, and so is a SteamVR with no manifest or
    /// none at all. Nothing is linked then.
    #[test]
    fn a_runtime_that_cannot_be_set_is_an_error() {
        let desk = Desk::new();
        std::fs::write(desk.at("own/openxr"), "a file").unwrap();
        desk.stays(false, "a file in the folder's place");
        let desk = Desk::new();
        std::fs::write(desk.at("system/openxr"), "a file").unwrap();
        desk.stays(false, "the same in a system-wide folder");
        assert!(desk.held().is_empty());
        let desk = Desk::new();
        symlink("/gone/config", desk.at("own")).unwrap();
        desk.stays(false, "a configuration folder that can't be made");
        let mut desk = Desk::new();
        std::fs::remove_file(desk.steamvr[0].join(MANIFEST)).unwrap();
        desk.stays(false, "no manifest");
        desk.steamvr.clear();
        desk.stays(false, "no steamvr");
        assert!(!desk.places.own.exists());
    }

    /// A Steam's environment names the places, with the loader's defaults for what it leaves
    /// out.
    #[test]
    fn a_steams_environment_names_the_places() {
        let places = |env: &[(&str, &str)]| {
            let var = |key: &str| Some(env.iter().find(|(k, _)| *k == key)?.1.into());
            let places = Places::new(var, "/home/a/.config".into(), "/home/a/links".into());
            let system: Vec<_> = (places.system.iter())
                .map(|dir| dir.to_str().unwrap().to_owned())
                .collect();
            (places.named, places.own, system.join(" "))
        };
        let own = PathBuf::from("/home/a/.config");
        let defaults = (None, own.clone(), "/etc/xdg /etc".to_owned());
        assert_eq!(places(&[]), defaults);
        let empty = [
            ("XR_RUNTIME_JSON", ""),
            ("XDG_CONFIG_HOME", ""),
            ("XDG_CONFIG_DIRS", ""),
        ];
        assert_eq!(places(&empty), defaults);
        let relative = [("XDG_CONFIG_HOME", "config"), ("XDG_CONFIG_DIRS", "xdg")];
        assert_eq!(places(&relative), (None, own, "/etc".to_owned()));
        let all = [
            ("XR_RUNTIME_JSON", "/opt/a.json"),
            ("XDG_CONFIG_HOME", "/conf"),
            ("XDG_CONFIG_DIRS", "/one:/two"),
        ];
        let named = Some(PathBuf::from("/opt/a.json"));
        let system = "/one /two /etc".to_owned();
        assert_eq!(places(&all), (named, PathBuf::from("/conf"), system));
    }

    /// The check says what linking would do, and writes neither link, folder nor record.
    #[test]
    fn the_check_writes_nothing() {
        let desk = Desk::new();
        desk.places.check(&desk.steamvr).unwrap();
        assert!(!desk.places.own.exists() && !desk.places.record.exists());
    }

    /// Both links the host made are recorded and taken back, also by the next host's own places.
    #[test]
    fn a_link_the_host_made_is_taken_back() {
        let desk = Desk::new();
        desk.set().unwrap();
        desk.set().unwrap();
        let record = std::fs::read_to_string(&desk.places.record).unwrap();
        assert_eq!(record.lines().count(), 2, "{record}");
        let next = Places {
            named: None,
            own: desk.places.own.clone(),
            system: desk.places.system.clone(),
            record: desk.places.record.clone(),
        };
        next.unset().unwrap();
        assert!(desk.held().is_empty() && !desk.places.record.exists());
        next.unset().unwrap();
    }

    /// A link nobody recorded stays, and so does one the host only mended.
    #[test]
    fn a_link_the_host_did_not_make_stays() {
        let desk = Desk::new();
        let own = desk.at("own/openxr/1/active_runtime.json");
        symlink(desk.steamvr[0].join(MANIFEST), &own).unwrap();
        desk.places.unset().unwrap();
        assert_eq!(desk.held().len(), 1, "no record");
        std::fs::remove_file(&own).unwrap();
        symlink("/gone/SteamVR/steamxr_linux64.json", &own).unwrap();
        desk.set().unwrap();
        desk.places.unset().unwrap();
        assert_eq!(own.read_link().unwrap(), desk.steamvr[0].join(MANIFEST));
    }

    /// What stands at a recorded path and is no link to SteamVR is somebody's.
    #[test]
    fn what_replaced_a_recorded_link_stays() {
        let desk = Desk::new();
        desk.set().unwrap();
        let own = desk.places.own.join(ACTIVE[1]);
        let other = desk.places.own.join(ACTIVE_32);
        std::fs::remove_file(&own).unwrap();
        std::fs::write(&own, "a file").unwrap();
        std::fs::remove_file(&other).unwrap();
        symlink("/gone/monado.json", &other).unwrap();
        desk.places.unset().unwrap();
        assert_eq!(desk.held().len(), 2);
        assert!(!desk.places.record.exists());
    }

    /// The record names a link before the link is made, and no link is made that it can't take.
    #[test]
    fn a_link_is_recorded_before_it_is_made() {
        let mut desk = Desk::new();
        let to = desk.steamvr[0].join(MANIFEST);
        let nowhere = desk.dir.path().join("no/folder/active_runtime.json");
        assert!(desk.places.link(&nowhere, &to).is_err());
        assert_eq!(desk.places.recorded().unwrap(), [nowhere]);
        desk.places.unset().unwrap();
        desk.places.record = desk.at("file").join("links");
        std::fs::write(desk.at("file"), "a file").unwrap();
        assert!(desk.set().is_err() && desk.held().is_empty());
    }

    /// The words fit the wire whole, and their kind is one a client shows.
    #[test]
    fn the_notice_is_shown_whole() {
        assert!(notice().notice().is_some_and(|n| n.ends_with("headset.")));
    }
}
