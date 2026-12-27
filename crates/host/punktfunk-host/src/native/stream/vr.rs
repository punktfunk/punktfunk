//! A VR session's side of the native plane: the driver socket, the answer to a client's headset,
//! and the stream that sends what the VR driver draws.
//!
//! A VR session's first video stream is the driver's frames ([`pf_vr::VrCapturer`]). It opens no
//! display: the stream loop runs on [`NoDisplay`], and every rebuild but a rate change and a
//! change of range is refused. The stream starts in SDR and is HDR while an HDR game runs.
//! Each AU of that stream ends in a frame trailer with the render pose of its frame, looked up by
//! the frame's stamp before any restamp, or a trailer with no pose. The client's poses go
//! straight into the pose plane on the thread that reads datagrams, and what the controllers play
//! goes back from a task of its own ([`output`]).
//!
//! A VR ask with SteamVR down starts it through Steam, and a display is kept for it on a
//! desktop with no screen of its own. A SteamVR the host started stops once no VR session needs
//! it: the driver is asked to quit it, and its processes are ended after a bound. A SteamVR that
//! ran before is the owner's and stays up; one the owner starts inside the window of a launch of
//! the host's ([`Owned::procs`]) counts as the host's. SteamVR's own setup runs before its server:
//! one of a run of the host's that stalls is ended and SteamVR started once more, unless it waits
//! for an answer from the user.
//!
//! Off Linux there is no VR driver: every type here is empty and no session gets one.

use super::pipeline::{BuildRequest, Pipeline};
use crate::vdisplay::{Compositor, DisplayKind, VirtualDisplay, VirtualOutput};

#[cfg(target_os = "linux")]
pub(crate) use imp::running;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use imp::tests::vr_host;
#[cfg(target_os = "linux")]
pub(in crate::native) use imp::*;
#[cfg(not(target_os = "linux"))]
pub(in crate::native) use none::*;

#[cfg(target_os = "linux")]
mod flat;
#[cfg(target_os = "linux")]
mod home;
#[cfg(target_os = "linux")]
mod on_screen;
#[cfg(target_os = "linux")]
mod openxr;
#[cfg(target_os = "linux")]
mod output;
#[cfg(target_os = "linux")]
mod pad;
#[cfg(target_os = "linux")]
mod steamvr;

#[cfg(target_os = "linux")]
pub(in crate::native) use pad::VrPadFeel;

/// Why a VR session did not start or ended, in the words a user reads ([`VrRefusal::words`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum VrRefusal {
    NotInstalled,
    DriverNotRegistered,
    /// SteamVR's list of drivers did not take the driver.
    DriverNotAdded,
    /// SteamVR's settings turn the driver off: SteamVR did after a crash, or the user.
    DriverBlocked,
    SteamNotRunning,
    DriverSilent,
    /// SteamVR's setup asks something on the host's screen, and no server of SteamVR's runs.
    SetupQuestion,
    /// SteamVR's setup did not get to starting SteamVR's server.
    SetupStuck,
    /// SteamVR still runs the driver of an older Punktfunk than this host's.
    DriverOld,
    /// The driver on disk is not this host's: what SteamVR loads next is refused too.
    DriverMismatch,
    Stopped,
    HeadsetInUse,
}

impl std::fmt::Display for VrRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            VrRefusal::NotInstalled => "steamvr is not installed",
            VrRefusal::DriverNotRegistered => "the punktfunk driver is not registered with steamvr",
            VrRefusal::DriverNotAdded => "the punktfunk driver was not added to steamvr",
            VrRefusal::DriverBlocked => "steamvr's settings turn off the punktfunk driver",
            VrRefusal::SteamNotRunning => "steam did not start",
            VrRefusal::DriverSilent => "steamvr runs but its punktfunk driver did not connect",
            VrRefusal::SetupQuestion => "steamvr's setup waits for an answer on the host's screen",
            VrRefusal::SetupStuck => "steamvr's setup did not start its server",
            VrRefusal::DriverOld => "steamvr runs an older punktfunk driver",
            VrRefusal::DriverMismatch => "the installed punktfunk driver is of another version",
            VrRefusal::Stopped => "steamvr stopped",
            VrRefusal::HeadsetInUse => "steamvr has another headset active",
        })
    }
}

impl std::error::Error for VrRefusal {}

impl VrRefusal {
    /// The close's words.
    pub(crate) fn words(self) -> crate::native::Said {
        use crate::native::Said;
        match self {
            VrRefusal::NotInstalled => Said::new(
                "close_vr_not_installed",
                "SteamVR isn't installed on the host. Install it from Steam on the host, then connect again.",
            ),
            VrRefusal::DriverNotRegistered => Said::new(
                "close_vr_driver_missing",
                "SteamVR on the host doesn't have the Punktfunk driver. Reinstall Punktfunk on the host, then connect again.",
            ),
            VrRefusal::DriverNotAdded => Said::new(
                "close_vr_driver_not_added",
                "Punktfunk couldn't add its driver to SteamVR on the host. Check the host log, then connect again.",
            ),
            VrRefusal::DriverBlocked => Said::new(
                "close_vr_driver_blocked",
                "The Punktfunk driver is turned off in SteamVR on the host. Turn it on again among the add-ons in SteamVR's settings, then connect again.",
            ),
            VrRefusal::SteamNotRunning => Said::new(
                "close_vr_steam_not_running",
                "Steam didn't start on the host. Start Steam on the host, then connect again.",
            ),
            VrRefusal::DriverSilent => Said::new(
                "close_vr_driver_silent",
                "SteamVR on the host didn't start the Punktfunk driver. Restart SteamVR on the host, then connect again.",
            ),
            VrRefusal::SetupQuestion => Said::new(
                "close_vr_setup_question",
                "SteamVR is waiting for an answer on the host's screen. Start SteamVR on the host once and answer it there, then connect again.",
            ),
            VrRefusal::SetupStuck => Said::new(
                "close_vr_setup_stuck",
                "SteamVR's setup didn't finish on the host. Restart Steam on the host, then connect again.",
            ),
            VrRefusal::DriverOld => Said::new(
                "close_vr_driver_old",
                "SteamVR on the host is still running an older Punktfunk driver. Restart SteamVR on the host, then connect again.",
            ),
            VrRefusal::DriverMismatch => Said::new(
                "close_vr_driver_mismatch",
                "Punktfunk and its SteamVR driver on the host are different versions. Update and restart Punktfunk on the host, then connect again.",
            ),
            VrRefusal::Stopped => Said::new(
                "close_vr_stopped",
                "SteamVR stopped on the host. Connect again to start it.",
            ),
            VrRefusal::HeadsetInUse => Said::new(
                "close_vr_headset_in_use",
                "SteamVR on the host is using another headset. Quit SteamVR on the host and \
                 disconnect that headset, then connect again.",
            ),
        }
    }
}

/// Another session holds the driver's one slot: the connect is busy.
#[derive(Debug)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct VrHeld;

impl std::fmt::Display for VrHeld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the vr driver is held by another session")
    }
}

impl std::error::Error for VrHeld {}

/// The compositor the stream loop is told a VR session runs on. The loop reads it to decide
/// whether to park the seat pointer on the streamed output and whether to composite a pointer
/// from cursor metadata. gamescope has a pointer seat of its own and puts no pointer metadata
/// on its frames, so both stay off, as fits the driver's frames, which carry no pointer.
pub(super) const STAND_IN: Compositor = Compositor::Gamescope;

/// Who holds the driver's slot: what a reconnect from the same client stops. Off Linux no
/// session holds it, and nothing reads one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(in crate::native) struct VrHolder {
    /// The client's certificate fingerprint; `None` is anonymous.
    pub(in crate::native) identity: Option<[u8; 32]>,
    /// The `punktfunk/2` session id a `resume` names.
    pub(in crate::native) session: [u8; 16],
    /// The session's stop flag.
    pub(in crate::native) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Set when the user ended the session: a SteamVR the host started stops at once.
    pub(in crate::native) quit: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl VrHolder {
    /// Whether a connect from `identity`, resuming `resume`, is this session's own client. An
    /// anonymous client owns only the session it resumes.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn owned_by(&self, identity: Option<[u8; 32]>, resume: Option<[u8; 16]>) -> bool {
        self.identity == identity && (identity.is_some() || resume == Some(self.session))
    }
}

/// The display of a VR session, which has none: every create is refused.
pub(super) struct NoDisplay;

impl VirtualDisplay for NoDisplay {
    fn kind(&self) -> DisplayKind {
        STAND_IN.into()
    }

    fn create(&mut self, _screen: &crate::vdisplay::Screen) -> anyhow::Result<VirtualOutput> {
        anyhow::bail!("a vr session opens no display")
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::super::rebuild::Rebuilt;
    use super::super::rebuild_plan::RebuildAsk;
    use super::super::state::StreamState;
    use super::super::swap::{Next, SwapReason};
    use super::*;
    use crate::capture::CapturedFrame;
    use crate::native::link::SessionLink;
    use crate::session_plan::open_session_encoder_with;
    use anyhow::{Context, Result};
    use pf_capture::{Capturer, FirstFrame};
    use pf_vr::proto::msg::{dashboard, range, Haptic, SessionStart};
    use pf_vr::proto::pose as plane;
    use pf_vr::{PoolKind, SessionSpec, VrCapturer, VrControl, VrFrameMeta, VrServer};
    use punktfunk_core::config::GamepadPref;
    use punktfunk_core::input::InputEvent;
    use punktfunk_core::quic::v2::clock::SessionClock;
    use punktfunk_core::quic::v2::vr::{
        append_trailer, Controller, DynamicRange, FrameTrailer, Hand, NewestState, Power, State,
        VrAnswer, VrHeadset, TRAILER_LEN,
    };
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};
    use tokio::sync::watch;

    /// Buffers in a session's pool: one the driver renders into, one the encoder reads, one spare.
    const POOL_DEPTH: u32 = 3;
    /// Submitted frames whose trailer is kept until their AU leaves.
    const SENT_KEPT: usize = 16;
    /// How long a session waits for a driver to start its source: the first one, or a new one
    /// once its driver left.
    #[cfg(not(test))]
    const RETURN_WITHIN: Duration = Duration::from_secs(20);
    #[cfg(test)]
    pub(in crate::native) const RETURN_WITHIN: Duration = Duration::from_secs(3);
    /// How long a launch waits for an input aim that still runs. A hand-back of Game Mode under
    /// way can take 30 s more: Steam gets 20 s to end its game, the restart 10 s. The box's own
    /// session then has 25 s to come up, and the last 5 s are spare.
    #[cfg(not(test))]
    const AIM_WITHIN: Duration = Duration::from_secs(60);
    #[cfg(test)]
    pub(in crate::native) const AIM_WITHIN: Duration = Duration::from_secs(8);

    #[cfg(not(test))]
    use crate::encode::open_video;
    #[cfg(test)]
    pub(in crate::native) use openxr::steamvr_in;
    #[cfg(test)]
    pub(in crate::native) use steamvr::fake::{
        with_steamvr, Fake as FakeSteamvr, Setup as SteamvrSetup,
    };
    #[cfg(test)]
    pub(in crate::native) use steamvr::{Real as SteamvrFiles, Steamvr};
    #[cfg(test)]
    pub(in crate::native) use tests::{
        driver_connected, encoders_fail, fake_steamvr, listening, opened, started_host, Fails,
        AU_LEN, HANDED_OVER, HDR_OPENS,
    };
    #[cfg(test)]
    pub(in crate::native::stream) use tests::{open_video, session as vr_session};

