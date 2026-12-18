//! SteamVR on the host's account, as a VR session needs it: whether it is installed, whether
//! the Punktfunk driver is registered with it, whether Steam and SteamVR run, starting SteamVR
//! through Steam, and signalling its processes.

use anyhow::Result;
use std::path::{Path, PathBuf};

/// SteamVR's Steam app id.
const APP_ID: u32 = 250_820;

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

/// Where OpenVR keeps the paths file under a home: the native Steam's, then the Flatpak's.
const VRPATHS: [&str; 2] = [
    ".config/openvr/openvrpaths.vrpath",
    ".var/app/com.valvesoftware.Steam/.config/openvr/openvrpaths.vrpath",
];

/// What a VR session asks of SteamVR. A test puts a fake in its place.
pub(crate) trait Steamvr: Send + Sync {
    fn installed(&self) -> bool;
    fn driver_registered(&self) -> bool;
    fn steam_running(&self) -> bool;
    /// This account's SteamVR processes, each pinned to its start time.
    fn processes(&self) -> Vec<ProcRef>;
    /// The running `vrserver`, pinned: SteamVR runs one at a time.
    fn server(&self) -> Option<ProcRef>;
    /// Those of `procs` that still run.
    fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef>;
    /// Ask Steam to start SteamVR, in `compositor`'s session.
    fn launch(&self, compositor: Option<crate::vdisplay::Compositor>) -> Result<()>;
    /// `SIGTERM` to those of `procs` that still run, or `SIGKILL` with `kill`.
    fn signal(&self, procs: &[ProcRef], kill: bool);
}

pub(crate) use crate::procscan::ProcRef;

/// SteamVR as this account's home and `/proc` show it.
pub(crate) struct Real {
    home: PathBuf,
}

impl Real {
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) fn new() -> Option<Real> {
        Some(Real {
            home: std::env::var_os("HOME")?.into(),
        })
    }

    /// Every `openvrpaths.vrpath` this home holds ([`VRPATHS`]).
    fn vrpaths(&self) -> Vec<serde_json::Value> {
        VRPATHS
            .iter()
            .filter_map(|path| std::fs::read_to_string(self.home.join(path)).ok())
            .filter_map(|text| serde_json::from_str(&text).ok())
            .collect()
    }

    /// The Steam libraries this home's Steam installs list, each install's own root among them.
    fn libraries(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for root in pf_seats::linux::STEAM_ROOTS {
            let root = self.home.join(root);
            if let Ok(vdf) = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) {
                out.extend(
                    pf_seats::steam::library_paths(&vdf)
                        .into_iter()
                        .map(PathBuf::from),
                );
            }
            out.push(root);
        }
        out
    }

    /// This account's processes named one of `names` whose command line names SteamVR.
    fn scan(&self, names: &[&str]) -> Vec<ProcRef> {
        use std::os::unix::fs::MetadataExt;
        let uid = rustix::process::getuid().as_raw();
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.parse::<u32>().ok()?, e.path())))
            .filter(|(_, path)| std::fs::metadata(path).is_ok_and(|m| m.uid() == uid))
            .filter(|(_, path)| {
                let comm = std::fs::read_to_string(path.join("comm")).unwrap_or_default();
                let cmdline = std::fs::read(path.join("cmdline")).unwrap_or_default();
                names.contains(&comm.trim_end()) && cmdline.windows(7).any(|w| w == b"SteamVR")
            })
            .filter_map(|(pid, _)| crate::procscan::resolve(pid))
            .collect()
    }
}

/// The strings `key` lists in an `openvrpaths.vrpath`.
fn listed<'a>(vrpaths: &'a serde_json::Value, key: &str) -> impl Iterator<Item = &'a str> {
    vrpaths[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
}

/// Whether `dir` holds a SteamVR install's server.
fn holds_steamvr(dir: &Path) -> bool {
    dir.join("bin/linux64/vrserver").is_file()
}

impl Steamvr for Real {
    fn installed(&self) -> bool {
        let runtime = self
            .vrpaths()
            .iter()
            .any(|v| listed(v, "runtime").any(|dir| holds_steamvr(Path::new(dir))));
        runtime
            || self.libraries().iter().any(|lib| {
                lib.join(format!("steamapps/appmanifest_{APP_ID}.acf"))
                    .is_file()
                    && holds_steamvr(&lib.join("steamapps/common/SteamVR"))
            })
    }

