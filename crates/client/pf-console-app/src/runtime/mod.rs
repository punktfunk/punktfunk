//! The title's life on the Switch and the PS5: start-up, then the menu and the stream in turn,
//! then the one exit.
//!
//! [`run`] never returns. The console records a title that returns from `main` as a crash, so
//! every way out goes through [`crate::platform::Lifecycle::exit`] after the logs are flushed.
//! What differs between the consoles comes from the [`Platform`]: its [`Title`] facts and the
//! seams' capabilities.

mod connect;
mod cues;
mod keys;
mod menu;
mod motion;
pub mod pads;
mod rich;
mod rumble;
mod sounds;
mod stats;
mod stream;
pub mod testrun;
mod touch;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::platform::{
    Clocks, DeviceInfo, Display, Lifecycle, Pads, Platform, SocketCalls, SystemEvent, Title,
};
use crate::service::Pairings;
use crate::services::power::ExitPlan;
use crate::services::store;
use crate::session::{self, Media};

/// The halves of the platform the loops share, owned by the main thread.
pub(crate) struct App {
    pub display: Box<dyn Display>,
    /// `None` while the stream's input thread holds them.
    pub pads: Option<Box<dyn Pads>>,
    pub lifecycle: Box<dyn Lifecycle>,
    pub media: Media,
    pub identity: (String, String),
    /// Handed to every menu's service: a pairing can end during a stream.
    pub pairings: Pairings,
    /// A scripted run from `test-run.json`, taken at start-up.
    pub test_run: Option<testrun::TestRun>,
    pub device: DeviceInfo,
    pub title: Title,
}

impl App {
    /// System events since the last call. `Suspend` also sets [`SUSPENDED`].
    fn system_events(&mut self) -> Vec<SystemEvent> {
        let mut events = Vec::new();
        self.lifecycle.poll_events(&mut events);
        for event in &events {
            tracing::info!("system: {event:?}");
            match event {
                SystemEvent::Suspend => SUSPENDED.store(true, Ordering::Relaxed),
                SystemEvent::Resume => SUSPENDED.store(false, Ordering::Relaxed),
                SystemEvent::FocusLost
                | SystemEvent::FocusGained
                | SystemEvent::OperationMode(_) => {}
            }
        }
        events
    }

    /// `" | clocks gpu … MHz"` for a 10 s summary line, empty where the clocks cannot be read.
    fn clocks_suffix(&self) -> String {
        clocks_suffix(self.lifecycle.clocks())
    }

    /// The clocks read once for a stream's 10 s summary: the line's suffix, and one warning each
    /// time the CPU drops below stock. A read is several calls to a system service.
    fn clocks_window(&self, slow: &mut SlowCpu) -> String {
        let clocks = self.lifecycle.clocks();
        if let Some(cpu_mhz) = slow.drop_mhz(clocks) {
            tracing::warn!(cpu_mhz, stock_mhz = STOCK_CPU_MHZ, "cpu clock below stock");
        }
        clocks_suffix(clocks)
    }

    /// The socket calls since the last call, one summary; the first call only starts the count.
    fn socket_window(&self, last: &mut Option<(SocketCalls, Instant)>) -> Option<String> {
        let now = self.lifecycle.socket_calls()?;
        let at = Instant::now();
        let window = last
            .as_ref()
            .map(|(before, then)| now.window(before, at.duration_since(*then).as_secs_f64()));
        *last = Some((now, at));
        window
    }

    /// The service requests and the threads' CPU time since the last call, a line each; the
    /// first call only starts the count.
    fn load_window(&self, last: &mut Option<Load>) -> Vec<String> {
        let (Some(calls), Some(sockets)) =
            (self.lifecycle.system_calls(), self.lifecycle.socket_calls())
        else {
            return Vec::new();
        };
        let now = Load {
            calls,
            sockets,
            threads: self.lifecycle.thread_cpu(),
            at: Instant::now(),
        };
        let lines = last.as_ref().map_or_else(Vec::new, |then| {
            let secs = now.at.duration_since(then.at).as_secs_f64();
            let mut lines = vec![now
                .calls
                .window(&then.calls, &now.sockets, &then.sockets, secs)];
            if !now.threads.is_empty() {
                lines.push(crate::platform::thread_window(
                    &now.threads,
                    &then.threads,
                    secs,
                ));
            }
            lines
        });
        *last = Some(now);
        lines
    }
}