    /// How long a session waits for SteamVR it started to draw a first frame, or [`AGAIN_WITHIN`]
    /// after a second launch if that is later ([`Owned::by`]). Also the window after a launch in
    /// which a SteamVR process that starts is that launch's. SteamVR through a running Steam is
    /// up in seconds; a Steam that starts with it takes longer.
    #[cfg(not(test))]
    const START_WITHIN: Duration = Duration::from_secs(90);
    #[cfg(test)]
    pub(in crate::native) const START_WITHIN: Duration = Duration::from_secs(20);
    /// How long the setup scripts of a SteamVR the host started may run with no server of
    /// SteamVR's, from the run's first SteamVR process: twice the longest of 230 measured starts.
    #[cfg(not(test))]
    const SETUP_WITHIN: Duration = Duration::from_secs(30);
    #[cfg(test)]
    pub(in crate::native) const SETUP_WITHIN: Duration = Duration::from_secs(10);
    /// The least time a second launch has to draw a first frame, or to bring any process up.
    /// Shorter than [`START_WITHIN`], which is also so in tests.
    #[cfg(not(test))]
    const AGAIN_WITHIN: Duration = Duration::from_secs(45);
    #[cfg(test)]
    pub(in crate::native) const AGAIN_WITHIN: Duration = Duration::from_secs(16);
    const _: () = assert!(AGAIN_WITHIN.as_secs() < START_WITHIN.as_secs());
    /// How long a SteamVR the host started stays up once its last session left without the
    /// user ending it: room for the client's redial.
    #[cfg(not(test))]
    const KEEP_FOR: Duration = Duration::from_secs(60);
    #[cfg(test)]
    pub(in crate::native) const KEEP_FOR: Duration = Duration::from_secs(10);
    /// How long SteamVR has to quit when the driver asks it, then to end on `SIGTERM`.
    #[cfg(not(test))]
    const QUIT_WITHIN: Duration = Duration::from_secs(8);
    #[cfg(test)]
    pub(in crate::native) const QUIT_WITHIN: Duration = Duration::from_secs(6);
    #[cfg(not(test))]
    const TERM_WITHIN: Duration = Duration::from_secs(4);
    #[cfg(test)]
    pub(in crate::native) const TERM_WITHIN: Duration = Duration::from_secs(6);
    /// How long a process has to vanish once it got `SIGKILL`.
    pub(in crate::native) const KILL_WITHIN: Duration = Duration::from_secs(1);
    /// How long what is left below a reaper has between its `SIGTERM` and its `SIGKILL`. It
    /// bounds the wait for a launch client to hand the `SIGTERM` on to the program it waits for;
    /// the core dump that program then writes is not waited out.
    pub(in crate::native) const LEFT_WITHIN: Duration = Duration::from_secs(1);
    /// How long ending a run may take ([`VrHost::end`]): SteamVR's `SIGTERM` and `SIGKILL`, then
    /// those of what is left below the reaper. 7 s; 9 s in tests.
    pub(in crate::native) const END_WITHIN: Duration = Duration::from_secs(
        TERM_WITHIN.as_secs()
            + KILL_WITHIN.as_secs()
            + LEFT_WITHIN.as_secs()
            + KILL_WITHIN.as_secs(),
    );
    /// How long a start waits for a stop in progress: the stop's quit bound and [`END_WITHIN`],
    /// and 3 s for its scans and the kept display's teardown.
    const STOP_WITHIN: Duration =
        Duration::from_secs(QUIT_WITHIN.as_secs() + END_WITHIN.as_secs() + 3);
    /// How long the host's start waits for the first [`VrHost::refresh`], which reads the disk and
    /// may then renew SteamVR's copy of the driver. The advert catches up with a disk that needs
    /// longer, as one that spins up first ([`VrHost::offer`]).
    #[cfg(not(test))]
    const FIRST_REFRESH_WITHIN: Duration = Duration::from_secs(2);
    #[cfg(test)]
    const FIRST_REFRESH_WITHIN: Duration = Duration::from_secs(10);
    /// How long a connect waits for the read it began ([`VrHost::offered`]). A disk that is awake
    /// answers within it, and it adds little to a connect. A disk that spins up first takes
    /// seconds, and the next connect hears that answer.
    #[cfg(not(test))]
    const CONNECT_WAITS: Duration = Duration::from_millis(200);
    #[cfg(test)]
    const CONNECT_WAITS: Duration = Duration::from_secs(3);
    /// The display kept for SteamVR on a desktop with no screen of its own, for a client that
    /// asks for no room screen.
    const KEPT_MODE: punktfunk_core::Mode = punktfunk_core::Mode {
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    /// The host's VR, for as long as the host runs with the gate on.
    pub(crate) struct VrHost {
        server: VrServer,
        /// The session that holds the driver's one slot, until that session drops or a reconnect
        /// or a steal evicts it. The record outlives each of the session's sources.
        holder: Mutex<Option<VrHolder>>,
        /// The trigger effects of whoever sets them, for the session that holds the slot.
        effects: Arc<output::Effects>,
        /// The number of the development command's newest effect. The end of an older one's time
        /// changes nothing.
        test_effects: Arc<Mutex<u32>>,
        steamvr: Arc<dyn steamvr::Steamvr>,
        /// Whether the host's OpenXR links stand ([`Self::follow_openxr`]). Locked before `run`,
        /// never while `run` is held.
        linked: Mutex<bool>,
        /// Whether the host offers VR, as the disk was last read ([`Self::read_offer`]).
        offer: Arc<AtomicBool>,
        /// The thread of the newest [`Self::refresh`].
        refreshing: Mutex<Option<std::thread::JoinHandle<()>>>,
        /// SteamVR's server, if one ran when an ask added the driver: it read its drivers before
        /// that. A SteamVR started since has another, whatever process of the old one hangs on.
        unread: Mutex<Vec<steamvr::ProcRef>>,
        /// [`Self::renew_driver`] has nothing left to do.
        renewed: Mutex<bool>,
        /// SteamVR as VR sessions hold it; `ran` wakes a wait for a stop to finish.
        run: Mutex<Run>,
        ran: Condvar,
        /// The host is exiting: no start launches SteamVR. Set without `run`'s lock, so the exit
        /// raises it while a start holds the lock through its cleanup or SteamVR's display.
        exiting: AtomicBool,
    }

    /// What VR sessions hold of SteamVR.
    #[derive(Default)]
    struct Run {
        /// SteamVR the host started, with the display kept for it. `None` while SteamVR is the
        /// owner's or down.
        owned: Option<Owned>,
        /// The VR sessions open now.
        claims: u32,
        /// Counts claims, so a wait to stop SteamVR knows a session came since.
        epoch: u64,
        /// A stop is ending SteamVR.
        stopping: bool,
        /// When the host launched a run whose setup then stalled, or that came up with the driver
        /// blocked: SteamVR is owed its second launch, which takes this ([`Owned::first`]). Never
        /// set beside `owned`, and forgotten once no session is open or a SteamVR of the owner's
        /// runs.
        stalled: Option<Instant>,
    }

    /// A SteamVR run the host started.
    struct Owned {
        /// The launch on the process-start clock. `None` when that clock was unreadable, and
        /// once the run has outlived a stop or a start's cleanup: then no process joins by the
        /// launch's window.
        stamp: Option<f64>,
        at: Instant,
        /// When the launch before this one was, whose setup stalled or whose driver was blocked: a
        /// run that has one is not followed by a third.
        first: Option<Instant>,
        /// The run's processes, empty until first seen. At each look a SteamVR process, or the
        /// app's reaper, is one when it started inside the launch's window, from two seconds
        /// before the launch (the scan's slack) to [`START_WITHIN`] after it, or descends from
        /// one. SteamVR's processes are siblings below a runtime wrapper under the reaper, so
        /// descent goes through the reaper. The window holds at every look: the compositor
        /// starts 4 to 8 s after the launch under Steam's own launcher service, outside the
        /// tree. The run lives while one of these runs; once none does it has ended, and what
        /// runs then is the owner's. The reaper is Steam's: it is never signalled.
        procs: Vec<steamvr::ProcRef>,
        /// When a SteamVR process of the run was first seen; later, while its setup has a question
        /// open, the last look that found one ([`VrHost::setup_stalled`]). A run that runs no
        /// SteamVR process now, yet lives, is down to its reaper and what is left below it.
        seen: Option<Instant>,
        /// SteamVR's server has been seen in the run, or a driver was connected to the host while
        /// the run lived, which only a server loads: the setup is over.
        served: bool,
        /// The run's setup had a question open on the host's screen.
        asked: bool,
        kept: Option<Kept>,
    }

    impl Owned {
        /// When a session gives up on this run's first frame.
        fn by(&self) -> Instant {
            match self.first {
                Some(first) => (first + START_WITHIN).max(self.at + AGAIN_WITHIN),
                None => self.at + START_WITHIN,
            }
        }
    }

    /// Who ends a run ([`VrHost::end`]).
    #[derive(Clone, Copy)]
    enum Ender {
        /// A stop, which asked the run's driver to quit SteamVR (`asked`) or found none to ask.
        Stop { asked: bool },
        /// A start's cleanup ([`VrHost::clear_left`]).
        Start,
    }

    /// Where a run the host started stands ([`VrHost::look`]).
    enum Look {
        /// Seen, and some of its processes run.
        Live,
        /// Not seen yet, and a session still waits for it ([`Owned::by`]).
        Starting,
        /// Seen and gone, or not seen in that time.
        Ended,
    }

    /// The display kept for SteamVR, torn down at once when SteamVR has gone.
    struct Kept {
        output: VirtualOutput,
        display: Box<dyn VirtualDisplay>,
        /// The acquire's quit flag: set, the release skips the display's linger.
        quit: Arc<AtomicBool>,
    }

    /// [`running`].
    static RUNNING: Mutex<std::sync::Weak<VrHost>> = Mutex::new(std::sync::Weak::new());

    /// End a SteamVR the host started that runs, before the host exits. A run not seen yet is
    /// left: a start that read the exit's flag ([`stop_launching`]) just before it went up
    /// launches a SteamVR this stop forgets. The stop first waits for the run's lock, which a
    /// start holds through its cleanup ([`LEFT_WITHIN`] and [`KILL_WITHIN`] and a look) and
    /// through creating SteamVR's display, which nothing here bounds. Then it takes at most
    /// [`QUIT_WITHIN`] and [`END_WITHIN`]: behind a cleanup, 17 s and the scans. The host's exit
    /// stops waiting for it at [`SHUTDOWN_RESTORE_GRACE`](crate::native::SHUTDOWN_RESTORE_GRACE).
    /// The OpenXR links go after the run, also those of a session the exit cuts short.
    pub(crate) fn stop_on_exit() {
        if let Some(host) = running() {
            host.stop_owned(None);
            host.follow_openxr();
        }
    }

    /// No VR session's start launches SteamVR from now on: the host is exiting. The exit calls
    /// this as it stops the sessions, a second before [`stop_on_exit`].
    pub(crate) fn stop_launching() {
        if let Some(host) = running() {
            host.exiting.store(true, Ordering::SeqCst);
        }
    }

    // The exit's stop behind a start's cleanup. The 3 s cover the stop's and the cleanup's scans
    // and the kept display's teardown; the host's exit cuts a slower teardown short.
    const _: () = assert!(
        QUIT_WITHIN.as_secs()
            + END_WITHIN.as_secs()
            + LEFT_WITHIN.as_secs()
            + KILL_WITHIN.as_secs()
            + 3
            <= crate::native::SHUTDOWN_RESTORE_GRACE.as_secs()
    );

    /// The VR host the process runs, if it runs one.
    pub(crate) fn running() -> Option<Arc<VrHost>> {
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
    }

    /// The source of the development command's trigger effects.
    const TEST: &str = "test";

    impl VrHost {
        /// The host behind `server`'s socket. A haptic wakes the session's output, and a driver
        /// that leaves takes every source of trigger effects with it: SteamVR ended.
        fn new(server: VrServer, steamvr: Arc<dyn steamvr::Steamvr>) -> VrHost {
            let effects = Arc::<output::Effects>::default();
            server.on_haptic({
                let effects = effects.clone();
                move |driver| match driver {
                    true => effects.wake(),
                    false => effects.clear(),
                }
            });
            VrHost {
                server,
                holder: Mutex::default(),
                effects,
                test_effects: Arc::default(),
                steamvr,
                linked: Mutex::default(),
                offer: Arc::default(),
                refreshing: Mutex::default(),
                unread: Mutex::default(),
                renewed: Mutex::default(),
                run: Mutex::default(),
                ran: Condvar::new(),
                exiting: AtomicBool::new(false),
            }
        }

        /// The host's VR when `gate` is on, once the disk was read ([`Self::first_refresh`]) or
        /// [`FIRST_REFRESH_WITHIN`] is over. A driver socket that does not bind in that time leaves
        /// the host without VR.
        pub(in crate::native) fn start(gate: bool) -> Option<Arc<VrHost>> {
            if !gate {
                return None;
            }
            #[cfg(not(test))]
            let Some(real) = steamvr::Real::new(std::env::var_os("HOME")) else {
                tracing::debug!("no absolute HOME: the host serves no VR");
                return None;
            };
            #[cfg(not(test))]
            let steamvr: Arc<dyn steamvr::Steamvr> = Arc::new(real);
            #[cfg(test)]
            let steamvr = tests::steamvr();
            let server = VrServer::new()
                .inspect_err(|e| tracing::warn!(error = %format!("{e:#}"), "vr not started"))
                .ok()?;
            let host = Arc::new(VrHost::new(server, steamvr));
            let (done, first) = std::sync::mpsc::channel();
            host.refresh(move |host| {
                let _ = done.send(host.first_refresh());
            });
            match first.recv_timeout(FIRST_REFRESH_WITHIN) {
                Ok(false) => return None,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => tracing::warn!(
                    offers_vr = host.offer.load(Ordering::Relaxed),
                    "steamvr check still running, the host starts without it"
                ),
                _ => {}
            }
            *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&host);
            #[cfg(test)]
            tests::started(&host);
            Some(host)
        }

        /// Run `read` on a thread of its own, unless the last one still runs; then `read` is
        /// dropped at once. SteamVR may be on a mount that hangs: however many clients connect,
        /// one thread is stuck with it. A VR ask reads on its caller's thread ([`Self::refusal`]).
        fn refresh(self: &Arc<Self>, read: impl FnOnce(&VrHost) + Send + 'static) {
            let mut last = self.refreshing.lock().unwrap_or_else(|e| e.into_inner());
            if last.as_ref().is_some_and(|last| !last.is_finished()) {
                return;
            }
            let host = self.clone();
            let thread = std::thread::Builder::new().name("pf-vr-refresh".into());
            *last = thread
                .spawn(move || read(&host))
                .inspect_err(|e| tracing::warn!(error = %e, "steamvr check thread did not start"))
                .ok();
        }

        /// The start's [`Self::refresh`]. OpenXR links an earlier host run left are taken back. The
        /// driver's socket is in the home, so the host listens here only where SteamVR is installed
        /// and lists a driver it can load, and elsewhere from the first VR ask ([`Self::refusal`]):
        /// a driver dials again until then. `false`, and logged, when the socket does not bind.
        fn first_refresh(&self) -> bool {
            {
                // A session that got here first keeps the links it made.
                let linked = self.linked.lock().unwrap_or_else(|e| e.into_inner());
                if !*linked {
                    self.steamvr.unlink_openxr();
                }
            }
            if self.read_offer() {
                if self.steamvr.driver_registered() && !self.listen() {
                    return false;
                }
                self.renew_driver();
            }
            true
        }

        /// Read from the disk whether SteamVR is installed, and whether the host offers VR: a
        /// SteamVR that has the driver or can get it. A mount that hangs holds the caller.
        fn read_offer(&self) -> bool {
            let installed = self.steamvr.installed();
            let offer = installed && self.steamvr.driver_available();
            self.offer.store(offer, Ordering::Relaxed);
            installed
        }

        /// Bring SteamVR's copy of the driver up to the package's, once a host run: at its start,
        /// or at the first ask that finds SteamVR. A renewal that fails is tried again at the next
        /// ask. After one that worked the copy stays: a package updated since then may hold a
        /// driver that only the next host speaks to.
        fn renew_driver(&self) {
            let mut renewed = self.renewed.lock().unwrap_or_else(|e| e.into_inner());
            *renewed = *renewed || self.steamvr.renew_driver();
        }

        /// Listen for the VR driver unless the host does already. `false`, and logged, when the
        /// socket does not bind.
        fn listen(&self) -> bool {
            match VrServer::default_path().and_then(|path| self.server.listen(&path)) {
                Ok(true) => tracing::info!("vr driver socket listening"),
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "vr driver socket not bound");
                    return false;
                }
            }
            true
        }

        /// Whether the host offers VR to a connect, which has the disk read for it and waits up to
        /// [`CONNECT_WAITS`]. A disk that takes longer, or an earlier read that still runs, leaves
        /// it the answer of the last read that ended, `false` before the first. No connect waits
        /// for a read that another one began, so a mount that hangs costs one connect that time.
        pub(in crate::native) fn offered(self: &Arc<Self>) -> bool {
            let (done, read) = std::sync::mpsc::channel();
            self.refresh(move |host| {
                host.read_offer();
                let _ = done.send(());
            });
            // At once where no read began: `done` was dropped.
            let _ = read.recv_timeout(CONNECT_WAITS);
            self.offer.load(Ordering::Relaxed)
        }

        /// Whether the host offers VR, as the disk was last read, for the advert to follow.
        pub(in crate::native) fn offer(&self) -> Arc<AtomicBool> {
            self.offer.clone()
        }

        /// Why a VR ask cannot start now, from what can be read at once: SteamVR missing, or a
        /// SteamVR that can't serve ([`Self::unfit`]). A SteamVR without the driver gets it here,
        /// before any start. One that runs has read its drivers already: it refuses every ask
        /// until it is restarted, which the host never does. Steam itself is started with SteamVR
        /// when it is down. It reads and writes files, may wait for the run's lock, and listens for
        /// the driver from here on; without a socket [`Self::open`] gives a plain session.
        pub(in crate::native) fn refusal(&self) -> Option<VrRefusal> {
            if !self.read_offer() {
                return Some(VrRefusal::NotInstalled);
            }
            self.renew_driver();
            let added = match self.steamvr.register_driver() {
                Ok(added) => added,
                Err(refusal) => return Some(refusal),
            };
            self.listen();
            let unread = !self.server.driver_connected() && {
                let mut unread = self.unread.lock().unwrap_or_else(|e| e.into_inner());
                if added {
                    *unread = self.steamvr.servers();
                }
                !self.steamvr.alive(&unread).is_empty()
            };
            self.unfit().or(unread.then_some(VrRefusal::DriverSilent))
        }

        /// Why SteamVR can serve no session. Another driver's headset is active, which the driver
        /// reports only at its first `RunFrame`, about 0.7 s after it connects. Or SteamVR's
        /// settings turn the driver off ([`Self::blocked`]).
        /// Or the driver is of another version than the host, known once it has dialled: it does
        /// at least every 5 s. A restart of SteamVR replaces an older driver, unless the host
        /// started that SteamVR itself: then the driver on disk is the older one. Beside the
        /// owner's SteamVR the driver on disk is taken for the host's own. That is wrong for an
        /// older one the user listed, and for a copy the host could not renew.
        /// A SteamVR that the host stops now refuses no ask: the start waits for its end
        /// ([`Self::ensure_running`]).
        fn unfit(&self) -> Option<VrRefusal> {
            if self.server.other_headset() {
                return Some(VrRefusal::HeadsetInUse);
            }
            if !self.server.driver_connected() && self.blocked() {
                return Some(VrRefusal::DriverBlocked);
            }
            let driver = self.server.other_version()?;
            let run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if run.stopping {
                return None;
            }
            let ours = run.owned.as_ref();
            let ours = ours.is_some_and(|owned| self.among(driver.pid, &owned.procs));
            match driver.version < pf_vr::proto::VERSION && !ours {
                true => Some(VrRefusal::DriverOld),
                false => Some(VrRefusal::DriverMismatch),
            }
        }

        /// Whether SteamVR's settings keep every session from the driver. They hold from SteamVR's
        /// next start, so the caller asks only with no driver connected. The user's switch always
        /// does. Safe mode's block is lifted before the host starts SteamVR
        /// ([`Self::ensure_running`]), so it counts only beside a SteamVR that is the owner's.
        fn blocked(&self) -> bool {
            match self.steamvr.driver_block() {
                None => false,
                Some(steamvr::Block::Off) => true,
                Some(steamvr::Block::SafeMode) => {
                    let run = self.run.lock().unwrap_or_else(|e| e.into_inner());
                    run.owned.is_none() && !run.stopping && self.steamvr_runs()
                }
            }
        }

        /// Keep SteamVR the account's OpenXR runtime while the driver serves a session and the host
        /// is not exiting, and take the links back otherwise: a host that is down takes none back.
        /// A link that failed counts as made: it is not tried, and logged, each second. Never
        /// called with `run` held.
        fn follow_openxr(&self) {
            let mut linked = self.linked.lock().unwrap_or_else(|e| e.into_inner());
            let wanted = !self.exiting.load(Ordering::SeqCst)
                && self.server.driver_connected()
                && self.run.lock().unwrap_or_else(|e| e.into_inner()).claims > 0;
            if wanted == *linked {
                return;
            }
            if !wanted {
                self.steamvr.unlink_openxr();
            } else if let Err(e) = self.steamvr.link_openxr() {
                tracing::warn!(error = %format!("{e:#}"), "openxr runtime links not made");
            }
            *linked = wanted;
        }

        /// The VR session for `headset` at `mode`, both eyes side by side: answered, opened on
        /// the driver socket and held by `holder`. Its source starts once a driver connects.
        /// `None` is a plain session: an eye size the wire cannot carry, or no driver socket. A
        /// slot another session holds is [`VrHeld`]. Haptics the driver sent before the session
        /// opened are dropped, and the driver finds no pose of an earlier session.
        /// The session's claim on SteamVR counts before it takes the slot: a session evicted
        /// for it that drops meanwhile still finds a claim, so its release stops no SteamVR
        /// under this one. An open that fails gives its claim back.
        pub(in crate::native) fn open(
            self: &Arc<Self>,
            headset: &VrHeadset,
            mode: punktfunk_core::Mode,
            clock: &Arc<SessionClock>,
            holder: VrHolder,
        ) -> Result<Option<(VrAnswer, VrSession)>> {
            let eye = (mode.width / 2, mode.height);
            let answer = VrAnswer::new(eye.0, eye.1).filter(|_| self.server.listening());
            let Some(answer) = answer else {
                return Ok(None);
            };
            let spec = SessionSpec {
                headset: session_start(headset, eye, mode.millihz()),
                fourcc: pf_vr::proto::XB24,
                pool: pool_kind(),
                depth: POOL_DEPTH,
                encoder_modifiers: None,
            };
            {
                let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
                run.claims += 1;
                run.epoch += 1;
            }
            let mut slot = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            let source = match slot.is_some() {
                true => Err(VrHeld.into()),
                false => {
                    // The pose plane outlives a session, and the driver reads it as soon as the
                    // next one opens. No session writes it while the slot is empty.
                    self.server.write_pose(&plane::PoseSample::default());
                    self.server.open(spec.clone()).context("open a vr session")
                }
            };
            let source = match source {
                Ok(source) => source,
                Err(e) => {
                    drop(slot);
                    self.release(false);
                    return Err(e);
                }
            };
            tracing::info!(
                eye_width = eye.0,
                eye_height = eye.1,
                strongest_shape = ?headset.strongest_shape,
                "vr session opened"
            );
            #[cfg(test)]
            tests::OPENED.fetch_add(1, Ordering::Relaxed);
            drop(self.server.drain_haptics());
            let control = source.control();
            let (stop, quit) = (holder.stop.clone(), holder.quit.clone());
            *slot = Some(holder);
            drop(slot);
            // For the client's notice alone: the links are made once the driver serves
            // ([`Self::follow_openxr`]).
            let openxr = self.steamvr.openxr();
            if let Err(e) = &openxr {
                tracing::warn!(error = %format!("{e:#}"), "openxr games may not use steamvr");
            }
            let session = VrSession {
                host: self.clone(),
                stop,
                quit,
                clock: clock.clone(),
                spec,
                source: Some(source),
                control,
                held: None,
                sent: VecDeque::with_capacity(SENT_KEPT),
                unmatched: false,
                streamed: false,
                relaunched: false,
                range: GameRange::default(),
                flat: flat::FlatGame::default(),
                room: Arc::default(),
                kept_mode: KEPT_MODE,
                au_at: None,
                reopened: None,
                before: None,
                openxr: openxr.is_ok(),
                reports: Arc::default(),
                aim: Aim::Settled,
            };
            Ok(Some((answer, session)))
        }

        /// Evict the session holding the slot when it is `identity`'s, or the one `resume` names
        /// under the same identity ([`Self::evict`]). `true` when one was evicted. The rules of
        /// [`preempt_same_identity`](crate::vdisplay::admission::preempt_same_identity) and
        /// [`preempt_resumed`](crate::vdisplay::admission::preempt_resumed): an anonymous
        /// client stops only the session it resumes.
        pub(in crate::native) fn preempt(
            &self,
            identity: Option<[u8; 32]>,
            resume: Option<[u8; 16]>,
        ) -> bool {
            self.evict(|h| h.owned_by(identity, resume))
        }

        /// Evict the session whose stop flag is `live` while it holds the slot
        /// ([`Self::evict`]).
        pub(in crate::native) fn steal(&self, live: &Arc<AtomicBool>) {
            self.evict(|h| Arc::ptr_eq(&h.stop, live));
        }

        /// Stop the session holding the slot when `which` picks it, end its session on the
        /// driver and free the slot, all under the slot's lock. The next open finds the driver
        /// free at once, however long the evicted session takes to see its stop: before its
        /// bring-up nothing reads it. An evicted session reaches the driver no more
        /// ([`Self::while_held`]).
        fn evict(&self, which: impl FnOnce(&VrHolder) -> bool) -> bool {
            let mut slot = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            let Some(h) = slot.take_if(|h| which(h)) else {
                return false;
            };
            h.stop.store(true, Ordering::SeqCst);
            self.server.end_session();
            self.effects.end(TEST);
            self.effects.end(pad::GAME);
            true
        }

        /// Play `pulses` as if the driver had sent them, for the development command. `false`,
        /// and nothing is kept, with no session in the slot.
        pub(crate) fn test_pulses(&self, pulses: impl Iterator<Item = Haptic>) -> bool {
            let slot = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_some() {
                pulses.for_each(|h| self.server.vibrate(h));
            }
            slot.is_some()
        }

        /// Give `hands` a trigger effect that `lasts` so long, for the development command, and no
        /// longer than the session. The newest call's time counts for both hands. `false`, and
        /// nothing is kept, with no session in the slot.
        pub(crate) fn test_effect(
            &self,
            hands: &[Hand],
            effect: output::Effect,
            lasts: Duration,
        ) -> bool {
            let slot = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                return false;
            }
            let mut newest = self.test_effects.lock().unwrap_or_else(|e| e.into_inner());
            *newest = newest.wrapping_add(1);
            for hand in hands {
                self.effects.set(TEST, *hand, effect);
            }
            let (number, numbers) = (*newest, self.test_effects.clone());
            let effects = self.effects.clone();
            tokio::spawn(async move {
                tokio::time::sleep(lasts).await;
                let newest = numbers.lock().unwrap_or_else(|e| e.into_inner());
                if *newest == number {
                    effects.end(TEST);
                }
            });
            true
        }

        /// End the development command's effect now.
        pub(crate) fn test_off(&self) {
            self.effects.end(TEST);
        }

        pub(super) fn effects(&self) -> &output::Effects {
            &self.effects
        }

        /// Play `pulses` as if the driver had sent them, for the session whose stop flag is `stop`
        /// while it holds the slot ([`Self::while_held`]).
        pub(super) fn play(&self, stop: &Arc<AtomicBool>, pulses: Vec<Haptic>) {
            self.while_held(stop, || {
                pulses.into_iter().for_each(|h| self.server.vibrate(h));
            });
        }

        /// SteamVR Home's processes now ([`steamvr::Steamvr::homes`]). It reads all of `/proc`.
        pub(super) fn homes(&self) -> Vec<(steamvr::ProcRef, Duration)> {
            self.steamvr.homes()
        }

        /// The account's SteamVR and Steam, for the looks at running games ([`flat::watch`]).
        pub(super) fn steamvr(&self) -> &dyn steamvr::Steamvr {
            &*self.steamvr
        }

        /// The compositor and the pool generation of the display kept for SteamVR. Waits for a
        /// start of SteamVR under way.
        #[cfg_attr(test, allow(dead_code))]
        fn kept_display(&self) -> Option<(Compositor, u64)> {
            let run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            let kept = run.owned.as_ref()?.kept.as_ref()?;
            Some((kept.display.kind().compositor(), kept.output.pool_gen?))
        }

        /// The driver's haptics since the last call and both hands' trigger effects, for the
        /// session whose stop flag is `stop` while it holds the slot ([`Self::while_held`]).
        pub(super) fn playing(
            &self,
            stop: &Arc<AtomicBool>,
        ) -> Option<(Vec<Haptic>, [output::Effect; 2])> {
            self.while_held(stop, || (self.server.drain_haptics(), self.effects.now()))
        }

        /// The stop flag of the session holding the slot. A client's own session has already
        /// been evicted by the time its reconnect asks.
        pub(in crate::native) fn held(&self) -> Option<Arc<AtomicBool>> {
            let holder = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            holder.as_ref().map(|h| h.stop.clone())
        }

        /// A new source on the driver for the session whose stop flag is `stop`, while it holds
        /// the slot ([`Self::while_held`]).
        fn reopen(&self, stop: &Arc<AtomicBool>, spec: SessionSpec) -> Result<VrCapturer> {
            let opened = self.while_held(stop, || self.server.open(spec));
            let stopped = || anyhow::anyhow!("the session stopped while its vr source started");
            opened.unwrap_or_else(|| Err(stopped()))
        }

        /// `f` run under the slot's lock while the session whose stop flag is `stop` holds the
        /// slot; `None` once its drop or an eviction freed it. A session out of the slot reaches
        /// the driver no more: no source, no pose, no haptic.
        pub(super) fn while_held<T>(
            &self,
            stop: &Arc<AtomicBool>,
            f: impl FnOnce() -> T,
        ) -> Option<T> {
            let holder = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            let held = holder.as_ref().is_some_and(|h| Arc::ptr_eq(&h.stop, stop));
            held.then(f)
        }

        /// Start SteamVR when none of its processes runs, after any stop in progress has ended,
        /// with a kept display of `size` first on a desktop with no screen of its own. While a run
        /// of the host's has time for its first frame, this call's or an earlier one's, the end of
        /// that time ([`Owned::by`]), with whether this call launched; `None` when the run is past
        /// it, or SteamVR is the owner's. A launch after a stalled setup ([`Run::stalled`]) is that
        /// start's second. Safe mode's block on the driver is lifted once nothing of SteamVR is
        /// seen to run, before the display. `stopping`, and whether the host is exiting, are read
        /// each second of the wait for a stop, before the lift, and last after the scan that
        /// follows the display, just before the launch. A run the host started whose SteamVR has
        /// ended while its reaper lingers is cleared first ([`Self::clear_left`]), which reads
        /// neither, then started again. A start that fails to reach Steam is
        /// [`VrRefusal::SteamNotRunning`].
        fn ensure_running(
            &self,
            size: punktfunk_core::Mode,
            stopping: &dyn Fn() -> bool,
        ) -> Result<Option<(Instant, bool)>> {
            let called_off = || stopping() || self.exiting.load(Ordering::SeqCst);
            // For the log alone, and before the lock: a disk that hangs here holds this session,
            // not each later ask, release and exit that takes the lock.
            let sys_nice = self.steamvr.sys_nice();
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = Instant::now() + STOP_WITHIN;
            while run.stopping && Instant::now() < deadline {
                if called_off() {
                    anyhow::bail!("the session or the host stopped while its vr source started");
                }
                run = self
                    .ran
                    .wait_timeout(run, Duration::from_secs(1))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            let mut look = run.owned.as_mut().map(|owned| self.look(owned));
            if let Some(owned) = run.owned.as_mut() {
                let lingers = owned.seen.is_some() && self.ends(&owned.procs).is_empty();
                if matches!(look, Some(Look::Live)) && lingers {
                    look = Some(self.clear_left(owned)?);
                }
            }
            if let (Some(owned), Some(look)) = (run.owned.as_ref(), look) {
                let by = owned.by();
                match look {
                    Look::Live | Look::Starting if by > Instant::now() => {
                        return Ok(Some((by, false)))
                    }
                    Look::Live | Look::Starting => return Ok(None),
                    Look::Ended => {}
                }
            }
            if called_off() {
                anyhow::bail!("the session or the host stopped while its vr source started");
            }
            let ended = run.owned.take();
            if self.steamvr_runs() {
                // What runs is not a run the host started: the owner's.
                run.stalled = None;
                drop(run);
                drop(ended);
                return Ok(None);
            }
            // Nothing runs: a run the host started has ended. Its display stays for the next.
            let kept = ended.and_then(|o| o.kept);
            // Nothing of SteamVR runs, so nobody else writes its settings.
            match self.steamvr.unblock_driver() {
                Ok(true) => tracing::info!("steamvr's safe-mode block on the driver lifted"),
                Ok(false) => {}
                Err(e) => tracing::warn!(
                    error = %format!("{e:#}"),
                    "steamvr's safe-mode block on the driver not lifted"
                ),
            }
            let compositor = desktop_compositor();
            let kept = kept.or_else(|| compositor.and_then(|c| keep_display(c, size)));
            // Read again after the display, which takes seconds: a SteamVR the owner started
            // meanwhile is seen here, not claimed by the launch's window. The stop and the exit
            // are read last, so nothing slow sits between that read and the launch.
            let stamp = self.steamvr.stamp();
            let owners = self.steamvr_runs();
            let off = called_off();
            if off || owners {
                if owners {
                    run.stalled = None;
                }
                drop(run);
                drop(kept);
                if off {
                    anyhow::bail!("the session or the host stopped while its vr source started");
                }
                return Ok(None);
            }
            tracing::info!(
                again = run.stalled.is_some(),
                kept_display = kept.is_some(),
                sys_nice,
                compositor = compositor.map(Compositor::label),
                "starting steamvr through steam"
            );
            let at = Instant::now();
            if let Err(e) = self.steamvr.launch(compositor) {
                tracing::warn!(error = %format!("{e:#}"), "steamvr did not start");
                drop(run);
                drop(kept);
                return Err(VrRefusal::SteamNotRunning.into());
            }
            let owned = Owned {
                stamp,
                at,
                first: run.stalled.take(),
                procs: Vec::new(),
                seen: None,
                served: false,
                asked: false,
                kept,
            };
            let by = owned.by();
            run.owned = Some(owned);
            Ok(Some((by, true)))
        }

        /// Whether SteamVR is owed its second launch, by the caller's next
        /// [`Self::ensure_running`]: the setup of a run the host started has had no server for
        /// [`SETUP_WITHIN`], and the run is ended here ([`Self::stop_run`]) or by another session.
        /// A question open on the host's screen starts that time again: the user may be about to
        /// answer. A second launch that stalls too, and a run that outlives its end, is
        /// [`VrRefusal::SetupStuck`]. A session that is `stopping` ends no run: another session
        /// may have joined it, and joins under the same lock after this one was evicted.
        fn setup_stalled(&self, stopping: &dyn Fn() -> bool) -> Result<bool> {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if stopping() {
                return Ok(false);
            }
            if run.stalled.is_some() {
                return Ok(true);
            }
            let Some(owned) = run.owned.as_mut() else {
                return Ok(false);
            };
            let over = |o: &Owned| o.seen.is_some_and(|seen| seen.elapsed() >= SETUP_WITHIN);
            if !(owned.asked || over(owned)) {
                return Ok(false);
            }
            // A look, for the server may have started since the last one.
            if !self.lives(owned) || owned.served {
                return Ok(false);
            }
            let steamvr::SetupNow { names, question } =
                (self.steamvr).setup(&owned.procs, owned.stamp, START_WITHIN);
            let stalled = over(owned) && !question;
            let again = owned.first.is_some();
            // One line for a question, however long it stays open, and one for a stalled setup.
            if stalled || (question && !owned.asked) {
                tracing::warn!(
                    question,
                    again,
                    running = ?names,
                    sys_nice = self.steamvr.sys_nice(),
                    "steamvr's setup has not started its server"
                );
            }
            if question {
                owned.asked = true;
                owned.seen = Some(Instant::now());
            }
            let Some(owned) = run.owned.take_if(|_| stalled) else {
                return Ok(false);
            };
            self.end_for_second(run, owned, VrRefusal::SetupStuck)
        }

        /// [`Self::setup_stalled`] for a run the host started that came up in safe mode: SteamVR
        /// set the block during that start, as its last exit was a crash, and loads no driver. The
        /// run is ended, and `Ok(true)` owes the second launch, which lifts the block. A second
        /// launch that comes up blocked too, and a run that outlives its end, is
        /// [`VrRefusal::DriverBlocked`].
        fn blocked_start(&self, stopping: &dyn Fn() -> bool) -> Result<bool> {
            if self.server.driver_connected()
                || self.steamvr.driver_block() != Some(steamvr::Block::SafeMode)
            {
                return Ok(false);
            }
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if stopping() || run.stopping {
                return Ok(false);
            }
            let Some(owned) = run.owned.take_if(|owned| self.lives(owned)) else {
                return Ok(false);
            };
            let again = owned.first.is_some();
            tracing::warn!(again, "steamvr started in safe mode without the driver");
            self.end_for_second(run, owned, VrRefusal::DriverBlocked)
        }

        /// End `owned`, a run no driver is connected to, taken from `run`. `Ok(true)` owes SteamVR
        /// its second launch; `cause` when this was that launch, or the run outlives its end.
        fn end_for_second(
            &self,
            mut run: std::sync::MutexGuard<'_, Run>,
            owned: Owned,
            cause: VrRefusal,
        ) -> Result<bool> {
            let again = owned.first.is_some();
            run.stalled = (!again).then_some(owned.at);
            run.stopping = true;
            drop(run);
            // No driver of this run is there to ask.
            let gone = self.stop_run(owned, Instant::now());
            match gone && !again {
                true => Ok(true),
                false => Err(cause.into()),
            }
        }

        /// End what is left below the reaper of `owned`'s run, whose SteamVR has ended, within
        /// [`LEFT_WITHIN`] and [`KILL_WITHIN`] and a look. The caller holds the run's lock
        /// throughout. A SteamVR process of the run that shows up meanwhile ends the cleanup, and
        /// the run is live again. A run that outlives the cleanup is [`VrRefusal::DriverSilent`],
        /// and takes in no process by its launch's window from then on, as after a failed stop.
        fn clear_left(&self, owned: &mut Owned) -> Result<Look> {
            let by = Instant::now() + LEFT_WITHIN + KILL_WITHIN;
            if self.end(owned, by, Ender::Start) {
                return Ok(Look::Ended);
            }
            if !self.ends(&owned.procs).is_empty() {
                return Ok(Look::Live);
            }
            owned.stamp = None;
            Err(VrRefusal::DriverSilent.into())
        }

        /// [`Self::look_now`] for a stop's wait, while no session claimed the run since
        /// `epoch`; `None` once one has, and the wait is over. `Some(Some)` is a run whose
        /// driver the host refused since: the wait ends in its stop.
        fn look_for(&self, epoch: u64) -> Option<Option<Owned>> {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if run.epoch != epoch || run.claims > 0 {
                return None;
            }
            if let Some(owned) = run.owned.as_mut() {
                self.look(owned);
            }
            Some(self.take_refused(&mut run))
        }

        /// Take the host's run out of `run` when its driver is one the host refused: it serves
        /// no session, so the caller stops it at once, and an ask from now on waits for that.
        fn take_refused(&self, run: &mut Run) -> Option<Owned> {
            let driver = self.server.other_version()?;
            let ours = |owned: &mut Owned| self.among(driver.pid, &owned.procs);
            let refused = run.owned.take_if(ours)?;
            run.stopping = true;
            Some(refused)
        }

        /// Apply the ownership rule to the run the host started, in any session.
        fn look_now(&self) {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(owned) = run.owned.as_mut() {
                self.look(owned);
            }
        }

        /// Where `owned`'s run stands, by the ownership rule ([`Owned::procs`]). A process joins
        /// only by the window or by descent, so an owner's SteamVR started after the window
        /// beside a lingering process of the run stays the owner's.
        fn look(&self, owned: &mut Owned) -> Look {
            let mut procs = self.steamvr.alive(&owned.procs);
            if procs.is_empty() && !owned.procs.is_empty() {
                // A SteamVR that ends and starts again inside the window is forgotten too.
                return Look::Ended;
            }
            // A swallowed launch and the owner's own SteamVR inside the window look alike.
            let window = owned
                .stamp
                .map(|stamp| self.steamvr.launched_within(stamp, START_WITHIN))
                .unwrap_or_default();
            for p in window {
                if !procs.contains(&p) {
                    procs.push(p);
                }
            }
            if procs.is_empty() {
                return match Instant::now() < owned.by() {
                    true => Look::Starting,
                    false => Look::Ended,
                };
            }
            let below = self.steamvr.descendants(&procs);
            if !below.is_empty() {
                owned.seen.get_or_insert_with(Instant::now);
            }
            for p in below {
                if !procs.contains(&p) {
                    procs.push(p);
                }
            }
            if !owned.served {
                let servers = self.steamvr.servers();
                owned.served =
                    self.server.driver_connected() || procs.iter().any(|p| servers.contains(p));
            }
            owned.procs = procs;
            Look::Live
        }

        /// Whether `owned`'s run still lives, its processes brought up to date.
        fn lives(&self, owned: &mut Owned) -> bool {
            matches!(self.look(owned), Look::Live)
        }

        /// Those of `procs` that still run and the host may signal: all but Steam's reapers.
        fn ends(&self, procs: &[steamvr::ProcRef]) -> Vec<steamvr::ProcRef> {
            let reapers = self.steamvr.reapers();
            let alive = self.steamvr.alive(procs).into_iter();
            alive.filter(|p| !reapers.contains(p)).collect()
        }

        /// What runs below the reapers among `procs`, reapers aside: Steam's runtime around
        /// SteamVR, and a launch client still waiting for a program outside the run's tree. A
        /// reaper lives while any of these does.
        fn below_reaper(&self, procs: &[steamvr::ProcRef]) -> Vec<steamvr::ProcRef> {
            let reapers = self.steamvr.reapers();
            let alive = self.steamvr.alive(procs).into_iter();
            let run_reapers: Vec<_> = alive.filter(|p| reapers.contains(p)).collect();
            let below = self.steamvr.below(&run_reapers).into_iter();
            below.filter(|p| !reapers.contains(p)).collect()
        }

        /// Whether a SteamVR process or a reaper of its app runs: a launch already under way
        /// counts, and so does a reaper whose SteamVR has ended. Steam starts no SteamVR while
        /// that reaper lives.
        fn steamvr_runs(&self) -> bool {
            !self.steamvr.processes().is_empty() || !self.steamvr.reapers().is_empty()
        }

        /// Whether process `pid` is one of `procs`.
        fn among(&self, pid: u32, procs: &[steamvr::ProcRef]) -> bool {
            let process = self.steamvr.resolve(pid);
            process.is_some_and(|p| procs.contains(&p))
        }

        /// Ask the connected driver to quit SteamVR when its process is one of `procs`.
        fn quit_ours(&self, procs: &[steamvr::ProcRef]) -> bool {
            self.server.quit_steamvr(|pid| self.among(pid, procs))
        }

        /// A VR session ended: once none is left, stop a SteamVR the host started, at once when
        /// the user ended it (`quit`) or its setup asked something and got no further, else after
        /// [`KEEP_FOR`] unless a session came back. The user answers that question in a SteamVR of
        /// their own, which Steam starts only once this one has ended. A launch not yet seen is
        /// stopped no earlier than a session would have waited for it ([`Owned::by`]). A run
        /// already gone is forgotten here. A run whose driver the host refused is stopped as soon
        /// as a look finds it so ([`Self::take_refused`]): here, or in the wait.
        fn release(self: &Arc<Self>, quit: bool) {
            self.release_on(quit, |stop| {
                std::thread::Builder::new()
                    .name("pf-vr-stop".into())
                    .spawn(stop)
            });
        }

        /// [`Self::release`], the stop's thread started by `spawn`. The last claim given back takes
        /// the OpenXR links with it.
        fn release_on(
            self: &Arc<Self>,
            quit: bool,
            spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
        ) {
            self.give_back(quit, spawn);
            self.follow_openxr();
        }

        /// Give one session's claim on SteamVR back, and see to the stop of a run nobody claims.
        fn give_back(
            self: &Arc<Self>,
            quit: bool,
            spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
        ) {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            run.claims = run.claims.saturating_sub(1);
            if run.claims > 0 {
                return;
            }
            run.stalled = None;
            let Some(owned) = run.owned.as_mut() else {
                return;
            };
            let look = self.look(owned);
            let wait = match quit || (owned.asked && !owned.served) {
                true => Duration::ZERO,
                false => KEEP_FOR,
            };
            let wait = match look {
                Look::Live => wait,
                // A beat past that time, so the stop's look finds the run or its end.
                Look::Starting => wait.max(
                    owned.by().saturating_duration_since(Instant::now())
                        + Duration::from_millis(100),
                ),
                Look::Ended => {
                    let gone = run.owned.take();
                    drop(run);
                    drop(gone);
                    tracing::info!("steamvr the host started has already ended");
                    return;
                }
            };
            let (host, epoch, until) = (self.clone(), run.epoch, Instant::now() + wait);
            // The run leaves `run` only for a thread that is there to stop it.
            let (hand, handed) = std::sync::mpsc::channel::<Option<Owned>>();
            let spawned = spawn(Box::new(move || {
                let mut refused = handed.recv().ok().flatten();
                // A look each second, so the run's processes follow it while nobody streams.
                while refused.is_none() {
                    let Some(left) = until.checked_duration_since(Instant::now()) else {
                        return host.stop_owned(Some(epoch));
                    };
                    std::thread::sleep(left.min(Duration::from_secs(1)));
                    let Some(looked) = host.look_for(epoch) else {
                        return;
                    };
                    refused = looked;
                }
                // No driver of this run is there to ask.
                if let Some(owned) = refused {
                    host.stop_run(owned, Instant::now());
                }
            }));
            match spawned {
                Ok(_) => drop(hand.send(self.take_refused(&mut run))),
                Err(e) => tracing::warn!(error = %e, "steamvr stop thread did not start"),
            }
        }

        /// End a SteamVR the host started ([`Self::stop_run`]), while the ownership rule finds it
        /// live. With `epoch`, only when no session claimed the run since. A run already gone is
        /// forgotten, and so is one not yet seen: what Steam starts after this is the owner's.
        /// Behind a stop in progress this waits for that stop and ends nothing. With no `epoch`
        /// the host is exiting, and no start launches SteamVR from then on.
        fn stop_owned(&self, epoch: Option<u64>) {
            if epoch.is_none() {
                self.exiting.store(true, Ordering::SeqCst);
            }
            let owned = {
                let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
                if epoch.is_some_and(|e| e != run.epoch || run.claims > 0) {
                    return;
                }
                let Some(mut owned) = run.owned.take() else {
                    drop(
                        self.ran
                            .wait_timeout_while(run, STOP_WITHIN, |r| r.stopping),
                    );
                    return;
                };
                match self.look(&mut owned) {
                    Look::Live => {}
                    Look::Starting => {
                        drop(run);
                        tracing::info!("steamvr has not started yet: what starts is left");
                        return;
                    }
                    Look::Ended => {
                        drop(run);
                        tracing::info!("steamvr the host started has already ended");
                        return;
                    }
                }
                run.stopping = true;
                owned
            };
            self.stop_run(owned, Instant::now() + QUIT_WITHIN);
        }

        /// End `owned`'s run, which the caller took under [`Run::stopping`]. Its driver is asked
        /// to quit SteamVR, and the run's SteamVR processes have until `quit_by`, at most
        /// [`QUIT_WITHIN`], to come up and end. That wait looks each second and asks once, as
        /// soon as a driver of the run is connected; a driver that is not the run's is never
        /// asked. Then the run is ended ([`Self::end`]) within [`END_WITHIN`], and the kept
        /// display goes: 15 s and the scans. Whether the run has ended.
        fn stop_run(&self, mut owned: Owned, quit_by: Instant) -> bool {
            let mut asked = false;
            loop {
                let ends = self.ends(&owned.procs);
                if ends.is_empty() && owned.seen.is_some() {
                    break;
                }
                asked = asked || self.quit_ours(&owned.procs);
                let remaining = quit_by.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let wait = if ends.is_empty() { &owned.procs } else { &ends };
                self.gone_within(wait, remaining.min(Duration::from_secs(1)));
                if !self.lives(&mut owned) {
                    break;
                }
            }
            let gone = self.end(&mut owned, quit_by + END_WITHIN, Ender::Stop { asked });
            if gone {
                tracing::info!(asked, "steamvr the host started has stopped");
            } else {
                tracing::warn!("steamvr the host started outlived its stop");
            }
            if let Some(kept) = owned.kept.take() {
                kept.quit.store(true, Ordering::SeqCst);
                drop(kept.output);
            }
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            // A run that outlived its stop stays the host's: the next start ends what is left.
            // Only its own processes and their descent are its from now on.
            if !gone && run.owned.is_none() {
                owned.stamp = None;
                run.owned = Some(owned);
                run.stalled = None;
            }
            run.stopping = false;
            self.ran.notify_all();
            gone
        }

        /// End `owned`'s run by `by`, and whether it has ended. For a stop, its SteamVR processes
        /// get `SIGTERM`, then `SIGKILL`. Once none is left, what still runs below the run's reaper
        /// ([`Self::below_reaper`]) gets the same, with [`LEFT_WITHIN`] between: room setup's
        /// launch client would hold the reaper until room setup's core dump is written. For a start
        /// only that second part runs, and a SteamVR process of the run ends the call. A reaper is
        /// never signalled: it ends once nothing runs below it. Each signal looks again first and
        /// acts on the run as it is then, so a process the run started meanwhile is ended too. A
        /// batch that names no process sends nothing and waits a second.
        fn end(&self, owned: &mut Owned, by: Instant, ender: Ender) -> bool {
            // Whether SteamVR's processes, and what is left, have had a `SIGTERM`.
            let (mut termed, mut left_termed) = (false, false);
            let mut gone = !self.lives(owned);
            while !gone && Instant::now() < by {
                let mut batch = self.ends(&owned.procs);
                let leftover = batch.is_empty();
                if matches!(ender, Ender::Start) && !leftover {
                    return false;
                }
                if leftover {
                    batch = self.below_reaper(&owned.procs);
                }
                let had = if leftover {
                    &mut left_termed
                } else {
                    &mut termed
                };
                let (kill, count) = (*had, batch.len());
                let bound = match (count, kill, leftover) {
                    (0, _, _) => Duration::from_secs(1),
                    (_, true, _) => KILL_WITHIN,
                    (_, false, false) => {
                        let asked = matches!(ender, Ender::Stop { asked: true });
                        tracing::warn!(asked, count, "steamvr did not quit — ending it");
                        TERM_WITHIN
                    }
                    (_, false, true) => {
                        tracing::info!(count, "processes below steamvr's reaper — ending them");
                        LEFT_WITHIN
                    }
                };
                if count > 0 {
                    *had = true;
                    self.steamvr.signal(&batch, kill);
                }
                // What is left is waited on with the reaper, which ends once it has.
                let wait = if leftover { &owned.procs } else { &batch };
                let rest = by.saturating_duration_since(Instant::now());
                self.gone_within(wait, bound.min(rest));
                gone = !self.lives(owned);
            }
            gone
        }

        /// Whether every one of `procs` has ended within `bound`.
        fn gone_within(&self, procs: &[steamvr::ProcRef], bound: Duration) -> bool {
            let deadline = Instant::now() + bound;
            loop {
                if self.steamvr.alive(procs).is_empty() {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        /// Why a source did not start in time, from what runs now. The caller has ruled out a
        /// SteamVR that can't serve ([`Self::unfit`]). A run of the host's whose server was never
        /// seen is still in its setup, or its second launch brought nothing up.
        fn cause(&self) -> anyhow::Error {
            if self.server.driver_connected() {
                return anyhow::anyhow!("the vr driver drew no frame");
            }
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(owned) = run.owned.as_mut() {
                let lives = self.lives(owned);
                if !owned.served && (lives || owned.first.is_some()) {
                    let setup = (self.steamvr).setup(&owned.procs, owned.stamp, START_WITHIN);
                    owned.asked |= setup.question;
                    let cause = match setup.question {
                        true => VrRefusal::SetupQuestion,
                        false => VrRefusal::SetupStuck,
                    };
                    return cause.into();
                }
            }
            drop(run);
            let cause = if self.steamvr_runs() {
                VrRefusal::DriverSilent
            } else if !self.steamvr.steam_running() {
                VrRefusal::SteamNotRunning
            } else {
                VrRefusal::Stopped
            };
            cause.into()
        }
    }

    /// The compositor of the desk session SteamVR starts in; `None` with no session.
    #[cfg(not(test))]
    fn desktop_compositor() -> Option<Compositor> {
        crate::vdisplay::compositor_for_kind(crate::vdisplay::detect_active_session().kind)
    }

    /// A test never touches the desktop it runs on: no session, so no display is kept.
    #[cfg(test)]
    fn desktop_compositor() -> Option<Compositor> {
        None
    }

    /// A display of `size` for SteamVR on `compositor` when its desktop has no screen of its own.
    /// Game Mode is its own screen. Extends the desktop: the owner's monitors stay as they are. A
    /// desktop whose screens can't be read keeps none.
    #[cfg_attr(test, allow(dead_code))]
    fn keep_display(compositor: Compositor, size: punktfunk_core::Mode) -> Option<Kept> {
        if compositor.session().is_nested() {
            return None;
        }
        match crate::vdisplay::monitors::list(compositor) {
            Ok(heads) if heads.iter().all(|m| m.managed) => {}
            Ok(_) => return None,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "screens unread: no display kept for steamvr");
                return None;
            }
        }
        let kept = pf_vdisplay::open_for(compositor, crate::vdisplay::policy::DisplayTarget::Own)
            .and_then(|mut vd| {
                vd.set_topology(Some(crate::vdisplay::policy::Topology::Extend));
                let quit = Arc::new(AtomicBool::new(false));
                let output = at_size_or_kept_mode(size, |mode| {
                    crate::vdisplay::registry::acquire(
                        &mut vd,
                        mode,
                        None,
                        crate::vdisplay::Glass::default(),
                        quit.clone(),
                        None,
                    )
                })?;
                Ok(Kept {
                    output,
                    display: vd,
                    quit,
                })
            });
        kept.map_err(|e| tracing::warn!(error = %format!("{e:#}"), "no display kept for steamvr"))
            .ok()
    }

    /// What `make` makes at `size`, else at [`KEPT_MODE`]: SteamVR needs a display more than it
    /// needs the client's size, which the compositor may refuse.
    fn at_size_or_kept_mode<T>(
        size: punktfunk_core::Mode,
        mut make: impl FnMut(punktfunk_core::Mode) -> Result<T>,
    ) -> Result<T> {
        make(size).or_else(|e| {
            if size == KEPT_MODE {
                return Err(e);
            }
            let error = format!("{e:#}");
            tracing::warn!(?size, %error, "display for steamvr refused at the room screen's size");
            make(KEPT_MODE)
        })
    }

    /// What the driver is told of the headset. Which range it draws in is the pool's to say.
    fn session_start(h: &VrHeadset, (eye_width, eye_height): (u32, u32), mhz: u32) -> SessionStart {
        SessionStart {
            session: 0,
            eye_width,
            eye_height,
            refresh_mhz: mhz,
            flags: 0,
            vsync_to_photons_ns: 0,
            ipd_m: (h.eye_offset[1][0] - h.eye_offset[0][0]).abs(),
            projection: h.projection,
            strongest_shape: h.strongest_shape,
        }
    }

    /// GBM buffers on the GPU a session on the box's compositor encodes on. A test has no GPU:
    /// its driver renders into memfds.
    #[cfg(not(test))]
    fn pool_kind() -> PoolKind {
        let gpu = pf_gpu::session::session_gpu(false);
        PoolKind::Gbm {
            node: gpu.map_or_else(|| "/dev/dri/renderD128".into(), |g| g.node().to_path_buf()),
        }
    }

    #[cfg(test)]
    fn pool_kind() -> PoolKind {
        PoolKind::Memfd
    }

    /// How long a stream stays HDR after the last frame of an HDR game
    /// ([`pf_vr::proto::msg::FrameReady::hdr_game`]): a game that lets go of its textures and
    /// makes new ones, or a crashed one that starts again, moves nothing.
    const HDR_KEPT: Duration = Duration::from_secs(5);

    /// Which range a session streams in: HDR from an HDR game's first frame, SDR again at the
    /// first frame [`HDR_KEPT`] after its last one.
    #[derive(Default)]
    struct GameRange {
        /// The client, the codec and the encoder can do HDR. Off for the rest of the session once a
        /// switch failed.
        follows: bool,
        game_at: Option<Instant>,
    }

    impl GameRange {
        /// Whether the stream is HDR once a frame came at `now`, of an HDR game (`game`) or not.
        fn hdr(&mut self, game: bool, now: Instant) -> bool {
            if game {
                self.game_at = Some(now);
            }
            self.game_at
                .is_some_and(|at| now.duration_since(at) < HDR_KEPT)
        }
    }

    /// What the driver writes a range into: PQ needs ten bits.
    fn pool_fourcc(hdr: bool) -> u32 {
        match hdr {
            true => pf_vr::proto::XB30,
            false => pf_vr::proto::XB24,
        }
    }

    /// One VR session: its source until bring-up takes it, and the trailers of the frames on
    /// their way to the wire. Dropping the source ends the session on the driver.
    pub(in crate::native) struct VrSession {
        host: Arc<VrHost>,
        /// The stop flag the host's holder record keys this session by.
        stop: Arc<AtomicBool>,
        /// Set when the user ended the session.
        quit: Arc<AtomicBool>,
        /// The session's media clock: the trailer's target time and the poses' sample time.
        clock: Arc<SessionClock>,
        /// Its `fourcc` is the pool's that is lent now.
        spec: SessionSpec,
        source: Option<VrCapturer>,
        control: VrControl,
        /// The trailer of the frame the loop holds; `None` is a trailer with no pose.
        held: Option<FrameTrailer>,
        /// Submitted frames' trailers by the frame's stamp, which the encoder echoes on its AUs,
        /// oldest first.
        sent: VecDeque<(u64, Option<FrameTrailer>)>,
        /// An AU came back with a stamp no submitted frame has: warned once.
        unmatched: bool,
        /// The session has had a frame.
        streamed: bool,
        /// The session started SteamVR again after its first frame: it does once.
        relaunched: bool,
        range: GameRange,
        flat: flat::FlatGame,
        /// The room screen shows. Shared with this session's [`VrPoses`].
        room: Arc<AtomicBool>,
        /// The size of a display this session keeps for SteamVR: the room screen shows it.
        kept_mode: punktfunk_core::Mode,
        /// When the last AU left.
        au_at: Option<Instant>,
        /// The range an encoder reopened for and how long that took, until its first AU leaves.
        reopened: Option<(bool, Duration)>,
        /// The last frame of the range the stream left, until the new range's first AU leaves:
        /// an encoder for the way back opens on its format and size
        /// ([`StreamState::leave_vr_range`]). Its payload is gone, which kept the pool allocated.
        before: Option<CapturedFrame>,
        /// OpenXR games use SteamVR ([`openxr`]).
        openxr: bool,
        /// Shared with this session's [`VrPoses`].
        reports: Arc<Mutex<[Reports; 2]>>,
        /// What a start of SteamVR waits for ([`Self::aimed`]).
        pub(in crate::native) aim: Aim,
    }

    /// A connect's aim of the input at the desktop session its game runs in
    /// ([`aim_vr_input`](crate::compositor_route::aim_vr_input)).
    pub(in crate::native) enum Aim {
        /// The aim is through.
        Settled,
        /// The aim still waits: for Game Mode's hand-back and the session the hand-back brings back,
        /// or for a Steam that closes a game.
        Running(tokio::task::JoinHandle<()>),
    }

    impl Drop for VrSession {
        /// The source drops first, which ends the session on the driver; only then does the
        /// holder record clear, so an open that finds the slot free finds the driver free. After
        /// an eviction the record in the slot is the next session's, and it stays. The session's
        /// hold on SteamVR goes last.
        fn drop(&mut self) {
            drop(self.source.take());
            {
                let mut holder = self.host.holder.lock().unwrap_or_else(|e| e.into_inner());
                if holder
                    .as_ref()
                    .is_some_and(|h| Arc::ptr_eq(&h.stop, &self.stop))
                {
                    *holder = None;
                    self.host.effects.end(TEST);
                    self.host.effects.end(pad::GAME);
                }
            }
            self.host.release(self.quit.load(Ordering::SeqCst));
        }
    }

    impl VrSession {
        /// Tell the client, through `told`, what keeps games out of the headset: now when OpenXR
        /// games may not use SteamVR, and later when SteamVR Home keeps crashing
        /// ([`home::watch`]). Called once a session.
        pub(in crate::native) fn tell_of_games(&self, told: crate::gamelease::OutcomeTx) {
            if !self.openxr {
                let tell = || told.send(openxr::notice());
                let _ = self.host.while_held(&self.stop, tell);
            }
            tokio::spawn(home::watch(self.host.clone(), self.stop.clone(), told));
        }

        /// Start looking for a flat game, for a client that can show one ([`flat::watch`]).
        /// `told` ends the look with the session. Called once a session.
        pub(in crate::native) fn look_for_flat_games(&self, told: crate::gamelease::OutcomeTx) {
            let shared = self.flat.shared.clone();
            tokio::spawn(flat::watch(self.host.clone(), shared, told));
        }

        /// Put the VR game this session streams on the host's own screen while the setting asks
        /// for it ([`on_screen::watch`]). `told` ends it with the session. Called once a session.
        pub(in crate::native) fn show_on_host(&self, told: crate::gamelease::OutcomeTx) {
            let (shared, room) = (self.flat.shared.clone(), self.room.clone());
            tokio::spawn(on_screen::watch(shared, room, told));
        }

        /// Whether the room screen shows now. `wanted`: the client asks for one.
        pub(in crate::native::stream) fn room_screen_shows(&self, wanted: bool) -> bool {
            self.flat.shared.wanted.store(wanted, Ordering::Relaxed);
            self.flat.shows
        }

        /// A display this session keeps for SteamVR gets the size of the room screen the client
        /// asks for.
        pub(in crate::native::stream) fn size_kept_display(&mut self, room: punktfunk_core::Mode) {
            self.kept_mode = room;
        }

        /// What the room screen shows ([`pf_vdisplay::open_desk`]).
        pub(in crate::native::stream) fn desk(&self) -> super::super::screens::Desk {
            #[cfg(test)]
            return Arc::new(super::super::fake_desk::open);
            #[cfg(not(test))]
            {
                let host = self.host.clone();
                let games = pf_vdisplay::DeskGames::new(steamvr::game_processes, steamvr::APP_ID);
                Arc::new(move || pf_vdisplay::open_desk(host.kept_display(), &games))
            }
        }

        /// What the datagram reader writes this session's poses with.
        pub(in crate::native) fn poses(&self) -> VrPoses {
            VrPoses {
                host: self.host.clone(),
                stop: self.stop.clone(),
                clock: self.clock.clone(),
                newest: NewestState::default(),
                shown: watch::Sender::default(),
                faults: [false; 2],
                reports: self.reports.clone(),
                room: self.room.clone(),
                flat: self.flat.shared.clone(),
                pair: pad::Pair::new(),
                feel: VrPadFeel::new(self.host.clone(), self.stop.clone()),
            }
        }

        /// A pipeline on the source's first frame: the source opened at the handshake, then a
        /// new one each time the last one died, while the session holds the slot
        /// ([`VrHost::reopen`]). Waits for a driver to start the source in one-second slices that
        /// check `stopping`: up to [`RETURN_WITHIN`], or [`Owned::by`] of a run of the host's,
        /// this session's or one under way. A slice starts SteamVR once when none of its processes
        /// runs: at bring-up, and once more after the session's first frame. While the input aim
        /// still runs ([`Self::aimed`]) the wait is [`AIM_WITHIN`], and a launch goes ahead
        /// without that aim at its end. A launch whose setup stalls ([`VrHost::setup_stalled`]),
        /// or that comes up in safe mode ([`VrHost::blocked_start`]), is ended and followed by one
        /// more. Each slice applies the ownership rule and lets the OpenXR links follow the driver
        /// ([`VrHost::follow_openxr`]). A dead source was dropped first, which ended its session
        /// on the driver. A new one draws in the range the request's plan streams. A source that
        /// does not start ends the session with its cause.
        pub(in crate::native::stream) fn start(
            &mut self,
            req: &BuildRequest,
            stopping: impl Fn() -> bool,
        ) -> Result<Pipeline> {
            if !self.streamed {
                self.range.follows = req.terms.verdict.display_hdr;
            }
            let may = !self.streamed || !self.relaunched;
            let mut launched = false;
            let within = if self.aimed() {
                RETURN_WITHIN
            } else {
                AIM_WITHIN
            };
            let mut deadline = Instant::now() + within;
            self.host.follow_openxr();
            loop {
                let mut source = match self.source.take() {
                    Some(source) => source,
                    None => {
                        self.spec.fourcc = pool_fourcc(req.plan.hdr);
                        self.host.reopen(&self.stop, self.spec.clone())?
                    }
                };
                loop {
                    if stopping() {
                        anyhow::bail!("the session stopped while its vr source started");
                    }
                    if !launched && may && (self.aimed() || Instant::now() >= deadline) {
                        if let Some((by, launch)) =
                            self.host.ensure_running(self.kept_mode, &stopping)?
                        {
                            launched = true;
                            self.relaunched |= self.streamed && launch;
                            deadline = by;
                        }
                    }
                    let left = deadline.saturating_duration_since(Instant::now());
                    let next =
                        source.next_frame(FirstFrame::Within(left.min(Duration::from_secs(1))));
                    // Before the refusal, so a run that ends the session is seen.
                    self.host.look_now();
                    self.host.follow_openxr();
                    // The driver reports another headset at its first `RunFrame`, before its first
                    // frame, on the same ordered socket.
                    if let Some(unfit) = self.host.unfit() {
                        return Err(anyhow::Error::new(unfit).context("vr source not started"));
                    }
                    match next {
                        Ok(frame) => return self.pipeline(source, frame, req),
                        Err(_) if left.is_zero() => {
                            return Err(self.host.cause().context("no vr source started in time"));
                        }
                        Err(_) => {}
                    }
                    let stalled = self.host.setup_stalled(&stopping);
                    if stalled.context("no vr source started")? {
                        launched = false;
                    }
                    if may {
                        let blocked = self.host.blocked_start(&stopping);
                        if blocked.context("vr source not started")? {
                            launched = false;
                        }
                    }
                    if !source.is_alive() {
                        break;
                    }
                }
                drop(source);
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        /// Whether the aim is through, so the desktop session SteamVR starts in is there to stay.
        fn aimed(&self) -> bool {
            match &self.aim {
                Aim::Settled => true,
                Aim::Running(aim) => aim.is_finished(),
            }
        }

        /// `source` and an encoder opened on its first `frame`, at the request's rate. That frame
        /// is the one the loop holds, with its render pose.
        fn pipeline(
            &mut self,
            mut source: VrCapturer,
            frame: CapturedFrame,
            req: &BuildRequest,
        ) -> Result<Pipeline> {
            if let Some(feed) = source.feed() {
                feed.set_active(true);
            }
            self.control = source.control();
            self.streamed = true;
            self.sent.clear();
            self.on_frame(&frame, None);
            let (intent, terms) = (req.intent, &req.terms);
            let mode = intent.mode();
            let built =
                crate::native::geometry::Geometry::built(intent, (mode.refresh_hz, mode.millihz()));
            let price = |g: &crate::native::geometry::Geometry| {
                g.rate_kbps(
                    req.bitrate_kbps,
                    req.bitrate_auto,
                    &req.plan,
                    terms.pyrowave_max_kbps,
                )
            };
            let (enc, reframe) = open_session_encoder_with(
                &terms.encoder,
                &req.plan,
                &source,
                &frame,
                intent.framing(),
                built.hz(),
                |f| req.enc_of.enc_kbps(price(&built.reframed(intent, *f))) as u64 * 1000,
                req.bit_depth,
                terms.client_hdr(),
                req.wire_seq_base,
                open_video,
            )
            .context("open video encoder")?;
            let geometry = built.reframed(intent, reframe);
            Ok(Pipeline {
                capturer: Box::new(source),
                enc,
                frame,
                geometry,
                node_id: 0,
                display_gen: None,
                bitrate_kbps: price(&geometry),
                lease: None,
            })
        }

        /// The loop took `frame`, as the driver stamped it, after `last`: hold its render pose for
        /// its AUs, and lend the driver buffers of the range the game now draws in
        /// ([`GameRange`]). Its next frames come in them ([`StreamState::follow_vr_range`]); this
        /// one is streamed as it is. Buffers that can't be lent leave the stream in its range for
        /// good, unless the source died: the next one decides anew. The frame also says whether
        /// the room screen shows ([`flat::FlatGame`]).
        pub(in crate::native::stream) fn on_frame(
            &mut self,
            frame: &CapturedFrame,
            last: Option<CapturedFrame>,
        ) {
            self.log_gone();
            let meta = self.control.frame(frame.pts_ns);
            let vr_pid = meta.map_or(0, |m| m.vr_pid);
            self.flat.on_frame(vr_pid, Instant::now());
            self.room.store(self.flat.shows, Ordering::Relaxed);
            self.held = meta.and_then(|m| trailer(&m, &self.clock));
            if let Some(last) = last.filter(|last| last.format != frame.format) {
                self.before = Some(CapturedFrame {
                    payload: pf_frame::FramePayload::Pixelless,
                    ..last
                });
            }
            let Some(m) = meta.filter(|_| self.range.follows) else {
                return;
            };
            let hdr = self.range.hdr(m.hdr_game, Instant::now());
            if let Err(e) = self.lend(hdr)
                && self.control.is_alive()
            {
                self.rule_out(hdr, &e);
            }
        }

        /// Log each controller whose reports stopped. The stream's frames ask, so a client that
        /// sends nothing more is seen too.
        fn log_gone(&self) {
            let now = pf_vr::proto::monotonic_ns();
            let mut reports = self.reports.lock().unwrap_or_else(|e| e.into_inner());
            for hand in [Hand::Left, Hand::Right] {
                let reports = &mut reports[hand as usize];
                if reports.stopped(now) {
                    let (charge, power) = reports.battery;
                    tracing::info!(?hand, charge, ?power, "vr controller gone");
                }
            }
        }

        /// Buffers or an encoder for `hdr` failed with `e`: the stream keeps the other range for
        /// the rest of the session.
        fn rule_out(&mut self, hdr: bool, e: &anyhow::Error) {
            self.range.follows = false;
            tracing::warn!(error = %format!("{e:#}"), hdr, "vr stream keeps its range");
        }

        /// [`Self::rule_out`] once the driver holds buffers for `hdr`: lend it the others again.
        /// A dead source takes none. The loop's next grab reports it, and the new source starts
        /// in the stream's range.
        fn go_back(&mut self, hdr: bool, e: &anyhow::Error) -> Result<()> {
            self.rule_out(hdr, e);
            match self.lend(!hdr) {
                Err(e) if self.control.is_alive() => {
                    Err(e.context("lend the vr buffers the encoder takes"))
                }
                _ => Ok(()),
            }
        }

        /// Lend the driver buffers for `hdr`, if it holds others.
        fn lend(&mut self, hdr: bool) -> Result<()> {
            let fourcc = pool_fourcc(hdr);
            if self.spec.fourcc != fourcc {
                self.control.replace_pool(fourcc)?;
                self.spec.fourcc = fourcc;
            }
            Ok(())
        }

        /// An encoder opened for a new range and has sent no AU yet.
        pub(in crate::native::stream) fn opening(&self) -> bool {
            self.reopened.is_some()
        }

        /// The held frame, stamped `pts_ns`, was submitted.
        pub(in crate::native::stream) fn submitted(&mut self, pts_ns: u64) {
            if self.sent.len() == SENT_KEPT {
                self.sent.pop_front();
            }
            self.sent.push_back((pts_ns, self.held));
        }

        /// End `au`, whose encoder echoed the stamp `pts_ns`, in its frame's trailer ([`seal`]).
        /// The first AU in a new range logs the gap the client saw before it.
        pub(in crate::native::stream) fn seal(&mut self, au: &mut Vec<u8>, pts_ns: u64) {
            let now = Instant::now();
            let last = self.au_at.replace(now);
            self.before = None;
            if let Some(((hdr, reopen), last)) = self.reopened.take().zip(last) {
                tracing::info!(
                    hdr,
                    gap_ms = now.duration_since(last).as_millis() as u64,
                    encoder_reopen_ms = reopen.as_millis() as u64,
                    "vr stream range changed"
                );
            }
            if !seal(&mut self.sent, au, pts_ns) && !std::mem::replace(&mut self.unmatched, true) {
                tracing::warn!(
                    pts_ns,
                    "vr AU stamp of no submitted frame: the AU leaves with no pose"
                );
            }
        }
    }

    /// End `au` in the trailer `sent` holds for the frame stamped `pts_ns`, or in one that reads
    /// as no pose: zeros, whose mark and CRC fail. Every older entry leaves `sent`; the matched
    /// one stays for the frame's next AU. `false` when no entry has the stamp.
    fn seal(
        sent: &mut VecDeque<(u64, Option<FrameTrailer>)>,
        au: &mut Vec<u8>,
        pts_ns: u64,
    ) -> bool {
        let found = sent.iter().position(|(k, _)| *k == pts_ns);
        if let Some(i) = found {
            sent.drain(..i);
        }
        match found.and_then(|_| sent.front()).and_then(|(_, t)| *t) {
            Some(t) => append_trailer(au, &t),
            None => au.extend_from_slice(&[0; TRAILER_LEN]),
        }
        found.is_some()
    }

    /// The trailer of a frame the driver reported, its target time on the session clock. A range
    /// or a pose the wire cannot carry is no pose. It asks for the player's gaze only while a VR
    /// game draws, since nothing else reads it.
    fn trailer(m: &VrFrameMeta, clock: &SessionClock) -> Option<FrameTrailer> {
        let range = match m.range {
            range::SDR => DynamicRange::Sdr,
            range::PQ => DynamicRange::Pq,
            _ => return None,
        };
        m.pose.is_finite().then(|| FrameTrailer {
            position: m.pose.position,
            orientation: m.pose.orientation,
            predicted_ns: mono_to_wire(clock, m.target_ns),
            range,
            gaze_wanted: m.vr_pid != 0,
            shape: m.shape,
        })
    }

    /// `t` moved by how far `to` is from `from`, saturating at the ends of `u64`.
    fn shift(t: u64, to: u64, from: u64) -> u64 {
        (i128::from(t) + i128::from(to) - i128::from(from)).clamp(0, i128::from(u64::MAX)) as u64
    }

    /// Host `CLOCK_MONOTONIC` ns on the session clock, through the stamp route every other
    /// host stamp takes ([`SessionClock::to_wire`]).
    fn mono_to_wire(clock: &SessionClock, mono_ns: u64) -> u64 {
        let wire_now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
        shift(wire_now, mono_ns, pf_vr::proto::monotonic_ns())
    }

    /// A client's session-clock stamp in host `CLOCK_MONOTONIC` ns, held to [now − 1 s, now +
    /// 100 ms]. A client's prediction puts the stamp up to about 25 ms ahead; one older than a
    /// second tells the driver nothing.
    fn wire_to_mono(clock: &SessionClock, wire_ns: u64) -> u64 {
        let mono_now = pf_vr::proto::monotonic_ns();
        let wire_now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
        shift(mono_now, wire_ns, wire_now).clamp(
            mono_now.saturating_sub(1_000_000_000),
            mono_now.saturating_add(LEAD_MAX_NS),
        )
    }

    /// How far a pose's stamp may lead the host's now: a client's prediction, with room.
    const LEAD_MAX_NS: u64 = 100_000_000;

    /// The client's VR state into the pose plane: one per connection, on the thread that reads
    /// its datagrams.
    pub(in crate::native) struct VrPoses {
        host: Arc<VrHost>,
        /// The stop flag of the session these poses are for.
        stop: Arc<AtomicBool>,
        clock: Arc<SessionClock>,
        newest: NewestState,
        /// The hands whose controllers the client shows, for the session's output.
        shown: watch::Sender<[bool; 2]>,
        /// The hands whose charging fault is in the log: one line each in a session, because a
        /// client can report the fault as often as it likes.
        faults: [bool; 2],
        reports: Arc<Mutex<[Reports; 2]>>,
        /// The room screen shows ([`VrSession::room`]).
        room: Arc<AtomicBool>,
        /// What the session's looks for games found.
        flat: Arc<flat::Shared>,
        /// Both controllers as the gamepad of a flat game.
        pair: pad::Pair,
        feel: VrPadFeel,
    }

    /// A changed charge waits this long after the controller's last line in the log: a client can
    /// report another one with each state.
    const CHARGE_EVERY_NS: u64 = 10_000_000_000;

    /// Whether one hand's controller reports, and its charge, for the log. The client's stamps only
    /// tell a new report from an old one and the host's clock measures the times, so a client gets
    /// no more than two lines a hand in each half second.
    #[derive(Default)]
    struct Reports {
        /// The newest report's stamp, the client's own.
        stamp: u64,
        /// When that report arrived, on the host's clock.
        arrived_ns: u64,
        there: bool,
        /// Its charge in percent and its power state, and those in the newest line that
        /// [`Reports::arrived`] gave, with that line's time.
        battery: (Option<u8>, Power),
        told: (Option<u8>, Power),
        told_ns: u64,
    }

    impl Reports {
        /// The state `c` of the controller arrived at `now_ns`. The line for the log when the
        /// controller was not there before, or its charge or power state changed.
        fn arrived(&mut self, c: &Controller, now_ns: u64) -> Option<&'static str> {
            if !plane::newer(c.reported_ns, self.stamp) {
                return None;
            }
            (self.stamp, self.arrived_ns) = (c.reported_ns, now_ns);
            self.battery = (c.charge, c.power);
            let back = !std::mem::replace(&mut self.there, true);
            let changed =
                self.battery != self.told && now_ns.saturating_sub(self.told_ns) >= CHARGE_EVERY_NS;
            if !back && !changed {
                return None;
            }
            (self.told, self.told_ns) = (self.battery, now_ns);
            Some(if back {
                "vr controller reports"
            } else {
                "vr controller charge"
            })
        }

        /// `true` once the controller sent no new report for as long as has the driver hold
        /// nothing down ([`plane::stale`]).
        fn stopped(&mut self, now_ns: u64) -> bool {
            let stopped = self.there && plane::stale(self.arrived_ns, now_ns);
            self.there &= !stopped;
            stopped
        }
    }

    impl VrPoses {
        /// Start the session's output to `conn`, under the live grant mask `grants`
        /// ([`output::run`]). It ends with the session, and with these poses.
        pub(in crate::native) fn send_output(&self, conn: SessionLink, grants: Arc<AtomicU32>) {
            let shown = self.shown.subscribe();
            let (host, stop) = (self.host.clone(), self.stop.clone());
            let send = move |d| conn.send_datagram(d);
            tokio::spawn(output::run(host, stop, send, grants, shown));
        }

        /// What a game writes to the controllers' gamepad goes there. `chosen` is the controller
        /// type the player picked in the client.
        pub(in crate::native) fn gamepad(&mut self, chosen: GamepadPref) -> VrPadFeel {
            self.pair.choose(chosen);
            self.feel.clone()
        }

        /// The client sent `ev` for one of its own gamepads ([`pad::Pair::heard`]).
        pub(in crate::native) fn heard(&mut self, ev: &InputEvent) {
            self.pair.heard(ev);
        }

        /// Take state `seq`, and write the newest of each field to the plane when it counts, while
        /// the session holds the slot ([`VrHost::while_held`]). The caller took the hands out of
        /// a session without the gamepad grant, and puts what comes back into the session's input
        /// queue: the controllers' gamepad ([`pad::Pair::take`]).
        pub(in crate::native) fn take(&mut self, seq: u32, s: State) -> Vec<InputEvent> {
            if !self.newest.take(seq, &s) {
                return Vec::new();
            }
            let state = self.newest.state();
            for hand in [Hand::Left, Hand::Right] {
                let Some(controller) = &state.controllers[hand as usize] else {
                    continue;
                };
                let logged = &mut self.faults[hand as usize];
                if !*logged && controller.power == Power::Fault {
                    *logged = true;
                    tracing::warn!(?hand, "vr controller charging fault");
                }
                let mut reports = self.reports.lock().unwrap_or_else(|e| e.into_inner());
                let now = pf_vr::proto::monotonic_ns();
                if let Some(line) = reports[hand as usize].arrived(controller, now) {
                    let Controller { charge, power, .. } = *controller;
                    tracing::info!(?hand, charge, ?power, "{line}");
                }
            }
            let shown = state.controllers.map(|c| c.is_some());
            self.shown
                .send_if_modified(|s| std::mem::replace(s, shown) != shown);
            let mut sample = sample(state, &self.clock);
            let (host, now) = (&self.host, pf_vr::proto::monotonic_ns());
            let events = host.while_held(&self.stop, || {
                let closed = host.server.dashboard() == dashboard::CLOSED;
                let room = self.room.load(Ordering::Relaxed);
                let both = self.flat.vr_awaited.load(Ordering::Relaxed);
                let events = self.pair.take(&mut sample, room, closed, both, now);
                host.server.write_pose(&sample);
                events
            });
            self.feel.follow(&self.pair, now);
            events.unwrap_or_default()
        }
    }

    /// The newest state as the plane holds it, its times moved from the session clock to the host's
    /// monotonic clock. A hand pose and a controller come apart, so each has its own bit. A gaze
    /// without a time is left out, because the driver can't tell how old it is.
    fn sample(s: &State, clock: &SessionClock) -> plane::PoseSample {
        use punktfunk_core::quic::v2::vr as wire;
        let body = |b: wire::BodyPose| plane::BodyPose {
            position: b.position,
            orientation: b.orientation,
            linear_velocity: b.linear_velocity,
            angular_velocity: b.angular_velocity,
            tracking: b.tracking as u32,
        };
        let controller = |c: wire::Controller| plane::Controller {
            model: c.model,
            plays: c.plays,
            charge: c.charge.unwrap_or(plane::CHARGE_UNKNOWN),
            power: c.power as u8,
            touched: c.touched,
            edges: plane::Edges(c.edges.0),
            reserved: [0; 2],
            reported_ns: wire_to_mono(clock, c.reported_ns),
            stick: c.stick,
            trigger: c.trigger,
            grip: c.grip,
            trigger_near: c.trigger_near,
            grip_near: c.grip_near,
        };
        let eyes = |e: wire::Eyes| {
            let mut out = plane::Eyes {
                measured_ns: wire_to_mono(clock, e.measured_ns),
                ..Default::default()
            };
            for (i, eye) in e.eyes.iter().enumerate() {
                out.eyes[i] = plane::Eye {
                    gaze: eye.gaze.unwrap_or_default(),
                    openness: eye.openness.unwrap_or_default(),
                };
                out.valid |= u32::from(eye.gaze.is_some()) << i;
                out.valid |= u32::from(eye.openness.is_some()) << (i + 2);
            }
            out
        };
        let gaze = s.gaze.filter(|e| e.measured_ns != 0).map(eyes);
        let bit = |on: bool, b: u32| if on { b } else { 0 };
        let ([left_hand, right_hand], [left, right]) = (s.hands, s.controllers);
        plane::PoseSample {
            pose_ns: s.moment.map_or(0, |m| wire_to_mono(clock, m.pose_ns)),
            photon_latency_us: s.moment.map_or(0, |m| m.photon_latency_us),
            lens_distance_m: s.head.map_or(0.0, |h| h.lens_distance_m),
            present: bit(s.head.is_some(), plane::present::HEAD)
                | bit(left_hand.is_some(), plane::present::LEFT_HAND)
                | bit(right_hand.is_some(), plane::present::RIGHT_HAND)
                | bit(gaze.is_some(), plane::present::EYES)
                | bit(left.is_some(), plane::present::LEFT_CONTROLLER)
                | bit(right.is_some(), plane::present::RIGHT_CONTROLLER),
            reserved: 0,
            head: s.head.map(|h| body(h.pose)).unwrap_or_default(),
            left_hand: left_hand.map(body).unwrap_or_default(),
            right_hand: right_hand.map(body).unwrap_or_default(),
            eyes: gaze.unwrap_or_default(),
            left: left.map(controller).unwrap_or_default(),
            right: right.map(controller).unwrap_or_default(),
        }
    }

    impl StreamState {
        /// The VR source died, most often with its driver: count the loss, end its session on
        /// the driver, then swap in a new source once a driver starts one ([`VrSession::start`]).
        /// `Err` ends the session.
        pub(in crate::native::stream) fn on_vr_lost(&mut self, e: anyhow::Error) -> Result<()> {
            let plane = self.facts.conn.plane();
            crate::encode_recovery::count_capture_loss(
                plane,
                &mut self.capture_rebuilds,
                e,
                &mut *self.live.capturer,
            )?;
            let t0 = Instant::now();
            // The dead source goes first: its session holds the driver's one slot until it drops.
            self.live.capturer = Box::new(crate::capture::SyntheticCapturer::new(1, 1, 1));
            let req = self.build_request(self.live.geometry.intent(), self.live.bitrate_kbps);
            let life = self.facts.life.clone();
            let vr = self.vr.as_mut().context("a vr session's source")?;
            let pipe = vr.start(&req, || life.stopping())?;
            self.close_open_frame();
            self.swap_pipeline(Next::Pipeline(pipe), SwapReason::CaptureLost);
            self.next = Instant::now();
            super::super::state::announce_gap_since(&self.ends.gap_tx, t0);
            tracing::info!("vr source lost: a new one runs, stream resumes");
            Ok(())
        }

        /// The held frame is in another range than the encoder takes: reopen the encoder alone on
        /// it, in a new epoch. `Ok(false)` spends the tick on waiting for a frame the encoder
        /// takes. That is the case after an encoder that did not open: the old one still runs, the
        /// driver gets its buffers back, and the session keeps this range.
        pub(in crate::native::stream) fn follow_vr_range(&mut self) -> Result<bool> {
            const SOURCE: &str = "a vr session's source";
            let hdr = self.live.frame.format == pf_frame::PixelFormat::X2Bgr10;
            if self.vr.as_ref().context(SOURCE)?.spec.fourcc == pool_fourcc(hdr) {
                let t0 = Instant::now();
                let rebuilt = self.rebuild(RebuildAsk::Content(hdr))?;
                let vr = self.vr.as_mut().context(SOURCE)?;
                let Rebuilt::Kept(e) = rebuilt else {
                    vr.reopened = Some((hdr, t0.elapsed()));
                    return Ok(true);
                };
                vr.go_back(hdr, &e)?;
            }
            let deadline = Instant::now() + self.live.geometry.interval();
            if let Some(feed) = self.live.capturer.feed() {
                feed.wait_arrival(deadline);
            }
            Ok(false)
        }

        /// The encoder failed with `e`. One that opened for a new range and has sent no AU yet
        /// takes the stream back to the range before, for good: an encoder for that range opens
        /// in an epoch of its own, and the loop waits for its frames
        /// ([`Self::follow_vr_range`]). `Ok(false)` leaves the failure to the in-place resets:
        /// any other encoder's, the one on the way back included, and a way back that does not
        /// open.
        pub(in crate::native::stream) fn leave_vr_range(
            &mut self,
            e: &anyhow::Error,
        ) -> Result<bool> {
            let Some((hdr, _)) = self.vr.as_ref().and_then(|vr| vr.reopened) else {
                return Ok(false);
            };
            if !self.swap_before() {
                return Ok(false);
            }
            let rebuilt = self.rebuild(RebuildAsk::Content(!hdr));
            self.swap_before();
            if let Rebuilt::Kept(e) = rebuilt? {
                tracing::warn!(error = %format!("{e:#}"), hdr, "vr stream can't go back yet");
                return Ok(false);
            }
            let vr = self.vr.as_mut().context("a vr session's source")?;
            (vr.reopened, vr.before) = (None, None);
            vr.go_back(hdr, e)?;
            Ok(true)
        }

        /// Swap the held frame with the last one of the range before. `false` without one.
        fn swap_before(&mut self) -> bool {
            let vr = self.vr.as_mut();
            let Some((before, control)) =
                vr.and_then(|vr| Some((vr.before.as_mut()?, &vr.control)))
            else {
                return false;
            };
            std::mem::swap(before, &mut self.live.frame);
            control.holds(self.live.frame.format);
            true
        }
    }

    #[cfg(test)]
    pub(super) mod tests {
        use super::*;
        use crate::encode::{EncodedFrame, Encoder, OpenParams, Resolved};
        use punktfunk_core::quic::v2::vr::{
            BodyPose, Edges, Eye, Eyes, Head, Moment, Tracking, FLAT,
        };
        use vr_fake_driver::fake_shape;

        /// Bytes before the trailer in each of [`FrameNumbers`]' AUs.
        pub(in crate::native) const AU_LEN: usize = 32;

        /// The VR host this test process started.
        static STARTED: std::sync::Mutex<std::sync::Weak<VrHost>> =
            std::sync::Mutex::new(std::sync::Weak::new());

        /// The SteamVR the next VR host this process starts reads.
        static STEAMVR: std::sync::Mutex<Option<Arc<steamvr::fake::Fake>>> =
            std::sync::Mutex::new(None);

        /// Give the next VR host `setup`'s SteamVR, and return it.
        pub(in crate::native) fn fake_steamvr(
            setup: steamvr::fake::Setup,
        ) -> Arc<steamvr::fake::Fake> {
            let fake = steamvr::fake::Fake::new(setup);
            *STEAMVR.lock().unwrap_or_else(|e| e.into_inner()) = Some(fake.clone());
            fake
        }

        /// This process's VR host, for tests outside `native`. It offers VR when its SteamVR is
        /// `installed`, and runs until the caller drops it.
        pub(crate) fn vr_host(installed: bool) -> Arc<VrHost> {
            fake_steamvr(steamvr::fake::Setup {
                installed,
                ..Default::default()
            });
            VrHost::start(true).expect("a vr host")
        }

        /// The SteamVR [`fake_steamvr`] set, else the owner's, running, whose driver is the
        /// test's own. Only a VR test's child has the latter installed: any other test's host
        /// runs in the home of whoever runs the tests.
        pub(super) fn steamvr() -> Arc<dyn steamvr::Steamvr> {
            let set = STEAMVR.lock().unwrap_or_else(|e| e.into_inner()).clone();
            set.unwrap_or_else(|| {
                steamvr::fake::Fake::new(steamvr::fake::Setup {
                    installed: std::env::var_os(crate::native::tests::VR_CHILD).is_some(),
                    owners: true,
                    ..Default::default()
                })
            })
        }

        pub(super) fn started(host: &Arc<VrHost>) {
            *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(host);
        }

        /// The VR host this test process started. Held, it keeps the driver socket open past
        /// the host's run.
        pub(in crate::native) fn started_host() -> Option<Arc<VrHost>> {
            STARTED.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
        }

        /// Whether the VR host this test process started listens on its socket.
        pub(in crate::native) fn listening() -> bool {
            started_host().is_some_and(|h| h.server.listening())
        }

        /// Sessions this test process opened on its driver socket.
        pub(super) static OPENED: std::sync::atomic::AtomicU32 =
            std::sync::atomic::AtomicU32::new(0);

        pub(in crate::native) fn opened() -> u32 {
            OPENED.load(Ordering::Relaxed)
        }

        /// Whether the VR host this test process started holds a driver now.
        pub(in crate::native) fn driver_connected() -> bool {
            started_host().is_some_and(|h| h.server.driver_connected())
        }

        /// Encoders this test process opened in HDR, or was asked to.
        pub(in crate::native) static HDR_OPENS: AtomicU32 = AtomicU32::new(0);

        /// Encoders that took over from the running one.
        pub(in crate::native) static HANDED_OVER: AtomicU32 = AtomicU32::new(0);

        /// Where a test's encoder fails.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub(in crate::native) enum Fails {
            Open,
            /// It can't take over from the running encoder, and opens anew.
            HandOver,
            /// At every frame, as an encoder that opens its device session on the first one.
            Submit,
            /// [`Fails::Submit`], and it marks the buffer's pool refused, as a failed import does.
            Refused,
            Poll,
            /// It takes one frame, gives no AU and is full.
            Silent,
        }

        type Faults = Box<dyn FnMut(bool) -> Option<Fails> + Send>;

        /// Asked at each encoder's open, in HDR or not, where that encoder fails.
        static FAULTS: Mutex<Option<Faults>> = Mutex::new(None);

        /// One that does not open from the running encoder does not open anew either: the fault
        /// waits here for [`open_video`].
        static NEITHER: AtomicBool = AtomicBool::new(false);

        fn fault(hdr: bool) -> Option<Fails> {
            if NEITHER.swap(false, Ordering::Relaxed) {
                return Some(Fails::Open);
            }
            FAULTS.lock().unwrap().as_mut().and_then(|f| f(hdr))
        }

        pub(in crate::native) fn encoders_fail(
            faults: impl FnMut(bool) -> Option<Fails> + Send + 'static,
        ) {
            *FAULTS.lock().unwrap() = Some(Box::new(faults));
        }

        /// An encoder with no GPU: each AU is the frame number the fake driver wrote into the
        /// first eight bytes of its memfd buffer, then how many AUs ago its last keyframe was,
        /// padded to [`AU_LEN`]. It takes only frames in the format it was opened for. Its first AU
        /// is a keyframe, and the next one after an ask. A PyroWave encoder's are all keyframes:
        /// these are not, so a test sees where an encoder's AUs start.
        struct FrameNumbers {
            format: pf_frame::PixelFormat,
            fails: Option<Fails>,
            since_keyframe: u64,
            aus: VecDeque<EncodedFrame>,
        }

        pub(in crate::native::stream) fn open_video(
            _: &Resolved,
            p: OpenParams,
        ) -> Result<Box<dyn Encoder>> {
            let fails = fault(p.hdr);
            let enc = FrameNumbers::new(&p, fails);
            anyhow::ensure!(fails != Some(Fails::Open), "no encoder");
            Ok(Box::new(enc))
        }

        impl FrameNumbers {
            fn new(p: &OpenParams, fails: Option<Fails>) -> FrameNumbers {
                let ten = p.format == pf_frame::PixelFormat::X2Bgr10;
                let depth = if ten { 10 } else { 8 };
                let asked = (p.hdr, p.bit_depth, p.cursor_blend);
                assert_eq!(asked, (ten, depth, false), "a vr frame in {:?}", p.format);
                if p.hdr {
                    HDR_OPENS.fetch_add(1, Ordering::Relaxed);
                }
                FrameNumbers {
                    format: p.format,
                    fails,
                    since_keyframe: 0,
                    aus: VecDeque::new(),
                }
            }
        }

        impl Encoder for FrameNumbers {
            fn hand_over(&mut self, p: &OpenParams) -> Option<Box<dyn Encoder>> {
                let fails = fault(p.hdr);
                if matches!(fails, Some(Fails::Open | Fails::HandOver)) {
                    NEITHER.store(fails == Some(Fails::Open), Ordering::Relaxed);
                    return None;
                }
                HANDED_OVER.fetch_add(1, Ordering::Relaxed);
                Some(Box::new(FrameNumbers::new(p, fails)))
            }

            fn submit(&mut self, frame: &crate::capture::CapturedFrame) -> Result<()> {
                use std::os::unix::fs::FileExt;
                let pf_frame::FramePayload::Dmabuf(d) = &frame.payload else {
                    anyhow::bail!("a vr frame is a buffer");
                };
                assert_eq!(frame.format, self.format, "a frame the encoder can't take");
                anyhow::ensure!(self.fails != Some(Fails::Submit), "no device session");
                if self.fails == Some(Fails::Refused) {
                    d.rebuild.store(true, Ordering::Relaxed);
                    anyhow::bail!("dmabuf import refused");
                }
                let mut data = vec![0u8; AU_LEN];
                std::fs::File::from(d.fd.try_clone()?)
                    .read_exact_at(&mut data[..8], u64::from(d.offset))?;
                data[8..16].copy_from_slice(&self.since_keyframe.to_le_bytes());
                self.aus.push_back(EncodedFrame {
                    data,
                    pts_ns: frame.pts_ns,
                    keyframe: self.since_keyframe == 0,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                });
                self.since_keyframe += 1;
                Ok(())
            }

            fn poll(&mut self) -> Result<Option<EncodedFrame>> {
                anyhow::ensure!(self.fails != Some(Fails::Poll), "no picture");
                if self.fails == Some(Fails::Silent) {
                    return Ok(None);
                }
                Ok(self.aus.pop_front())
            }

            fn can_submit(&self) -> bool {
                self.fails != Some(Fails::Silent) || self.aus.is_empty()
            }

            fn request_keyframe(&mut self) {
                self.since_keyframe = 0;
            }

            fn reset(&mut self) -> bool {
                self.aus.clear();
                true
            }

            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }

        fn body(seed: f32) -> BodyPose {
            BodyPose {
                position: [seed, seed + 0.1, seed + 0.2],
                orientation: [seed + 0.3, seed + 0.4, seed + 0.5, seed + 0.6],
                linear_velocity: [seed + 0.7, seed + 0.8, seed + 0.9],
                angular_velocity: [seed + 1.0, seed + 1.1, seed + 1.2],
                tracking: Tracking::OutOfRange,
            }
        }

        /// A controller with buttons `seed` and `seed + 2` down.
        fn hand(seed: f32, charge: Option<u8>) -> Controller {
            let mut edges = Edges([2; 8]);
            edges.0[seed as usize] = 3;
            edges.0[seed as usize + 2] = 255;
            Controller {
                touched: 0b11 << (seed as u32),
                edges,
                stick: [seed + 0.01, seed + 0.02],
                trigger: seed + 0.03,
                grip: seed + 0.04,
                trigger_near: seed + 0.05,
                grip_near: seed + 0.06,
                charge,
                power: charge.map_or(Power::Full, |_| Power::Charging),
                model: 1,
                plays: 0b101,
                reported_ns: 0,
            }
        }

        /// A complete state with the head at `x` and nothing else.
        fn head_at(x: f32) -> State {
            State {
                moment: Some(Moment::default()),
                head: Some(Head {
                    pose: body(x),
                    lens_distance_m: 0.063,
                }),
                ..Default::default()
            }
        }

        /// Every field of a complete state lands in its own place in the plane's sample, and its
        /// times move onto the host's monotonic clock: the pose's ahead of now, and the gaze's
        /// and each controller's own report behind it.
        #[test]
        fn a_state_lands_in_the_plane_field_for_field() {
            let clock = SessionClock::new();
            let now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
            let reported = |c: Controller, ago_ms: u64| Controller {
                reported_ns: now - ago_ms * 1_000_000,
                ..c
            };
            let state = State {
                moment: Some(Moment {
                    pose_ns: now + 80_000_000,
                    photon_latency_us: 17_000,
                }),
                hands: [Some(body(2.0)), Some(body(3.0))],
                controllers: [
                    Some(reported(hand(2.0, Some(40)), 200)),
                    Some(reported(hand(3.0, None), 400)),
                ],
                gaze: Some(Eyes {
                    eyes: [
                        Eye {
                            gaze: Some([0.1, 0.2, -0.9]),
                            openness: None,
                        },
                        Eye {
                            gaze: None,
                            openness: Some(0.7),
                        },
                    ],
                    measured_ns: now - 300_000_000,
                }),
                ..head_at(1.0)
            };
            let s = sample(&state, &clock);
            // How far each stamp is from now, in ms: positive leads.
            let off = |ns: u64| (ns as i64 - pf_vr::proto::monotonic_ns() as i64) / 1_000_000;
            let close = |ns: u64, ms: i64| (ms - 50..=ms + 1).contains(&off(ns));
            assert!(close(s.pose_ns, 80), "{}", off(s.pose_ns));
            assert!(close(s.left.reported_ns, -200), "the left one's report");
            assert!(close(s.right.reported_ns, -400), "the right one's report");
            assert!(close(s.eyes.measured_ns, -300), "the gaze");
            assert_eq!((s.photon_latency_us, s.lens_distance_m), (17_000, 0.063));
            assert_eq!((s.present, s.reserved), (0b11_1111, 0));
            let head = s.head;
            assert_eq!(head.position, [1.0, 1.1, 1.2]);
            assert_eq!(head.orientation, [1.3, 1.4, 1.5, 1.6]);
            assert_eq!(head.linear_velocity, [1.7, 1.8, 1.9]);
            assert_eq!(head.angular_velocity, [2.0, 2.1, 2.2]);
            assert_eq!(head.tracking, plane::tracking::OUT_OF_RANGE);
            assert_eq!(s.left_hand.position, [2.0, 2.1, 2.2]);
            assert_eq!(s.right_hand.position, [3.0, 3.1, 3.2]);
            assert_eq!(s.right_hand.tracking, plane::tracking::OUT_OF_RANGE);
            let (l, r) = (s.left, s.right);
            assert_eq!((l.model, l.plays, l.touched), (1, 0b101, 0b1100));
            assert_eq!(l.edges.0, [2, 2, 3, 2, 255, 2, 2, 2]);
            assert_eq!(l.stick, [2.01, 2.02]);
            assert_eq!(
                [l.trigger, l.grip, l.trigger_near, l.grip_near],
                [2.03, 2.04, 2.05, 2.06]
            );
            assert_eq!((l.charge, l.power), (40, plane::power::CHARGING));
            assert_eq!(r.edges.0, [2, 2, 2, 3, 2, 255, 2, 2]);
            assert_eq!((r.charge, r.power), (plane::CHARGE_UNKNOWN, 3));
            assert_eq!(s.eyes.eyes[0].gaze, [0.1, 0.2, -0.9]);
            assert_eq!(s.eyes.eyes[1].openness, 0.7);
            let valid = plane::eye_valid::LEFT_GAZE | plane::eye_valid::RIGHT_OPENNESS;
            assert_eq!(s.eyes.valid, valid);
            let bare = sample(&State::default(), &clock);
            assert_eq!(bare, plane::PoseSample::default(), "nothing heard yet");
            // A hand without its controller, and a controller without its pose, stay apart.
            let apart = State {
                hands: [Some(body(2.0)), None],
                controllers: [None, Some(hand(3.0, None))],
                ..Default::default()
            };
            let bits = plane::present::LEFT_HAND | plane::present::RIGHT_CONTROLLER;
            assert_eq!(sample(&apart, &clock).present, bits);
        }

        /// A complete state whose eyes look ahead, read at `measured_ns` on the session clock.
        fn looking(measured_ns: u64) -> State {
            let eye = Eye {
                gaze: Some([0.0, 0.0, -1.0]),
                openness: Some(1.0),
            };
            State {
                gaze: Some(Eyes {
                    eyes: [eye; 2],
                    measured_ns,
                }),
                ..head_at(1.0)
            }
        }

        /// A gaze the client gave no time does not reach the plane, while the head of the same
        /// state does.
        #[test]
        fn a_gaze_without_a_time_is_no_gaze() {
            let s = sample(&looking(0), &SessionClock::new());
            assert_eq!(s.present, plane::present::HEAD);
            assert_eq!(s.eyes, plane::Eyes::default());
        }

        /// A gaze older than a second lands a second ago. The driver takes one of the last 100 ms
        /// alone, which its `gaze_older_than_100_ms_is_not_active` holds for this age too.
        #[test]
        fn an_old_gaze_lands_a_second_ago() {
            let clock = SessionClock::new();
            let now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
            for measured_ns in [1, now - 5_000_000_000] {
                let s = sample(&looking(measured_ns), &clock);
                let age_ns = pf_vr::proto::monotonic_ns() - s.eyes.measured_ns;
                assert!((1_000_000_000..5_000_000_000).contains(&age_ns), "{age_ns}");
            }
        }

        /// The driver reads the client's numbers unchanged, so its own names for them are the
        /// wire's.
        #[test]
        fn the_driver_names_the_wires_numbers() {
            use punktfunk_core::quic::v2::{registry, vr::button};
            let ours = [
                (plane::button::TRIGGER, button::TRIGGER),
                (plane::button::GRIP, button::GRIP),
                (plane::button::STICK, button::STICK),
                (plane::button::SYSTEM, button::SYSTEM),
                (plane::button::MENU, button::MENU),
                (plane::button::LOWER, button::LOWER),
                (plane::button::UPPER, button::UPPER),
            ];
            assert!(ours.iter().all(|(a, b)| a == b), "{ours:?}");
            assert_eq!(plane::model::PSVR2_SENSE, registry::VR_MODEL_PSVR2_SENSE);
            assert_eq!(plane::power::CHARGING, Power::Charging as u8);
        }

        /// A driver's target time lands on the session clock as far ahead as it was on the host's.
        #[test]
        fn a_target_time_keeps_its_lead_on_the_session_clock() {
            let clock = SessionClock::new();
            let lead = 22_000_000;
            let wire = mono_to_wire(&clock, pf_vr::proto::monotonic_ns() + lead);
            let now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
            assert!(
                wire.abs_diff(now + lead) < 50_000_000,
                "{wire} against {now}"
            );
        }

        /// A client's sample time lands on the host's clock where it is, held to [now − 1 s,
        /// now + 100 ms]: a predicted pose 20 ms ahead passes unchanged, one further ahead reads
        /// as 100 ms ahead, one older than a second as a second ago.
        #[test]
        fn a_sample_time_stays_within_its_window() {
            let clock = SessionClock::new();
            let now = || clock.to_wire(punktfunk_core::quic::wall_clock_ns());
            // Signed offset of the sample from the host's now, in ms: positive leads.
            let lead_ms = |wire: u64| {
                let at = wire_to_mono(&clock, wire) as i64;
                (at - pf_vr::proto::monotonic_ns() as i64) / 1_000_000
            };
            assert!((-50..=-4).contains(&lead_ms(now() - 5_000_000)), "5 ms ago");
            assert!(
                (10..=20).contains(&lead_ms(now() + 20_000_000)),
                "20 ms ahead"
            );
            for far in [3_000_000_000, u64::MAX / 2] {
                assert!((50..=100).contains(&lead_ms(now() + far)), "{far} ahead");
            }
            assert!(
                (-1_050..=-1_000).contains(&lead_ms(now() - 5_000_000_000)),
                "5 s ago"
            );
            assert!((-1_050..=-1_000).contains(&lead_ms(0)), "at the epoch");
        }

        /// The host asks for the gaze while a VR game draws, also with the dashboard open over
        /// it, and not for SteamVR's own programs, which are no game's process.
        #[test]
        fn gaze_is_wanted_only_while_a_vr_game_draws() {
            let wanted = |vr_pid, dashboard| {
                let meta = VrFrameMeta {
                    pts_ns: 1,
                    frame: 1,
                    pose: plane::Pose {
                        position: [0.0; 3],
                        orientation: [1.0, 0.0, 0.0, 0.0],
                    },
                    target_ns: pf_vr::proto::monotonic_ns(),
                    range: range::SDR,
                    hdr_game: false,
                    dashboard,
                    vr_pid,
                    generation: 1,
                    shape: FLAT,
                };
                let trailer = trailer(&meta, &SessionClock::new());
                trailer.expect("the pose is whole").gaze_wanted
            };
            assert!(wanted(883_031, dashboard::CLOSED));
            assert!(wanted(883_031, dashboard::OPEN));
            assert!(!wanted(0, dashboard::CLOSED));
            assert!(!wanted(0, dashboard::OPEN));
        }

        /// The trailer of frame `n` in these tests.
        fn pose_of(n: u64) -> FrameTrailer {
            FrameTrailer {
                position: [n as f32, 0.0, 0.0],
                orientation: [1.0, 0.0, 0.0, 0.0],
                predicted_ns: 7,
                range: DynamicRange::Sdr,
                gaze_wanted: false,
                shape: fake_shape(n, [1.0, 0.8]),
            }
        }

        /// Each AU ends in the trailer of the frame whose stamp it echoes, and one whose frame
        /// had no pose, or whose stamp no frame has, ends in a trailer that reads as no pose.
        #[test]
        fn each_au_carries_its_own_frames_trailer() {
            use punktfunk_core::quic::v2::vr::split_trailer;
            let mut sent: VecDeque<(u64, Option<FrameTrailer>)> =
                [(10, Some(pose_of(1))), (11, None), (12, Some(pose_of(3)))].into();
            // Longer than a trailer: a missing one would leave the body's tail as the pose.
            let body = [5u8; 80];
            let mut seal = |pts_ns: u64| {
                let mut au = body.to_vec();
                let matched = super::seal(&mut sent, &mut au, pts_ns);
                let (rest, pose) = split_trailer(&au);
                assert_eq!(rest, &body[..], "frame {pts_ns}");
                (matched, pose)
            };
            assert_eq!(
                seal(10),
                (true, Some(pose_of(1))),
                "newer frames are with the encoder"
            );
            assert_eq!(seal(12), (true, Some(pose_of(3))));
            assert_eq!(
                seal(12),
                (true, Some(pose_of(3))),
                "a second AU of one frame"
            );
            assert_eq!(seal(10), (false, None), "an older frame is gone");
            assert_eq!(seal(11), (false, None));
            assert_eq!(seal(99), (false, None));
        }

        /// An encoder whose every AU is the same seven bytes.
        struct Sevens;

        impl Encoder for Sevens {
            fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
                Ok(())
            }

            fn poll(&mut self) -> Result<Option<EncodedFrame>> {
                Ok(Some(EncodedFrame {
                    data: vec![7; 7],
                    pts_ns: 1,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }

            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }

        /// The AU of a stream that is not VR leaves exactly as its encoder wrote it.
        #[test]
        fn a_plain_streams_au_leaves_as_encoded() {
            use super::super::super::send::{SendMsg, SendThread};
            let mut f = super::super::super::swap::tests::fake();
            let (tx, rx) = std::sync::mpsc::sync_channel(8);
            f.st.send = SendThread::new(Arc::new(tx), std::thread::spawn(|| {}));
            f.st.live.enc = Box::new(Sevens);
            f.st.clock.inflight.clear();
            let tick = super::super::super::state::Tick {
                t_cap: Instant::now(),
                cap_us: 0,
                repeat: false,
                measure: false,
            };
            let _ = f.st.encode_and_send(tick);
            let Ok(SendMsg::Frame(au)) = rx.try_recv() else {
                panic!("no AU left");
            };
            assert_eq!(au.data, vec![7; 7]);
        }

        /// A pose numbered behind the last one written never reaches the plane.
        #[test]
        fn an_older_pose_never_overwrites_a_newer_one() {
            use pf_vr::proto::driver::DriverLink;
            use pf_vr::proto::msg::FormatModifier;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            let server = VrServer::bind(&path).expect("bind the vr socket");
            let link = DriverLink::connect(&path, &[FormatModifier::new(pf_vr::proto::XB24, 0)])
                .expect("a driver connects");
            let mut poses = poses(server);
            poses.take(5, head_at(5.0));
            poses.take(4, head_at(4.0));
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.head.position[0], 5.0);
        }

        /// A controller alone changes the plane's controller and keeps its head; a complete state
        /// with no hands, as a session without the gamepad grant has it, takes both out.
        #[test]
        fn a_press_changes_the_controller_alone() {
            use pf_vr::proto::driver::DriverLink;
            use pf_vr::proto::msg::FormatModifier;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            let server = VrServer::bind(&path).expect("bind the vr socket");
            let link = DriverLink::connect(&path, &[FormatModifier::new(pf_vr::proto::XB24, 0)])
                .expect("a driver connects");
            let mut poses = poses(server);
            let state = State {
                hands: [Some(body(2.0)), Some(body(3.0))],
                controllers: [Some(hand(2.0, None)), Some(hand(3.0, None))],
                ..head_at(1.0)
            };
            poses.take(1, state);
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.left_hand.position, [2.0, 2.1, 2.2]);
            let all = !plane::present::EYES & 0b11_1111;
            assert_eq!(plane.present, all);
            let pressed = State {
                controllers: [Some(hand(1.0, None)), None],
                ..Default::default()
            };
            poses.take(2, pressed);
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.left.edges.0, [2, 3, 2, 255, 2, 2, 2, 2]);
            assert_eq!(plane.right.edges.0, [2, 2, 2, 3, 2, 255, 2, 2]);
            assert_eq!(plane.left_hand.position, [2.0, 2.1, 2.2]);
            assert_eq!(plane.present, all);
            poses.take(3, state.without_hands());
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.head.position, [1.0, 1.1, 1.2]);
            assert_eq!(plane.present, plane::present::HEAD);
            assert_eq!((plane.left, plane.right), Default::default());
            assert_eq!((plane.left_hand, plane.right_hand), Default::default());
        }

        /// A trigger effect ends with the gamepad it was written to, also while the flat game keeps
        /// the route: the player lays both controllers down, and picks one up after the gamepad
        /// has gone.
        #[test]
        fn a_trigger_effect_ends_with_the_gamepad() {
            const STIFF: output::Effect = [1; 11];
            const NONE: output::Effect = [0; 11];
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut poses = poses(VrServer::bind(&dir.path().join("vr.sock")).expect("bind"));
            let feel = poses.gamepad(GamepadPref::Auto);
            let mut at = |s: u64, reports: bool, presses: u8| {
                let now = s * 1_000_000_000;
                let mut edges = plane::Edges::default();
                edges.0[plane::button::LOWER] = presses;
                let mut sample = plane::PoseSample {
                    present: plane::present::RIGHT_CONTROLLER,
                    right: plane::Controller {
                        edges,
                        reported_ns: if reports { now } else { 0 },
                        ..Default::default()
                    },
                    ..Default::default()
                };
                poses.pair.take(&mut sample, true, true, false, now);
                poses.feel.follow(&poses.pair, now);
                poses.host.effects.now()[1]
            };
            at(1, true, 0);
            assert_eq!(at(2, true, 1), NONE);
            assert!(feel.output(&punktfunk_core::quic::HidOutput::Trigger {
                pad: pad::PAD,
                which: 1,
                effect: STIFF.to_vec(),
            }));
            assert_eq!(at(4, true, 2), STIFF);
            assert_eq!(at(18, false, 2), STIFF, "the gamepad is still there");
            assert_eq!(at(20, false, 2), NONE);
            at(21, true, 2);
            assert_eq!(at(22, true, 3), NONE, "a new gamepad has no effect");
        }

        /// A charging fault is one line in the log per hand, however often the client reports it.
        #[test]
        fn a_charging_fault_is_logged_once_for_each_hand() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut poses = poses(VrServer::bind(&dir.path().join("vr.sock")).expect("bind"));
            let path = dir.path().join("log");
            let file = std::fs::File::create(&path).expect("a log file");
            let log = tracing_subscriber::fmt().with_writer(Mutex::new(file));
            tracing::subscriber::with_default(log.finish(), || {
                for seq in 1..20 {
                    let faulty = Controller {
                        power: Power::Fault,
                        ..Default::default()
                    };
                    // The left hand from the start and the right one later, each on and off.
                    let on = |from| (seq >= from && seq % 2 == 0).then_some(faulty);
                    let controllers = [on(1), on(9)].map(|c| Some(c.unwrap_or_default()));
                    let state = State {
                        controllers,
                        ..head_at(1.0)
                    };
                    poses.take(seq, state);
                }
            });
            let log = std::fs::read_to_string(&path).expect("the log");
            let lines = log.lines().filter(|l| l.contains("charging fault"));
            assert_eq!(lines.count(), 2, "{log}");
        }

        /// A controller is there from its first report, and gone more than half a second after a
        /// new one last arrived, whatever the client stamps them with.
        #[test]
        fn a_controller_is_gone_half_a_second_after_its_last_report() {
            const MS: u64 = 1_000_000;
            let reported = |reported_ns| Controller {
                reported_ns,
                ..Default::default()
            };
            let back = Some("vr controller reports");
            let mut hand = Reports::default();
            assert_eq!(hand.arrived(&reported(0), 1000 * MS), None, "no report yet");
            assert!(!hand.stopped(9000 * MS), "never there");
            assert_eq!(hand.arrived(&reported(7 * MS), 9000 * MS), back);
            assert_eq!(hand.arrived(&reported(8 * MS), 9400 * MS), None);
            let again = reported(8 * MS + 60_000);
            assert_eq!(hand.arrived(&again, 9800 * MS), None, "the same report");
            assert!(!hand.stopped(9900 * MS), "a short silence");
            assert!(hand.stopped(9900 * MS + 1));
            assert!(!hand.stopped(9999 * MS), "once");
            let old = reported(8 * MS);
            assert_eq!(hand.arrived(&old, 9999 * MS), None, "an old report");
            assert_eq!(hand.arrived(&reported(9 * MS), 9999 * MS), back);
        }

        /// The charge and the power state are in a line when they changed, up or down, ten seconds
        /// after the line before at the earliest.
        #[test]
        fn a_changed_charge_is_logged_once_in_ten_seconds() {
            const MS: u64 = 1_000_000;
            let mut hand = Reports::default();
            // A new report each time.
            let mut line = |at_ms: u64, charge, power| {
                let c = Controller {
                    reported_ns: at_ms * MS,
                    charge,
                    power,
                    ..Default::default()
                };
                hand.arrived(&c, at_ms * MS)
            };
            let changed = Some("vr controller charge");
            let back = Some("vr controller reports");
            assert_eq!(line(1_000, Some(25), Power::Battery), back);
            assert_eq!(line(10_999, Some(15), Power::Battery), None, "too soon");
            assert_eq!(line(11_000, Some(15), Power::Battery), changed);
            assert_eq!(line(30_000, Some(15), Power::Battery), None, "the same");
            assert_eq!(line(30_001, Some(15), Power::Charging), changed);
            assert_eq!(line(50_000, Some(25), Power::Charging), changed);
            assert_eq!(line(70_000, None, Power::Charging), changed);
            assert_eq!(line(69_000, Some(5), Power::Battery), None, "an old report");
        }

        /// A client that falls silent while it shows a controller: the stream's next frame after
        /// half a second logs the controller as gone, with the charge of its newest report.
        #[test]
        fn a_silent_clients_controller_is_logged_as_gone() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut session = session(dir.path());
            let mut poses = session.poses();
            let path = dir.path().join("log");
            let log = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(Mutex::new(std::fs::File::create(&path).expect("a log")));
            let frame = CapturedFrame {
                width: 128,
                height: 64,
                pts_ns: 1,
                format: pf_frame::PixelFormat::Rgbx,
                payload: pf_frame::FramePayload::Pixelless,
                cursor: None,
                provenance: pf_frame::Provenance::source(1, 0),
            };
            tracing::subscriber::with_default(log.finish(), || {
                for (seq, charge) in [(1u32, 15), (2, 5)] {
                    let shown = Controller {
                        reported_ns: u64::from(seq) * 1_000_000,
                        charge: Some(charge),
                        power: Power::Battery,
                        ..Default::default()
                    };
                    let state = State {
                        controllers: [Some(shown), None],
                        ..head_at(1.0)
                    };
                    poses.take(seq, state);
                }
                std::thread::sleep(Duration::from_nanos(plane::STALE_NS + 1));
                session.on_frame(&frame, None);
            });
            let log = std::fs::read_to_string(&path).expect("the log");
            let lines: Vec<_> = log
                .lines()
                .filter(|l| l.contains("vr controller"))
                .collect();
            assert_eq!(lines.len(), 2, "{log}");
            let [reports, gone] = ["reports", "gone"].map(|what| format!("vr controller {what}"));
            let there = format!("{reports} hand=Left charge=15 power=Battery");
            assert!(lines[0].contains(&there), "{log}");
            let left = format!("{gone} hand=Left charge=5 power=Battery");
            assert!(lines[1].contains(&left), "{log}");
        }

        fn host(server: VrServer) -> Arc<VrHost> {
            Arc::new(VrHost::new(server, steamvr()))
        }

        /// Poses into `server`'s plane from a session that holds the slot.
        fn poses(server: VrServer) -> VrPoses {
            let (host, stop) = (host(server), Arc::new(AtomicBool::new(false)));
            let feel = VrPadFeel::new(host.clone(), stop.clone());
            *host.holder.lock().unwrap() = Some(VrHolder {
                identity: None,
                session: [0; 16],
                stop: stop.clone(),
                quit: Arc::default(),
            });
            VrPoses {
                host,
                stop,
                clock: Arc::new(SessionClock::new()),
                newest: NewestState::default(),
                shown: watch::Sender::default(),
                faults: [false; 2],
                reports: Arc::default(),
                room: Arc::default(),
                flat: Arc::default(),
                pair: pad::Pair::new(),
                feel,
            }
        }

        /// A VR session on a driver socket in `dir`, with no driver: its source waits.
        pub(in crate::native::stream) fn session(dir: &std::path::Path) -> VrSession {
            let host = host(VrServer::bind(&dir.join("vr.sock")).expect("bind the vr socket"));
            let spec = SessionSpec {
                headset: SessionStart {
                    session: 0,
                    eye_width: 64,
                    eye_height: 64,
                    refresh_mhz: 90_000,
                    flags: 0,
                    vsync_to_photons_ns: 0,
                    ipd_m: 0.064,
                    projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
                    strongest_shape: FLAT,
                },
                fourcc: pf_vr::proto::XB24,
                pool: PoolKind::Memfd,
                depth: POOL_DEPTH,
                encoder_modifiers: None,
            };
            let source = host.server.open(spec.clone()).expect("a session opens");
            VrSession {
                host,
                stop: Arc::default(),
                quit: Arc::default(),
                clock: Arc::new(SessionClock::new()),
                spec,
                control: source.control(),
                source: Some(source),
                held: None,
                sent: VecDeque::new(),
                unmatched: false,
                streamed: false,
                relaunched: false,
                range: GameRange::default(),
                flat: flat::FlatGame::default(),
                room: Arc::default(),
                kept_mode: KEPT_MODE,
                au_at: None,
                reopened: None,
                before: None,
                openxr: true,
                reports: Arc::default(),
                aim: Aim::Settled,
            }
        }

        /// A crashing SteamVR Home is told to the session in the driver's slot. A session that
        /// leaves the slot while the deciding look runs is told nothing. Both watches end.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_crashing_home_is_told_only_to_a_session_that_runs() {
            for runs in [true, false] {
                let fake = steamvr::fake::Fake::new(Default::default());
                fake.home_loops.store(true, Ordering::SeqCst);
                let (_dir, host, stop) = holding(fake.clone());
                // Looks 1, 4 and 7 find a start each.
                fake.home_held.store(7, Ordering::SeqCst);
                let (told, mut said) = tokio::sync::mpsc::unbounded_channel();
                let watch = tokio::spawn(home::watch(host.clone(), stop, told));
                let looks = || fake.home_looks.load(Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(30);
                while looks() < 7 && Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let early = said.try_recv();
                if !runs {
                    host.evict(|_| true);
                }
                // A look still held would keep a failing test from ending.
                fake.home_held.store(0, Ordering::SeqCst);
                assert!(looks() >= 7, "no seventh look");
                assert!(early.is_err(), "told before the look ended: {early:?}");
                let first = said.recv().await.map(|o| o.message_id);
                assert_eq!(first.as_deref(), runs.then_some("launch_vr_home_crashing"));
                drop(said);
                watch.await.expect("the watch");
                assert_eq!(Arc::strong_count(&host), 1, "a watch still holds the host");
            }
        }

        /// The notice about OpenXR games reaches the session in the driver's slot, and none that
        /// was evicted.
        #[tokio::test]
        async fn an_evicted_session_is_not_told_about_openxr_games() {
            for holds in [true, false] {
                let dir = tempfile::tempdir().expect("a runtime dir");
                let mut session = session(dir.path());
                session.openxr = false;
                *session.host.holder.lock().unwrap() = holds.then(|| VrHolder {
                    identity: None,
                    session: [0; 16],
                    stop: session.stop.clone(),
                    quit: Arc::default(),
                });
                let (told, mut said) = tokio::sync::mpsc::unbounded_channel();
                session.tell_of_games(told);
                let first = said.try_recv().ok().map(|o| o.message_id);
                assert_eq!(first.is_some(), holds, "{first:?}");
            }
        }

        /// A Home that crashes is told once, taken back once no start is seen for ten seconds, and
        /// told again when it crashes again.
        #[tokio::test(start_paused = true)]
        async fn a_home_that_stops_crashing_is_taken_back() {
            let fake = steamvr::fake::Fake::new(Default::default());
            let (_dir, host, stop) = holding(fake.clone());
            let (told, mut said) = tokio::sync::mpsc::unbounded_channel();
            let watch = tokio::spawn(home::watch(host.clone(), stop, told));
            for _ in 0..2 {
                fake.home_loops.store(true, Ordering::SeqCst);
                let crashes = said.recv().await.expect("told");
                assert_eq!(crashes.message_id, "launch_vr_home_crashing");
                let more = tokio::time::timeout(Duration::from_secs(60), said.recv()).await;
                assert!(more.is_err(), "told again while it crashes: {more:?}");
                fake.home_loops.store(false, Ordering::SeqCst);
                let quiet = tokio::time::Instant::now();
                let back = said.recv().await.expect("taken back");
                assert_eq!(back.notice(), None);
                let after = quiet.elapsed().as_secs_f32();
                assert!((9.0..11.0).contains(&after), "after {after} s");
            }
            drop(said);
            watch.await.expect("the watch");
        }

        /// A watch that finds nothing ends when the session's control stream does.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_home_watch_ends_with_the_control_stream() {
            let (_dir, host, stop) = holding(steamvr::fake::Fake::new(Default::default()));
            let (told, said) = tokio::sync::mpsc::unbounded_channel();
            let watch = tokio::spawn(home::watch(host.clone(), stop, told));
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!watch.is_finished());
            drop(said);
            let ended = tokio::time::timeout(Duration::from_secs(30), watch).await;
            ended.expect("the watch goes on").expect("the watch");
            assert_eq!(Arc::strong_count(&host), 1);
        }

        /// A host with `steamvr` on a socket in its own directory, and a session in the driver's
        /// slot: its stop flag.
        fn holding(
            steamvr: Arc<steamvr::fake::Fake>,
        ) -> (tempfile::TempDir, Arc<VrHost>, Arc<AtomicBool>) {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let server = VrServer::bind(&dir.path().join("vr.sock")).expect("bind");
            let (host, stop) = (VrHost::new(server, steamvr), Arc::<AtomicBool>::default());
            *host.holder.lock().unwrap() = Some(VrHolder {
                identity: None,
                session: [0; 16],
                stop: stop.clone(),
                quit: Arc::default(),
            });
            (dir, Arc::new(host), stop)
        }

        /// A stream turns HDR at an HDR game's first frame and SDR at the first frame five seconds
        /// after its last one; textures made anew within that move nothing.
        #[test]
        fn an_hdr_game_keeps_a_stream_in_hdr_for_five_seconds() {
            let t0 = Instant::now();
            let mut range = GameRange::default();
            let mut at = |ms, game| range.hdr(game, t0 + Duration::from_millis(ms));
            assert!(!at(0, false), "a game that draws in 8 bits");
            assert!(at(1_000, true), "an HDR game's first frame");
            assert!(at(5_999, false), "its textures are gone");
            assert!(at(6_000, true), "the game again");
            assert!(at(10_999, false));
            assert!(!at(11_000, false), "five seconds without one");
            assert!(!at(11_001, false));
            assert!(at(20_000, true), "another HDR game");
        }

        /// A new range's encoder that blocks before its first AU escalates no retrieve: the
        /// encoder on the way back would open pipelined.
        #[test]
        fn an_encoder_that_sent_nothing_is_not_behind_cadence() {
            let dir = tempfile::tempdir().expect("a socket dir");
            let mut f = super::super::super::swap::tests::fake();
            f.st.vr = Some(session(dir.path()));
            let mut asked = |reopened| {
                f.st.vr.as_mut().expect("the vr session").reopened = reopened;
                let p = &mut f.st.pipelining;
                (p.pipeline_asked, p.pipelined_active, p.deescalating) = (false, false, false);
                (p.depth_frames, p.submission_blocked) = (1_000, true);
                for _ in 0..100 {
                    f.st.adapt_to_cadence(Instant::now());
                }
                f.st.pipelining.pipeline_asked
            };
            assert!(!asked(Some((true, Duration::ZERO))), "before its first AU");
            assert!(asked(None), "a sending encoder that blocks");
        }

        /// The frame kept for the way back holds no buffer: its pool frees while a new range's
        /// encoder opens.
        #[test]
        fn the_frame_of_the_range_before_holds_no_buffer() {
            let dir = tempfile::tempdir().expect("a socket dir");
            let mut vr = session(dir.path());
            let frame = |format, payload| CapturedFrame {
                width: 128,
                height: 64,
                pts_ns: 1,
                format,
                payload,
                cursor: None,
                provenance: pf_frame::Provenance::source(1, 0),
            };
            let hold: pf_frame::FrameHold = Arc::new(());
            let buffer = pf_frame::FramePayload::Dmabuf(pf_frame::DmabufFrame {
                fd: std::fs::File::open("/dev/null").expect("a file").into(),
                fourcc: pf_vr::proto::XB24,
                modifier: 0,
                plane1: None,
                offset: 0,
                stride: 512,
                hold: Some(hold.clone()),
                health: pf_zerocopy::zero_copy_health(0),
                rebuild: Arc::default(),
            });
            let last = frame(pf_frame::PixelFormat::Rgbx, buffer);
            let held = frame(
                pf_frame::PixelFormat::X2Bgr10,
                pf_frame::FramePayload::Pixelless,
            );
            vr.on_frame(&held, Some(last));
            let before = vr.before.as_ref().expect("a way back");
            assert_eq!((before.width, before.height), (128, 64));
            assert_eq!(Arc::strong_count(&hold), 1, "the old pool stays allocated");
        }

        /// A driver that leaves between an HDR game's frame and the HDR buffers for it rules HDR
        /// out for no later one.
        #[test]
        fn a_driver_that_left_rules_no_range_out() {
            let dir = tempfile::tempdir().expect("a socket dir");
            let mut vr = session(dir.path());
            vr.range.follows = true;
            let mut source = vr.source.take().expect("an open source");
            let opts = vr_fake_driver::Options::new(dir.path().join("vr.sock"));
            opts.hdr_game.store(true, Ordering::Relaxed);
            let stop = opts.stop.clone();
            let driver = std::thread::spawn(move || vr_fake_driver::run(&opts).is_ok());
            let within = FirstFrame::Within(Duration::from_secs(10));
            let frame = source.next_frame(within).expect("an HDR game's frame");
            stop.store(true, Ordering::Relaxed);
            assert!(driver.join().expect("the driver"));
            while vr.host.server.driver_connected() {
                std::thread::sleep(Duration::from_millis(1));
            }
            vr.on_frame(&frame, None);
            assert!(vr.range.game_at.is_some(), "the frame was an HDR game's");
            assert!(vr.range.follows, "the next driver is asked again");
        }

        /// A process that started after a launch's window is not that launch's run, however
        /// late the run is first looked at; one inside the window is.
        #[test]
        fn first_sight_takes_only_the_launchs_window() {
            use steamvr::Steamvr;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup::default());
            let server = VrServer::bind(&dir.path().join("vr.sock")).expect("bind");
            let host = VrHost::new(server, fake.clone());
            fake.owner_starts();
            let now = fake.stamp().expect("the fake's clock");
            let launched = |ago: f64| Owned {
                stamp: Some(now - ago),
                at: Instant::now()
                    .checked_sub(Duration::from_secs_f64(ago))
                    .expect("an instant that long ago"),
                first: None,
                procs: Vec::new(),
                seen: None,
                served: false,
                asked: false,
                kept: None,
            };
            let late = START_WITHIN.as_secs_f64() + 1.0;
            assert!(
                matches!(host.look(&mut launched(late)), Look::Ended),
                "after the window"
            );
            assert!(
                matches!(host.look(&mut launched(1.0)), Look::Live),
                "inside the window"
            );
        }

        /// A VR host on `dir`'s socket with a SteamVR that starts no server.
        fn no_server(dir: &std::path::Path) -> (VrHost, Arc<steamvr::fake::Fake>) {
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                server_waits: true,
                ..Default::default()
            });
            let server = VrServer::bind(&dir.join("vr.sock")).expect("bind");
            (VrHost::new(server, fake.clone()), fake)
        }

        /// Safe mode's block refuses nothing while no SteamVR runs, and is gone when the host
        /// launches it. The user's switch still refuses.
        #[test]
        fn a_safe_mode_block_is_lifted_before_the_launch() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            fake.state.lock().unwrap().block = Some(steamvr::Block::Off);
            assert_eq!(host.unfit(), Some(VrRefusal::DriverBlocked), "the switch");
            fake.state.lock().unwrap().block = Some(steamvr::Block::SafeMode);
            assert_eq!(host.unfit(), None);
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            let state = fake.state.lock().unwrap();
            assert_eq!((state.launches, state.block_at_launch), (1, None));
        }

        /// Beside a SteamVR the owner started, safe mode's block is one the host can't lift.
        #[test]
        fn an_owners_steamvr_with_the_block_refuses() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                owners: true,
                ..Default::default()
            });
            let server = VrServer::bind(&dir.path().join("vr.sock")).expect("bind");
            let host = VrHost::new(server, fake.clone());
            fake.state.lock().unwrap().block = Some(steamvr::Block::SafeMode);
            assert_eq!(host.unfit(), Some(VrRefusal::DriverBlocked));
            host.run.lock().unwrap().stopping = true;
            assert_eq!(host.unfit(), None, "a stop of the host's run");
        }

        /// The host's start takes back the links an earlier run recorded, and leaves them when a
        /// session linked first.
        #[test]
        fn the_first_refresh_takes_back_an_earlier_runs_links() {
            for linked in [false, true] {
                let home = tempfile::tempdir().expect("a home");
                let link = home.path().join("active_runtime.json");
                let record = home
                    .path()
                    .join(".local/share/punktfunk/steamvr/openxr-links");
                std::fs::create_dir_all(record.parent().unwrap()).unwrap();
                std::fs::write(&record, format!("{}\n", link.display())).unwrap();
                std::os::unix::fs::symlink("/gone/steamxr_linux64.json", &link).unwrap();
                let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                    installed: false,
                    home: Some(home.path().to_owned()),
                    ..Default::default()
                });
                let server = VrServer::bind(&home.path().join("vr.sock")).expect("bind");
                let host = VrHost::new(server, fake);
                *host.linked.lock().unwrap() = linked;
                assert!(host.first_refresh());
                assert_eq!(link.symlink_metadata().is_ok(), linked);
                assert_eq!(record.exists(), linked);
            }
        }

        /// A run of the host's that comes up in safe mode is ended and launched once more. A
        /// second one that does ends the session with the block's refusal.
        #[test]
        fn a_run_that_comes_up_blocked_is_launched_once_more() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                draws: false,
                blocks: 1..3,
                ..Default::default()
            });
            let server = VrServer::bind(&dir.path().join("vr.sock")).expect("bind");
            let host = VrHost::new(server, fake.clone());
            let launch = || {
                host.ensure_running(KEPT_MODE, &|| false)
                    .unwrap()
                    .expect("a run");
            };
            launch();
            assert_eq!(host.unfit(), None, "the host's own run");
            assert!(!host.blocked_start(&|| true).unwrap(), "a stopping session");
            assert!(host.blocked_start(&|| false).unwrap(), "launch again");
            assert!(!fake.running(), "the run is left");
            assert!(
                host.run.lock().unwrap().stalled.is_some(),
                "a launch is owed"
            );
            assert_eq!(host.unfit(), None, "a launch is owed");
            launch();
            let second = host.blocked_start(&|| false).unwrap_err();
            assert_eq!(second.downcast_ref(), Some(&VrRefusal::DriverBlocked));
            assert_eq!(fake.state.lock().unwrap().launches, 2);
        }

        /// The OpenXR links are made once a driver is connected to a claimed host, stay while a
        /// claim is open, and go with the last one. A link that fails is tried once.
        #[test]
        fn the_openxr_links_follow_the_driver_and_the_claims() {
            use pf_vr::proto::{driver::DriverLink, msg::FormatModifier};
            for fails in [false, true] {
                let dir = tempfile::tempdir().expect("a runtime dir");
                let (host, fake) = no_server(dir.path());
                let host = Arc::new(host);
                fake.state.lock().unwrap().link_fails = fails;
                let calls = || {
                    let state = fake.state.lock().unwrap();
                    (state.links, state.unlinks)
                };
                host.run.lock().unwrap().claims = 2;
                host.follow_openxr();
                assert_eq!(calls(), (0, 0), "no driver");
                let formats = [FormatModifier::new(pf_vr::proto::XB24, 0)];
                let link = DriverLink::connect(&dir.path().join("vr.sock"), &formats);
                let _link = link.expect("a driver connects");
                while !host.server.driver_connected() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                host.follow_openxr();
                host.follow_openxr();
                assert_eq!(calls(), (1, 0));
                host.release(false);
                assert_eq!(calls(), (1, 0), "a claim is open");
                host.release(false);
                assert_eq!(calls(), (1, 1), "the last claim");
                host.run.lock().unwrap().claims = 1;
                host.exiting.store(true, Ordering::SeqCst);
                host.follow_openxr();
                assert_eq!(calls(), (1, 1), "the host is exiting");
            }
        }

        /// SteamVR is on a mount that hangs. The connect that begins the read waits
        /// [`CONNECT_WAITS`] for it, those behind it do not wait, and each hears what the last read
        /// that ended found. One thread hangs with the mount, however many connect.
        #[test]
        fn a_disk_that_hangs_holds_no_connect() {
            let fake = steamvr::fake::Fake::new(Default::default());
            let server = VrServer::new().expect("a server");
            let host = Arc::new(VrHost::new(server, fake.clone()));
            let reads = || fake.disk_reads.load(Ordering::SeqCst);
            for (read, before) in [(1, false), (2, true)] {
                fake.disk_hangs.store(true, Ordering::SeqCst);
                let asked = Instant::now();
                for _ in 0..4 {
                    assert_eq!(host.offered(), before);
                }
                let took = asked.elapsed();
                assert!(took < 2 * CONNECT_WAITS, "two connects waited: {took:?}");
                assert_eq!(reads(), read);
                fake.disk_hangs.store(false, Ordering::SeqCst);
                let last = host.refreshing.lock().unwrap().take();
                last.expect("a thread reads").join().unwrap();
                assert_eq!(reads(), read);
                assert!(host.offer().load(Ordering::Relaxed));
            }
        }

        /// An ask reads the disk itself, and the advert and the next connect hear what it found.
        #[test]
        fn an_ask_keeps_what_it_read_as_the_offer() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, _fake) = no_server(dir.path());
            assert!(!host.offer().load(Ordering::Relaxed));
            assert_eq!(host.refusal(), None);
            assert!(host.offer().load(Ordering::Relaxed));
        }

        /// SteamVR's disk hangs as a start reads from it. The run's lock stays free for the other
        /// asks, a release and the exit, and the start goes on once the disk answers.
        #[test]
        fn a_start_on_a_disk_that_hangs_leaves_the_runs_lock_free() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            fake.disk_hangs.store(true, Ordering::SeqCst);
            std::thread::scope(|threads| {
                let start = threads.spawn(|| host.ensure_running(KEPT_MODE, &|| false));
                let by = Instant::now() + Duration::from_secs(60);
                while fake.disk_reads.load(Ordering::SeqCst) == 0 && Instant::now() < by {
                    std::thread::sleep(Duration::from_millis(1));
                }
                let free = host.run.try_lock().is_ok();
                fake.disk_hangs.store(false, Ordering::SeqCst);
                start.join().unwrap().unwrap().expect("a run");
                assert_eq!(fake.disk_reads.load(Ordering::SeqCst), 1);
                assert!(
                    free,
                    "the start holds the run's lock while it reads the disk"
                );
            });
        }

        /// The host's run has been in its setup for all of [`SETUP_WITHIN`].
        fn setup_time_over(host: &VrHost) {
            setup_runs_on(host, SETUP_WITHIN);
        }

        /// The setup of the host's run goes on for `more`.
        fn setup_runs_on(host: &VrHost, more: Duration) {
            host.look_now();
            let mut run = host.run.lock().unwrap();
            let owned = run.owned.as_mut().expect("the host's run");
            let seen = owned.seen.as_mut().expect("SteamVR was seen");
            *seen = seen.checked_sub(more).expect("an earlier instant");
        }

        /// A display the compositor refuses at the client's size is asked for once more at the
        /// size every SteamVR takes, and no further.
        #[test]
        fn a_kept_display_falls_back_to_the_common_size() {
            let room = punktfunk_core::Mode {
                width: 2560,
                height: 1440,
                refresh_hz: 90,
                refresh_mhz: 0,
            };
            let asked = |size, takes: &[punktfunk_core::Mode]| {
                let mut asks = Vec::new();
                let made = at_size_or_kept_mode(size, |mode| {
                    asks.push(mode);
                    anyhow::ensure!(takes.contains(&mode), "refused");
                    Ok(mode)
                });
                (made.ok(), asks)
            };
            assert_eq!(asked(room, &[room]), (Some(room), vec![room]));
            let both = vec![room, KEPT_MODE];
            assert_eq!(asked(room, &[KEPT_MODE]), (Some(KEPT_MODE), both.clone()));
            assert_eq!(asked(room, &[]), (None, both));
            assert_eq!(asked(KEPT_MODE, &[]), (None, vec![KEPT_MODE]));
        }

        /// While a question is open the setup's time stands still, and once it is answered the
        /// setup has all of it again: only then does the run stall. The next launch is the
        /// second, and gives its session until [`AGAIN_WITHIN`] after it.
        #[test]
        fn an_answered_question_gives_the_setup_its_time_again() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            let (first_by, launch) = host
                .ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            assert!(launch);
            setup_time_over(&host);
            *fake.window.lock().unwrap() = Some("zenity --question");
            assert!(
                !host.setup_stalled(&|| false).unwrap(),
                "a question is open"
            );
            // It stays open for most of another such time, and is then answered.
            setup_runs_on(&host, SETUP_WITHIN * 2 / 3);
            assert!(!host.setup_stalled(&|| false).unwrap());
            *fake.window.lock().unwrap() = None;
            setup_runs_on(&host, SETUP_WITHIN * 2 / 3);
            assert!(
                !host.setup_stalled(&|| false).unwrap(),
                "its time began before the answer"
            );
            setup_time_over(&host);
            let at = Instant::now();
            assert!(host.setup_stalled(&|| false).unwrap(), "the setup stalled");
            assert!(!fake.running(), "the stalled run still runs");
            let (by, launch) = host
                .ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            assert!(launch && by >= at + AGAIN_WITHIN && by >= first_by);
            setup_time_over(&host);
            let stuck = host.setup_stalled(&|| false).expect_err("no third launch");
            assert_eq!(stuck.downcast_ref(), Some(&VrRefusal::SetupStuck));
            assert_eq!(fake.state.lock().unwrap().launches, 2);
        }

        /// A server that started since the last look is found when the setup's time is over: the
        /// run is not ended.
        #[test]
        fn a_server_since_the_last_look_ends_the_setup() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                draws: false,
                ..Default::default()
            });
            let server = VrServer::bind(&dir.path().join("vr.sock")).expect("bind");
            let host = VrHost::new(server, fake.clone());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            let past = Instant::now().checked_sub(SETUP_WITHIN);
            host.run.lock().unwrap().owned.as_mut().unwrap().seen = past;
            assert!(!host.setup_stalled(&|| false).unwrap(), "a server runs");
            assert!(fake.up() && fake.state.lock().unwrap().signalled.is_empty());
        }

        /// A stalled run that outlives its end is the session's end too: the host does not go on
        /// ending it, and keeps it, with no second launch owed.
        #[test]
        fn a_stalled_run_that_outlives_its_end_is_ended_once() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                server_waits: true,
                unkillable: true,
                ..Default::default()
            });
            let server = VrServer::bind(&dir.path().join("vr.sock")).expect("bind");
            let host = VrHost::new(server, fake.clone());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            setup_time_over(&host);
            let stuck = host.setup_stalled(&|| false).expect_err("no second launch");
            assert_eq!(stuck.downcast_ref(), Some(&VrRefusal::SetupStuck));
            let run = host.run.lock().unwrap();
            assert!(run.owned.is_some() && run.stalled.is_none() && !run.stopping);
            assert_eq!(fake.state.lock().unwrap().launches, 1);
        }

        /// The end of a session's wait is the first launch's window when that is the later one.
        #[test]
        fn an_early_second_launch_keeps_the_first_ones_window() {
            let at = Instant::now();
            let second = |after: Duration| Owned {
                stamp: None,
                at: at + after,
                first: Some(at),
                procs: Vec::new(),
                seen: None,
                served: false,
                asked: false,
                kept: None,
            };
            assert_eq!(
                second(Duration::ZERO).by(),
                at + AGAIN_WITHIN.max(START_WITHIN)
            );
            let edge = START_WITHIN.saturating_sub(AGAIN_WITHIN);
            let late = edge + Duration::from_secs(1);
            assert_eq!(second(late).by(), at + late + AGAIN_WITHIN);
        }

        /// The owner starts SteamVR while the host ends a stalled run: the second launch is off,
        /// and a later start of the host's is a first one.
        #[test]
        fn the_owners_steamvr_takes_the_place_of_the_second_launch() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            setup_time_over(&host);
            assert!(host.setup_stalled(&|| false).unwrap(), "the setup stalled");
            // Once before the start's first scan for SteamVR, once between that and its last.
            for late in [false, true] {
                fake.owner_at_scan.store(late, Ordering::Relaxed);
                if !late {
                    fake.owner_starts();
                }
                assert!(host.ensure_running(KEPT_MODE, &|| false).unwrap().is_none());
                assert!(
                    !host.setup_stalled(&|| false).unwrap(),
                    "a launch is still owed"
                );
                assert!(fake.owners_runs());
                fake.crash();
                host.run.lock().unwrap().stalled = Some(Instant::now());
            }
            assert_eq!(fake.state.lock().unwrap().launches, 1);
            assert!(!fake.wrongly_signalled());
        }

        /// A second launch brings nothing up, as when Steam swallows it. Its session gives up at
        /// [`Owned::by`], which is inside that launch's window, and hears that the setup is stuck.
        /// The next ask starts SteamVR again there and then.
        #[test]
        fn an_ask_after_a_swallowed_second_launch_starts_steamvr() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            setup_time_over(&host);
            assert!(host.setup_stalled(&|| false).unwrap(), "the setup stalled");
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            // Before any look at the second run.
            fake.crash();
            let joined = host
                .ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            assert!(!joined.1, "a launch beside one that may still come up");
            second_waited(&host, AGAIN_WITHIN);
            let cause = host.cause();
            assert_eq!(cause.downcast_ref(), Some(&VrRefusal::SetupStuck));
            let next = host
                .ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            assert!(next.1, "the ask launched nothing");
            assert_eq!(fake.state.lock().unwrap().launches, 3);
        }

        /// A question that opens late in a session's wait is named at its end, before the setup's
        /// own time is over, and marks the run as one that asked.
        #[test]
        fn a_question_at_the_end_of_the_wait_is_named() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            *fake.window.lock().unwrap() = Some("zenity --question");
            let cause = host.cause();
            assert_eq!(cause.downcast_ref(), Some(&VrRefusal::SetupQuestion));
            assert!(host.run.lock().unwrap().owned.as_ref().unwrap().asked);
        }

        /// Once the setup that asked has its server, the run is kept for a redial as any other is.
        #[test]
        fn an_answered_run_is_kept_for_a_redial() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                draws: false,
                ..Default::default()
            });
            let server = VrServer::bind(&dir.path().join("vr.sock")).expect("bind");
            let host = Arc::new(VrHost::new(server, fake.clone()));
            host.run.lock().unwrap().claims = 1;
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            host.run.lock().unwrap().owned.as_mut().unwrap().asked = true;
            host.release(false);
            std::thread::sleep(Duration::from_millis(500));
            assert!(host.run.lock().unwrap().owned.is_some(), "the run is ended");
            // The keep thread's next look forgets the run.
            fake.crash();
        }

        /// The host launched its second run `ago`, and the first one a moment before that.
        fn second_waited(host: &VrHost, ago: Duration) {
            let mut run = host.run.lock().unwrap();
            let owned = run.owned.as_mut().expect("the host's run");
            owned.at = Instant::now().checked_sub(ago).expect("an instant");
            let first = owned.at.checked_sub(START_WITHIN - AGAIN_WITHIN);
            owned.first = first;
            assert!(owned.by() == owned.at + AGAIN_WITHIN);
        }

        /// The user quits while a second launch has brought nothing up: the host forgets that run
        /// when its session would have given up on it, not at the end of the launch's window.
        #[test]
        fn a_quit_forgets_a_swallowed_second_launch_in_its_time() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            let host = Arc::new(host);
            host.run.lock().unwrap().claims = 1;
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            fake.crash();
            second_waited(&host, AGAIN_WITHIN - Duration::from_millis(200));
            let quit = Instant::now();
            host.release(true);
            while host.run.lock().unwrap().owned.is_some() {
                std::thread::sleep(Duration::from_millis(20));
            }
            // The window ends 4 s after that time.
            let took = quit.elapsed();
            assert!(
                took < START_WITHIN - AGAIN_WITHIN - Duration::from_secs(1),
                "{took:?}"
            );
        }

        /// A run whose server no scan finds, but whose driver connected, is past its setup, also
        /// once the driver has left: it is never ended for a stalled one.
        #[test]
        fn a_connected_driver_proves_a_server() {
            use pf_vr::proto::{driver::DriverLink, msg::FormatModifier};
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            setup_time_over(&host);
            let formats = [FormatModifier::new(pf_vr::proto::XB24, 0)];
            let link = DriverLink::connect(&dir.path().join("vr.sock"), &formats);
            let link = link.expect("a driver connects");
            while !host.server.driver_connected() {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(
                !host.setup_stalled(&|| false).unwrap(),
                "a driver is connected"
            );
            drop(link);
            while host.server.driver_connected() {
                std::thread::sleep(Duration::from_millis(1));
            }
            setup_time_over(&host);
            assert!(
                !host.setup_stalled(&|| false).unwrap(),
                "a driver was connected"
            );
            assert!(fake.up() && fake.state.lock().unwrap().signalled.is_empty());
        }

        /// A server of the owner's, started outside the launch's window, does not end the watch
        /// over the host's own run.
        #[test]
        fn the_owners_server_is_not_the_runs() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            setup_time_over(&host);
            host.run.lock().unwrap().owned.as_mut().unwrap().stamp = None;
            fake.owner_starts();
            assert!(host.setup_stalled(&|| false).unwrap(), "the setup stalled");
            assert!(fake.owners_runs() && !fake.wrongly_signalled());
        }

        /// A session that is stopping ends no stalled run: the one that took its place joined it,
        /// and has its own look.
        #[test]
        fn a_stopping_session_ends_no_stalled_run() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            setup_time_over(&host);
            assert!(!host.setup_stalled(&|| true).unwrap());
            assert!(fake.running(), "the run was ended");
            assert!(host.setup_stalled(&|| false).unwrap(), "the setup stalled");
        }

        /// Whoever leaves last forgets the second launch: the next session's start is a first one.
        #[test]
        fn a_second_launch_nobody_waits_for_is_forgotten() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let (host, fake) = no_server(dir.path());
            let host = Arc::new(host);
            host.run.lock().unwrap().claims = 2;
            host.ensure_running(KEPT_MODE, &|| false)
                .unwrap()
                .expect("a run");
            setup_time_over(&host);
            assert!(host.setup_stalled(&|| false).unwrap(), "the setup stalled");
            host.release(false);
            assert!(
                host.setup_stalled(&|| false).unwrap(),
                "one session still waits"
            );
            host.release(false);
            assert!(!host.setup_stalled(&|| false).unwrap(), "nobody waits");
            assert_eq!(fake.state.lock().unwrap().launches, 1);
        }

        /// The host's run of `procs`, held by one session more than before.
        fn held_run(host: &VrHost, procs: Vec<steamvr::ProcRef>) {
            let mut run = host.run.lock().unwrap();
            (run.claims, run.epoch) = (1, run.epoch + 1);
            run.owned = Some(Owned {
                // No process starts in this launch's window, yet each look reads it.
                stamp: Some(1e9),
                at: Instant::now(),
                first: None,
                procs,
                seen: Some(Instant::now()),
                served: true,
                asked: false,
                kept: None,
            });
        }

        /// Whether the host keeps a run, whether a stop is ending one, and what an ask hears.
        fn kept(host: &VrHost) -> (bool, bool, Option<VrRefusal>) {
            let run = host.run.lock().unwrap();
            let (owned, stopping) = (run.owned.is_some(), run.stopping);
            drop(run);
            (owned, stopping, host.refusal())
        }

        /// A refused driver is the host's own by its process, not by the host having started a
        /// SteamVR. The host's own is stopped as soon as the last session leaves, with no wait for
        /// a driver to ask, and an ask then waits for that stop. With no thread to stop it, the
        /// run stays the host's and nothing waits; a look of the wait takes it as well. The
        /// owner's refuses each ask, and leaves the host's run kept.
        #[test]
        fn a_refused_driver_is_the_hosts_by_its_process() {
            use steamvr::Steamvr;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            // Its stop waits for a `SIGKILL`, which waits for the test.
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                owners: true,
                stubborn: true,
                ..Default::default()
            });
            fake.kill_held.store(true, Ordering::SeqCst);
            let host = VrHost::new(VrServer::bind(&path).expect("bind"), fake.clone());
            let host = Arc::new(host);
            let mut opts = vr_fake_driver::Options::new(path);
            opts.version = pf_vr::proto::VERSION - 1;
            let stop = opts.stop.clone();
            let driver = std::thread::spawn(move || vr_fake_driver::run(&opts).is_ok());
            while host.server.other_version().is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
            let loaded_it = fake.resolve(0).expect("the driver's process");
            let mut others = fake.processes();
            others.retain(|p| *p != loaded_it);

            let old = Some(VrRefusal::DriverOld);
            held_run(&host, others);
            assert_eq!(kept(&host), (true, false, old), "the owner's, in a session");
            host.release(false);
            assert_eq!(kept(&host), (true, false, old), "the owner's");

            let mismatch = Some(VrRefusal::DriverMismatch);
            held_run(&host, vec![loaded_it]);
            assert_eq!(kept(&host), (true, false, mismatch), "in a session");
            host.release_on(false, |_| Err(std::io::Error::other("no thread")));
            assert_eq!(kept(&host), (true, false, mismatch), "with no thread");
            let epoch = host.run.lock().unwrap().epoch;
            let taken = host.look_for(epoch).expect("no session came since");
            assert!(taken.is_some(), "a look of the wait");
            assert_eq!(kept(&host), (false, true, None), "a look of the wait");

            host.run.lock().unwrap().stopping = false;
            held_run(&host, vec![loaded_it]);
            let looks = fake.looks.load(Ordering::Relaxed);
            host.release(false);
            assert_eq!(kept(&host), (false, true, None), "the last session left");
            while fake.state.lock().unwrap().terms == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            // A wait for a driver to ask looks once a second for all of `QUIT_WITHIN`.
            let looks = fake.looks.load(Ordering::Relaxed) - looks;
            assert!(u64::from(looks) < QUIT_WITHIN.as_secs(), "{looks} looks");
            fake.kill_held.store(false, Ordering::SeqCst);
            stop.store(true, Ordering::Relaxed);
            driver.join().expect("the driver");
        }

        /// A refused driver that dials only after the last session left: the wait's thread stops
        /// its SteamVR, and the host is ready for the next ask.
        #[test]
        fn a_refused_driver_that_dials_late_ends_its_steamvr() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            let fake = steamvr::fake::Fake::new(steamvr::fake::Setup {
                owners: true,
                ..Default::default()
            });
            let host = VrHost::new(VrServer::bind(&path).expect("bind"), fake.clone());
            let host = Arc::new(host);
            held_run(&host, steamvr::Steamvr::processes(&*fake));
            let left = Instant::now();
            host.release(false);
            assert_eq!(kept(&host), (true, false, None), "no driver has dialled");
            let mut opts = vr_fake_driver::Options::new(path);
            opts.version = pf_vr::proto::VERSION - 1;
            let stop = opts.stop.clone();
            let driver = std::thread::spawn(move || vr_fake_driver::run(&opts).is_ok());
            // At the end of `KEEP_FOR` any run is stopped, refused or not.
            loop {
                let (owned, stopping, _) = kept(&host);
                assert!(left.elapsed() < KEEP_FOR, "the wait ran to its end");
                if !owned && !stopping {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(!fake.running(), "steamvr still runs");
            stop.store(true, Ordering::Relaxed);
            driver.join().expect("the driver");
        }

        /// Two VR asks with no session live: the first takes the slot, the second is busy and
        /// gives its claim back.
        #[test]
        fn a_second_ask_at_once_is_busy() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let host = host(VrServer::bind(&dir.path().join("vr.sock")).expect("bind"));
            let headset = VrHeadset {
                projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
                eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
                refresh_mhz: vec![90_000],
                peak_over_sdr_white: 1.0,
                gaze: false,
                strongest_shape: FLAT,
            };
            let mode = punktfunk_core::Mode {
                width: 128,
                height: 64,
                refresh_hz: 90,
                refresh_mhz: 0,
            };
            let clock = Arc::new(SessionClock::new());
            let holder = || VrHolder {
                identity: None,
                session: [0; 16],
                stop: Arc::default(),
                quit: Arc::default(),
            };
            let first = host.open(&headset, mode, &clock, holder());
            assert!(matches!(first, Ok(Some(_))), "the first ask");
            let second = host.open(&headset, mode, &clock, holder());
            assert!(second.is_err_and(|e| e.is::<VrHeld>()), "the second ask");
            assert_eq!(
                host.run.lock().unwrap().claims,
                1,
                "the first ask's claim alone"
            );
        }

        /// An encoder whose AUs echo the stamp of the frame they encode: `per` AUs of 80 bytes
        /// a frame, each byte the frame's stamp, in two chunks when `chunked`. The frame stamped
        /// `swallow` gives none.
        #[derive(Default)]
        struct Echo {
            out: VecDeque<crate::encode::AuChunk>,
            per: usize,
            chunked: bool,
            swallow: Option<u64>,
        }

        impl Echo {
            fn au(&mut self, pts_ns: u64) {
                let chunk = |first: bool, last: bool, len: usize| crate::encode::AuChunk {
                    data: vec![pts_ns as u8; len],
                    pts_ns,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                    first,
                    last,
                };
                if self.chunked {
                    self.out
                        .extend([chunk(true, false, 40), chunk(false, true, 40)]);
                } else {
                    self.out.push_back(chunk(true, true, 80));
                }
            }
        }

        impl Encoder for Echo {
            fn submit(&mut self, frame: &crate::capture::CapturedFrame) -> Result<()> {
                if self.swallow != Some(frame.pts_ns) {
                    for _ in 0..self.per.max(1) {
                        self.au(frame.pts_ns);
                    }
                }
                Ok(())
            }

            fn poll(&mut self) -> Result<Option<EncodedFrame>> {
                Ok(self.out.pop_front().map(|c| EncodedFrame {
                    data: c.data,
                    pts_ns: c.pts_ns,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }

            fn supports_chunked_poll(&self) -> bool {
                self.chunked
            }

            fn poll_chunk(&mut self) -> Result<Option<crate::encode::AuChunk>> {
                Ok(self.out.pop_front())
            }

            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }

        /// The stream loop of a VR session over `enc`, fed the frames stamped `frames`, each
        /// with its own pose, then drained as a clean end does. What it sent, in order.
        fn stream(enc: Echo, frames: &[u64]) -> Vec<super::super::super::send::SendMsg> {
            use super::super::super::send::SendThread;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut f = super::super::super::swap::tests::fake();
            let (tx, rx) = std::sync::mpsc::sync_channel(256);
            f.st.send = SendThread::new(Arc::new(tx), std::thread::spawn(|| {}));
            f.st.facts.streamed_wire = enc.chunked;
            f.st.live.enc = Box::new(enc);
            f.st.clock.inflight.clear();
            f.st.vr = Some(session(dir.path()));
            for &n in frames {
                f.st.live.frame.pts_ns = n;
                f.st.vr.as_mut().expect("the vr session").held = Some(pose_of(n));
                let tick = super::super::super::state::Tick {
                    t_cap: Instant::now(),
                    cap_us: 0,
                    repeat: false,
                    measure: false,
                };
                let _ = f.st.encode_and_send(tick);
            }
            f.st.drain();
            rx.try_iter().collect()
        }

        /// Every whole AU `msgs` holds, as the frame its bytes name and the pose its trailer
        /// carries.
        fn whole_aus(
            msgs: &[super::super::super::send::SendMsg],
        ) -> Vec<(u64, Option<FrameTrailer>)> {
            use super::super::super::send::SendMsg;
            msgs.iter()
                .filter_map(|m| match m {
                    SendMsg::Frame(f) => Some(&f.data),
                    _ => None,
                })
                .map(|data| {
                    let (body, pose) = punktfunk_core::quic::v2::vr::split_trailer(data);
                    assert_eq!(body.len(), 80, "an AU's body is whole");
                    (u64::from(body[0]), pose)
                })
                .collect()
        }

        /// An encoder that swallows a frame never moves a later frame onto a neighbour's pose.
        #[test]
        fn a_swallowed_frame_moves_no_pose() {
            let enc = Echo {
                swallow: Some(5),
                ..Echo::default()
            };
            let aus = whole_aus(&stream(enc, &[1, 2, 3, 4, 5, 6, 7, 8]));
            let frames: Vec<u64> = aus.iter().map(|(n, _)| *n).collect();
            assert_eq!(frames, [1, 2, 3, 4, 6, 7, 8]);
            for (n, pose) in aus {
                assert_eq!(pose, Some(pose_of(n)), "frame {n}");
            }
        }

        /// Both AUs of one submitted frame carry that frame's pose.
        #[test]
        fn every_au_of_one_frame_carries_its_pose() {
            let enc = Echo {
                per: 2,
                ..Echo::default()
            };
            let aus = whole_aus(&stream(enc, &[1, 2, 3, 4]));
            assert!(aus.iter().filter(|(n, _)| *n == 1).count() == 2, "{aus:?}");
            for (n, pose) in aus {
                assert_eq!(pose, Some(pose_of(n)), "frame {n}");
            }
        }

        /// A streamed AU's trailer rides its last chunk alone: the first chunk leaves as
        /// encoded, and the body is whole once the trailer is cut off.
        #[test]
        fn a_streamed_au_ends_its_last_chunk_in_the_trailer() {
            use super::super::super::send::SendMsg;
            let enc = Echo {
                chunked: true,
                ..Echo::default()
            };
            let msgs = stream(enc, &[1, 2, 3]);
            let chunks: Vec<_> = msgs
                .iter()
                .map(|m| match m {
                    SendMsg::Chunk(c) => c,
                    _ => panic!("a streamed AU leaves in chunks"),
                })
                .collect();
            assert_eq!(chunks.len(), 6);
            for pair in chunks.chunks(2) {
                let (first, last) = (pair[0], pair[1]);
                assert!(first.first && !first.last && last.last);
                let n = u64::from(first.data[0]);
                assert_eq!(first.data, vec![n as u8; 40], "the first chunk as encoded");
                let au = [&first.data[..], &last.data[..]].concat();
                let (body, pose) = punktfunk_core::quic::v2::vr::split_trailer(&au);
                assert_eq!((body, pose), (&[n as u8; 80][..], Some(pose_of(n))));
            }
        }

        /// The AUs a clean end drains carry their frames' poses too.
        #[test]
        fn a_drained_au_carries_its_pose() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut f = super::super::super::swap::tests::fake();
            let (tx, rx) = std::sync::mpsc::sync_channel(8);
            f.st.send =
                super::super::super::send::SendThread::new(Arc::new(tx), std::thread::spawn(|| {}));
            let mut enc = Echo::default();
            enc.au(9);
            f.st.live.enc = Box::new(enc);
            f.st.clock.inflight = [(0, 0, false)].into();
            let mut vr = session(dir.path());
            vr.held = Some(pose_of(9));
            vr.submitted(9);
            f.st.vr = Some(vr);
            f.st.drain();
            let msgs: Vec<_> = rx.try_iter().collect();
            assert_eq!(whole_aus(&msgs), [(9, Some(pose_of(9)))]);
        }

        /// An eviction raises the stop before it ends the source: the loss the stream then reads
        /// ends the session cleanly, as a stop does, not as an error.
        #[test]
        fn a_stopped_sessions_capture_loss_ends_it_cleanly() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut f = super::super::super::swap::tests::fake();
            f.st.vr = Some(session(dir.path()));
            f.st.facts.life.end(crate::events::SessionEndReason::Stolen);
            let lost =
                f.st.on_capture_lost(anyhow::anyhow!("the vr session ended"));
            assert!(matches!(lost, Ok(false)), "{lost:?}");
        }

        /// A reconnect from the session's own client stops it, ends it on the driver and frees
        /// the slot at once; another client, or an anonymous one, stops nothing. The stopped
        /// session opens no source again.
        #[test]
        fn only_the_holders_own_client_preempts_it() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let vr = session(dir.path());
            let (me, session_id) = (Some([7; 32]), [3; 16]);
            *vr.host.holder.lock().unwrap() = Some(VrHolder {
                identity: me,
                session: session_id,
                stop: vr.stop.clone(),
                quit: Arc::default(),
            });
            let host = vr.host.clone();
            assert!(!host.preempt(Some([8; 32]), Some(session_id)));
            assert!(!host.preempt(None, None));
            assert!(host.held().is_some() && !vr.stop.load(Ordering::SeqCst));
            assert!(host.preempt(me, None), "its own client");
            assert!(vr.stop.load(Ordering::SeqCst) && host.held().is_none());
            let source = vr.source.as_ref().expect("the session's source");
            assert!(!source.is_alive(), "its session on the driver ended");
            let again = host.reopen(&vr.stop, vr.spec.clone());
            assert!(again.is_err(), "an evicted session opened a source");
        }

        /// A steal's evicted session holds nothing of the next one: its late drop leaves the
        /// next session's slot, source and claim, and its poses never reach the plane.
        #[test]
        fn an_evicted_session_leaves_the_next_one_alone() {
            use pf_vr::proto::driver::DriverLink;
            use pf_vr::proto::msg::FormatModifier;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            let host = host(VrServer::bind(&path).expect("bind the vr socket"));
            let link = DriverLink::connect(&path, &[FormatModifier::new(pf_vr::proto::XB24, 0)])
                .expect("a driver connects");
            let headset = VrHeadset {
                projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
                eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
                refresh_mhz: vec![90_000],
                peak_over_sdr_white: 1.0,
                gaze: false,
                strongest_shape: FLAT,
            };
            let open = |stop: &Arc<AtomicBool>| {
                let holder = VrHolder {
                    identity: None,
                    session: [0; 16],
                    stop: stop.clone(),
                    quit: Arc::default(),
                };
                let mode = punktfunk_core::Mode::exact(128, 64, 90_000);
                let clock = Arc::new(SessionClock::new());
                let opened = host.open(&headset, mode, &clock, holder);
                opened.expect("the slot is free").expect("a vr session").1
            };
            let (old_stop, new_stop) = (Arc::default(), Arc::default());
            let old = open(&old_stop);
            let mut old_poses = old.poses();
            host.effects.set(pad::GAME, Hand::Right, [1; 11]);
            host.steal(&old_stop);
            assert_eq!(
                host.effects.now()[1],
                [0; 11],
                "gone with the evicted session"
            );
            let new = open(&new_stop);
            new.poses().take(1, head_at(1.0));
            old_poses.take(2, head_at(2.0));
            host.effects.set(TEST, Hand::Left, [1; 11]);
            drop(old);
            assert_eq!(host.effects.now()[0], [1; 11], "the next session's effect");
            let held = host.held().is_some_and(|s| Arc::ptr_eq(&s, &new_stop));
            assert!(held, "the next session holds the slot");
            let source = new.source.as_ref().expect("the next session's source");
            assert!(source.is_alive(), "the next session's source lives");
            assert_eq!(
                host.run.lock().unwrap().claims,
                1,
                "the next session's claim"
            );
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.head.position[0], 1.0, "the evicted session's pose");
            host.effects.set(pad::GAME, Hand::Right, [1; 11]);
            drop(new);
            assert_eq!(host.effects.now(), [[0; 11]; 2], "gone with its session");
        }

        /// What a session's output task sends: while the session holds the slot and the grant and
        /// the client shows a controller, and one silence when it loses either. The effect stays
        /// with the host, so it is back with the grant and in the next session's first output.
        #[tokio::test(start_paused = true)]
        async fn the_output_lives_with_the_slot_and_the_grant() {
            use crate::native::link::DatagramSend;
            use pf_vr::proto::msg::device;
            use punktfunk_core::quic::v2::vr::Output;
            use punktfunk_core::quic::GRANT_GAMEPAD;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let host = host(VrServer::bind(&dir.path().join("vr.sock")).expect("bind"));
            let grants = Arc::new(AtomicU32::new(GRANT_GAMEPAD));
            let start = |stop: &Arc<AtomicBool>, shown: &watch::Sender<[bool; 2]>| {
                *host.holder.lock().unwrap() = Some(VrHolder {
                    identity: None,
                    session: [0; 16],
                    stop: stop.clone(),
                    quit: Arc::default(),
                });
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                let send = move |d: Vec<u8>| match tx.send(d) {
                    Ok(()) => DatagramSend::Sent,
                    Err(_) => DatagramSend::Unavailable,
                };
                let (stop, shown) = (stop.clone(), shown.subscribe());
                let task =
                    tokio::spawn(output::run(host.clone(), stop, send, grants.clone(), shown));
                (task, rx)
            };
            type Sent = tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>;
            /// The right hand of the next datagram that `wanted` takes: its strength and effect.
            async fn next(rx: &mut Sent, wanted: impl Fn(f32, output::Effect) -> bool) {
                let found = async {
                    while let Some(d) = rx.recv().await {
                        let hand = Output::decode(&d).expect("a VR output").1.hands[1];
                        let hand = hand.expect("the right hand");
                        if wanted(hand.amplitude, hand.trigger_effect) {
                            return;
                        }
                    }
                    panic!("the task ended without it");
                };
                let in_time = tokio::time::timeout(Duration::from_secs(5), found).await;
                in_time.expect("the output changes");
            }
            /// Nothing more leaves for longer than a refresh. What left before is dropped.
            async fn quiet(rx: &mut Sent) {
                let more = async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    while rx.try_recv().is_ok() {}
                    let wait = Duration::from_millis(400);
                    tokio::time::timeout(wait, rx.recv()).await
                };
                assert!(!matches!(more.await, Ok(Some(_))), "a datagram left");
            }
            /// The task ends by itself, and a test that waits for one that stays on fails.
            async fn ends(task: tokio::task::JoinHandle<()>, why: &str) {
                let ended = tokio::time::timeout(Duration::from_secs(5), task).await;
                ended.expect(why).expect("the task does not panic");
            }
            const STIFF: output::Effect = [1; 11];
            const NONE: output::Effect = [0; 11];
            let buzz = Haptic {
                device: device::RIGHT,
                frequency_hz: 160.0,
                amplitude: 0.5,
                duration_s: 10.0,
            };
            let (stop, shown) = (Arc::default(), watch::Sender::new([false; 2]));
            let (task, mut rx) = start(&stop, &shown);
            host.server.vibrate(buzz);
            quiet(&mut rx).await;
            shown.send_replace([false, true]);
            next(&mut rx, |a, e| (a, e) == (0.5, NONE)).await;
            host.effects.set("one", Hand::Right, STIFF);
            next(&mut rx, |a, e| (a, e) == (0.5, STIFF)).await;

            // Nothing wakes the task here: it reads the mask with each refresh.
            grants.store(!GRANT_GAMEPAD, Ordering::Relaxed);
            next(&mut rx, |a, e| (a, e) == (0.0, NONE)).await;
            host.server.vibrate(buzz);
            quiet(&mut rx).await;
            grants.store(GRANT_GAMEPAD, Ordering::Relaxed);
            host.effects.wake();
            next(&mut rx, |a, e| (a, e) == (0.0, STIFF)).await;
            // Past the last copy, so nothing but the pulse is due. The clock stands still while
            // the task has something to do.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let asked = tokio::time::Instant::now();
            host.server.vibrate(buzz);
            next(&mut rx, |a, e| (a, e) == (0.5, STIFF)).await;
            assert_eq!(asked.elapsed(), Duration::ZERO, "a pulse leaves at once");

            host.steal(&stop);
            next(&mut rx, |a, e| (a, e) == (0.0, NONE)).await;
            ends(task, "the task ends with the slot").await;
            assert!(rx.recv().await.is_none(), "nothing after the silence");

            let stop = Arc::default();
            let (task, mut rx) = start(&stop, &shown);
            next(&mut rx, |a, e| (a, e) == (0.0, STIFF)).await;
            drop(shown);
            ends(task, "the task ends with the connection's reader").await;
        }

        /// The development command's effect ends when its time is up, by `off` and with the
        /// session, and none is kept without one. A newer one is not ended by the older's time.
        #[tokio::test(start_paused = true)]
        async fn a_test_effect_ends_by_itself() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let host = host(VrServer::bind(&dir.path().join("vr.sock")).expect("bind"));
            const STIFF: output::Effect = [1; 11];
            const NONE: output::Effect = [0; 11];
            let play = |ms| host.test_effect(&[Hand::Right], STIFF, Duration::from_millis(ms));
            let wait = |ms| tokio::time::sleep(Duration::from_millis(ms));
            assert!(!play(100), "no session");
            assert_eq!(host.effects.now(), [NONE; 2]);
            let stop = Arc::new(AtomicBool::new(false));
            *host.holder.lock().unwrap() = Some(VrHolder {
                identity: None,
                session: [0; 16],
                stop: stop.clone(),
                quit: Arc::default(),
            });
            assert!(play(100));
            wait(50).await;
            assert!(play(100), "a newer one");
            wait(99).await;
            assert_eq!(host.effects.now(), [NONE, STIFF], "past the older's time");
            wait(2).await;
            assert_eq!(host.effects.now(), [NONE; 2], "its time is up");
            assert!(play(60_000));
            host.test_off();
            assert_eq!(host.effects.now(), [NONE; 2], "off");
            assert!(play(60_000));
            host.effects.set("another", Hand::Left, STIFF);
            host.steal(&stop);
            assert_eq!(host.effects.now(), [STIFF, NONE], "with the session");
        }

        /// An effect of no length ends too: its time starts when it is set. The calls and the ends
        /// run on different threads here, as they do in the host.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_test_effect_of_no_length_ends() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let host = host(VrServer::bind(&dir.path().join("vr.sock")).expect("bind"));
            *host.holder.lock().unwrap() = Some(VrHolder {
                identity: None,
                session: [0; 16],
                stop: Arc::default(),
                quit: Arc::default(),
            });
            for call in 0..5_000 {
                assert!(host.test_effect(&[Hand::Right], [1; 11], Duration::ZERO));
                let ended = async {
                    while host.effects.now() != [[0; 11]; 2] {
                        tokio::task::yield_now().await;
                    }
                };
                let in_time = tokio::time::timeout(Duration::from_secs(60), ended).await;
                assert!(in_time.is_ok(), "call {call} stays");
            }
        }

        /// The driver reads nothing of the session before: a new one starts with no body in the
        /// plane, until its own client sends one.
        #[test]
        fn a_new_session_starts_with_no_controller_and_no_button() {
            use pf_vr::proto::driver::DriverLink;
            use pf_vr::proto::msg::FormatModifier;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            let host = host(VrServer::bind(&path).expect("bind the vr socket"));
            let link = DriverLink::connect(&path, &[FormatModifier::new(pf_vr::proto::XB24, 0)])
                .expect("a driver connects");
            let headset = VrHeadset {
                projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
                eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
                refresh_mhz: vec![90_000],
                peak_over_sdr_white: 1.0,
                gaze: false,
                strongest_shape: FLAT,
            };
            let open = || {
                let holder = VrHolder {
                    identity: None,
                    session: [0; 16],
                    stop: Arc::default(),
                    quit: Arc::default(),
                };
                let mode = punktfunk_core::Mode::exact(128, 64, 90_000);
                let opened = host.open(&headset, mode, &Arc::new(SessionClock::new()), holder);
                opened.expect("the slot is free").expect("a vr session").1
            };
            let plane = || link.pose_reader().read().expect("the plane holds a sample");
            let held = State {
                hands: [2.0, 3.0].map(|seed| Some(body(seed))),
                controllers: [2.0, 3.0].map(|seed| Some(hand(seed, None))),
                ..head_at(1.0)
            };
            let first = open();
            first.poses().take(9, held);
            let left = plane().left.edges;
            assert!(left.held(2), "a button is held as the client leaves");
            drop(first);
            let second = open();
            assert_eq!(plane(), plane::PoseSample::default());
            second.poses().take(1, held);
            assert_eq!(plane().left_hand.position, [2.0, 2.1, 2.2]);
        }
    }
}