    fn driver_registered(&self) -> bool {
        self.vrpaths().iter().any(|vrpaths| {
            listed(vrpaths, "external_drivers").any(|dir| {
                let manifest =
                    std::fs::read_to_string(Path::new(dir).join("driver.vrdrivermanifest"));
                manifest
                    .ok()
                    .and_then(|m| serde_json::from_str::<serde_json::Value>(&m).ok())
                    .is_some_and(|m| m["name"] == DRIVER_NAME)
            })
        })
    }

    fn steam_running(&self) -> bool {
        crate::vdisplay::home_steam_running(&self.home)
    }

    fn processes(&self) -> Vec<ProcRef> {
        self.scan(PROGRAMS)
    }

    fn server(&self) -> Option<ProcRef> {
        self.scan(&["vrserver"]).into_iter().next()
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
        // The forwarder hands the URL to Steam and exits.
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

    fn steamvr_in(dir: &Path) {
        std::fs::create_dir_all(dir.join("bin/linux64")).unwrap();
        std::fs::write(dir.join("bin/linux64/vrserver"), "").unwrap();
    }

    fn driver_in(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let manifest = serde_json::json!({ "name": name, "alwaysActivate": true });
        std::fs::write(dir.join("driver.vrdrivermanifest"), manifest.to_string()).unwrap();
    }

    /// SteamVR counts as installed where OpenVR's runtime path or a Steam library holds its
    /// server, and the driver as registered where an external driver's manifest names it.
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
        let real = |h: &tempfile::TempDir| Real {
            home: h.path().to_owned(),
        };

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
            real(&flatpak).installed() && real(&flatpak).driver_registered(),
            "the Flatpak Steam's paths file"
        );
        let snap = tempfile::tempdir().unwrap();
        let steamapps = snap
            .path()
            .join("snap/steam/common/.local/share/Steam/steamapps");
        steamvr_in(&steamapps.join("common/SteamVR"));
        std::fs::write(steamapps.join(format!("appmanifest_{APP_ID}.acf")), "").unwrap();
        assert!(real(&snap).installed(), "the Snap Steam's library");
    }
}