/// What the title had asked of the system and used of its cores at one instant.
pub(crate) struct Load {
    calls: crate::platform::SystemCalls,
    sockets: SocketCalls,
    threads: Vec<(String, u64)>,
    at: Instant,
}

/// The CPU clock of every performance configuration a retail Switch runs a game at. Only a
/// platform that reads its clocks is compared with it.
const STOCK_CPU_MHZ: u32 = 1020;

/// The CPU clock in whole MHz, when it reads below stock.
fn cpu_below_stock(clocks: Clocks) -> Option<u32> {
    let mhz = clocks.cpu_hz.saturating_add(500_000) / 1_000_000;
    (mhz < STOCK_CPU_MHZ).then_some(mhz)
}

fn clocks_suffix(clocks: Option<Clocks>) -> String {
    clocks.map_or_else(String::new, |c| format!(" | clocks {c}"))
}

/// Whether the last CPU reading was below stock, so each drop warns once.
#[derive(Default)]
struct SlowCpu(bool);

impl SlowCpu {
    /// The CPU clock in MHz to warn about: a reading below stock after one that was not. An
    /// unreadable clock changes nothing.
    fn drop_mhz(&mut self, clocks: Option<Clocks>) -> Option<u32> {
        let mhz = cpu_below_stock(clocks?);
        let was = std::mem::replace(&mut self.0, mhz.is_some());
        mhz.filter(|_| !was)
    }
}

/// Sleep or rest mode is on its way: no new session may start.
static SUSPENDED: AtomicBool = AtomicBool::new(false);

/// How one pass through the menu ended.
enum UiOutcome {
    Launch(Box<connect::ConnectOutcome>),
    /// Leave the title, with the exit action of the host last streamed, still unsent.
    Quit(Option<ExitPlan>),
}

enum StreamOutcome {
    /// Back to the menu, with why if the stream did not end on the player's word.
    ReturnToMenu(Option<String>),
    /// Leave the title: a test run's end, so no exit action fires.
    Quit,
}