/// No VR driver off Linux: nothing here can be made.
#[cfg(not(target_os = "linux"))]
mod none {
    use super::*;
    use punktfunk_core::input::InputEvent;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    pub(crate) enum VrHost {}
    pub(in crate::native) enum VrSession {}
    pub(in crate::native) enum VrPoses {}
    pub(in crate::native) enum VrPadFeel {}

    #[cfg_attr(windows, allow(dead_code, reason = "the signal handler is Unix only"))]
    pub(crate) fn stop_on_exit() {}

    #[cfg_attr(windows, allow(dead_code, reason = "the signal handler is Unix only"))]
    pub(crate) fn stop_launching() {}

    impl VrHost {
        pub(in crate::native) fn start(_gate: bool) -> Option<Arc<VrHost>> {
            None
        }

        pub(in crate::native) fn offered(&self) -> bool {
            match *self {}
        }

        pub(in crate::native) fn offer(&self) -> Arc<AtomicBool> {
            match *self {}
        }

        pub(in crate::native) fn refusal(&self) -> Option<VrRefusal> {
            match *self {}
        }

        pub(in crate::native) fn open(
            self: &Arc<Self>,
            _headset: &punktfunk_core::quic::v2::vr::VrHeadset,
            _mode: punktfunk_core::Mode,
            _clock: &Arc<punktfunk_core::quic::v2::clock::SessionClock>,
            _holder: VrHolder,
        ) -> anyhow::Result<Option<(punktfunk_core::quic::v2::vr::VrAnswer, VrSession)>> {
            match **self {}
        }

