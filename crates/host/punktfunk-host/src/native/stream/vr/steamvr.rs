//! SteamVR on the host's account, as a VR session needs it: whether it is installed, giving it
//! the Punktfunk driver, whether Steam and SteamVR run, whether OpenXR games use it, starting
//! SteamVR through Steam, and signalling its processes.
//!
//! SteamVR runs in Steam's container, which shows it the home folder and not the host's `/usr`.
//! So the host puts a **copy** of its package's driver folder in the home, and names that folder
//! in the **paths file**, `openvrpaths.vrpath`, where SteamVR looks up the drivers that are not
//! its own. The first VR ask does both. Once a host run a copy that is there is brought up to the
//! package, and where that fails the next ask tries again. SteamVR reads the paths file once, as
//! its server starts.
//!
//! The host writes one key of SteamVR's settings: it takes back the safe-mode block on its own
//! driver, which SteamVR sets after a crash and no client can lift. A driver the user turned off
//! stays off.

use super::VrRefusal;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// SteamVR's Steam app id.
pub(super) const APP_ID: u32 = 250_820;

/// The processes of every game that Steam runs now, from Steam's launch reaper down. SteamVR
/// does not count as a game. It reads all of `/proc`.
#[cfg_attr(test, allow(dead_code))]
pub(super) fn game_processes() -> Vec<u32> {
    let games = crate::procscan::Scanner::system().steam_games(Some(APP_ID));
    let reapers: Vec<u32> = games.iter().map(|g| g.pid).collect();
    crate::procscan::with_descendants(&reapers)
}

/// The `name` in the Punktfunk driver's `driver.vrdrivermanifest`.
const DRIVER_NAME: &str = "punktfunk";

/// The process names SteamVR runs under, as `/proc/<pid>/comm` holds them: cut to 15 bytes.
const PROGRAMS: &[&str] = &[
    "vrserver",
    "vrcompositor",
    "vrcompositor-la",
    "vrmonitor",
    "vrmonitor.sh",
    "vrdashboard",
    "vrwebhelper",
    "vrstartup",
    "vrstartup.sh",
    "vrprismhost",
    "vrurlhandler",
];

/// The setup script SteamVR's start runs before its server. It runs as this account, in part
/// below Steam's launcher service and outside the app's reaper. It starts itself again through
/// Steam's runtime, so it is known by its command line and not by its process name.
const SETUP_SCRIPT: &[u8] = b"vrsetup.sh";

/// The script SteamVR starts Home with. Each process of a start names it on its command line.
const HOME_SCRIPT: &[u8] = b"steamtours.sh";

/// The paths file, under the config folder.
const PATHS_FILE: &str = "openvr/openvrpaths.vrpath";

/// The paths file's list of the folders of drivers that are not SteamVR's own.
const DRIVERS: &str = "external_drivers";

/// The copy, under the home: fixed, as the driver's socket is. Valve asks that the folder have
/// the driver's name.
const COPY: &str = ".local/share/punktfunk/steamvr/punktfunk";

/// The files no driver is without: the library, and the manifest that makes the folder a driver.
const DRIVER_FILES: [&str; 2] = ["bin/linux64/driver_punktfunk.so", "driver.vrdrivermanifest"];

/// SteamVR's settings, in the config folder the paths file names first.
const SETTINGS_FILE: &str = "steamvr.vrsettings";

/// The record of the OpenXR links the host made, under the home ([`super::openxr`]).
const LINKS: &str = ".local/share/punktfunk/steamvr/openxr-links";

/// How long before its launch reaper a game's note of a launch in VR can be.
const VR_LAUNCH_SLACK: Duration = Duration::from_secs(10);

/// The Flatpak Steam's own home, under the account's.
const FLATPAK_HOME: &str = ".var/app/com.valvesoftware.Steam";

/// What a VR session asks of SteamVR. A test puts a fake in its place.
pub(crate) trait Steamvr: Send + Sync {
    fn installed(&self) -> bool;
    /// Whether SteamVR has the Punktfunk driver, or the package has one to give it.
    fn driver_available(&self) -> bool;
    /// Bring the copy up to the package's driver, where SteamVR lists the copy. `false`, and
    /// logged, when that failed.
    fn renew_driver(&self) -> bool;
    /// Whether the native SteamVR lists a Punktfunk driver that it can load.
    fn driver_registered(&self) -> bool;
    /// Give SteamVR the Punktfunk driver unless it has one, and say whether this call did.
    fn register_driver(&self) -> std::result::Result<bool, VrRefusal>;
    /// What in SteamVR's settings keeps it from loading the driver.
    fn driver_block(&self) -> Option<Block>;
    /// Lift [`Block::SafeMode`], and say whether this call did. Only with no SteamVR running:
    /// SteamVR writes its settings itself.
    fn unblock_driver(&self) -> Result<bool>;
    fn steam_running(&self) -> bool;
    /// Whether OpenXR games would use SteamVR once [`Self::link_openxr`] ran; writes nothing. An
    /// error says why they may not ([`openxr`](super::openxr)).
    fn openxr(&self) -> Result<()>;
    /// Make SteamVR the account's OpenXR runtime when none is set.
    fn link_openxr(&self) -> Result<()>;
    /// Take back the links [`Self::link_openxr`] made, in this run of the host or an earlier one.
    fn unlink_openxr(&self);
    /// This account's SteamVR processes, each pinned to its start time.
    fn processes(&self) -> Vec<ProcRef>;
    /// This account's SteamVR servers.
    fn servers(&self) -> Vec<ProcRef>;
    /// What still runs of the setup of the run of `procs`, launched at `stamp`: the setup script's
    /// processes that descend from the run or started from `stamp` to `within` after it, and every
    /// user's processes below them.
    fn setup(&self, procs: &[ProcRef], stamp: Option<f64>, within: std::time::Duration)
        -> SetupNow;
    /// Whether SteamVR's compositor launcher has the `CAP_SYS_NICE` file capability; `None` with
    /// no such file. SteamVR's setup asks for it when it is missing. Only the log says it.
    fn sys_nice(&self) -> Option<bool>;
    /// This account's processes that start SteamVR Home, the host's SteamVR or the owner's, each
    /// with its age.
    fn homes(&self) -> Vec<(ProcRef, std::time::Duration)>;
    /// This account's reapers of SteamVR's app: Steam's process above the app's tree, which
    /// lives while any process of the app does.
    fn reapers(&self) -> Vec<ProcRef>;
    /// The launch reaper of each game Steam runs for this account now, flat or VR. SteamVR is
    /// none. One read of all of `/proc`.
    fn games(&self) -> Vec<ProcRef>;
    /// How long ago Steam started `game`, one of [`Self::games`], if it did so in VR. `None` when
    /// SteamVR has no note of that, as for a game that is no Steam app.
    fn launched_in_vr(&self, game: ProcRef) -> Option<Duration>;
    /// `(pid, parent)` for each process of this account. One read of all of `/proc`.
    fn parents(&self) -> Vec<(u32, u32)>;
    /// Now, on the process-start clock ([`crate::procscan::launch_stamp`]).
    fn stamp(&self) -> Option<f64>;
    /// This account's SteamVR processes and reapers that started from `stamp` to `within` after
    /// it.
    fn launched_within(&self, stamp: f64, within: std::time::Duration) -> Vec<ProcRef>;
    /// This account's SteamVR processes among those of `procs` that still run, and descended
    /// from them through any process between.
    fn descendants(&self, procs: &[ProcRef]) -> Vec<ProcRef>;
    /// This account's processes below those of `procs` that still run, SteamVR's or not, each
    /// pinned. None of `procs` is among them.
    fn below(&self, procs: &[ProcRef]) -> Vec<ProcRef>;
    /// The process `pid` names now, pinned.
    fn resolve(&self, pid: u32) -> Option<ProcRef>;
    /// Those of `procs` that still run.
    fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef>;
    /// Ask Steam to start SteamVR, in `compositor`'s session.
    fn launch(&self, compositor: Option<crate::vdisplay::Compositor>) -> Result<()>;
    /// `SIGTERM` to those of `procs` that still run, or `SIGKILL` with `kill`.
    fn signal(&self, procs: &[ProcRef], kill: bool);
}

pub(crate) use crate::procscan::ProcRef;

/// Why SteamVR's settings keep the driver unloaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Block {
    /// The switch on SteamVR's add-ons page: the user's own.
    Off,
    /// SteamVR's safe mode after a crash of its server: every add-on driver stays unloaded.
    SafeMode,
}

/// What runs of SteamVR's setup.
#[derive(Default)]
pub(crate) struct SetupNow {
    /// The processes by name. A command line stays out of it: the log prints this.
    pub(crate) names: Vec<String>,
    /// One of them waits for the user ([`waits_for_user`]).
    pub(crate) question: bool,
}

/// Whether the process `name` with this command line waits for the user when it runs below
/// SteamVR's setup: the password question of `pkexec`, which runs as root, or a `zenity` dialog.
/// `zenity --progress` waits for none: Steam's runtime shows it while it sets itself up.
fn waits_for_user(name: &str, cmdline: &[u8]) -> bool {
    let progress = || cmdline.split(|b| *b == 0).any(|arg| arg == b"--progress");
    name == "pkexec" || (name == "zenity" && !progress())
}

/// SteamVR as this account's home and `/proc` show it.
#[derive(Clone, Debug)]
pub(crate) struct Real {
    home: PathBuf,
    /// The config folder OpenVR reads: `$XDG_CONFIG_HOME`, else `~/.config`.
    config: PathBuf,
    /// [`packaged`].
    package: Option<PathBuf>,
    /// `/usr`, of which Steam's container has its own: no driver below it loads.
    usr: PathBuf,
}

impl Real {
    /// `None` unless `home`, the account's `$HOME`, is absolute: the host would write below the
    /// folder it happens to run in.
    pub(crate) fn new(home: Option<std::ffi::OsString>) -> Option<Real> {
        let root = rustix::process::geteuid().is_root();
        Some(Real {
            home: home.map(PathBuf::from).filter(|home| home.is_absolute())?,
            config: pf_paths::xdg_home("XDG_CONFIG_HOME", ".config"),
            package: std::env::current_exe()
                .ok()
                .and_then(|exe| packaged(&exe, root)),
            usr: "/usr".into(),
        })
    }

    /// The native Steam's paths file.
    fn paths_file(&self) -> PathBuf {
        self.config.join(PATHS_FILE)
    }

    /// Each SteamVR in a library of this home's Steam installs: that Steam's folder, then
    /// SteamVR's.
    fn steamvrs(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut out = Vec::new();
        for root in pf_seats::linux::STEAM_ROOTS {
            let Ok(steam) = std::fs::canonicalize(self.home.join(root)) else {
                continue;
            };
            let vdf = std::fs::read_to_string(steam.join("steamapps/libraryfolders.vdf"));
            let listed = pf_seats::steam::library_paths(&vdf.unwrap_or_default()).into_iter();
            for library in listed.map(PathBuf::from).chain([steam.clone()]) {
                let manifest = library.join(format!("steamapps/appmanifest_{APP_ID}.acf"));
                let dir = library.join("steamapps/common/SteamVR");
                if manifest.is_file() && holds_steamvr(&dir) {
                    out.push((steam.clone(), dir));
                }
            }
        }
        out
    }

    /// The first of [`Self::steamvrs`] whose Steam is neither the Flatpak nor the Snap.
    fn native_steam(&self) -> Option<(PathBuf, PathBuf)> {
        self.steamvrs().into_iter().find(|(steam, _)| !boxed(steam))
    }

    /// The SteamVRs of the native Steam: those its paths file names, then the one its libraries
    /// hold.
    fn installs(&self) -> Vec<PathBuf> {
        let paths = read_json(&self.paths_file()).unwrap_or_default();
        let named = listed(&paths, "runtime").map(PathBuf::from);
        let named = named.filter(|dir| holds_steamvr(dir) && !boxed(dir));
        named
            .chain(self.native_steam().map(|(_, dir)| dir))
            .collect()
    }

    /// Whether SteamVR's note of `app`'s last launch in VR is of the run that started at `started`.
    /// Steam tells a running SteamVR of each such launch in the second it starts the game, and
    /// SteamVR keeps the time in a file per app.
    fn noted_vr_launch(&self, app: u64, started: SystemTime) -> bool {
        let noted = || {
            let paths = read_json(&self.paths_file())?;
            let config = Path::new(listed(&paths, "config").next()?);
            let note = config.join(format!("vrappconfig/steam.app.{app}.vrappconfig"));
            let secs = read_json(&note)?["last_launch_time"]
                .as_str()?
                .parse()
                .ok()?;
            SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
        };
        let earliest = started.checked_sub(VR_LAUNCH_SLACK);
        noted()
            .zip(earliest)
            .is_some_and(|(at, earliest)| at >= earliest)
    }

    fn copy(&self) -> PathBuf {
        self.home.join(COPY)
    }

    /// SteamVR's settings file, there or not: in the config folder the paths file names first.
    fn settings_file(&self) -> Option<PathBuf> {
        let paths = read_json(&self.paths_file()).unwrap_or_default();
        let config = listed(&paths, "config").next().map(Path::new);
        config.map(|config| config.join(SETTINGS_FILE))
    }

    /// Where the games of the native Steam look for their OpenXR runtime.
    fn openxr_places(&self) -> super::openxr::Places {
        let steam = crate::vdisplay::home_steam_pid(&self.home);
        let environ = steam.and_then(|pid| std::fs::read(format!("/proc/{pid}/environ")).ok());
        let var = |key: &str| match &environ {
            Some(environ) => value_of(environ, key),
            // The host runs as the same user, so its environment stands in for Steam's.
            None => std::env::var_os(key),
        };
        let (config, links) = (self.home.join(".config"), self.home.join(LINKS));
        super::openxr::Places::new(var, config, links)
    }

    /// Whether `dir` is the copy's folder, there or not, by either path to a linked home.
    fn is_copy(&self, dir: &str) -> bool {
        let real = |home: &Path| std::fs::canonicalize(home).ok();
        let home = dir
            .strip_suffix(COPY)
            .and_then(|home| real(Path::new(home)));
        home.is_some() && home == real(&self.home)
    }