/// Runs the title until the player leaves it. Never returns.
pub fn run(platform: Platform) -> ! {
    let Platform {
        display,
        video,
        audio,
        pads,
        storage,
        lifecycle,
        log,
        device,
        title,
    } = platform;
    // Before any text is read: the menu's, an error's, a notice's.
    let language = pf_l10n::set_languages(&device.languages);
    crate::services::paths::install(crate::services::paths::AppFacts {
        dir: storage.data_dir().to_path_buf(),
        version: title.version,
        caps: video.caps(),
        defaults: store::Settings::default(),
    });
    // Without a log there is nothing to diagnose a failure from; the title still runs.
    let files = crate::logger::LogFiles {
        dir: crate::services::paths::logs_dir(),
        app: title.app,
        version: title.version,
    };
    // Launch parameters come from the folder the title was installed to, else the data folder.
    let launch_dirs: Vec<_> = (title.install_dir.iter().cloned())
        .chain([crate::services::paths::app_dir()])
        .collect();
    let flush = crate::logger::init_subscriber(files, &launch_dirs, log).ok();
    install_panic_hook();
    tracing::info!(
        "{} {} on {} ({} firmware {}), gpu {}, ui {}{}",
        title.app,
        title.build,
        device.platform,
        device.model,
        device.firmware,
        device.gpu,
        device.ui,
        if device.applet_mode {
            ", applet mode"
        } else {
            ""
        },
    );
    tracing::info!(
        "language {language} for the system's {:?}",
        device.languages
    );
    tracing::info!("video caps: {:?}", crate::core::caps::video_caps());
    // `None` is core's own figure; a console's ceiling or a marker file sets it.
    tracing::info!(
        "automatic bitrate: ceiling {:?} Mbit/s, probe {:?} kbit/s",
        title.abr_max_mbps,
        title.abr_probe_kbps
    );
    if let Some(label) = client_label(title.label, &device) {
        punktfunk_core::client::set_client_label(&label);
    }
    // ureq's agents resolve their provider from the process default and panic without one.
    punktfunk_core::tls::install_default_provider();
    let test_run = testrun::take(title.install_dir.as_deref(), title.face);
    adopt_last_host();
    let mut app = App {
        display,
        pads: Some(pads),
        lifecycle,
        media: Media { video, audio },
        identity: (String::new(), String::new()),
        pairings: Pairings::default(),
        test_run,
        device,
        title,
    };
    let plan = match store::load_or_create_identity() {
        Ok(identity) => {
            app.identity = identity;
            // Made here, before any worker reads it. A failure is logged; every dial stays on P-256.
            let _ = store::pq_identity_or_log();
            app.lifecycle.hide_splash();
            alternate(&mut app)
        }
        Err(e) => {
            tracing::error!("client identity: {e:#}");
            None
        }
    };
    // A connect abandoned mid-handshake holds a session the host would refuse the action over.
    connect::await_abandoned();
    if let Some(plan) = plan {
        plan.run();
    }
    tracing::info!("exiting");
    // A console's GPU memory can live in the title's heap: a device left open keeps those pages
    // mapped, and the loader faults loading the next title over them. `exit` drops nothing.
    let App {
        display,
        pads,
        lifecycle,
        media,
        ..
    } = app;
    drop((display, pads, media));
    drop(flush);
    lifecycle.exit()
}

/// The menu and the stream in turn, until one of them quits. After a launch the menu opens on
/// the library of the host launched on; Quit sends the exit action of the last host streamed.
fn alternate(app: &mut App) -> Option<ExitPlan> {
    let mut notice = app.device.applet_mode.then(applet_mode_notice);
    let (mut played, mut streamed) = (None, None);
    loop {
        let outcome = match menu::run(app, notice.take(), played, streamed) {
            Ok(outcome) => outcome,
            Err(e) => {
                tracing::error!("menu: {e:#}");
                return None;
            }
        };
        match outcome {
            UiOutcome::Quit(plan) => return plan,
            UiOutcome::Launch(launch) => {
                played = Some(launch.target.fingerprint);
                if launch.connected.is_ok() {
                    streamed = played;
                }
                match stream::run(app, *launch) {
                    StreamOutcome::ReturnToMenu(why) => notice = why,
                    StreamOutcome::Quit => return None,
                }
            }
        }
    }
}

/// Saves the start screen's one-time move to the shared rule
/// ([`Persisted::adopt_last_host_as_default`](crate::core::model::Persisted)).
fn adopt_last_host() {
    let mut state = store::load();
    if !state.adopt_last_host_as_default() {
        return;
    }
    tracing::info!(
        default = ?state.settings.default_host,
        start_in = %state.settings.start_in,
        "start: the last selected host is read once"
    );
    if let Err(e) = store::save(&state) {
        tracing::warn!("start: the default host was not saved: {e:#}");
    }
}

/// What the first menu says when the title runs as an applet, with a fraction of its memory.
/// Holding `R` at launch starts it with full memory.
fn applet_mode_notice() -> String {
    pf_l10n::console::console_switch_applet_mode("R")
}

/// What the host's device list calls this console: the title's label and the firmware. `None`
/// for a title without a label.
fn client_label(label: &str, device: &DeviceInfo) -> Option<String> {
    (!label.is_empty()).then(|| {
        format!("{label} {}", device.firmware)
            .trim_end()
            .to_string()
    })
}