        pub(in crate::native) fn held(&self) -> Option<Arc<AtomicBool>> {
            match *self {}
        }

        pub(in crate::native) fn preempt(
            &self,
            _identity: Option<[u8; 32]>,
            _resume: Option<[u8; 16]>,
        ) -> bool {
            match *self {}
        }

        pub(in crate::native) fn steal(&self, _live: &Arc<AtomicBool>) {
            match *self {}
        }
    }

    impl VrSession {
        pub(in crate::native) fn tell_of_games(&self, _told: crate::gamelease::OutcomeTx) {
            match *self {}
        }

        pub(in crate::native) fn look_for_flat_games(&self, _told: crate::gamelease::OutcomeTx) {
            match *self {}
        }

        pub(in crate::native) fn show_on_host(&self, _told: crate::gamelease::OutcomeTx) {
            match *self {}
        }

        pub(in crate::native::stream) fn room_screen_shows(&self, _wanted: bool) -> bool {
            match *self {}
        }

        pub(in crate::native::stream) fn size_kept_display(&mut self, _room: punktfunk_core::Mode) {
            match *self {}
        }

        pub(in crate::native::stream) fn desk(&self) -> super::super::screens::Desk {
            match *self {}
        }

        pub(in crate::native) fn poses(&self) -> VrPoses {
            match *self {}
        }