    /// Every regular file of the package's driver folder, by its path in there: the library and
    /// the manifest last, in this order. An error when one of the two is missing or a file can't
    /// be read. A link is passed over: it may lead out of the package, to what Steam's container
    /// does not show.
    fn package_files(&self) -> Result<Vec<DriverFile>> {
        let package = self.package.as_ref().context("no driver package")?;
        let at = || format!("read {}", package.display());
        let found = walk(package).with_context(at)?.into_iter();
        let regular = found.filter_map(|(name, regular)| regular.then_some(name));
        let mut files = read_all(package, regular).with_context(at)?;
        for file in DRIVER_FILES {
            let has = files.iter().any(|(name, _)| name == Path::new(file));
            ensure!(has, "no {file} in {}", package.display());
        }
        files.sort_by_key(|(name, _)| DRIVER_FILES.iter().position(|f| name == Path::new(f)));
        Ok(files)
    }

    /// Make the copy hold the files of `package` and no other, and say whether it differed.
    ///
    /// What is no regular file goes first, and so does what stands where a file or a folder of
    /// the package's goes. Then the files are written in the order of `package`, each whole: a
    /// host that dies between two leaves no new library beside older resources, and a SteamVR
    /// that runs keeps the library it has open. After a power cut the order may differ: no folder
    /// is synced. The files the package dropped go last. The next renewal takes up one that was
    /// cut short.
    ///
    /// The folder is the host's alone. When it or the folder above it is a link, it is somebody
    /// else's, and that is an error. Links further up are followed: a home's data may be on
    /// another disk.
    fn copy_driver(&self, package: &[DriverFile]) -> Result<bool> {
        // The temporary file of another ask is no file of the package's.
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let copy = self.copy();
        for folder in copy.ancestors().take(2) {
            ensure!(!folder.is_symlink(), "{} is a link", folder.display());
        }
        std::fs::create_dir_all(&copy).with_context(|| format!("create {}", copy.display()))?;
        let remove = |name: &Path| {
            let path = copy.join(name);
            std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))
        };
        let mut differed = false;
        let mut dropped = Vec::new();
        for (name, regular) in walk(&copy).with_context(|| format!("list {}", copy.display()))? {
            if regular && package.iter().any(|(file, _)| *file == name) {
                continue;
            }
            let blocks = |file: &Path| file.starts_with(&name) || name.starts_with(file);
            if regular && !package.iter().any(|(file, _)| blocks(file)) {
                dropped.push(name);
            } else {
                remove(&name)?;
            }
            differed = true;
        }
        for (name, bytes) in package {
            let path = copy.join(name);
            if std::fs::read(&path).is_ok_and(|old| old == *bytes) {
                continue;
            }
            if path.is_dir() {
                remove_empty(&path).with_context(|| format!("remove {}", path.display()))?;
            }
            pf_paths::replace_file(&path, bytes)
                .with_context(|| format!("write {}", path.display()))?;
            differed = true;
        }
        dropped.iter().try_for_each(|name| remove(name))?;
        Ok(differed)
    }

    /// Make the copy hold the package's driver where SteamVR lists the copy, and say whether it
    /// differed.
    fn renew_copy(&self) -> Result<bool> {
        // The user deleted a copy that is gone: only an ask makes it again.
        if !self.copy().is_dir() {
            return Ok(false);
        }
        let paths = self.read_paths()?.1.unwrap_or_default();
        if !listed(&paths, DRIVERS).any(|dir| self.is_copy(dir)) {
            return Ok(false);
        }
        self.copy_driver(&self.package_files()?)
    }

    /// The end of the links from the native Steam's paths file, and what the file there holds:
    /// `None` when there is none. One that can't be read, or that holds half a text, is an error.
    fn read_paths(&self) -> Result<(PathBuf, Option<Value>)> {
        let path = self.paths_file();
        let at = || path.display().to_string();
        let target = pf_paths::link_target(&path).with_context(|| format!("follow {}", at()))?;
        let paths = match std::fs::read_to_string(&target) {
            Ok(text) => {
                Some(serde_json::from_str(&text).with_context(|| format!("parse {}", at()))?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("read {}", at())),
        };
        Ok((target, paths))
    }

    /// Make the copy from `package` and list it in the native Steam's paths file. A file the host
    /// can't edit is known before anything is written. It is read again after the copy: an entry
    /// another program adds between that read and the rename is lost.
    fn add_driver(&self, package: &[DriverFile]) -> Result<()> {
        self.with_copy()?;
        self.copy_driver(package)?;
        let Some((target, text)) = self.with_copy()? else {
            return Ok(());
        };
        pf_paths::replace_through_link(&target, &text)
            .with_context(|| format!("write {}", target.display()))
    }

    /// The native Steam's paths file with the copy appended, and the path to write it at; `None`
    /// when it lists the copy. One SteamVR has not made yet is made up. Every other key, and the
    /// order of the list, stay. A file that is no paths file is an error, and so is one that is
    /// read-only or another account's: its owner keeps it that way, and a rename would not ask.
    fn with_copy(&self) -> Result<Option<(PathBuf, Vec<u8>)>> {
        let at = || self.paths_file().display().to_string();
        let (target, paths) = self.read_paths()?;
        let copy = self.copy();
        let copy = copy.to_str().context("home folder is not utf-8")?;
        let mut paths = match paths {
            Some(paths) => paths,
            None => {
                let native = self.native_steam();
                let (steam, steamvr) = native.context("no steam folder with steamvr")?;
                serde_json::json!({
                    "config": [steam.join("config")],
                    "external_drivers": [],
                    "jsonid": "vrpathreg",
                    "log": [steam.join("logs")],
                    "runtime": [steamvr],
                    "version": 1,
                })
            }
        };
        let keys = paths.as_object_mut();
        let keys = keys.with_context(|| format!("{} holds no object", at()))?;
        let drivers = keys.entry(DRIVERS).or_insert(Value::Null);
        if drivers.is_null() {
            *drivers = Value::Array(Vec::new());
        }
        let drivers = drivers.as_array_mut();
        let drivers = drivers.with_context(|| format!("{DRIVERS} of {} is no list", at()))?;
        // Listed already when the copy alone had gone.
        let mut listed = drivers.iter().filter_map(|dir| dir.as_str());
        if listed.any(|dir| self.is_copy(dir)) {
            return Ok(None);
        }
        drivers.push(copy.into());
        ensure_writable(&target)?;
        Ok(Some((target, serde_json::to_vec_pretty(&paths)?)))
    }

    /// This account's processes named one of `names` whose command line names SteamVR.
    fn scan(&self, names: &[&str]) -> Vec<ProcRef> {
        self.own(|path| {
            let comm = std::fs::read_to_string(path.join("comm")).unwrap_or_default();
            names.contains(&comm.trim_end()) && names_in_command_line(path, b"SteamVR")
        })
    }

    /// This account's processes whose `/proc` directory `pick` takes.
    fn own(&self, pick: impl Fn(&Path) -> bool) -> Vec<ProcRef> {
        use std::os::unix::fs::MetadataExt;
        let uid = rustix::process::getuid().as_raw();
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.parse::<u32>().ok()?, e.path())))
            .filter(|(_, path)| std::fs::metadata(path).is_ok_and(|m| m.uid() == uid))
            .filter(|(_, path)| pick(path))
            .filter_map(|(pid, _)| crate::procscan::resolve(pid))
            .collect()
    }
}

/// An error when the file at `path` is read-only or another account's: its owner keeps it that
/// way, and a rename would not ask. No file is fine.
fn ensure_writable(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    if let Ok(file) = std::fs::metadata(path) {
        let ours = file.uid() == rustix::process::geteuid().as_raw();
        ensure!(
            ours && file.mode() & 0o200 != 0,
            "{} is read-only for this account",
            path.display()
        );
    }
    Ok(())
}

/// Whether the command line of the process at `path` in `/proc` holds `text`.
fn names_in_command_line(path: &Path, text: &[u8]) -> bool {
    let cmdline = std::fs::read(path.join("cmdline")).unwrap_or_default();
    cmdline.windows(text.len()).any(|w| w == text)
}

/// The value of `key` in the `environ` of a process.
fn value_of(environ: &[u8], key: &str) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStrExt;
    let mut vars = environ.split(|b| *b == 0);
    let value = vars.find_map(|v| v.strip_prefix(key.as_bytes())?.strip_prefix(b"="))?;
    Some(std::ffi::OsStr::from_bytes(value).to_owned())
}

/// Whether the `security.capability` attribute `caps` permits `CAP_SYS_NICE`, number 23. After
/// a word of version and flags it holds the first 32 permitted capabilities, little-endian.
fn grants_sys_nice(caps: &[u8]) -> bool {
    let permitted = caps.get(4..8).and_then(|b| b.try_into().ok());
    permitted.is_some_and(|b| u32::from_le_bytes(b) & (1 << 23) != 0)
}

/// The driver folder of the package that the host binary `exe` is from. `None` for `root`: that
/// host writes in no home.
fn packaged(exe: &Path, root: bool) -> Option<PathBuf> {
    let prefix = exe.parent()?.parent()?;
    (!root).then(|| prefix.join("lib/punktfunk/steamvr"))
}

/// The JSON in `path`; `None` when there is none to read.
fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The strings `key` lists in a paths file.
fn listed<'a>(vrpaths: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    vrpaths[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
}

/// Whether `dir` is in the Flatpak's or the Snap's Steam.
fn boxed(dir: &Path) -> bool {
    let real = std::fs::canonicalize(dir).unwrap_or_default();
    let real = real.to_string_lossy();
    real.contains("/com.valvesoftware.Steam/") || real.contains("/snap/steam/")
}

/// A file of a driver folder: its path in there, and its bytes.
type DriverFile = (PathBuf, Vec<u8>);

/// Everything below `dir` but the folders, by its path from there, and whether it is a regular
/// file. `dir` may be a link, as the Nix package's folder is. No link below it is followed.
fn walk(dir: &Path) -> std::io::Result<Vec<(PathBuf, bool)>> {
    let mut found = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(dir.join(&folder))? {
            let entry = entry?;
            let (name, kind) = (folder.join(entry.file_name()), entry.file_type()?);
            if kind.is_dir() {
                folders.push(name);
            } else {
                found.push((name, kind.is_file()));
            }
        }
    }
    Ok(found)
}

/// Remove the folder `dir` and the folders below it. An error when anything else is in there.
fn remove_empty(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_empty(&entry.path())?;
        }
    }
    std::fs::remove_dir(dir)
}

/// The files `names` of `dir`; an error when one can't be read, as half a package is none.
fn read_all(dir: &Path, names: impl Iterator<Item = PathBuf>) -> std::io::Result<Vec<DriverFile>> {
    let read = |name: PathBuf| Ok((name.clone(), std::fs::read(dir.join(name))?));
    names.map(read).collect()
}

/// Whether `dir` holds a SteamVR install's server.
fn holds_steamvr(dir: &Path) -> bool {
    dir.join("bin/linux64/vrserver").is_file()
}

/// Whether the folder `package` has a driver to give: [`Real::package_files`] would find the
/// library and the manifest, which it does not through a link in there.
fn gives_driver(package: &Path) -> bool {
    let found = walk(package).unwrap_or_default();
    let regular = |file: &&str| found.contains(&(file.into(), true));
    DRIVER_FILES.iter().all(regular) && holds_driver(package)
}

/// Whether `dir` holds a driver named as ours, with its library.
fn holds_driver(dir: &Path) -> bool {
    let [library, manifest] = DRIVER_FILES.map(|file| dir.join(file));
    library.is_file() && read_json(&manifest).is_some_and(|m| m["name"] == DRIVER_NAME)
}

impl Steamvr for Real {
    /// A SteamVR that only the Flatpak's or the Snap's Steam holds does not count: the driver
    /// would look there for the host's socket in a home of its own.
    fn installed(&self) -> bool {
        !self.installs().is_empty()
    }

    /// A connect has this read: of the package only its list of files and the manifest.
    fn driver_available(&self) -> bool {
        self.package.as_deref().is_some_and(gives_driver) || self.driver_registered()
    }

