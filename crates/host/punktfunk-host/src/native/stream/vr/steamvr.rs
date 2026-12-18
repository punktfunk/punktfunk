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

/// What a VR session asks of SteamVR. A test puts a fake in its place.
pub(crate) trait Steamvr: Send + Sync {
    fn installed(&self) -> bool;
    fn driver_registered(&self) -> bool;
    fn steam_running(&self) -> bool;
    /// The pids of this account's SteamVR processes.
    fn processes(&self) -> Vec<u32>;
    /// Ask Steam to start SteamVR, in `compositor`'s session.
    fn launch(&self, compositor: Option<crate::vdisplay::Compositor>) -> Result<()>;
    /// `SIGTERM` to `pids`, or `SIGKILL` with `kill`.
    fn signal(&self, pids: &[u32], kill: bool);
}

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

    fn vrpaths(&self) -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(self.home.join(".config/openvr/openvrpaths.vrpath"));
        serde_json::from_str(&text.ok()?).ok()
    }

    /// The Steam libraries this home's Steam lists, its own root first.
    fn libraries(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for root in [".local/share/Steam", ".steam/steam"] {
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
            .is_some_and(|v| listed(&v, "runtime").any(|dir| holds_steamvr(Path::new(dir))));
        runtime
            || self.libraries().iter().any(|lib| {
                lib.join(format!("steamapps/appmanifest_{APP_ID}.acf"))
                    .is_file()
                    && holds_steamvr(&lib.join("steamapps/common/SteamVR"))
            })
    }

    fn driver_registered(&self) -> bool {
        let Some(vrpaths) = self.vrpaths() else {
            return false;
        };
        listed(&vrpaths, "external_drivers").any(|dir| {
            let manifest = std::fs::read_to_string(Path::new(dir).join("driver.vrdrivermanifest"));
            manifest
                .ok()
                .and_then(|m| serde_json::from_str::<serde_json::Value>(&m).ok())
                .is_some_and(|m| m["name"] == DRIVER_NAME)
        })
    }

    fn steam_running(&self) -> bool {
        crate::vdisplay::home_steam_running(&self.home)
    }

    fn processes(&self) -> Vec<u32> {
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
                PROGRAMS.contains(&comm.trim_end()) && cmdline.windows(7).any(|w| w == b"SteamVR")
            })
            .map(|(pid, _)| pid)
            .collect()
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

    fn signal(&self, pids: &[u32], kill: bool) {
        use rustix::process::{kill_process, Pid, Signal};
        let signal = if kill { Signal::KILL } else { Signal::TERM };
        for pid in pids.iter().filter_map(|&p| Pid::from_raw(p as i32)) {
            let _ = kill_process(pid, signal);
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
    }
}

/// A SteamVR for tests: what it reports is set, and a launch starts the stand-in driver
/// (`tools/vr-fake-driver`) on the host's socket, which runs until the host's quit or a signal.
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
            }
        }
    }

    type Driver = std::thread::JoinHandle<vr_fake_driver::Report>;

    /// The fake's run, and what happened to it.
    #[derive(Default)]
    pub(crate) struct State {
        pub(crate) launches: u32,
        /// Signals sent, `SIGKILL`s among them.
        pub(crate) terms: u32,
        pub(crate) kills: u32,
        /// SteamVR runs with no driver.
        up: bool,
        driver: Option<(Arc<AtomicBool>, Driver)>,
        /// The reports of the drivers that ended.
        pub(crate) reports: Vec<vr_fake_driver::Report>,
    }

    pub(crate) struct Fake {
        pub(crate) setup: Setup,
        pub(crate) state: Mutex<State>,
        /// Set, a launch starts nothing: SteamVR does not come back.
        pub(crate) broken: AtomicBool,
    }

    impl Fake {
        pub(crate) fn new(setup: Setup) -> Arc<Fake> {
            Arc::new(Fake {
                setup,
                state: Mutex::default(),
                broken: AtomicBool::new(false),
            })
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Whether the launched SteamVR runs: its driver is still up, or it runs with none.
        pub(crate) fn running(&self) -> bool {
            let mut st = self.state();
            if st.driver.as_ref().is_some_and(|(_, d)| d.is_finished()) {
                let (_, driver) = st.driver.take().expect("checked");
                st.reports.push(driver.join().expect("the fake driver"));
                st.up = false;
            }
            st.up
        }

        /// SteamVR ends: its driver goes without a word. It counts as running until then.
        pub(crate) fn crash(&self) {
            let driver = self.state().driver.take();
            let report = driver.map(|(stop, driver)| {
                stop.store(true, Ordering::Relaxed);
                driver.join().expect("the fake driver")
            });
            let mut st = self.state();
            st.up = false;
            st.reports.extend(report);
        }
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

        fn processes(&self) -> Vec<u32> {
            if self.setup.owners || self.running() {
                vec![1]
            } else {
                Vec::new()
            }
        }

        fn launch(&self, _compositor: Option<crate::vdisplay::Compositor>) -> Result<()> {
            let mut st = self.state();
            st.launches += 1;
            if !self.setup.steam || self.broken.load(Ordering::Relaxed) {
                return Ok(());
            }
            st.up = true;
            if self.setup.draws {
                let path = pf_vr::VrServer::default_path()?;
                let mut opts = vr_fake_driver::Options::new(path);
                opts.other_headset = self.setup.other_headset;
                opts.ignore_quit = self.setup.deaf;
                let stop = opts.stop.clone();
                let driver =
                    std::thread::spawn(move || vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1));
                st.driver = Some((stop, driver));
            }
            Ok(())
        }

        fn signal(&self, pids: &[u32], kill: bool) {
            if pids.is_empty() {
                return;
            }
            {
                let mut st = self.state();
                st.terms += u32::from(!kill);
                st.kills += u32::from(kill);
            }
            self.crash();
        }
    }
}