        pub(in crate::native::stream) fn start(
            &mut self,
            _req: &BuildRequest,
            _stopping: impl Fn() -> bool,
        ) -> anyhow::Result<Pipeline> {
            match *self {}
        }

        pub(in crate::native::stream) fn on_frame(
            &mut self,
            _frame: &crate::capture::CapturedFrame,
            _last: Option<crate::capture::CapturedFrame>,
        ) {
            match *self {}
        }

        pub(in crate::native::stream) fn opening(&self) -> bool {
            match *self {}
        }

        pub(in crate::native::stream) fn submitted(&mut self, _pts_ns: u64) {
            match *self {}
        }

        pub(in crate::native::stream) fn seal(&mut self, _au: &mut Vec<u8>, _pts_ns: u64) {
            match *self {}
        }
    }

    impl VrPoses {
        pub(in crate::native) fn send_output(
            &self,
            _conn: crate::native::link::SessionLink,
            _grants: Arc<std::sync::atomic::AtomicU32>,
        ) {
            match *self {}
        }

        pub(in crate::native) fn gamepad(
            &mut self,
            _chosen: punktfunk_core::config::GamepadPref,
        ) -> VrPadFeel {
            match *self {}
        }

        pub(in crate::native) fn heard(&mut self, _ev: &InputEvent) {
            match *self {}
        }

        pub(in crate::native) fn take(
            &mut self,
            _seq: u32,
            _s: punktfunk_core::quic::v2::vr::State,
        ) -> Vec<InputEvent> {
            match *self {}
        }
    }

    impl VrPadFeel {
        pub(in crate::native) fn rumble(&self, _pad: u16, _low: u16, _high: u16) -> bool {
            match *self {}
        }

        pub(in crate::native) fn output(&self, _h: &punktfunk_core::quic::HidOutput) -> bool {
            match *self {}
        }
    }

    impl super::super::state::StreamState {
        pub(in crate::native::stream) fn on_vr_lost(
            &mut self,
            _e: anyhow::Error,
        ) -> anyhow::Result<()> {
            anyhow::bail!("no vr source off linux")
        }

        pub(in crate::native::stream) fn follow_vr_range(&mut self) -> anyhow::Result<bool> {
            anyhow::bail!("no vr source off linux")
        }

        pub(in crate::native::stream) fn leave_vr_range(
            &mut self,
            _e: &anyhow::Error,
        ) -> anyhow::Result<bool> {
            Ok(false)
        }
    }
}