    fn renew_driver(&self) -> bool {
        let renewed = self.renew_copy();
        match &renewed {
            Ok(true) => tracing::info!("steamvr driver copy renewed"),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "steamvr driver copy not renewed"),
        }
        renewed.is_ok()
    }

    fn driver_registered(&self) -> bool {
        let paths = read_json(&self.paths_file()).unwrap_or_default();
        let loads = |dir: &Path| {
            let real = std::fs::canonicalize(dir).unwrap_or_default();
            !dir.starts_with(&self.usr) && !real.starts_with(&self.usr) && holds_driver(dir)
        };
        listed(&paths, DRIVERS).any(|dir| loads(Path::new(dir)))
    }

    /// Two asks at once write the same files, the copy's one ask after the other. Nothing is
    /// written without a native SteamVR.
    fn register_driver(&self) -> std::result::Result<bool, VrRefusal> {
        if self.driver_registered() {
            return Ok(false);
        }
        let Some(package) = self.package_files().ok().filter(|_| self.installed()) else {
            return Err(VrRefusal::DriverNotRegistered);
        };
        let copy = self.copy();
        match self.add_driver(&package) {
            Ok(()) => {
                tracing::info!(driver = %copy.display(), "steamvr driver registered");
                Ok(true)
            }
            Err(e) => {
                let error = format!("{e:#}");
                tracing::warn!(driver = %copy.display(), %error, "steamvr driver not registered");
                Err(VrRefusal::DriverNotAdded)
            }
        }
    }

    /// The user's switch wins over safe mode: lifting the latter would not load the driver.
    fn driver_block(&self) -> Option<Block> {
        let settings = self.settings_file().and_then(|file| read_json(&file));
        let driver = &settings.unwrap_or_default()[format!("driver_{DRIVER_NAME}")];
        if driver["enable"] == false {
            Some(Block::Off)
        } else {
            (driver["blocked_by_safe_mode"] == true).then_some(Block::SafeMode)
        }
    }

    /// Only `blocked_by_safe_mode` of the driver's section changes, and only from `true`. The file
    /// is replaced whole, through a link to it.
    fn unblock_driver(&self) -> Result<bool> {
        let Some(path) = self.settings_file() else {
            return Ok(false);
        };
        let at = || path.display().to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e).with_context(|| format!("read {}", at())),
        };
        let mut settings: Value =
            serde_json::from_str(&text).with_context(|| format!("parse {}", at()))?;
        let driver = settings.get_mut(format!("driver_{DRIVER_NAME}"));
        let flag = driver.and_then(|driver| driver.get_mut("blocked_by_safe_mode"));
        let Some(flag) = flag.filter(|flag| **flag == true) else {
            return Ok(false);
        };
        *flag = false.into();
        ensure_writable(&path)?;
        let text = serde_json::to_vec_pretty(&settings)?;
        pf_paths::replace_through_link(&path, &text).with_context(|| format!("write {}", at()))?;
        Ok(true)
    }

    fn steam_running(&self) -> bool {
        // The Flatpak's Steam keeps its pid file under the app's own home.
        crate::vdisplay::home_steam_pid(&self.home).is_some()
            || crate::vdisplay::home_steam_pid(&self.home.join(FLATPAK_HOME)).is_some()
    }

    /// With no SteamVR of the native Steam there is no runtime to set, and nothing is said.
    fn openxr(&self) -> Result<()> {
        match self.installs() {
            installs if installs.is_empty() => Ok(()),
            installs => self.openxr_places().check(&installs),
        }
    }

    fn link_openxr(&self) -> Result<()> {
        match self.installs() {
            installs if installs.is_empty() => Ok(()),
            installs => self.openxr_places().set_steamvr(&installs),
        }
    }

    fn unlink_openxr(&self) {
        if let Err(e) = self.openxr_places().unset() {
            tracing::warn!(error = %format!("{e:#}"), "openxr links not taken back");
        }
    }

    fn processes(&self) -> Vec<ProcRef> {
        self.scan(PROGRAMS)
    }

    fn servers(&self) -> Vec<ProcRef> {
        self.scan(&["vrserver"])
    }

    fn setup(
        &self,
        procs: &[ProcRef],
        stamp: Option<f64>,
        within: std::time::Duration,
    ) -> SetupNow {
        let scanner = crate::procscan::Scanner::any_user();
        let tree = crate::procscan::tree(procs);
        let in_window = |p: &ProcRef| {
            stamp.is_some_and(|stamp| {
                let until = stamp + within.as_secs_f64();
                scanner.launched_between(p.pid, stamp, until) == Some(*p)
            })
        };
        let scripts = self.own(|path| names_in_command_line(path, SETUP_SCRIPT));
        let ours = scripts.iter().filter(|p| tree.contains(p) || in_window(p));
        let roots: Vec<u32> = ours.map(|p| p.pid).collect();
        let below = crate::procscan::descend(&roots, &scanner.parents()).into_iter();
        let mut now = SetupNow::default();
        for p in below.filter_map(|pid| scanner.resolve(pid)) {
            let name = scanner.name_of(p);
            let cmdline = std::fs::read(format!("/proc/{}/cmdline", p.pid)).unwrap_or_default();
            now.question |= waits_for_user(&name, &cmdline);
            now.names.push(name);
        }
        now
    }

    fn sys_nice(&self) -> Option<bool> {
        let launchers = self.installs().into_iter();
        let mut launchers = launchers.map(|dir| dir.join("bin/linux64/vrcompositor-launcher"));
        launchers.find(|path| path.is_file()).map(|path| {
            let mut caps = [0u8; 64];
            let read = rustix::fs::getxattr(&path, "security.capability", &mut caps[..]);
            read.is_ok_and(|len| grants_sys_nice(&caps[..len]))
        })
    }

    fn homes(&self) -> Vec<(ProcRef, std::time::Duration)> {
        let scanner = crate::procscan::Scanner::system();
        let homes = self.own(|path| names_in_command_line(path, HOME_SCRIPT));
        let aged = |p| Some((p, scanner.age(p)?));
        homes.into_iter().filter_map(aged).collect()
    }

    fn reapers(&self) -> Vec<ProcRef> {
        let scanner = crate::procscan::Scanner::system();
        let app = crate::library::DetectSpec {
            steam_appid: Some(APP_ID),
            ..Default::default()
        };
        let reaper = |p: &ProcRef| scanner.name_of(*p) == "reaper";
        scanner
            .find(&app, None)
            .into_iter()
            .filter(reaper)
            .collect()
    }

    fn games(&self) -> Vec<ProcRef> {
        crate::procscan::Scanner::system().steam_games(Some(APP_ID))
    }

    fn launched_in_vr(&self, game: ProcRef) -> Option<Duration> {
        let scanner = crate::procscan::Scanner::system();
        let age = scanner.age(game)?;
        let started = SystemTime::now().checked_sub(age)?;
        self.noted_vr_launch(scanner.steam_app(game)?, started)
            .then_some(age)
    }

    fn parents(&self) -> Vec<(u32, u32)> {
        crate::procscan::Scanner::system().parents()
    }

    fn stamp(&self) -> Option<f64> {
        crate::procscan::launch_stamp()
    }

    fn launched_within(&self, stamp: f64, within: std::time::Duration) -> Vec<ProcRef> {
        let scanner = crate::procscan::Scanner::system();
        let until = stamp + within.as_secs_f64();
        let ours = |p: &ProcRef| scanner.launched_between(p.pid, stamp, until) == Some(*p);
        let mut all = self.processes();
        all.extend(self.reapers());
        all.into_iter().filter(ours).collect()
    }

    fn descendants(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
        let roots: Vec<u32> = self.alive(procs).iter().map(|p| p.pid).collect();
        let tree = crate::procscan::with_descendants(&roots);
        let below = |p: &ProcRef| tree.contains(&p.pid);
        self.processes().into_iter().filter(below).collect()
    }

    fn below(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
        let roots = self.alive(procs);
        let tree = crate::procscan::tree(&roots).into_iter();
        tree.filter(|p| !roots.contains(p)).collect()
    }

    fn resolve(&self, pid: u32) -> Option<ProcRef> {
        crate::procscan::resolve(pid)
    }

    fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
        crate::procscan::alive(procs)
    }

    fn launch(&self, compositor: Option<crate::vdisplay::Compositor>) -> Result<()> {
        let compositor =
            compositor.ok_or_else(|| anyhow::anyhow!("no desktop session to start steamvr in"))?;
        let mut launched = crate::library::launch_session_command(
            compositor,
            &format!("steam steam://rungameid/{APP_ID}"),
            None,
            false,
            crate::library::Place::Desk,
        )?;
        // With Steam up, `steam` hands the URL to it and exits. With Steam down it is the
        // client itself, and this thread waits for as long as Steam runs.
        std::thread::spawn(move || launched.child.wait());
        Ok(())
    }

    fn signal(&self, procs: &[ProcRef], kill: bool) {
        use rustix::process::{kill_process, Pid, Signal};
        let signal = if kill { Signal::KILL } else { Signal::TERM };
        // Re-read just before: a pid that now names another process is left alone.
        for p in self.alive(procs) {
            if let Some(pid) = Pid::from_raw(p.pid as i32) {
                let _ = kill_process(pid, signal);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::openxr::steamvr_in;
    use super::*;

    /// A home whose `openvrpaths.vrpath` lists `runtime` and `drivers`.
    fn home(runtime: &[&Path], drivers: &[&Path]) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("a home");
        let config = home.path().join(".config/openvr");
        std::fs::create_dir_all(&config).unwrap();
        let vrpaths = serde_json::json!({ "runtime": runtime, "external_drivers": drivers });
        std::fs::write(config.join("openvrpaths.vrpath"), vrpaths.to_string()).unwrap();
        home
    }

    /// The Steam in `home`, with SteamVR in its library.
    fn steam_with_steamvr(home: &Path) -> PathBuf {
        let steamapps = home.join(".local/share/Steam/steamapps");
        let steamvr = steamapps.join("common/SteamVR");
        steamvr_in(&steamvr);
        std::fs::write(steamapps.join(format!("appmanifest_{APP_ID}.acf")), "").unwrap();
        steamvr
    }

    /// The native Steam's SteamVR is set in the folder that Steam's environment names, though the
    /// Flatpak's is listed first. With the Flatpak's or the Snap's alone nothing is set or wrong.
    #[test]
    fn the_openxr_runtime_is_set_for_the_native_steam() {
        let home = tempfile::tempdir().unwrap();
        let real = real(home.path());
        let flatpaks = steam_with_steamvr(&home.path().join(FLATPAK_HOME));
        let snaps = home.path().join("snap/steam/common");
        steam_with_steamvr(&snaps);
        assert!(!real.installed());
        real.link_openxr().unwrap();
        assert!(!home.path().join(".config").exists());

        let config = home.path().join(".config/openvr");
        std::fs::create_dir_all(&config).unwrap();
        let vrpaths = serde_json::json!({ "runtime": [flatpaks] });
        std::fs::write(config.join("openvrpaths.vrpath"), vrpaths.to_string()).unwrap();
        let native = steam_with_steamvr(home.path());
        // A process with Steam's name and an environment of its own.
        let steam = home.path().join("steam");
        std::os::unix::fs::symlink("/bin/sh", &steam).unwrap();
        let config = home.path().join("named");
        let mut child = std::process::Command::new(&steam)
            .args(["-c", "read _"])
            .env_clear()
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_CONFIG_DIRS", home.path().join("none"))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("a steam");
        std::fs::create_dir_all(home.path().join(".steam")).unwrap();
        let pid = home.path().join(".steam/steam.pid");
        std::fs::write(pid, child.id().to_string()).unwrap();
        let checked = real.openxr();
        let untouched = !config.join("openxr").exists();
        let set = real.link_openxr();
        let _ = (child.kill(), child.wait());
        checked.unwrap();
        assert!(untouched, "the check wrote");
        set.unwrap();
        let link = config.join("openxr/1/active_runtime.json");
        assert_eq!(
            link.read_link().unwrap(),
            native.join("steamxr_linux64.json")
        );
        assert!(!home.path().join(".config/openxr").exists());
        real.unlink_openxr();
        assert!(link.symlink_metadata().is_err(), "the link stayed");
    }

    /// A variable is found by its whole name, and one with no value is an empty one.
    #[test]
    fn a_variable_is_read_from_an_environment() {
        let environ = b"XR_RUNTIME_JSON_OLD=/a\0XR_RUNTIME_JSON=/b=c\0EMPTY=\0";
        assert_eq!(value_of(environ, "XR_RUNTIME_JSON"), Some("/b=c".into()));
        assert_eq!(value_of(environ, "EMPTY"), Some("".into()));
        assert_eq!(value_of(environ, "XDG_CONFIG_HOME"), None);
    }

    fn driver_in(dir: &Path, name: &str) {
        let [library, manifest] = DRIVER_FILES.map(|file| dir.join(file));
        std::fs::create_dir_all(library.parent().unwrap()).unwrap();
        std::fs::write(library, "").unwrap();
        let names = serde_json::json!({ "name": name, "alwaysActivate": true });
        std::fs::write(manifest, names.to_string()).unwrap();
    }

    /// The host of `home`, from a package with no driver.
    fn real(home: &Path) -> Real {
        Real {
            home: home.to_owned(),
            config: home.join(".config"),
            package: None,
            usr: home.join("usr"),
        }
    }

    /// [`fake::with_steamvr`] on a home of its own.
    fn with_steamvr() -> (tempfile::TempDir, Real) {
        let home = tempfile::tempdir().unwrap();
        let host = fake::with_steamvr(real(home.path()));
        (home, host)
    }

    /// The paths file of `host`, written as `text`.
    fn paths(host: &Real, text: &[u8]) -> PathBuf {
        let path = host.paths_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn drivers(host: &Real) -> Vec<String> {
        let paths = read_json(&host.paths_file()).expect("a paths file");
        listed(&paths, DRIVERS).map(str::to_owned).collect()
    }

    /// Whether the copy holds the package's files and nothing else.
    fn copied(host: &Real) -> bool {
        let in_package = host.package_files().expect("a package");
        let held = walk(&host.copy()).unwrap_or_default();
        let copy = |name: &Path| std::fs::read(host.copy().join(name)).ok();
        held.len() == in_package.len()
            && held.iter().all(|(_, regular)| *regular)
            && (in_package.into_iter()).all(|(name, bytes)| copy(&name) == Some(bytes))
    }

    const RESOURCES: [&str; 2] = ["resources/driver.vrresources", "resources/input/pad.json"];

    /// Add [`RESOURCES`] to the package of `host`, and return its folder.
    fn with_resources(host: &Real) -> PathBuf {
        let package = host.package.clone().expect("a package");
        std::fs::create_dir_all(package.join("resources/input")).unwrap();
        for file in RESOURCES {
            std::fs::write(package.join(file), file).unwrap();
        }
        package
    }

    /// Every entry below `dir`, with what a write changes of it.
    fn listing(dir: &Path) -> Vec<(PathBuf, u64, i64, i64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let m = entry.metadata().unwrap();
            out.push((entry.path(), m.ino(), m.ctime(), m.ctime_nsec(), m.len()));
            if m.is_dir() {
                out.extend(listing(&entry.path()));
            }
        }
        out.sort();
        out
    }

    /// A paths file as SteamVR 2.19 writes it, with two drivers and a key SteamVR does not know.
    const VALVES: &str = concat!(
        "{\n\t\"config\" : \n\t[\n\t\t\"/home/u/.local/share/Steam/config\"\n\t],\n",
        "\t\"external_drivers\" : \n\t[\n\t\t\"/opt/zeta\",\n\t\t\"/opt/alpha\"\n\t],\n",
        "\t\"jsonid\" : \"vrpathreg\",\n",
        "\t\"log\" : \n\t[\n\t\t\"/home/u/.local/share/Steam/logs\"\n\t],\n",
        "\t\"pf_test\" : { \"b\" : 1.5, \"a\" : null },\n",
        "\t\"runtime\" : \n\t[\n\t\t\"/home/u/SteamVR\"\n\t],\n\t\"version\" : 1\n}",
    );

    /// The first ask makes the copy and appends it to SteamVR's list, and changes nothing else
    /// there. The second ask writes nothing.
    #[test]
    fn the_first_ask_adds_one_driver_and_the_second_writes_nothing() {
        let (home, host) = with_steamvr();
        paths(&host, VALVES.as_bytes());
        assert_eq!(host.register_driver(), Ok(true));
        let copy = home.path().join(".local/share/punktfunk/steamvr/punktfunk");
        let mut want: Value = serde_json::from_str(VALVES).unwrap();
        want[DRIVERS] = serde_json::json!(["/opt/zeta", "/opt/alpha", copy]);
        assert_eq!(read_json(&host.paths_file()), Some(want));
        assert!(copied(&host) && host.driver_registered());

        let before = listing(home.path());
        assert_eq!(host.register_driver(), Ok(false));
        host.renew_driver();
        assert_eq!(listing(home.path()), before);
    }

    #[test]
    fn a_paths_file_without_drivers_gets_the_list() {
        for text in [r#"{"external_drivers":null}"#, "{}"] {
            let (_home, host) = with_steamvr();
            paths(&host, text.as_bytes());
            assert_eq!(host.register_driver(), Ok(true), "{text}");
            assert_eq!(drivers(&host), [host.copy().to_str().unwrap()], "{text}");
        }
    }

    /// A paths file that is broken, read-only or another account's stays as it is, and the ask
    /// is refused with nothing written in the home. Only root can give a file away, so only a
    /// root run checks the last one.
    #[test]
    fn a_paths_file_the_host_cant_edit_stays() {
        use std::os::unix::fs::{chown, PermissionsExt};
        let root = rustix::process::geteuid().is_root();
        let valves = VALVES.as_bytes();
        let cases: [(&[u8], u32, bool); 8] = [
            (b"", 0o644, false),
            (&valves[..valves.len() - 1], 0o644, false),
            (b"[]", 0o644, false),
            (br#"{"external_drivers":"/opt/zeta"}"#, 0o644, false),
            (br#"{"external_drivers":{"0":"/opt/zeta"}}"#, 0o644, false),
            (b"{\"external_drivers\":[\"/opt/z\xff\"]}", 0o644, false),
            (valves, 0o444, false),
            (valves, 0o644, true),
        ];
        for (text, mode, given_away) in cases {
            if given_away && !root {
                continue;
            }
            let (home, host) = with_steamvr();
            let path = paths(&host, text);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            if given_away {
                chown(&path, Some(65534), None).unwrap();
            }
            let before = listing(home.path());
            assert_eq!(host.register_driver(), Err(VrRefusal::DriverNotAdded));
            assert_eq!(listing(home.path()), before, "{mode:o}");
            assert_eq!(std::fs::read(&path).unwrap(), text);
        }
    }

    /// A paths file linked into a folder that is missing gets neither the folder nor a copy.
    #[test]
    fn a_paths_file_linked_to_no_folder_stays() {
        let (home, host) = with_steamvr();
        let path = paths(&host, b"");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(home.path().join("dotfiles/x/f"), &path).unwrap();
        let before = listing(home.path());
        assert_eq!(host.register_driver(), Err(VrRefusal::DriverNotAdded));
        assert_eq!(listing(home.path()), before);
    }

    /// A copy listed by the other path to a linked home is the copy: renewed at the host's start,
    /// and not listed again when it is gone.
    #[test]
    fn a_linked_home_has_one_copy() {
        let (home, host) = with_steamvr();
        let real = home.path();
        let linked = tempfile::tempdir().unwrap();
        let link = linked.path().join("home");
        std::os::unix::fs::symlink(real, &link).unwrap();
        let text = serde_json::json!({ "external_drivers": [link.join(COPY)] });
        paths(&host, text.to_string().as_bytes());
        driver_in(&host.copy(), DRIVER_NAME);
        host.renew_driver();
        assert!(copied(&host));
        std::fs::remove_dir_all(host.copy()).unwrap();
        assert_eq!(host.register_driver(), Ok(true));
        assert!(copied(&host));
        assert_eq!(drivers(&host).len(), 1);
    }

    #[test]
    fn a_linked_paths_file_is_edited_at_its_target() {
        let (home, host) = with_steamvr();
        let path = paths(&host, b"");
        let target = home.path().join("dotfiles.vrpath");
        std::fs::rename(&path, &target).unwrap();
        std::fs::write(&target, VALVES).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(host.register_driver(), Ok(true));
        assert_eq!(std::fs::read_link(&path).unwrap(), target);
        assert_eq!(drivers(&host).len(), 3);
    }

    /// A SteamVR that never ran has no paths file: the host writes the six keys SteamVR writes,
    /// in the config folder OpenVR reads, for the Steam folder behind `~/.steam/steam`.
    #[test]
    fn a_missing_paths_file_is_written_whole() {
        let (home, mut host) = with_steamvr();
        host.config = home.path().join("xdg");
        let steam = std::fs::canonicalize(home.path().join(".local/share/Steam")).unwrap();
        std::fs::create_dir(home.path().join(".steam")).unwrap();
        std::os::unix::fs::symlink(&steam, home.path().join(".steam/steam")).unwrap();
        assert_eq!(host.register_driver(), Ok(true));
        let written = home.path().join("xdg/openvr/openvrpaths.vrpath");
        let want = serde_json::json!({
            "config": [steam.join("config")],
            "external_drivers": [host.copy()],
            "jsonid": "vrpathreg",
            "log": [steam.join("logs")],
            "runtime": [steam.join("steamapps/common/SteamVR")],
            "version": 1,
        });
        assert_eq!(read_json(&written), Some(want));
        assert!(!home.path().join(".config").exists());
        assert_eq!(host.register_driver(), Ok(false));
    }

    /// A home with no SteamVR, or with one that only the Flatpak's or the Snap's Steam holds,
    /// gets no file and no folder. Nor does any home from a package with half a driver.
    #[test]
    fn a_home_without_a_native_steamvr_stays_as_it_is() {
        let boxed = [
            ".var/app/com.valvesoftware.Steam/.local/share",
            "snap/steam/common/.local/share",
        ];
        for share in [None, Some(boxed[0]), Some(boxed[1])] {
            let (home, host) = with_steamvr();
            let steam = home.path().join(".local/share/Steam");
            match share.map(|share| home.path().join(share)) {
                None => std::fs::remove_dir_all(&steam).unwrap(),
                Some(share) => {
                    std::fs::create_dir_all(&share).unwrap();
                    std::fs::rename(&steam, share.join("Steam")).unwrap();
                    // A native paths file may name that SteamVR.
                    let runtime = share.join("Steam/steamapps/common/SteamVR");
                    let text = serde_json::json!({ "runtime": [runtime] });
                    paths(&host, text.to_string().as_bytes());
                }
            }
            assert!(!host.installed(), "{share:?}");
            let before = listing(home.path());
            let refused = Err(VrRefusal::DriverNotRegistered);
            assert_eq!(host.register_driver(), refused, "{share:?}");
            host.renew_driver();
            assert_eq!(listing(home.path()), before, "{share:?}");
        }
        for file in DRIVER_FILES {
            let (home, host) = with_steamvr();
            std::fs::remove_file(host.package.as_ref().unwrap().join(file)).unwrap();
            let before = listing(home.path());
            let refused = Err(VrRefusal::DriverNotRegistered);
            assert_eq!(host.register_driver(), refused, "{file}");
            assert_eq!(listing(home.path()), before, "{file}");
        }
    }

    /// The package's folder arrives whole, at any depth, also where it is a link, as Nix has it.
    /// A link in it is neither copied nor followed, nor is what is no file, and a library or a
    /// manifest that is a link, or behind one, is none: no such package is offered.
    #[test]
    fn the_packages_whole_folder_is_copied() {
        use std::os::unix::fs::symlink;
        for linked in [false, true] {
            let (home, mut host) = with_steamvr();
            let package = with_resources(&host);
            symlink("driver.vrresources", package.join("resources/link")).unwrap();
            symlink("/etc", package.join("folder")).unwrap();
            symlink("/gone", package.join("dangling")).unwrap();
            let _socket = std::os::unix::net::UnixListener::bind(package.join("s")).unwrap();
            if linked {
                let link = home.path().join("store");
                symlink(&package, &link).unwrap();
                host.package = Some(link);
            }
            assert!(host.driver_available(), "a linked folder: {linked}");
            assert_eq!(host.register_driver(), Ok(true));
            assert!(copied(&host));
            let mut held = walk(&host.copy()).unwrap();
            held.sort();
            let mut want = [DRIVER_FILES, RESOURCES].concat();
            want.sort();
            let want: Vec<_> = want.iter().map(|file| (file.into(), true)).collect();
            assert_eq!(held, want);
            let before = listing(home.path());
            host.renew_driver();
            assert_eq!(listing(home.path()), before, "a whole copy was renewed");
        }
        for file in [DRIVER_FILES[0], DRIVER_FILES[1], "bin"] {
            let (_home, host) = with_steamvr();
            let file = host.package.as_ref().unwrap().join(file);
            let aside = file.with_extension("aside");
            std::fs::rename(&file, &aside).unwrap();
            symlink(&aside, &file).unwrap();
            let refused = Err(VrRefusal::DriverNotRegistered);
            assert_eq!(host.register_driver(), refused, "{file:?}");
            assert!(!host.driver_available(), "offered, then refused: {file:?}");
        }
    }

    #[test]
    fn a_file_that_cant_be_read_is_an_error() {
        let (_home, host) = with_steamvr();
        let package = host.package.as_ref().unwrap();
        let read = |names: &[&str]| read_all(package, names.iter().map(PathBuf::from));
        assert_eq!(read(&DRIVER_FILES).unwrap().len(), 2);
        let below_a_file = format!("{}/x", DRIVER_FILES[1]);
        assert!(read(&[DRIVER_FILES[0], &below_a_file]).is_err());
    }

    /// The host's start makes the copy the same as the package: with a file the copy never had,
    /// one that differs, one the package has no longer, and what else is in the folder. A link in
    /// the copy goes, and where it leads nothing changes.
    #[test]
    fn a_copy_that_differs_from_the_package_is_renewed() {
        let (home, host) = with_steamvr();
        assert_eq!(host.register_driver(), Ok(true));
        let package = with_resources(&host);
        let copy = host.copy();
        assert!(!copied(&host));
        host.renew_driver();
        assert!(copied(&host), "files the copy never had");

        let differed = || {
            let files = host.package_files().unwrap();
            [(); 2].map(|()| host.copy_driver(&files).unwrap())
        };
        std::fs::write(package.join(RESOURCES[1]), "newer").unwrap();
        assert_eq!(differed(), [true, false]);
        assert!(copied(&host), "one file differs");

        std::fs::remove_file(package.join(RESOURCES[0])).unwrap();
        assert_eq!(differed(), [true, false]);
        assert!(copied(&host), "a file the package has no longer");

        std::fs::write(copy.join(".driver.vrdrivermanifest.1.tmp"), "half").unwrap();
        host.renew_driver();
        assert!(copied(&host), "a temporary file from a crash");

        let theirs = home.path().join("theirs");
        std::fs::rename(copy.join("resources"), &theirs).unwrap();
        std::fs::write(theirs.join("input/pad.json"), "theirs").unwrap();
        std::os::unix::fs::symlink(&theirs, copy.join("resources")).unwrap();
        let before = listing(&theirs);
        host.renew_driver();
        assert!(copied(&host), "a linked folder in the copy");
        assert_eq!(listing(&theirs), before);

        std::fs::remove_file(copy.join(DRIVER_FILES[0])).unwrap();
        let library = package.join(DRIVER_FILES[0]);
        std::os::unix::fs::symlink(library, copy.join(DRIVER_FILES[0])).unwrap();
        host.renew_driver();
        assert!(copied(&host), "a link to the package's file");
    }

    /// A renewal that fails at a write has renewed the files before it and none after it: the
    /// resources, the library, then the manifest. No file of the old copy is gone, a link is, and
    /// the host's next start finishes it.
    #[test]
    fn a_renewal_cut_short_never_puts_a_library_beside_older_resources() {
        // `walk` finds a file below the library's folder after the library.
        let below = "bin/linux64/fonts/a";
        for at in 0..=5 {
            let (_home, host) = with_steamvr();
            let package = with_resources(&host);
            std::fs::create_dir(package.join("bin/linux64/fonts")).unwrap();
            std::fs::write(package.join(below), below).unwrap();
            std::fs::write(package.join("dropped"), "").unwrap();
            assert_eq!(host.register_driver(), Ok(true));
            std::fs::remove_file(package.join("dropped")).unwrap();
            for (name, mut bytes) in host.package_files().unwrap() {
                bytes.push(b'\n');
                std::fs::write(package.join(name), bytes).unwrap();
            }

            let files = host.package_files().unwrap();
            let last: Vec<_> = files[3..].iter().map(|(name, _)| name.as_path()).collect();
            assert_eq!(last, DRIVER_FILES.map(Path::new));
            let stray = host.copy().join("stray");
            std::os::unix::fs::symlink("/gone", &stray).unwrap();
            let mut failing = files.clone();
            // No file system takes a name this long, not even from root.
            failing.insert(at, ("x".repeat(300).into(), Vec::new()));
            assert!(host.copy_driver(&failing).is_err());
            for (i, (name, bytes)) in files.iter().enumerate() {
                let now = std::fs::read(host.copy().join(name)).expect("a file of the old copy");
                assert_eq!(now == *bytes, i < at, "{name:?}, failed at {at}");
            }
            assert!(host.copy().join("dropped").exists(), "failed at {at}");
            assert!(!stray.is_symlink(), "failed at {at}");
            host.renew_driver();
            assert!(copied(&host), "failed at {at}");
        }
    }

    /// Folders in a file's place go, and so do files where the package has a folder now, or the
    /// other way round.
    #[test]
    fn what_stands_in_a_files_place_is_removed() {
        let (_home, host) = with_steamvr();
        let package = with_resources(&host);
        assert_eq!(host.register_driver(), Ok(true));
        for file in [DRIVER_FILES, RESOURCES].concat() {
            let path = host.copy().join(file);
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir_all(path.join("a/b")).unwrap();
            host.renew_driver();
            assert!(copied(&host), "{file}");
        }
        std::fs::remove_dir_all(package.join("resources")).unwrap();
        std::fs::write(package.join("resources"), "a file").unwrap();
        host.renew_driver();
        assert!(copied(&host), "a folder became a file");
        std::fs::remove_file(package.join("resources")).unwrap();
        with_resources(&host);
        host.renew_driver();
        assert!(copied(&host), "a file became a folder");
    }

    /// A folder of somebody's own keeps its files when a link to it is in the place of the copy
    /// or of the folder above.
    #[test]
    fn a_link_in_the_copys_place_is_left_alone() {
        for (up, inside) in [(0, ""), (1, "punktfunk")] {
            let (home, host) = with_steamvr();
            let theirs = home.path().join("theirs");
            let folder = theirs.join(inside);
            driver_in(&folder, DRIVER_NAME);
            std::fs::write(folder.join("notes"), "").unwrap();
            let copy = host.copy();
            let link = copy.ancestors().nth(up).unwrap();
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&theirs, link).unwrap();
            let text = serde_json::json!({ "external_drivers": [copy] });
            paths(&host, text.to_string().as_bytes());
            let before = listing(&theirs);
            host.renew_driver();
            assert_eq!(host.register_driver(), Ok(false), "it holds a driver");
            assert_eq!(listing(&theirs), before);
            std::fs::remove_file(folder.join(DRIVER_FILES[1])).unwrap();
            let before = listing(&theirs);
            assert_eq!(host.register_driver(), Err(VrRefusal::DriverNotAdded));
            assert_eq!(listing(&theirs), before);
        }
    }

    /// The home's data may be on another disk: links further up are followed.
    #[test]
    fn a_copy_below_a_linked_data_folder_is_the_hosts() {
        for linked in [".local/share/punktfunk", ".local/share"] {
            let (home, host) = with_steamvr();
            let link = home.path().join(linked);
            let disk = home.path().join("disk");
            std::fs::create_dir_all(&link).unwrap();
            std::fs::rename(&link, &disk).unwrap();
            std::os::unix::fs::symlink(&disk, &link).unwrap();
            assert_eq!(host.register_driver(), Ok(true), "{linked}");
            with_resources(&host);
            host.renew_driver();
            assert!(copied(&host), "{linked}");
        }
    }

    /// A paths file or a package that can't be read leaves the copy as it is, and the log says why.
    #[test]
    fn a_renewal_that_fails_says_why() {
        let (home, host) = with_steamvr();
        assert_eq!(host.register_driver(), Ok(true));
        let package = host.package.clone().unwrap();
        std::fs::remove_file(package.join(DRIVER_FILES[0])).unwrap();
        let said = |cause: &str| {
            let before = listing(home.path());
            let log = crate::encode_recovery::tests::logged(|| assert!(!host.renew_driver()));
            assert_eq!(listing(home.path()), before);
            assert_eq!(
                log.matches("steamvr driver copy not renewed").count(),
                1,
                "{log}"
            );
            assert!(log.contains(cause), "{log}");
        };
        said("no bin/linux64/driver_punktfunk.so in");
        let whole = std::fs::read(host.paths_file()).unwrap();
        paths(&host, &whole[..whole.len() / 2]);
        said("openvrpaths.vrpath: ");
        paths(&host, &whole);
        std::fs::remove_dir_all(&package).unwrap();
        said("No such file or directory");
    }

    /// A copy that lost its library, its manifest or all is made again at the next ask and listed
    /// once. The host's start makes no copy that is gone.
    #[test]
    fn a_damaged_copy_is_made_again() {
        for lost in [DRIVER_FILES[0], DRIVER_FILES[1], ""] {
            let (_home, host) = with_steamvr();
            assert_eq!(host.register_driver(), Ok(true));
            let gone = host.copy().join(lost);
            match gone.is_dir() {
                true => std::fs::remove_dir_all(&gone).unwrap(),
                false => std::fs::remove_file(&gone).unwrap(),
            }
            if lost.is_empty() {
                host.renew_driver();
                assert!(!host.copy().exists());
            }
            assert_eq!(host.register_driver(), Ok(true), "{lost}");
            assert!(copied(&host), "{lost}");
            assert_eq!(drivers(&host).len(), 1, "{lost}");
        }
    }

    /// A file that can't be copied leaves no library, no manifest and no entry in SteamVR's list.
    #[test]
    fn a_driver_that_cant_be_copied_is_not_listed() {
        let (_home, host) = with_steamvr();
        let package = with_resources(&host);
        // The longest name there is, so the temporary file's is too long, for root too.
        std::fs::write(package.join("x".repeat(255)), "").unwrap();
        let path = paths(&host, VALVES.as_bytes());
        assert_eq!(host.register_driver(), Err(VrRefusal::DriverNotAdded));
        for file in DRIVER_FILES {
            assert!(!host.copy().join(file).exists(), "{file}");
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), VALVES);
    }

    /// An older copy is replaced at the host's start and not at an ask, and only while SteamVR
    /// lists it. A process that has the library open keeps the old one.
    #[test]
    fn an_older_copy_is_renewed_at_the_hosts_start() {
        use std::io::Read;
        let (home, host) = with_steamvr();
        assert_eq!(host.register_driver(), Ok(true));
        let mut open = std::fs::File::open(host.copy().join(DRIVER_FILES[0])).unwrap();
        let newer = host.package.as_ref().unwrap().join(DRIVER_FILES[0]);
        std::fs::write(newer, "newer library").unwrap();
        assert_eq!(host.register_driver(), Ok(false));
        assert!(!copied(&host), "an ask renewed the copy");
        host.renew_driver();
        assert!(copied(&host));
        let mut old = String::new();
        open.read_to_string(&mut old).unwrap();
        assert_eq!(old, "library");

        std::fs::write(host.copy().join(DRIVER_FILES[0]), "other").unwrap();
        paths(&host, b"{}");
        let before = listing(home.path());
        host.renew_driver();
        assert_eq!(listing(home.path()), before, "a copy SteamVR does not list");
    }

    /// Another folder in SteamVR's list that holds a Punktfunk driver is enough: the host adds
    /// none, and never writes to that one.
    #[test]
    fn a_driver_from_elsewhere_counts_and_is_left_alone() {
        let (home, host) = with_steamvr();
        let theirs = home.path().join("theirs");
        driver_in(&theirs, DRIVER_NAME);
        assert!(!real(home.path()).driver_available());
        let text = serde_json::json!({ "external_drivers": [theirs] });
        paths(&host, text.to_string().as_bytes());
        assert!(real(home.path()).driver_available(), "without a package");
        let before = listing(home.path());
        assert_eq!(host.register_driver(), Ok(false));
        host.renew_driver();
        assert_eq!(listing(home.path()), before);
    }

    /// A driver below `/usr`, through a link to it or behind a link in it, as `/usr/local` is on
    /// Fedora Atomic, and one that only the Flatpak's paths file lists: a native SteamVR loads
    /// none of them, so the ask adds the copy. The entries of others stay.
    #[test]
    fn a_driver_steamvr_cant_load_does_not_count() {
        let (home, host) = with_steamvr();
        let package = host.usr.join("lib/punktfunk/steamvr");
        driver_in(&package, DRIVER_NAME);
        let link = home.path().join("link");
        std::os::unix::fs::symlink(&package, &link).unwrap();
        let theirs = home.path().join("theirs");
        driver_in(&theirs, DRIVER_NAME);
        let local = host.usr.join("local");
        std::os::unix::fs::symlink(&theirs, &local).unwrap();
        let flatpak = home.path().join(FLATPAK_HOME).join(".config/openvr");
        std::fs::create_dir_all(&flatpak).unwrap();
        let text = serde_json::json!({ "external_drivers": [theirs] }).to_string();
        std::fs::write(flatpak.join("openvrpaths.vrpath"), text).unwrap();

        let text = serde_json::json!({ "external_drivers": [package, link, local] });
        paths(&host, text.to_string().as_bytes());
        assert_eq!(host.register_driver(), Ok(true));
        let copy = host.copy();
        let want = [&package, &link, &local, &copy].map(|dir| dir.to_str().unwrap());
        assert_eq!(drivers(&host), want);
        assert_eq!(host.register_driver(), Ok(false));
    }

    #[test]
    fn asks_at_once_leave_one_entry_and_a_whole_copy() {
        for _ in 0..20 {
            let (_home, host) = with_steamvr();
            with_resources(&host);
            paths(&host, VALVES.as_bytes());
            let start = std::sync::Barrier::new(8);
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| {
                        start.wait();
                        assert!(host.register_driver().is_ok());
                        assert!(copied(&host));
                    });
                }
            });
            let copy = host.copy();
            assert_eq!(
                drivers(&host),
                ["/opt/zeta", "/opt/alpha", copy.to_str().unwrap()]
            );
            let config = std::fs::read_dir(host.paths_file().parent().unwrap()).unwrap();
            assert_eq!(config.count(), 1, "a temporary file was left");
        }
    }

    /// The note counts for the run that began in its second, not for a later one: that one was
    /// started flat. A note that is missing or broken says nothing.
    #[test]
    fn steamvrs_note_says_which_run_was_started_in_vr() {
        let (home, host) = with_steamvr();
        let at = |secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        assert!(!host.noted_vr_launch(546560, at(1_000)), "no paths file");
        assert_eq!(host.register_driver(), Ok(true));
        let notes = home.path().join(".local/share/Steam/config/vrappconfig");
        std::fs::create_dir_all(&notes).unwrap();
        assert!(!host.noted_vr_launch(546560, at(1_000)), "no note");
        let note = notes.join("steam.app.546560.vrappconfig");
        std::fs::write(&note, r#"{"autolaunch":false,"last_launch_time":"1000"}"#).unwrap();
        for (started, want) in [(999, true), (1_000, true), (1_010, true), (1_011, false)] {
            assert_eq!(host.noted_vr_launch(546560, at(started)), want, "{started}");
        }
        assert!(!host.noted_vr_launch(546561, at(1_000)), "another app");
        for broken in ["{", "{}", r#"{"last_launch_time":"soon"}"#] {
            std::fs::write(&note, broken).unwrap();
            assert!(!host.noted_vr_launch(546560, at(0)), "{broken}");
        }
    }

    /// Either key turns the driver off, and the user's switch is named when both do. Settings that
    /// are missing or broken, or name neither, block nothing. Nothing is written.
    #[test]
    fn steamvrs_settings_say_whether_the_driver_is_blocked() {
        let (home, host) = with_steamvr();
        assert_eq!(host.driver_block(), None, "no paths file");
        assert_eq!(host.register_driver(), Ok(true));
        assert_eq!(host.driver_block(), None, "no settings");
        let config = home.path().join(".local/share/Steam/config");
        std::fs::create_dir(&config).unwrap();
        // SteamVR reads the first config folder alone.
        let second = home.path().join("second");
        std::fs::create_dir(&second).unwrap();
        let off = r#"{"driver_punktfunk":{"enable":false}}"#;
        std::fs::write(second.join(SETTINGS_FILE), off).unwrap();
        let mut listed = read_json(&host.paths_file()).unwrap();
        listed["config"] = serde_json::json!([config, second]);
        std::fs::write(host.paths_file(), listed.to_string()).unwrap();
        assert_eq!(host.driver_block(), None, "the second folder's settings");
        let (off, safe) = (Some(Block::Off), Some(Block::SafeMode));
        for (driver, block) in [
            (r#"{"blocked_by_safe_mode":true}"#, safe),
            (r#"{"enable":false}"#, off),
            (r#"{"blocked_by_safe_mode":true,"enable":false}"#, off),
            (r#"{"blocked_by_safe_mode":true,"enable":true}"#, safe),
            (r#"{"blocked_by_safe_mode":false,"enable":true}"#, None),
            (r#"{"blocked_by_safe_mode":false"#, None),
            ("{}", None),
            ("[]", None),
        ] {
            for (name, ours) in [("driver_punktfunk", true), ("driver_lighthouse", false)] {
                let text = format!(r#"{{"steamvr":{{"enable":false}},"{name}":{driver}}}"#);
                std::fs::write(config.join(SETTINGS_FILE), &text).unwrap();
                let before = listing(home.path());
                assert_eq!(host.driver_block(), block.filter(|_| ours), "{text}");
                assert_eq!(listing(home.path()), before);
            }
        }
    }

    /// Lifting safe mode's block changes that one key, through a link to the settings. A missing
    /// file or a flag that is not set writes nothing.
    #[test]
    fn lifting_the_safe_mode_block_changes_that_key_alone() {
        let (home, host) = with_steamvr();
        assert_eq!(host.register_driver(), Ok(true));
        let config = home.path().join(".local/share/Steam/config");
        std::fs::create_dir_all(&config).unwrap();
        let mut listed = read_json(&host.paths_file()).unwrap();
        listed["config"] = serde_json::json!([config]);
        std::fs::write(host.paths_file(), listed.to_string()).unwrap();
        let settings = config.join(SETTINGS_FILE);
        assert!(!host.unblock_driver().unwrap(), "no file");
        assert!(!settings.exists());
        let kept = home.path().join("kept.vrsettings");
        std::os::unix::fs::symlink(&kept, &settings).unwrap();
        let written = |flag: bool| {
            serde_json::json!({
                "steamvr": { "blocked_by_safe_mode": true },
                "driver_punktfunk": { "blocked_by_safe_mode": flag, "enable": false },
            })
        };
        std::fs::write(&kept, written(true).to_string()).unwrap();
        assert!(host.unblock_driver().unwrap());
        assert_eq!(read_json(&settings), Some(written(false)));
        assert!(settings.is_symlink());
        let before = std::fs::read(&kept).unwrap();
        assert!(!host.unblock_driver().unwrap(), "already lifted");
        assert_eq!(std::fs::read(&kept).unwrap(), before);
    }

    #[test]
    fn only_an_absolute_home_is_one() {
        for home in [None, Some(""), Some("home/u")] {
            assert!(Real::new(home.map(Into::into)).is_none(), "{home:?}");
        }
        let host = Real::new(Some("/home/u".into())).expect("a home");
        assert_eq!(host.copy(), Path::new("/home/u").join(COPY));
    }

    #[test]
    fn the_package_is_the_host_binarys_and_root_has_none() {
        for prefix in ["/usr", "/nix/store/abc-punktfunk-host"] {
            let exe = Path::new(prefix).join("bin/punktfunk-host");
            let want = Path::new(prefix).join("lib/punktfunk/steamvr");
            assert_eq!(packaged(&exe, false), Some(want));
            assert_eq!(packaged(&exe, true), None);
        }
    }

    /// SteamVR counts as installed where OpenVR's runtime path or a Steam library holds its
    /// server, and the driver as registered where an external driver's manifest names it. The
    /// Flatpak's and the Snap's Steam do not count.
    #[test]
    fn steamvr_and_its_driver_are_read_from_the_home() {
        let dirs = tempfile::tempdir().unwrap();
        let (runtime, ours, other) = (
            dirs.path().join("SteamVR"),
            dirs.path().join("ours"),
            dirs.path().join("other"),
        );
        steamvr_in(&runtime);
        driver_in(&ours, DRIVER_NAME);
        driver_in(&other, "lighthouse");
        let real = |h: &tempfile::TempDir| real(h.path());

        let both = home(&[&runtime], &[&other, &ours]);
        assert!(real(&both).installed() && real(&both).driver_registered());
        let neither = home(&[&dirs.path().join("gone")], &[&other]);
        assert!(!real(&neither).installed() && !real(&neither).driver_registered());

        let library = tempfile::tempdir().unwrap();
        let steamapps = library.path().join(".local/share/Steam/steamapps");
        steamvr_in(&steamapps.join("common/SteamVR"));
        std::fs::write(steamapps.join(format!("appmanifest_{APP_ID}.acf")), "").unwrap();
        assert!(real(&library).installed(), "a Steam library's SteamVR");

        let flatpak = tempfile::tempdir().unwrap();
        let config = flatpak
            .path()
            .join(".var/app/com.valvesoftware.Steam/.config/openvr");
        std::fs::create_dir_all(&config).unwrap();
        let vrpaths = serde_json::json!({ "runtime": [&runtime], "external_drivers": [&ours] });
        std::fs::write(config.join("openvrpaths.vrpath"), vrpaths.to_string()).unwrap();
        assert!(
            !real(&flatpak).installed() && !real(&flatpak).driver_registered(),
            "the Flatpak Steam's paths file"
        );
        let snap = tempfile::tempdir().unwrap();
        let steamapps = snap
            .path()
            .join("snap/steam/common/.local/share/Steam/steamapps");
        steamvr_in(&steamapps.join("common/SteamVR"));
        std::fs::write(steamapps.join(format!("appmanifest_{APP_ID}.acf")), "").unwrap();
        assert!(!real(&snap).installed(), "the Snap Steam's library");

        // A process named `steam`, as the Flatpak's client is, with its pid file: a shell
        // started through a link of that name, which takes the link's name, waiting on a pipe.
        // A written program could be held open for writing by a fork in another test.
        let steam = flatpak.path().join("steam");
        std::os::unix::fs::symlink("/bin/sh", &steam).unwrap();
        let mut client = std::process::Command::new(&steam)
            .args(["-c", "read line"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pids = flatpak.path().join(FLATPAK_HOME).join(".steam");
        std::fs::create_dir_all(&pids).unwrap();
        std::fs::write(pids.join("steam.pid"), client.id().to_string()).unwrap();
        // The child is named `steam` once it has exec'd the program.
        let running = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            real(&flatpak).steam_running()
        });
        let _ = (client.kill(), client.wait());
        assert!(running, "the Flatpak Steam's pid file");
    }

    /// Below a process runs its child, never the process itself.
    #[test]
    fn below_a_process_runs_its_child() {
        let sleep = std::process::Command::new("sleep").arg("30").spawn();
        let mut child = sleep.expect("a child");
        let me = crate::procscan::resolve(std::process::id()).expect("this process");
        let kid = crate::procscan::resolve(child.id()).expect("its child");
        let below = real(Path::new("")).below(&[me]);
        let _ = (child.kill(), child.wait());
        assert!(below.contains(&kid), "the child");
        assert!(!below.contains(&me), "the process itself");
    }

    /// What runs below the setup script of the host's run is found by the script's command line,
    /// a question that runs as another user and has a process of its own included, and not what
    /// runs elsewhere. A test runs `pkexec`'s stand-in as another user only where it is root, as
    /// in the CI container.
    #[test]
    fn a_question_of_another_user_below_the_setup_is_found() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("a directory");
        let open = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(dir.path(), open).unwrap();
        let ask = dir.path().join("pkexec");
        std::os::unix::fs::symlink("/bin/sh", &ask).unwrap();
        let root = rustix::process::getuid().is_root();
        let user = if root {
            "setpriv --reuid=65534 --clear-groups"
        } else {
            ""
        };
        let script = format!("{user} {} -c 'cat; :'; :", ask.display());
        let spawn = |name: &str| {
            std::process::Command::new("sh")
                .args(["-c", &script, name])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .expect("a child")
        };
        let real = real(Path::new(""));
        let stamp = real.stamp().expect("the clock");
        let mut setup = spawn("SteamVR/bin/vrsetup.sh");
        let mut other = spawn("elsewhere.sh");
        let run = [setup.id(), other.id()].map(|pid| real.resolve(pid).expect("a process"));
        let within = std::time::Duration::from_secs(60);
        let found = (0..500).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let now = real.setup(&run[..1], None, within);
            now.names.iter().any(|n| n == "cat").then_some(now)
        });
        let elsewhere = real.setup(&run[1..], None, within);
        let in_window = real.setup(&[], Some(stamp), within);
        let before = real.setup(&[], Some(stamp + 60.0), within);
        // Their standard inputs close, which ends what reads them.
        drop((setup.stdin.take(), other.stdin.take()));
        let _ = (setup.wait(), other.wait());
        let found = found.expect("the setup's processes");
        assert_eq!(found.names, ["sh", "pkexec", "cat"]);
        assert!(found.question);
        assert!(elsewhere.names.is_empty(), "{:?}", elsewhere.names);
        assert!(in_window.question, "{:?}", in_window.names);
        assert!(before.names.is_empty(), "{:?}", before.names);
    }

    /// A dialog and a password question wait for the user, a progress window does not, also when
    /// its text is a dialog's. Programs count by their whole name.
    #[test]
    fn a_progress_window_is_no_question() {
        let waits = |line: &str| {
            let name = line.split(' ').next().expect("a name");
            waits_for_user(name, line.replace(' ', "\0").as_bytes())
        };
        assert!(waits("zenity --question --text=SteamVR") && waits("zenity --error"));
        assert!(waits("pkexec setcap CAP_SYS_NICE=eip launcher"));
        assert!(waits("zenity --question --text=--progress"));
        assert!(!waits("zenity --progress --pulsate --text=--question"));
        assert!(!waits("setup.sh zenity") && !waits("pkexec-helper"));
    }

    /// The capability is read from the attribute the kernel stores: a version, then the permitted
    /// and the inheritable capabilities.
    #[test]
    fn the_file_capability_is_read_from_its_attribute() {
        let caps = |permitted: u32| {
            let words = [0x0200_0001, permitted, 0, 0, 0u32];
            words.map(u32::to_le_bytes).concat()
        };
        assert!(grants_sys_nice(&caps(1 << 23)));
        assert!(!grants_sys_nice(&caps(1 << 22)) && !grants_sys_nice(&[]));
    }

    /// A process counts as SteamVR Home's by its command line, with its age, and no longer once
    /// it has ended.
    #[test]
    fn homes_processes_are_found_by_their_command_line() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read line", "game/steamtours.sh"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("a child");
        let kid = crate::procscan::resolve(child.id()).expect("its process");
        let real = real(Path::new(""));
        // The child has its own command line once it has exec'd the shell.
        let found = (0..500).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            real.homes().into_iter().find(|(p, _)| *p == kid)
        });
        let _ = (child.kill(), child.wait());
        let (_, age) = found.expect("the child");
        assert!(age < std::time::Duration::from_secs(60), "{age:?}");
        assert!(real.homes().iter().all(|(p, _)| *p != kid), "it has ended");
    }
}

/// A SteamVR for tests: what it reports is set, and a launch starts the stand-in driver
/// (`tools/vr-fake-driver`) on the host's socket, which runs until the host's quit or a signal.
/// Each run has the real tree: Steam's reaper, a runtime wrapper below it that is no SteamVR
/// process, and SteamVR's processes side by side below the wrapper. The compositor starts below
/// Steam's launcher service, outside the tree, and so does room setup, with a launch client below
/// the wrapper that waits for it and keeps the wrapper and the reaper up. A test sees which run a
/// signal reached.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The parent of a run's reaper: Steam.
    const STEAM: u32 = 1;
    /// The parent of the compositor: Steam's launcher service, outside the run's tree.
    const LAUNCHER: u32 = 2;
    /// How long room setup takes to end once its launch client hands it `SIGTERM`: it aborts,
    /// and its core dump is written. 1 to 80 s on a box.
    const DUMP: Duration = Duration::from_secs(10);
    /// The launch reaper of [`Fake::game`].
    const GAME: ProcRef = ProcRef {
        pid: 40_000,
        start: 1,
    };

    /// `real`'s home with a native Steam that holds SteamVR and no paths file, and a package with
    /// the driver.
    pub(crate) fn with_steamvr(mut real: Real) -> Real {
        let steam = real.home.join(".local/share/Steam");
        let server = steam.join("steamapps/common/SteamVR/bin/linux64/vrserver");
        let manifest = steam.join(format!("steamapps/appmanifest_{APP_ID}.acf"));
        let package = real.home.join("package");
        let names = serde_json::json!({ "name": DRIVER_NAME, "alwaysActivate": true });
        for (path, text) in [
            (server, String::new()),
            (manifest, String::new()),
            (package.join(DRIVER_FILES[0]), "library".into()),
            (package.join(DRIVER_FILES[1]), names.to_string()),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        real.package = Some(package);
        real
    }

    /// What the fake reports, and what a launch starts.
    #[derive(Clone, Debug)]
    pub(crate) struct Setup {
        pub(crate) installed: bool,
        /// The files SteamVR's driver is registered in; `None` has it registered for good.
        pub(crate) files: Option<Real>,
        pub(crate) steam: bool,
        /// The account's home, whose OpenXR runtime a session sets; with none SteamVR's is set.
        pub(crate) home: Option<PathBuf>,
        /// SteamVR runs before any launch: the owner's. Its driver is the test's own.
        pub(crate) owners: bool,
        /// A launch starts a driver that draws; without, SteamVR runs with no driver.
        pub(crate) draws: bool,
        /// The launched driver reports another driver's headset active.
        pub(crate) other_headset: bool,
        /// The protocol version of the driver on disk, which each launch starts.
        pub(crate) driver_version: Arc<AtomicU32>,
        /// The launched SteamVR does not quit when its driver is asked to.
        pub(crate) deaf: bool,
        /// The launched SteamVR outlives `SIGTERM`; only `SIGKILL` ends it.
        pub(crate) stubborn: bool,
        /// The launched SteamVR's helper and launch client outlive every signal, as a process
        /// stuck in the kernel does. Such a launch client hands no signal on.
        pub(crate) unkillable: bool,
        /// How long after a launch SteamVR's processes and driver appear.
        pub(crate) slow: Duration,
        /// A launch's reaper and wrapper appear at once, and only its SteamVR processes after
        /// [`Setup::slow`], as on a box.
        pub(crate) reaper_first: bool,
        /// A launch starts no server: [`Fake::server_starts`] does, with the driver.
        pub(crate) server_waits: bool,
        /// The launches, counted from 1, that start no server, as [`Setup::server_waits`] makes
        /// all do.
        pub(crate) stalls: std::ops::Range<u32>,
        /// The launches, counted from 1, during which SteamVR enters safe mode and so loads no
        /// driver.
        pub(crate) blocks: std::ops::Range<u32>,
        /// The owner starts SteamVR right after the first scan for reapers of SteamVR's app.
        pub(crate) owner_at_scan: bool,
        /// Room setup that never ends starts SteamVR's monitor again once the server has gone
        /// ([`State::respawn`]).
        pub(crate) monitor_restarts: bool,
        /// The first launch client to get `SIGTERM` starts SteamVR's server again, with a driver,
        /// below Steam's launcher service: inside the launch's window when the launch was recent.
        pub(crate) term_relaunches: bool,
        /// The host's exit begins, as the host begins it ([`stop_launching`]), at the scan for
        /// SteamVR that follows a launch's stamp: a start's last scan before its launch.
        ///
        /// [`stop_launching`]: crate::native::stream::vr::stop_launching
        pub(crate) exit_at_launch_scan: bool,
    }

    impl Default for Setup {
        /// SteamVR installed with the driver registered, Steam running, SteamVR down.
        fn default() -> Setup {
            Setup {
                installed: true,
                files: None,
                steam: true,
                home: None,
                owners: false,
                draws: true,
                other_headset: false,
                driver_version: Arc::new(AtomicU32::new(pf_vr::proto::VERSION)),
                deaf: false,
                stubborn: false,
                unkillable: false,
                slow: Duration::ZERO,
                reaper_first: false,
                server_waits: false,
                stalls: 0..0,
                blocks: 0..0,
                owner_at_scan: false,
                monitor_restarts: false,
                term_relaunches: false,
                exit_at_launch_scan: false,
            }
        }
    }

    type Driver = std::thread::JoinHandle<vr_fake_driver::Report>;

    #[derive(Clone, Copy, PartialEq)]
    enum Role {
        Reaper,
        /// The runtime wrapper: no SteamVR process.
        Wrapper,
        Startup,
        Server,
        Helper,
        /// A launch client: no SteamVR process. It runs while its run's room setup does, and
        /// hands room setup a `SIGTERM`.
        Client,
        /// Room setup, below Steam's launcher service: no SteamVR process.
        RoomSetup,
    }

    impl Role {
        fn steamvr(self) -> bool {
            !matches!(
                self,
                Role::Reaper | Role::Wrapper | Role::Client | Role::RoomSetup
            )
        }
    }

    struct Proc {
        at: ProcRef,
        parent: u32,
        role: Role,
        /// When it appears.
        from: Instant,
        /// When it ends by itself; `None` is never.
        until: Option<Instant>,
    }

    /// One run of SteamVR: its processes, which end one by one, and its driver while its server
    /// runs. The reaper and the wrapper end with the last process below them, and the run's
    /// SteamVR processes when its driver quits it.
    struct Run {
        procs: Vec<Proc>,
        owners: bool,
        /// Its SteamVR does not quit when the driver is asked to.
        deaf: bool,
        driver: Option<(Arc<AtomicBool>, Driver)>,
    }

    impl Run {
        fn shown(&self, now: Instant) -> impl Iterator<Item = &Proc> {
            self.procs.iter().filter(move |p| p.from <= now)
        }

        fn first(&self, role: Role) -> Option<ProcRef> {
            self.procs.iter().find(|p| p.role == role).map(|p| p.at)
        }
    }

    /// The fake's runs, and what happened to them.
    #[derive(Default)]
    pub(crate) struct State {
        pub(crate) launches: u32,
        /// `SIGTERM`s and `SIGKILL`s sent.
        pub(crate) terms: u32,
        pub(crate) kills: u32,
        /// Where the account's OpenXR runtime led at the newest launch.
        pub(crate) openxr: Option<PathBuf>,
        /// A block that no settings file holds.
        pub(crate) block: Option<Block>,
        /// [`State::block`] as the newest launch found it.
        pub(crate) block_at_launch: Option<Block>,
        /// The calls that link and unlink the OpenXR runtime.
        pub(crate) links: u32,
        pub(crate) unlinks: u32,
        /// The OpenXR links fail to be made.
        pub(crate) link_fails: bool,
        /// Every process a signal named, in order.
        pub(crate) signalled: Vec<Signal>,
        /// The reports of the drivers that ended.
        pub(crate) reports: Vec<vr_fake_driver::Report>,
        runs: Vec<Run>,
        /// Every reaper, every room setup, and every process of the owner's: no signal may name
        /// one.
        untouchable: Vec<ProcRef>,
        /// The last pid handed out.
        pid: u32,
        /// [`Setup::monitor_restarts`].
        restarts: bool,
        /// [`Setup::term_relaunches`], until a launch client got its `SIGTERM`.
        relaunches: bool,
        /// The fake's process-start clock starts here.
        clock: Option<Instant>,
        /// The start of the newest launch's processes, in microseconds into that clock.
        launched: u64,
    }

    /// One process one signal named.
    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Signal {
        pub(crate) at: Instant,
        pub(crate) to: ProcRef,
        pub(crate) kill: bool,
    }

    impl State {
        /// A process never seen before, started `start` microseconds into the fake's clock.
        fn proc(&mut self, start: u64, parent: u32, role: Role, from: Instant) -> Proc {
            self.pid = self.pid.max(LAUNCHER) + 1;
            let at = ProcRef {
                pid: self.pid,
                start,
            };
            Proc {
                at,
                parent,
                role,
                from,
                until: None,
            }
        }

        /// A run's processes: a reaper, a wrapper below it, and below the wrapper a startup, a
        /// helper, and a server with `server`.
        fn run(&mut self, start: u64, from: Instant, server: bool) -> Vec<Proc> {
            let reaper = self.proc(start, STEAM, Role::Reaper, from);
            let wrapper = self.proc(start, reaper.at.pid, Role::Wrapper, from);
            let parent = wrapper.at.pid;
            let mut procs = vec![reaper, wrapper];
            procs.push(self.proc(start, parent, Role::Startup, from));
            procs.push(self.proc(start, parent, Role::Helper, from));
            if server {
                procs.push(self.proc(start, parent, Role::Server, from));
            }
            procs
        }

        /// Every run's shown processes. A driver that quit its run ends the run's SteamVR
        /// processes; one that ended for another reason, its host gone, leaves SteamVR running.
        /// A process past its end is gone, and a launch client once its room setup is. The reaper
        /// and the wrapper end once no process runs in the tree, below Steam's launcher service
        /// aside, and a run once nothing runs.
        fn current(&mut self) -> Vec<(ProcRef, Role)> {
            for i in 0..self.runs.len() {
                let run = &mut self.runs[i];
                if !run.driver.as_ref().is_some_and(|(_, d)| d.is_finished()) {
                    continue;
                }
                let (_, driver) = run.driver.take().expect("checked");
                let report = driver.join().expect("the fake driver");
                if report.quit && !run.deaf {
                    run.procs.retain(|p| !p.role.steamvr());
                    self.respawn(i);
                }
                self.reports.push(report);
            }
            let now = Instant::now();
            let top = |p: &Proc| matches!(p.role, Role::Reaper | Role::Wrapper);
            for run in &mut self.runs {
                run.procs.retain(|p| p.until.is_none_or(|u| u > now));
                if !run.procs.iter().any(|p| p.role == Role::RoomSetup) {
                    run.procs.retain(|p| p.role != Role::Client);
                }
                if !run.procs.iter().any(|p| !top(p) && p.parent != LAUNCHER) {
                    run.procs.retain(|p| !top(p));
                }
            }
            self.runs.retain(|r| !r.procs.is_empty());
            self.runs
                .iter()
                .flat_map(|r| r.shown(now).map(|p| (p.at, p.role)))
                .collect()
        }

        /// The shown processes whose role passes `pick`.
        fn some(&mut self, pick: impl Fn(Role) -> bool) -> Vec<ProcRef> {
            let current = self.current().into_iter();
            current.filter(|(_, r)| pick(*r)).map(|(p, _)| p).collect()
        }

        /// Room setup of `run` that never ends started while SteamVR quit, so its connect
        /// failed: with [`Setup::monitor_restarts`] it starts SteamVR's monitor again now, below
        /// Steam's launcher service.
        fn respawn(&mut self, run: usize) {
            let hung = |p: &Proc| p.role == Role::RoomSetup && p.until.is_none() && self.restarts;
            if !self.runs[run].procs.iter().any(hung) {
                return;
            }
            let clock = self.clock.expect("the fake's clock");
            let start = clock.elapsed().as_micros() as u64;
            let monitor = self.proc(start, LAUNCHER, Role::Helper, Instant::now());
            self.runs[run].procs.push(monitor);
        }

        /// `run`'s driver goes without a word: its report is in before anything reads it gone.
        fn drop_driver(&mut self, run: usize) {
            if let Some((stop, driver)) = self.runs.get_mut(run).and_then(|r| r.driver.take()) {
                stop.store(true, Ordering::Relaxed);
                self.reports.push(driver.join().expect("the fake driver"));
            }
        }

        /// The newest run.
        fn last(&mut self) -> usize {
            self.runs.len().checked_sub(1).expect("a run")
        }

        /// A new process of the newest run, below its wrapper.
        fn below_wrapper(&mut self, start: u64, role: Role) -> Option<Proc> {
            let run = self.last();
            let wrapper = self.runs[run].first(Role::Wrapper)?;
            Some(self.proc(start, wrapper.pid, role, Instant::now()))
        }
    }

    pub(crate) struct Fake {
        pub(crate) setup: Setup,
        pub(crate) state: Mutex<State>,
        /// The fake's process-start clock starts here.
        clock: Instant,
        /// [`Setup::owner_at_scan`], until the scan.
        pub(crate) owner_at_scan: AtomicBool,
        /// Looks by the ownership rule: each reads the launch's window once.
        pub(crate) looks: AtomicU32,
        /// While set, a `SIGKILL` waits until it is cleared before it acts.
        pub(crate) kill_held: AtomicBool,
        /// A launch's stamp was read and no scan for SteamVR followed yet.
        stamped: AtomicBool,
        /// SteamVR Home crashes in a loop: every third look for it finds a new process, any
        /// other look none.
        pub(crate) home_loops: AtomicBool,
        /// The command line of the window that the setup of a launched SteamVR has open on the
        /// host's screen while the run is up; its first word is the program's name.
        pub(crate) window: Mutex<Option<&'static str>>,
        /// Looks for SteamVR Home that have begun.
        pub(crate) home_looks: AtomicU32,
        /// The number of the look for SteamVR Home that waits until this is another; 0 is none.
        pub(crate) home_held: AtomicU32,
        /// Steam runs the game [`GAME`].
        pub(crate) game: AtomicBool,
        /// The launch reapers of the other games Steam runs. The process below each reaper has
        /// the next pid.
        pub(crate) games: Mutex<Vec<ProcRef>>,
        /// Looks for a game that Steam runs.
        pub(crate) game_looks: AtomicU32,
        /// The launch reaper of a game that Steam started in VR, and how long ago.
        pub(crate) vr_launch: Mutex<Option<(ProcRef, Duration)>>,
        /// How many of the next looks miss every game.
        pub(crate) game_misses: AtomicU32,
        /// Reads of Steam's folders that have begun: whether SteamVR is installed, and its
        /// launcher's capability.
        pub(crate) disk_reads: AtomicU32,
        /// SteamVR's disk hangs: each of those reads waits until this is cleared.
        pub(crate) disk_hangs: AtomicBool,
    }

    impl Fake {
        pub(crate) fn new(setup: Setup) -> Arc<Fake> {
            let clock = Instant::now();
            let state = State {
                restarts: setup.monitor_restarts,
                relaunches: setup.term_relaunches,
                clock: Some(clock),
                ..State::default()
            };
            let fake = Arc::new(Fake {
                owner_at_scan: AtomicBool::new(setup.owner_at_scan),
                setup,
                state: Mutex::new(state),
                clock,
                looks: AtomicU32::new(0),
                kill_held: AtomicBool::new(false),
                stamped: AtomicBool::new(false),
                home_loops: AtomicBool::new(false),
                window: Mutex::new(None),
                home_looks: AtomicU32::new(0),
                home_held: AtomicU32::new(0),
                game: AtomicBool::new(false),
                games: Mutex::default(),
                game_looks: AtomicU32::new(0),
                vr_launch: Mutex::default(),
                game_misses: AtomicU32::new(0),
                disk_reads: AtomicU32::new(0),
                disk_hangs: AtomicBool::new(false),
            });
            if fake.setup.owners {
                fake.owner_starts();
            }
            fake
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// The launch reaper of each game that runs.
        fn running_games(&self) -> Vec<ProcRef> {
            let mut games = self.games.lock().unwrap().clone();
            games.extend(self.game.load(Ordering::SeqCst).then_some(GAME));
            games
        }

        /// Read Steam's folders, for as long as they hang.
        fn read_disk(&self) {
            self.disk_reads.fetch_add(1, Ordering::SeqCst);
            let by = Instant::now() + Duration::from_secs(60);
            while self.disk_hangs.load(Ordering::SeqCst) {
                assert!(Instant::now() < by, "a caller waits for a disk that hangs");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// Microseconds into the fake's clock, `after` from now.
        fn micros(&self, after: Duration) -> u64 {
            (self.clock.elapsed() + after).as_micros() as u64
        }

        /// Whether a SteamVR runs or is starting, the host's or the owner's.
        pub(crate) fn running(&self) -> bool {
            let mut st = self.state();
            st.current();
            !st.runs.is_empty()
        }

        /// Whether a SteamVR process runs now.
        pub(crate) fn up(&self) -> bool {
            !self.state().some(Role::steamvr).is_empty()
        }

        /// Whether a SteamVR the owner started runs.
        pub(crate) fn owners_runs(&self) -> bool {
            let mut st = self.state();
            st.current();
            st.runs.iter().any(|r| r.owners)
        }

        /// Whether a signal named a process of a SteamVR the owner started, a reaper, or room
        /// setup.
        pub(crate) fn wrongly_signalled(&self) -> bool {
            let st = self.state();
            st.signalled.iter().any(|s| st.untouchable.contains(&s.to))
        }

        /// The signals `p` got, in order: `true` is `SIGKILL`.
        pub(crate) fn signals_to(&self, p: ProcRef) -> Vec<bool> {
            let st = self.state();
            let to = st.signalled.iter().filter(|s| s.to == p);
            to.map(|s| s.kill).collect()
        }

        /// The owner starts SteamVR. Its driver, if any, is the test's own.
        pub(crate) fn owner_starts(&self) {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let procs = st.run(start, Instant::now(), true);
            st.untouchable.extend(procs.iter().map(|p| p.at));
            st.runs.push(Run {
                procs,
                owners: true,
                deaf: false,
                driver: None,
            });
        }

        /// The owner starts SteamVR now, and its processes read as started a second into the
        /// newest launch's window: as an owner's start inside a launch's window does after a stop
        /// that outlived it, however late the test gets there.
        pub(crate) fn owner_starts_inside_the_window(&self) {
            let mut st = self.state();
            let start = st.launched + 1_000_000;
            let procs = st.run(start, Instant::now(), true);
            st.untouchable.extend(procs.iter().map(|p| p.at));
            st.runs.push(Run {
                procs,
                owners: true,
                deaf: false,
                driver: None,
            });
        }

        /// The owner's own launch is under way: its reaper and wrapper run, and no SteamVR
        /// process yet, until a scan.
        pub(crate) fn owner_launch_under_way(&self) {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let mut procs = st.run(start, Instant::now(), false);
            // SteamVR's processes appear a minute on.
            let later = Instant::now() + Duration::from_secs(60);
            procs.iter_mut().skip(2).for_each(|p| p.from = later);
            st.untouchable.extend(procs.iter().map(|p| p.at));
            st.runs.push(Run {
                procs,
                owners: true,
                deaf: false,
                driver: None,
            });
        }

        /// SteamVR ends, every process of every run at once.
        pub(crate) fn crash(&self) {
            let mut st = self.state();
            for run in 0..st.runs.len() {
                st.drop_driver(run);
            }
            st.runs.clear();
        }

        /// The newest SteamVR ends but for its helper, which keeps the wrapper and the reaper.
        pub(crate) fn crash_but_the_helper(&self) {
            let mut st = self.state();
            let run = st.last();
            st.drop_driver(run);
            let keep = |p: &Proc| matches!(p.role, Role::Reaper | Role::Wrapper | Role::Helper);
            st.runs[run].procs.retain(keep);
        }

        /// The newest SteamVR starts a new server beside the old one, which then ends; its
        /// driver carries on.
        pub(crate) fn replace_server(&self) {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let server = st.below_wrapper(start, Role::Server).expect("a wrapper");
            let run = st.last();
            let procs = &mut st.runs[run].procs;
            procs.retain(|p| p.role != Role::Server);
            procs.push(server);
        }

        /// The newest SteamVR ends with its driver, and what is not SteamVR's runs on.
        pub(crate) fn steamvr_ends(&self) {
            let mut st = self.state();
            let run = st.last();
            st.drop_driver(run);
            st.runs[run].procs.retain(|p| !p.role.steamvr());
        }

        /// The newest SteamVR's server ends with its driver, and the other processes linger.
        pub(crate) fn end_server(&self) {
            let mut st = self.state();
            let run = st.last();
            st.drop_driver(run);
            st.runs[run].procs.retain(|p| p.role != Role::Server);
        }

        /// The newest SteamVR's compositor starts, below Steam's launcher service.
        pub(crate) fn compositor_starts(&self) -> ProcRef {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let run = st.last();
            let compositor = st.proc(start, LAUNCHER, Role::Helper, Instant::now());
            let at = compositor.at;
            st.runs[run].procs.push(compositor);
            at
        }

        /// The newest SteamVR's room setup starts below Steam's launcher service, outside the
        /// run's tree, and a launch client below the wrapper waits for it: the launch client and
        /// room setup, in that order. Room setup ends `within` from now, as its core dump is
        /// written; `None` hangs it ([`State::respawn`]). Only the launch client hands it a
        /// signal.
        pub(crate) fn room_setup_starts(&self, within: Option<Duration>) -> (ProcRef, ProcRef) {
            let (start, now) = (self.micros(Duration::ZERO), Instant::now());
            let mut st = self.state();
            let client = st.below_wrapper(start, Role::Client).expect("a wrapper");
            let mut setup = st.proc(start, LAUNCHER, Role::RoomSetup, now);
            setup.until = within.map(|d| now + d);
            let (run, at) = (st.last(), (client.at, setup.at));
            st.untouchable.push(setup.at);
            st.runs[run].procs.extend([client, setup]);
            at
        }

        /// Whether a room setup runs.
        pub(crate) fn room_setup_runs(&self) -> bool {
            !self.state().some(|r| r == Role::RoomSetup).is_empty()
        }

        /// SteamVR the owner started has ended but for a room setup that never ends: its launch
        /// client keeps Steam's reaper of the app up with no SteamVR process.
        pub(crate) fn owners_reaper_is_stuck(&self) {
            let (start, now) = (self.micros(Duration::ZERO), Instant::now());
            let mut st = self.state();
            let reaper = st.proc(start, STEAM, Role::Reaper, now);
            let wrapper = st.proc(start, reaper.at.pid, Role::Wrapper, now);
            let client = st.proc(start, wrapper.at.pid, Role::Client, now);
            let setup = st.proc(start, LAUNCHER, Role::RoomSetup, now);
            let procs = vec![reaper, wrapper, client, setup];
            st.untouchable.extend(procs.iter().map(|p| p.at));
            st.runs.push(Run {
                procs,
                owners: true,
                deaf: false,
                driver: None,
            });
        }

        /// The newest SteamVR starts its server, and the server its driver
        /// ([`Setup::server_waits`]). Nothing starts once the wrapper has ended.
        pub(crate) fn server_starts(&self) {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let Some(server) = st.below_wrapper(start, Role::Server) else {
                return;
            };
            let run = st.last();
            st.runs[run].procs.push(server);
            st.runs[run].driver = Some(driver(&self.setup, Duration::ZERO));
        }

        /// [`Setup::home`] as a host's own.
        fn account(&self) -> Option<Real> {
            let home = self.setup.home.clone();
            home.map(|home| Real::new(Some(home.into())).expect("an absolute home"))
        }
    }

    /// A stand-in driver on the host's socket, `after` from now.
    fn driver(setup: &Setup, after: Duration) -> (Arc<AtomicBool>, Driver) {
        let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
        let mut opts = vr_fake_driver::Options::new(path);
        opts.other_headset = setup.other_headset;
        opts.ignore_quit = setup.deaf;
        opts.version = setup.driver_version.load(Ordering::Relaxed);
        let stop = opts.stop.clone();
        let driver = std::thread::spawn(move || {
            std::thread::sleep(after);
            vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1)
        });
        (stop, driver)
    }

    impl Steamvr for Fake {
        fn installed(&self) -> bool {
            self.read_disk();
            let files = self.setup.files.as_ref();
            self.setup.installed && files.is_none_or(|files| files.installed())
        }

        fn driver_available(&self) -> bool {
            let files = self.setup.files.as_ref();
            files.is_none_or(|files| files.driver_available())
        }

        fn renew_driver(&self) -> bool {
            let files = self.setup.files.as_ref();
            files.is_none_or(|files| files.renew_driver())
        }

        fn driver_registered(&self) -> bool {
            let files = self.setup.files.as_ref();
            files.is_none_or(|files| files.driver_registered())
        }

        fn register_driver(&self) -> std::result::Result<bool, VrRefusal> {
            let files = self.setup.files.as_ref();
            files.map_or(Ok(false), |files| files.register_driver())
        }

        fn driver_block(&self) -> Option<Block> {
            let files = self.setup.files.as_ref();
            let block = self.state().block;
            block.or_else(|| files.and_then(|files| files.driver_block()))
        }

        fn unblock_driver(&self) -> Result<bool> {
            let lifted = self
                .state()
                .block
                .take_if(|b| *b == Block::SafeMode)
                .is_some();
            let files = self.setup.files.as_ref();
            Ok(files.map_or(Ok(false), |files| files.unblock_driver())? || lifted)
        }

        fn steam_running(&self) -> bool {
            self.setup.steam
        }

        fn openxr(&self) -> Result<()> {
            self.account().map_or(Ok(()), |real| real.openxr())
        }

        fn link_openxr(&self) -> Result<()> {
            let mut st = self.state();
            st.links += 1;
            ensure!(!st.link_fails, "no link on demand");
            drop(st);
            self.account().map_or(Ok(()), |real| real.link_openxr())
        }

        fn unlink_openxr(&self) {
            self.state().unlinks += 1;
            if let Some(real) = self.account() {
                real.unlink_openxr();
            }
        }

        fn processes(&self) -> Vec<ProcRef> {
            let stamped = self.stamped.swap(false, Ordering::SeqCst);
            if stamped && self.setup.exit_at_launch_scan {
                crate::native::stream::vr::stop_launching();
            }
            self.state().some(Role::steamvr)
        }

        fn servers(&self) -> Vec<ProcRef> {
            self.state().some(|r| r == Role::Server)
        }

        fn setup(&self, procs: &[ProcRef], _: Option<f64>, _: Duration) -> SetupNow {
            let startup = self.state().some(|r| r == Role::Startup);
            let mut now = SetupNow::default();
            if startup.iter().any(|p| procs.contains(p)) {
                now.names.push("vrsetup.sh".into());
                if let Some(line) = *self.window.lock().unwrap() {
                    let name = line.split(' ').next().unwrap_or_default();
                    now.names.push(name.into());
                    now.question = waits_for_user(name, line.replace(' ', "\0").as_bytes());
                }
            }
            now
        }

        fn sys_nice(&self) -> Option<bool> {
            self.read_disk();
            Some(false)
        }

        fn homes(&self) -> Vec<(ProcRef, Duration)> {
            let look = self.home_looks.fetch_add(1, Ordering::SeqCst) + 1;
            while self.home_held.load(Ordering::SeqCst) == look {
                std::thread::sleep(Duration::from_millis(10));
            }
            let start = u64::from(look);
            let home = ProcRef { pid: look, start };
            let found = look % 3 == 1 && self.home_loops.load(Ordering::SeqCst);
            let found = found.then_some(home).into_iter();
            found.map(|p| (p, Duration::from_millis(100))).collect()
        }

        fn reapers(&self) -> Vec<ProcRef> {
            let current = self.state().some(|r| r == Role::Reaper);
            if self.owner_at_scan.swap(false, Ordering::Relaxed) {
                self.owner_starts();
            }
            current
        }

        fn games(&self) -> Vec<ProcRef> {
            self.game_looks.fetch_add(1, Ordering::SeqCst);
            let missed = (self.game_misses)
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
            if missed {
                return Vec::new();
            }
            self.running_games()
        }

        fn launched_in_vr(&self, game: ProcRef) -> Option<Duration> {
            let launch = *self.vr_launch.lock().unwrap();
            launch.filter(|(vr, _)| *vr == game).map(|(_, ago)| ago)
        }

        fn parents(&self) -> Vec<(u32, u32)> {
            let games = self.running_games().into_iter();
            games.map(|g| (g.pid + 1, g.pid)).collect()
        }

        fn stamp(&self) -> Option<f64> {
            self.stamped.store(true, Ordering::SeqCst);
            Some(self.micros(Duration::ZERO) as f64 / 1e6)
        }

        /// With the slack the real scan has before `stamp`.
        fn launched_within(&self, stamp: f64, within: Duration) -> Vec<ProcRef> {
            self.looks.fetch_add(1, Ordering::Relaxed);
            let from = stamp - crate::procscan::START_SLACK_SECS;
            let until = stamp + within.as_secs_f64();
            let inside = |p: &ProcRef| (from..=until).contains(&(p.start as f64 / 1e6));
            let seen = self.state().some(|r| r.steamvr() || r == Role::Reaper);
            seen.into_iter().filter(inside).collect()
        }

        fn descendants(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
            let steamvr = self.state().some(Role::steamvr);
            let mut tree = self.alive(procs);
            tree.extend(self.below(procs));
            tree.into_iter().filter(|p| steamvr.contains(p)).collect()
        }

        fn below(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
            let mut st = self.state();
            let current = st.current();
            let now = Instant::now();
            let shown: Vec<(ProcRef, u32)> = (st.runs.iter())
                .flat_map(|r| r.shown(now).map(|p| (p.at, p.parent)))
                .collect();
            let mut tree: Vec<u32> = (procs.iter())
                .filter(|p| current.iter().any(|(c, _)| c == *p))
                .map(|p| p.pid)
                .collect();
            let mut grew = true;
            while grew {
                grew = false;
                for (p, parent) in &shown {
                    if tree.contains(parent) && !tree.contains(&p.pid) {
                        tree.push(p.pid);
                        grew = true;
                    }
                }
            }
            let below = |(p, _): &(ProcRef, Role)| tree.contains(&p.pid) && !procs.contains(p);
            current.into_iter().filter(below).map(|(p, _)| p).collect()
        }

        /// Every driver is a thread of this process, so `pid` tells none apart: the driver is
        /// the one a run's server started, or with none running, the owner's.
        fn resolve(&self, _pid: u32) -> Option<ProcRef> {
            let mut st = self.state();
            st.current();
            let driven = |r: &&Run| r.driver.as_ref().is_some_and(|(_, d)| !d.is_finished());
            let run = st.runs.iter().find(driven);
            let run = run.or_else(|| st.runs.iter().find(|r| r.owners));
            run.and_then(|r| r.first(Role::Server))
        }

        fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
            let mut current = self.state().some(|_| true);
            current.extend(self.running_games());
            procs
                .iter()
                .copied()
                .filter(|p| current.contains(p))
                .collect()
        }

        fn launch(&self, _compositor: Option<crate::vdisplay::Compositor>) -> Result<()> {
            let mut st = self.state();
            st.launches += 1;
            let config = pf_paths::xdg_home("XDG_CONFIG_HOME", ".config");
            let active = config.join("openxr/1/active_runtime.json");
            st.openxr = active.read_link().ok();
            st.block_at_launch = st.block;
            if self.setup.blocks.contains(&st.launches) {
                st.block = Some(Block::SafeMode);
            }
            st.current();
            // Steam counts the app as running while a reaper of it lives.
            let reaper = st.runs.iter().any(|r| r.first(Role::Reaper).is_some());
            if !self.setup.steam || reaper {
                return Ok(());
            }
            let slow = self.setup.slow;
            let server = !self.setup.server_waits && !self.setup.stalls.contains(&st.launches);
            st.launched = self.micros(Duration::ZERO);
            let mut procs = st.run(self.micros(slow), Instant::now() + slow, server);
            if self.setup.reaper_first {
                let (start, now) = (self.micros(Duration::ZERO), Instant::now());
                let top = procs.iter_mut().take(2);
                top.for_each(|p| (p.at.start, p.from) = (start, now));
            }
            st.untouchable.push(procs[0].at);
            let files = self.setup.files.as_ref();
            let loads = files.is_none_or(|f| f.driver_registered() && f.driver_block().is_none())
                && st.block.is_none();
            let driver = (server && loads && self.setup.draws).then(|| driver(&self.setup, slow));
            st.runs.push(Run {
                procs,
                owners: false,
                deaf: self.setup.deaf,
                driver,
            });
            Ok(())
        }

        /// A server that goes takes its driver along. A process not yet shown whose parent
        /// went never starts, and a shown one passes to the run's reaper, as Steam's reaper
        /// takes orphans. A launch client hands `SIGTERM` to room setup and waits for it, so
        /// only `SIGKILL` ends it at once; with [`Setup::term_relaunches`] the first one to get
        /// `SIGTERM` starts SteamVR again. An unkillable helper or launch client
        /// ([`Setup::unkillable`]) outlives every signal. A `SIGKILL` waits while
        /// [`Fake::kill_held`] is set.
        fn signal(&self, procs: &[ProcRef], kill: bool) {
            while kill && self.kill_held.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let mut st = self.state();
            if procs.is_empty() {
                return;
            }
            st.terms += u32::from(!kill);
            st.kills += u32::from(kill);
            let at = Instant::now();
            let sent = procs.iter().map(|&to| Signal { at, to, kill });
            st.signalled.extend(sent);
            if !kill && self.setup.stubborn {
                return;
            }
            let now = Instant::now();
            let named = |p: &Proc| procs.contains(&p.at);
            let stuck =
                |p: &Proc| matches!(p.role, Role::Helper | Role::Client) && self.setup.unkillable;
            for run in 0..st.runs.len() {
                let r = &mut st.runs[run];
                let server = r.first(Role::Server);
                let client = |p: &Proc| named(p) && p.role == Role::Client && !stuck(p);
                let relaunch = !kill && r.procs.iter().any(client);
                if relaunch {
                    let dumped = now + DUMP;
                    for p in r.procs.iter_mut().filter(|p| p.role == Role::RoomSetup) {
                        p.until = Some(p.until.map_or(dumped, |u| u.min(dumped)));
                    }
                }
                let gone: Vec<u32> = (r.procs.iter())
                    .filter(|p| named(p) && (kill || p.role != Role::Client) && !stuck(p))
                    .map(|p| p.at.pid)
                    .collect();
                r.procs.retain(|p| !gone.contains(&p.at.pid));
                r.procs
                    .retain(|p| p.from <= now || !gone.contains(&p.parent));
                let reaper = r.first(Role::Reaper).map_or(STEAM, |p| p.pid);
                for p in &mut r.procs {
                    if gone.contains(&p.parent) {
                        p.parent = reaper;
                    }
                }
                let steamvr = r.procs.iter().any(|p| p.role.steamvr());
                let server_went = server.is_some_and(|s| gone.contains(&s.pid));
                if server_went || !steamvr {
                    st.drop_driver(run);
                }
                if server_went {
                    st.respawn(run);
                }
                if relaunch && std::mem::take(&mut st.relaunches) {
                    let server = st.proc(self.micros(Duration::ZERO), LAUNCHER, Role::Server, now);
                    st.runs[run].procs.push(server);
                    st.runs[run].driver = Some(driver(&self.setup, Duration::ZERO));
                }
            }
            st.current();
        }
    }
}