/// The system's font files ([`DeviceInfo::fonts`]) as faces for the kit's fallback. A file that
/// is missing or not a face is logged and left out: the kit refuses all faces for one bad one.
fn system_faces(paths: &[std::path::PathBuf]) -> Vec<Vec<u8>> {
    let started = Instant::now();
    let mgr = skia_safe::FontMgr::new();
    let faces: Vec<Vec<u8>> = paths
        .iter()
        .filter_map(|path| match std::fs::read(path) {
            Ok(bytes)
                if mgr
                    .new_from_data(skia_safe::Data::new_copy(&bytes), None)
                    .is_some() =>
            {
                Some(bytes)
            }
            Ok(_) => {
                tracing::warn!(path = %path.display(), "system font is not a face");
                None
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "system font unreadable");
                None
            }
        })
        .collect();
    if !paths.is_empty() {
        tracing::info!(
            "fonts: {} of {} system faces, {} KiB, in {} ms",
            faces.len(),
            paths.len(),
            faces.iter().map(Vec::len).sum::<usize>() / 1024,
            started.elapsed().as_millis()
        );
    }
    faces
}

/// The faces for the chars Geist lacks: `read`, the system's font files [`system_faces`] read,
/// then the ones the platform hands as bytes, uncopied.
fn fallback_faces<'a>(lifecycle: &'a dyn Lifecycle, read: &'a [Vec<u8>]) -> Vec<&'a [u8]> {
    (read.iter().map(Vec::as_slice))
        .chain(lifecycle.fallback_fonts().iter().copied())
        .collect()
}

/// A panic on any thread goes to the log, then its frames where the target can walk them, then
/// the process aborts. The message is flushed before the walk: on a console that builds without
/// unwind tables, the walk itself aborts.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        tracing::error!("PANIC on thread {name:?}: {info}");
        crate::logger::flush();
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("PANIC on thread {name:?}, frames:\n{backtrace}");
        crate::logger::flush();
    }));
}

/// Ends a session nothing will stream, in the order the host expects.
fn teardown(connected: session::Connected) {
    connected.disconnect_quit();
    connected.shutdown_and_quit();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_cpu_below_stock_is_named() {
        let cpu = |hz| cpu_below_stock(cpu_at(hz));
        assert_eq!(cpu(612_000_000), Some(612));
        assert_eq!(cpu(1_019_999_999), None, "rounds to stock");
        assert_eq!(cpu(1_020_000_000), None);
        assert_eq!(cpu(1_785_000_000), None);
    }

    fn cpu_at(hz: u32) -> Clocks {
        Clocks {
            cpu_hz: hz,
            ..Clocks::default()
        }
    }

    #[test]
    fn each_drop_below_stock_warns_once() {
        let mut slow = SlowCpu::default();
        let mut read = |hz| slow.drop_mhz(Some(cpu_at(hz)));
        assert_eq!(read(612_000_000), Some(612), "below");
        assert_eq!(read(714_000_000), None, "still below");
        assert_eq!(read(1_020_000_000), None, "recovered");
        assert_eq!(read(612_000_000), Some(612), "below again");
        assert_eq!(slow.drop_mhz(None), None, "unreadable");
        assert_eq!(
            slow.drop_mhz(Some(cpu_at(612_000_000))),
            None,
            "an unreadable clock is no recovery"
        );
    }

    #[test]
    fn a_missing_or_foreign_file_is_no_face() {
        let dir = std::env::temp_dir().join(format!("pf-faces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.join("not-a-font.otf");
        std::fs::write(&text, b"not a font").unwrap();
        assert!(system_faces(&[text, dir.join("missing.ttf")]).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_title_without_a_label_sends_none() {
        let device = DeviceInfo {
            firmware: "20.1.0".into(),
            ..DeviceInfo::default()
        };
        assert_eq!(
            client_label("Switch", &device).as_deref(),
            Some("Switch 20.1.0")
        );
        assert_eq!(client_label("", &device), None);
    }
}