/// A SteamVR for tests: what it reports is set, and a launch starts the stand-in driver
/// (`tools/vr-fake-driver`) on the host's socket, which runs until the host's quit or a signal.
/// Each run of SteamVR has processes of its own, so a test sees which run a signal reached.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// What the fake reports, and what a launch starts.
    #[derive(Clone, Debug)]
    pub(crate) struct Setup {
        pub(crate) installed: bool,
        pub(crate) registered: bool,
        pub(crate) steam: bool,
        /// SteamVR runs before any launch: the owner's. Its driver is the test's own.
        pub(crate) owners: bool,
        /// A launch starts a driver that draws; without, SteamVR runs with no driver.
        pub(crate) draws: bool,
        /// The launched driver reports another driver's headset active.
        pub(crate) other_headset: bool,
        /// The launched SteamVR does not quit when its driver is asked to.
        pub(crate) deaf: bool,
        /// The launched SteamVR outlives `SIGTERM`; only `SIGKILL` ends it.
        pub(crate) stubborn: bool,
        /// How long after a launch SteamVR's processes and driver appear.
        pub(crate) slow: std::time::Duration,
    }

    impl Default for Setup {
        /// SteamVR installed with the driver registered, Steam running, SteamVR down.
        fn default() -> Setup {
            Setup {
                installed: true,
                registered: true,
                steam: true,
                owners: false,
                draws: true,
                other_headset: false,
                deaf: false,
                stubborn: false,
                slow: std::time::Duration::ZERO,
            }
        }
    }

    type Driver = std::thread::JoinHandle<vr_fake_driver::Report>;

    /// One run of SteamVR: its server and compositor, and its driver while it draws.
    struct Run {
        procs: Vec<ProcRef>,
        /// When the processes appear.
        from: std::time::Instant,
        owners: bool,
        driver: Option<(Arc<AtomicBool>, Driver)>,
    }

    /// The fake's runs, and what happened to them.
    #[derive(Default)]
    pub(crate) struct State {
        pub(crate) launches: u32,
        /// `SIGTERM`s and `SIGKILL`s sent.
        pub(crate) terms: u32,
        pub(crate) kills: u32,
        /// Every process a signal named.
        pub(crate) signalled: Vec<ProcRef>,
        /// The reports of the drivers that ended.
        pub(crate) reports: Vec<vr_fake_driver::Report>,
        run: Option<Run>,
        /// The last pid handed out.
        pid: u32,
    }

    impl State {
        /// A run's two processes, never seen before.
        fn procs(&mut self) -> Vec<ProcRef> {
            self.pid += 2;
            let start = u64::from(self.pid);
            vec![
                ProcRef {
                    pid: self.pid,
                    start,
                },
                ProcRef {
                    pid: self.pid + 1,
                    start,
                },
            ]
        }

        /// The running SteamVR's processes; none once its driver has quit it.
        fn current(&mut self) -> Vec<ProcRef> {
            let quit = self.run.as_ref().and_then(|r| r.driver.as_ref());
            if quit.is_some_and(|(_, d)| d.is_finished()) {
                let (_, driver) = self.run.take().and_then(|r| r.driver).expect("checked");
                self.reports.push(driver.join().expect("the fake driver"));
            }
            let now = std::time::Instant::now();
            let run = self.run.as_ref().filter(|r| r.from <= now);
            run.map(|r| r.procs.clone()).unwrap_or_default()
        }
    }

    pub(crate) struct Fake {
        pub(crate) setup: Setup,
        pub(crate) state: Mutex<State>,
        /// Set, a launch starts nothing: SteamVR does not come back.
        pub(crate) broken: AtomicBool,
    }

    impl Fake {
        pub(crate) fn new(setup: Setup) -> Arc<Fake> {
            let fake = Arc::new(Fake {
                setup,
                state: Mutex::default(),
                broken: AtomicBool::new(false),
            });
            if fake.setup.owners {
                fake.owner_starts();
            }
            fake
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Whether a SteamVR runs, the host's or the owner's.
        pub(crate) fn running(&self) -> bool {
            !self.state().current().is_empty()
        }

        /// Whether the running SteamVR is the owner's.
        pub(crate) fn owners_runs(&self) -> bool {
            let mut st = self.state();
            !st.current().is_empty() && st.run.as_ref().is_some_and(|r| r.owners)
        }

        /// The owner starts SteamVR. Its driver, if any, is the test's own.
        pub(crate) fn owner_starts(&self) {
            let mut st = self.state();
            let procs = st.procs();
            st.run = Some(Run {
                procs,
                from: std::time::Instant::now(),
                owners: true,
                driver: None,
            });
        }

        /// SteamVR ends: its driver goes without a word. SteamVR is seen down only once the
        /// driver's report is in.
        pub(crate) fn crash(&self) {
            let mut st = self.state();
            if let Some((stop, driver)) = st.run.as_mut().and_then(|r| r.driver.take()) {
                stop.store(true, Ordering::Relaxed);
                st.reports.push(driver.join().expect("the fake driver"));
            }
            st.run = None;
        }
    }

    /// A stand-in driver on the host's socket.
    fn driver(
        other_headset: bool,
        deaf: bool,
        after: std::time::Duration,
    ) -> (Arc<AtomicBool>, Driver) {
        let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
        let mut opts = vr_fake_driver::Options::new(path);
        opts.other_headset = other_headset;
        opts.ignore_quit = deaf;
        let stop = opts.stop.clone();
        let driver = std::thread::spawn(move || {
            std::thread::sleep(after);
            vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1)
        });
        (stop, driver)
    }

    impl Steamvr for Fake {
        fn installed(&self) -> bool {
            self.setup.installed
        }

        fn driver_registered(&self) -> bool {
            self.setup.registered
        }

        fn steam_running(&self) -> bool {
            self.setup.steam
        }

        fn processes(&self) -> Vec<ProcRef> {
            self.state().current()
        }

        fn server(&self) -> Option<ProcRef> {
            self.state().current().first().copied()
        }

        fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
            let current = self.state().current();
            procs
                .iter()
                .copied()
                .filter(|p| current.contains(p))
                .collect()
        }

        fn launch(&self, _compositor: Option<crate::vdisplay::Compositor>) -> Result<()> {
            let mut st = self.state();
            st.launches += 1;
            if !self.setup.steam || self.broken.load(Ordering::Relaxed) || st.run.is_some() {
                return Ok(());
            }
            let procs = st.procs();
            let draws = self.setup.draws;
            let (other, deaf, slow) = (self.setup.other_headset, self.setup.deaf, self.setup.slow);
            let driver = draws.then(|| driver(other, deaf, slow));
            st.run = Some(Run {
                procs,
                from: std::time::Instant::now() + slow,
                owners: false,
                driver,
            });
            Ok(())
        }

        fn signal(&self, procs: &[ProcRef], kill: bool) {
            let reached = {
                let mut st = self.state();
                if procs.is_empty() {
                    return;
                }
                st.terms += u32::from(!kill);
                st.kills += u32::from(kill);
                st.signalled.extend_from_slice(procs);
                let current = st.current();
                procs.iter().any(|p| current.contains(p))
            };
            if reached && (kill || !self.setup.stubborn) {
                self.crash();
            }
        }
    }
}
