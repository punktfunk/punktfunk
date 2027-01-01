//! Screens past the first: a display, capture and encoder each, on a video stream of its own.
//!
//! The first screen is [`StreamState`](super::state::StreamState)'s whole loop: recovery,
//! pacing, cursor forwarding, the game. Each further screen is one thread running the session's
//! plan with the pointer drawn into its picture, framed for the client's view of it, and sending
//! whole access units into the session's one send thread under its own stream id, epoch and frame
//! index. It encodes at its share of the session's budget. Its recovery and its waits are the
//! steps every encode loop shares ([`crate::encode_recovery`], [`crate::send_pacing`]).
//! [`ScreenSet`] follows the client's `Screens` and tells it what was built.
//!
//! A VR session's further screen is the room screen: it shows the desktop session's own picture
//! ([`ScreenBase::desk`]), makes no display, and runs only while a flat game does.

use super::pause::{Paused, PAUSED_TURN};
#[cfg(target_os = "linux")]
use super::pipeline::reattach_pipeline;
use super::pipeline::{build_pipeline_with_retry, open_video, plan_for, BuildRequest, Pipeline};
use super::send::{AuMeta, FrameMsg, SendMsg};
use super::*;
use crate::encode_recovery::{
    count_capture_loss, grab_frame, keyframe_coalesce_window, rebuild_after_capture_loss,
    run_parked_stage, CaptureLossRebuild, EncoderWatchdog, KeyframeGate, RebuildBudget, SourceAsks,
};
use crate::native::bitrate::{EncDerive, SHARE_ALL};
use crate::native::geometry::Picture;
use crate::native::wiring::{ScreenTell, ScreenWire};
use crate::vdisplay::client_screens::{self, ScreenAsk};
use punktfunk_core::quic::v2::msg::{Screen, StreamConfig, SCREENS_MAX};
use std::sync::atomic::AtomicU16;

/// Builds of further screens start this far apart and after the first screen's: a compositor
/// that adds two outputs at once can fail both (Mutter's monitor rebuild).
const BUILD_SPACING: std::time::Duration = std::time::Duration::from_millis(1500);

/// Place the display of a client's screen from the screens the client last named
/// ([`client_screens::note`]): the create arranged a new display, so only a screen the client
/// `moved` is arranged again here, by the registry. Answers where the registry has display
/// `display_gen` now, in desktop units, and the origin for an output with no generation.
fn place(
    vd: &mut dyn crate::vdisplay::VirtualDisplay,
    display_gen: Option<u64>,
    moved: bool,
) -> (i32, i32) {
    if moved {
        crate::vdisplay::registry::arrange(vd, display_gen);
    }
    let display = |generation| {
        let snap = crate::vdisplay::registry::snapshot();
        snap.displays
            .iter()
            .find(|d| d.slot == generation)
            .map(|d| d.position)
    };
    display_gen.and_then(display).unwrap_or((0, 0))
}

/// Note the screens `list` names for device `fp`, screen 0 first, for the arrangement of its
/// displays. A list without screen 0 forgets the device's screen list.
pub(super) fn note_screens(fp: [u8; 32], list: &[Screen]) {
    let first = list.iter().find(|s| s.index == 0);
    client_screens::note(fp, &screen_asks(first, list));
}

/// Opens the desktop session's picture for the room screen; `None` while there is none to take.
pub(super) type Desk =
    Arc<dyn Fn() -> Option<Box<dyn crate::vdisplay::VirtualDisplay>> + Send + Sync>;

/// The index of a VR session's one further screen.
const ROOM_SCREEN: u8 = 1;

/// The mode of the room screen that a VR session's client asks for in `asked`, at the rate of the
/// session's own `mode` at most. `None` when it asks for none that `encoder` takes as `codec`.
pub(super) fn room_mode(
    asked: &[Screen],
    mode: punktfunk_core::Mode,
    encoder: &crate::encode::Resolved,
    codec: crate::encode::Codec,
) -> Option<punktfunk_core::Mode> {
    let room = asked.iter().find(|s| s.index == ROOM_SCREEN)?;
    screen_fits(room, encoder, codec).then(|| rate_capped(room.mode, mode.refresh_hz))
}

/// `mode` at `hz` at most.
fn rate_capped(mode: punktfunk_core::Mode, hz: u32) -> punktfunk_core::Mode {
    if mode.refresh_hz > hz {
        mode.at_millihz(hz * 1000)
    } else {
        mode
    }
}

/// How long the room screen waits before it looks for the desk's picture again, and before it
/// builds again after a picture that ended or did not come.
const DESK_AGAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// What every screen loop of a session starts from.
#[derive(Clone)]
pub(super) struct ScreenBase {
    /// What the handshake settled: the encode resolution every screen opens on, and the
    /// `PUNKTFUNK_PYROWAVE_MAX_MBPS` cap.
    pub(super) terms: Arc<super::super::handshake::SessionTerms>,
    pub(super) compositor: crate::vdisplay::Compositor,
    /// The session's plane, as its log lines name it.
    pub(super) plane: crate::events::Plane,
    /// The first screen's display request; each screen swaps in its own identity.
    pub(super) params: crate::vdisplay::SessionParams,
    pub(super) plan: crate::session_plan::SessionPlan,
    pub(super) bit_depth: u8,
    /// The first screen's refresh rate: a PyroWave frame's head parity is per frame.
    pub(super) hz: u32,
    pub(super) fec_target: Arc<AtomicU8>,
    /// The session's wire budget, kbps: every screen encodes at its share of it.
    pub(super) live_bitrate: Arc<AtomicU32>,
    pub(super) send: Arc<std::sync::mpsc::SyncSender<SendMsg>>,
    pub(super) tell: tokio::sync::mpsc::UnboundedSender<ScreenTell>,
    pub(super) wire: Arc<ScreenWire>,
    pub(super) counters: Arc<crate::session_status::SessionCounters>,
    pub(super) life: crate::lifecycle::Lifecycle,
    /// A VR session's: every further screen shows this picture. `None` gives each a display.
    pub(super) desk: Option<Desk>,
}

/// Where a screen slot's stream stands across the loops that run it: the epoch and frame index
/// the next loop starts at. A restarted screen continues them, so a late datagram of the loop
/// before cannot leave the client's lane ahead of the new one.
#[derive(Default)]
struct ScreenSeq {
    epoch: std::sync::atomic::AtomicU8,
    au_seq: std::sync::atomic::AtomicU32,
}

/// One further screen's loop, as the set holds it.
struct ScreenHandle {
    ask: Screen,
    share: Arc<AtomicU16>,
    stop: Arc<AtomicBool>,
    /// The client's record of a screen it moved, until the loop places the display again.
    moved: Arc<std::sync::Mutex<Option<Screen>>>,
    /// What the loop built; `None` before it has, and after it gave up.
    built: Arc<std::sync::Mutex<Option<Screen>>>,
    /// The picture the loop's last build encodes; `None` before its first, and while a room
    /// screen has no picture.
    encodes: Arc<std::sync::Mutex<Option<Picture>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ScreenHandle {
    fn built(&self) -> Option<Screen> {
        *self.built.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The picture the split prices this screen at, what its build encodes or else its ask, and
    /// whether the first screen gives up its share for it. The room screen takes a share only
    /// once it encodes: there may be no desk to show.
    fn priced(&self, base: &ScreenBase) -> (punktfunk_core::Mode, bool) {
        let encodes = *self.encodes.lock().unwrap_or_else(|e| e.into_inner());
        let picture = encodes.unwrap_or_else(|| screen_intent(&self.ask, base).picture());
        (picture.mode(), base.desk.is_none() || encodes.is_some())
    }

    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Join the loop if its thread has ended; `true` then.
    fn reap(&mut self) -> bool {
        match self.thread.take_if(|t| t.is_finished()) {
            Some(t) => {
                let _ = t.join();
                true
            }
            None => false,
        }
    }
}

/// What one client list asks of the further screens' loops.
#[derive(Debug, PartialEq)]
struct ScreenPlan {
    /// The client's screen 0 record, when the list names one.
    first: Option<Screen>,
    /// The running loops to stop, by index.
    stop: Vec<u8>,
    /// The screens to start, outward from screen 0 ([`client_screens::screen_order`]).
    start: Vec<Screen>,
    /// The screens whose index still has a loop ending: each starts once that loop has.
    wait: Vec<Screen>,
}

/// The screens past the first a session runs, following the client's `Screens`.
pub(super) struct ScreenSet {
    /// `None` once [`Self::shutdown`] ran: the send thread must not outlive its last sender.
    base: Option<ScreenBase>,
    rx: std::sync::mpsc::Receiver<Vec<Screen>>,
    loops: Vec<ScreenHandle>,
    /// Stopped loops whose thread has not ended: a build in flight runs for seconds, and the
    /// first screen's tick does not wait for it.
    retiring: Vec<ScreenHandle>,
    /// The client's screens not running: each waits for its index's retiring loop, as two loops
    /// never hold one display identity or stream, or for what [`Self::held`] waits for.
    pending: Vec<Screen>,
    /// The room screen may show now ([`Self::show`]).
    shows: bool,
    /// The client's screen 0 record, for its position and primary flag.
    first: Screen,
    /// What the first screen's encoder took its picture to at the last poll.
    first_picture: Option<Picture>,
    /// The further screens' pictures the last split priced.
    priced: Vec<(punktfunk_core::Mode, bool)>,
    /// The layout last told.
    told: Vec<Screen>,
    /// When the next build may start ([`BUILD_SPACING`]).
    next_build: std::time::Instant,
    /// Per screen index.
    seqs: [Arc<ScreenSeq>; SCREENS_MAX],
}

impl ScreenSet {
    /// The set for a session that negotiated screens, building those `asked` names past the first.
    pub(super) fn new(
        base: ScreenBase,
        rx: std::sync::mpsc::Receiver<Vec<Screen>>,
        asked: Vec<Screen>,
    ) -> Self {
        let first = asked
            .iter()
            .find(|s| s.index == 0)
            .copied()
            .unwrap_or_default();
        let mut set = ScreenSet {
            base: Some(base),
            rx,
            loops: Vec::new(),
            retiring: Vec::new(),
            pending: Vec::new(),
            shows: false,
            first,
            first_picture: None,
            priced: Vec::new(),
            told: Vec::new(),
            next_build: std::time::Instant::now() + BUILD_SPACING,
            seqs: Default::default(),
        };
        set.apply(asked);
        set
    }

    /// Each turn of the first screen's loop: the client's newest list, ended loops, the starts
    /// they held back, the layout when it moved or the client asked. `first_mode` is what the
    /// first screen delivers now, and `first_picture` the size its encoder takes that to. Never
    /// waits on a loop.
    pub(super) fn poll(&mut self, first_mode: punktfunk_core::Mode, first_picture: Picture) {
        // Shares go by the pixels each screen encodes, so a first picture that is new or changed
        // size moves them as a screen joining or leaving does.
        let first_moved = self.first_picture.replace(first_picture) != Some(first_picture);
        let mut newest = None;
        while let Ok(list) = self.rx.try_recv() {
            newest = Some(list);
        }
        let asked = newest.is_some();
        if let Some(list) = newest {
            self.apply(list);
        }
        let before = self.loops.len();
        self.loops.retain_mut(|h| !h.reap());
        let retiring = self.retiring.len();
        self.retiring.retain_mut(|h| !h.reap());
        if self.retiring.len() != retiring && !self.pending.is_empty() {
            self.apply(self.asks());
        }
        if self.loops.len() != before || first_moved || self.pictures() != self.priced {
            self.reshare();
        }
        self.tell_layout(first_mode, asked);
    }

    /// What `want` asks of the loops `running`: a further screen that `encoder` takes as `codec`,
    /// the first of its index in the list, keeps the loop at its index, mode and view or starts
    /// one; every other loop stops. A start waits while its index has a loop `retiring` or
    /// stopping. Starts go outward from screen 0, so each screen's neighbour toward it stands
    /// first.
    fn plan(
        want: &[Screen],
        running: &[Screen],
        retiring: &[u8],
        encoder: &crate::encode::Resolved,
        codec: crate::encode::Codec,
    ) -> ScreenPlan {
        let mut fits: Vec<Screen> = Vec::new();
        for s in want {
            if screen_fits(s, encoder, codec) && !fits.iter().any(|w| w.index == s.index) {
                fits.push(*s);
            }
        }
        // A screen's display is built for its mode, view and panel: a change to any rebuilds it.
        let same = |a: &Screen, b: &Screen| {
            (a.index, a.mode, a.view, a.panel_mm) == (b.index, b.mode, b.view, b.panel_mm)
        };
        let stop: Vec<u8> = running
            .iter()
            .filter(|r| !fits.iter().any(|w| same(w, r)))
            .map(|r| r.index)
            .collect();
        let (wait, mut start): (Vec<Screen>, Vec<Screen>) = fits
            .into_iter()
            .filter(|w| !running.iter().any(|r| same(r, w)))
            .partition(|w| retiring.contains(&w.index) || stop.contains(&w.index));
        let first = want.iter().find(|s| s.index == 0).copied();
        let asks = screen_asks(first.as_ref(), want);
        let order = client_screens::screen_order(&asks);
        start.sort_by_key(|w| order.iter().position(|&i| asks[i].index == w.index));
        ScreenPlan {
            first,
            stop,
            start,
            wait,
        }
    }

    /// Whether every further screen waits: in a VR session while the room screen may not show,
    /// else on the game's one output (gamescope), until [`Self::rebase`] onto a desktop.
    fn held(&self, base: &ScreenBase) -> bool {
        match base.desk {
            Some(_) => !self.shows,
            None => base.compositor.output().is_the_game(),
        }
    }

    /// Whether the client asks for a further screen, running or waiting.
    pub(super) fn wanted(&self) -> bool {
        !(self.loops.is_empty() && self.pending.is_empty())
    }

    /// Let the room screen show, or not. A change starts what the client asked for, or stops it
    /// and keeps the ask.
    pub(super) fn show(&mut self, on: bool) {
        if self.shows != on {
            self.shows = on;
            self.apply(self.asks());
        }
    }

    /// Run exactly the screens `list` names past the first, as [`Self::plan`] says, each at the
    /// view its own [`screen_intent`] keeps. A stopped loop retires: [`Self::poll`] reaps it once
    /// its thread ends. A kept loop takes the list's record, and places its display again when
    /// the client moved it against the first. While the set is [`Self::held`] every start waits in
    /// `pending`, and a running room screen stops and waits there too. The room screen runs at the
    /// first screen's refresh rate at most.
    fn apply(&mut self, list: Vec<Screen>) {
        let Some(base) = self.base.clone() else {
            return;
        };
        let (encoder, codec) = (&base.terms.encoder, base.plan.codec);
        let list: Vec<Screen> = list
            .into_iter()
            .filter(|s| base.desk.is_none() || s.index <= ROOM_SCREEN)
            .map(|mut s| {
                if base.desk.is_some() {
                    s.mode = rate_capped(s.mode, base.hz);
                }
                Screen {
                    view: screen_intent(&s, &base).view(),
                    ..s
                }
            })
            .collect();
        let running: Vec<Screen> = self.loops.iter().map(|h| h.ask).collect();
        let retiring: Vec<u8> = self.retiring.iter().map(|h| h.ask.index).collect();
        let mut plan = Self::plan(&list, &running, &retiring, encoder, codec);
        if self.held(&base) {
            if base.desk.is_some() {
                // The running room screen stops too, and waits with its ask.
                plan = Self::plan(&list, &[], &retiring, encoder, codec);
                plan.stop = running.iter().map(|r| r.index).collect();
            }
            plan.wait.append(&mut plan.start);
        }
        let was = self.first;
        if let Some(first) = plan.first {
            self.first = first;
        }
        let asks = screen_asks(Some(&self.first), &list);
        // The room screen makes no display to arrange.
        if let Some(fp) = base.params.client_fp.filter(|_| base.desk.is_none()) {
            client_screens::note(fp, &asks);
        }
        let (stopped, kept) = std::mem::take(&mut self.loops)
            .into_iter()
            .partition::<Vec<_>, _>(|h| plan.stop.contains(&h.ask.index));
        self.loops = kept;
        for h in &stopped {
            // A loop configures its stream under this lock: before this stop, or not at all.
            let _built = h.built.lock().unwrap_or_else(|e| e.into_inner());
            h.stop.store(true, Ordering::SeqCst);
        }
        self.retiring.extend(stopped);
        let from = |s: &Screen, f: &Screen| (s.x.wrapping_sub(f.x), s.y.wrapping_sub(f.y));
        for h in &mut self.loops {
            let same =
                |w: &&Screen| (w.index, w.mode, w.view) == (h.ask.index, h.ask.mode, h.ask.view);
            let Some(&now) = list.iter().find(same) else {
                continue;
            };
            if base.desk.is_none() && from(&now, &self.first) != from(&h.ask, &was) {
                *h.moved.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
            }
            h.ask = now;
        }
        self.pending = plan.wait;
        for w in plan.start {
            self.start(&base, w);
        }
        self.reshare();
    }

    /// The client's list as the set holds it: the first record, then each further screen
    /// running or waiting.
    fn asks(&self) -> Vec<Screen> {
        std::iter::once(self.first)
            .chain(self.loops.iter().map(|h| h.ask))
            .chain(self.pending.iter().copied())
            .collect()
    }

    /// Spawn screen `w`'s loop, its build [`BUILD_SPACING`] after the last one that started.
    fn start(&mut self, base: &ScreenBase, w: Screen) {
        let not_before = self.next_build.max(std::time::Instant::now());
        let handle = ScreenHandle {
            ask: w,
            share: Arc::new(AtomicU16::new(SHARE_ALL / 2)),
            stop: Arc::new(AtomicBool::new(false)),
            moved: Arc::default(),
            built: Arc::default(),
            encodes: Arc::default(),
            thread: None,
        };
        let run = ScreenRun {
            index: w.index,
            stream: punktfunk_core::packet::screen_stream(w.index),
            ask: w,
            mode: w.mode,
            share: handle.share.clone(),
            stop: handle.stop.clone(),
            moved: handle.moved.clone(),
            built: handle.built.clone(),
            encodes: handle.encodes.clone(),
            seq: self.seqs[usize::from(w.index)].clone(),
            not_before,
        };
        let base = base.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("punktfunk-screen-{}", w.index))
            .spawn(move || run_screen(base, run));
        match spawned {
            Ok(t) => {
                self.next_build = not_before + BUILD_SPACING;
                self.loops.push(ScreenHandle {
                    thread: Some(t),
                    ..handle
                });
            }
            Err(e) => {
                tracing::warn!(screen = w.index, error = %e, "screen thread did not spawn")
            }
        }
    }

    /// Each further screen's picture as the split prices it ([`ScreenHandle::priced`]).
    fn pictures(&self) -> Vec<(punktfunk_core::Mode, bool)> {
        let Some(base) = self.base.as_ref() else {
            return Vec::new();
        };
        self.loops.iter().map(|h| h.priced(base)).collect()
    }

    /// Split the video by the pixel rate each screen encodes: the first screen's share to the
    /// first loop, each further screen's to its own, at its asked view until it has built. The
    /// first screen's share counts only the screens that take one ([`ScreenHandle::priced`]).
    fn reshare(&mut self) {
        self.priced = self.pictures();
        let Some(base) = self.base.as_ref() else {
            return;
        };
        let first = self.first_picture.map_or(self.first.mode, |p| p.mode());
        let all: Vec<_> = self.priced.iter().map(|(m, _)| *m).collect();
        let taking = self.priced.iter().filter(|(_, takes)| *takes);
        let taking: Vec<_> = taking.map(|(m, _)| *m).collect();
        let (primary, _) = shares(first, &taking);
        let (_, rest) = shares(first, &all);
        base.wire.primary_share.store(primary, Ordering::Relaxed);
        for (h, s) in self.loops.iter().zip(rest) {
            h.share.store(s, Ordering::Relaxed);
        }
    }

    /// Tell the client every screen built, when that changed or the client `asked`. Each
    /// screen's primary flag is its record's, as screen 0's is.
    fn tell_layout(&mut self, first_mode: punktfunk_core::Mode, asked: bool) {
        let Some(base) = self.base.as_ref() else {
            return;
        };
        let mut layout = vec![Screen {
            index: 0,
            stream: punktfunk_core::packet::V2_STREAM_VIDEO,
            mode: first_mode,
            ..self.first
        }];
        layout.extend(self.loops.iter().filter_map(|h| {
            Some(Screen {
                primary: h.ask.primary,
                ..h.built()?
            })
        }));
        if asked || layout != self.told {
            self.told = layout.clone();
            let _ = base.tell.send(ScreenTell::Layout(layout));
        }
    }

    /// The session moved under its screens (a session switch, a codec change): `update` the
    /// base, wait for every loop to end, and start the client's list again on it. Each
    /// restarted screen continues its stream's epoch.
    pub(super) fn rebase(&mut self, update: impl FnOnce(&mut ScreenBase)) {
        let Some(base) = self.base.as_mut() else {
            return;
        };
        update(base);
        let asks = self.asks();
        self.join_all();
        self.apply(asks);
    }

    /// Stop every loop and drop the set's sender, before the send thread is joined.
    pub(super) fn shutdown(&mut self) {
        self.join_all();
        self.base = None;
    }

    /// Stop every loop, retiring ones too, wait for each to end, and drop the waiting starts.
    fn join_all(&mut self) {
        for h in self.loops.iter().chain(&self.retiring) {
            h.stop.store(true, Ordering::SeqCst);
        }
        for mut h in self.loops.drain(..).chain(self.retiring.drain(..)) {
            h.stop_and_join();
        }
        self.pending.clear();
    }
}

impl Drop for ScreenSet {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// `list` as [`client_screens`] reads it: `first` (screen 0's record), then each further
/// screen the first time the list names its index.
fn screen_asks(first: Option<&Screen>, list: &[Screen]) -> Vec<ScreenAsk> {
    let mut asks: Vec<ScreenAsk> = Vec::new();
    for s in first
        .into_iter()
        .chain(list.iter().filter(|s| s.index != 0))
    {
        if !asks.iter().any(|a| a.index == s.index) {
            let area = s.area.map(|a| crate::vdisplay::client_screens::Rect {
                x: a.x,
                y: a.y,
                w: i32::try_from(a.width).unwrap_or(i32::MAX),
                h: i32::try_from(a.height).unwrap_or(i32::MAX),
            });
            asks.push(ScreenAsk {
                index: s.index,
                x: s.x,
                y: s.y,
                w: s.mode.width,
                h: s.mode.height,
                area,
                panel_mm: s.panel_mm,
            });
        }
    }
    asks
}

/// A further screen's intent: a display of its own at the record's mode and view, framed at
/// Fit. Fit only scales: absolute input in the picture's own extent lands with no frame map.
/// Each list asks afresh, so a record with no view clears the one its loop runs. The room screen
/// is a mirror: the desk's picture, whatever its size, fitted to the record's mode.
fn screen_intent(s: &Screen, base: &ScreenBase) -> crate::native::geometry::Intent {
    let tenure = crate::native::geometry::Tenure::of(None, base.desk.is_some());
    crate::native::geometry::Intent::at_hello(s.mode, s.view, &tenure, base.plan.codec)
}

/// The shares of the video, per mille, by pixel rate: the first screen's, then each of `rest`'s.
/// Each is the picture that screen encodes.
fn shares(first: punktfunk_core::Mode, rest: &[punktfunk_core::Mode]) -> (u16, Vec<u16>) {
    let rate = |m: &punktfunk_core::Mode| {
        u64::from(m.width) * u64::from(m.height) * u64::from(m.refresh_hz.max(1))
    };
    let total = rate(&first) + rest.iter().map(rate).sum::<u64>();
    let share = |m| (rate(m) * u64::from(SHARE_ALL) / total.max(1)).max(1) as u16;
    if rest.is_empty() {
        return (SHARE_ALL, Vec::new());
    }
    (share(&first), rest.iter().map(share).collect())
}

/// Screen `index`'s display identity: its own slot, output name and scale memory, apart from the
/// first screen's, the same for this client every session.
fn screen_identity(fp: Option<[u8; 32]>, index: u8) -> [u8; 32] {
    use sha2::Digest as _;
    let mut seed = b"punktfunk screen".to_vec();
    seed.extend_from_slice(&fp.unwrap_or_default());
    seed.push(index);
    sha2::Sha256::digest(&seed).into()
}

/// One loop's own values.
struct ScreenRun {
    index: u8,
    stream: u8,
    /// The client's record of this screen: its size and where it sits.
    ask: Screen,
    mode: punktfunk_core::Mode,
    share: Arc<AtomicU16>,
    stop: Arc<AtomicBool>,
    moved: Arc<std::sync::Mutex<Option<Screen>>>,
    built: Arc<std::sync::Mutex<Option<Screen>>>,
    encodes: Arc<std::sync::Mutex<Option<Picture>>>,
    seq: Arc<ScreenSeq>,
    not_before: std::time::Instant,
}

impl ScreenRun {
    fn leaving(&self, base: &ScreenBase) -> bool {
        self.stop.load(Ordering::SeqCst) || base.life.stopping()
    }

    /// Wait until `at`; `false` once this loop is leaving.
    fn wait_until(&self, base: &ScreenBase, at: std::time::Instant) -> bool {
        while std::time::Instant::now() < at {
            if self.leaving(base) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        true
    }

    fn set_built(&self, built: Option<Screen>) {
        *self.built.lock().unwrap_or_else(|e| e.into_inner()) = built;
    }

    fn set_encodes(&self, picture: Option<Picture>) {
        *self.encodes.lock().unwrap_or_else(|e| e.into_inner()) = picture;
    }
}

/// How one pipeline's loop ended.
enum Ended {
    Stop,
    /// The next create of its display shows another source.
    Moved,
    /// Its capture was lost, or its encoder failed past an in-place reset.
    Lost(anyhow::Error),
}

/// A further screen from first build to stop: build framed for its view, stream, rebuild on a
/// lost capture. It raises itself as the first screen's stream thread does: a stream thread
/// RealtimeKit raised passes no raise to what it spawns.
fn run_screen(base: ScreenBase, mut run: ScreenRun) {
    #[cfg(target_os = "linux")]
    pf_frame::thread_qos::boost_thread_priority(true);
    let _span = tracing::info_span!("screen", index = run.index).entered();
    let intent = screen_intent(&run.ask, &base);
    if !run.wait_until(&base, run.not_before) {
        return;
    }
    if let Some(desk) = base.desk.clone() {
        return run_room_screen(base, run, intent, &desk);
    }
    let fp = screen_identity(base.params.client_fp, run.index);
    let mut params = base.params.clone();
    params.client_fp = Some(fp);
    params.screen_of = base.params.client_fp.map(|device| (device, run.index));
    // The compositor draws the pointer into this picture; the client's cursor is the first's.
    params.hw_cursor = false;
    params.launch = None;
    params.join_live = false;
    // The hello's sizes are screen 0's. This screen's own picture size rides beside its
    // record, and its picture stands for its whole monitor.
    (params.display_mm, params.monitor_mm) = (run.ask.panel_mm, None);
    let plan = crate::session_plan::SessionPlan {
        cursor_forward: false,
        cursor_blend: false,
        gamescope_cursor: false,
        ..base.plan
    };
    if let Some(why) = over_budget(base.params.client_fp) {
        tracing::warn!(screen = run.index, "{why} — the screen is left out");
        return;
    }
    // A further screen is always one of its own: a session mirrors one monitor at most.
    let own = crate::vdisplay::policy::DisplayTarget::Own;
    let mut vd = match pf_vdisplay::open_for(base.compositor, own) {
        Ok(vd) => vd,
        Err(e) => {
            tracing::warn!(screen = run.index, error = %format!("{e:#}"), "screen display backend did not open");
            return;
        }
    };
    params.apply(&mut *vd);
    let mut display = ScreenDisplay {
        vd,
        plan,
        intent,
        who: Some(fp),
        glass: params.glass(),
    };
    if run.leaving(&base) {
        return;
    }
    let au_seq = run.seq.au_seq.load(Ordering::Relaxed);
    let pipe = match display.build(&base, &run, au_seq, 1..=4) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(screen = run.index, error = %format!("{e:#}"), "screen did not build");
            return;
        }
    };
    run_pipelines(&base, &mut run, &mut display, pipe);
    run.set_built(None);
}

/// The room screen until its stop: the desk's picture, looked for again every [`DESK_AGAIN`]
/// while there is none and after one that ended. A gamescope that another session captures is
/// none: that session's picture must not stop. Streams 8-bit SDR whatever range the VR stream runs
/// in. Each reason for no picture is logged once until there is one. A failed build is one reason,
/// whatever its error says: the next try may word it differently.
fn run_room_screen(
    mut base: ScreenBase,
    mut run: ScreenRun,
    intent: crate::native::geometry::Intent,
    desk: &Desk,
) {
    let codec = base.plan.codec;
    let verdict = crate::native::handshake::Verdict {
        bit_depth: 8,
        hdr: false,
        display_hdr: false,
        chroma: base.plan.chroma,
    };
    base.bit_depth = verdict.bit_depth;
    let mut told = std::collections::HashSet::new();
    let mut failed = false;
    while !run.leaving(&base) {
        let mut why = "no gamescope with steam in it, no display kept for steamvr, no monitor";
        if let Some(vd) = desk() {
            base.compositor = vd.kind().compositor();
            base.plan = desk_plan(&base.terms, codec, &verdict, base.compositor);
            let mut display = ScreenDisplay {
                vd,
                plan: base.plan,
                intent,
                who: None,
                glass: Default::default(),
            };
            let au_seq = run.seq.au_seq.load(Ordering::Relaxed);
            // Each attempt before the last logs its failure: after a build that failed, one.
            let attempts = if failed { 4..=4 } else { 1..=4 };
            why = "";
            match display.build(&base, &run, au_seq, attempts) {
                Ok(pipe) => {
                    told.clear();
                    failed = false;
                    run_pipelines(&base, &mut run, &mut display, pipe);
                }
                Err(e) if capture_taken(&e) => why = "another session captures it",
                Err(e) if !std::mem::replace(&mut failed, true) => {
                    tracing::warn!(error = %format!("{e:#}"), "room screen did not build")
                }
                Err(_) => {}
            }
            run.set_built(None);
            run.set_encodes(None);
        }
        if !why.is_empty() && told.insert(why) {
            tracing::info!(why, "no desk picture for the room screen");
        }
        run.wait_until(&base, std::time::Instant::now() + DESK_AGAIN);
    }
}

/// Whether a capture ended, or did not open, to give way to another session's
/// ([`pf_capture::CaptureTaken`]).
fn capture_taken(e: &anyhow::Error) -> bool {
    e.downcast_ref::<pf_capture::CaptureTaken>().is_some()
}

/// The room screen's plan on `compositor`: a mirror's, which takes no cursor channel. A gamescope
/// picture may hold no pointer, and the encoder draws it then; a desktop's compositor draws its own.
/// No minimum QP, like the VR stream beside it: a headset magnifies both.
pub(super) fn desk_plan(
    terms: &super::super::handshake::SessionTerms,
    codec: crate::encode::Codec,
    verdict: &super::super::handshake::Verdict,
    compositor: crate::vdisplay::Compositor,
) -> crate::session_plan::SessionPlan {
    let mirror = crate::native::geometry::Tenure::of(None, true);
    let route =
        compositor
            .output()
            .is_the_game()
            .then(|| crate::vdisplay::GamescopeRoute::Attach {
                node: "auto".into(),
            });
    let plan = plan_for(terms, codec, verdict, &mirror, compositor, route.as_ref());
    crate::session_plan::SessionPlan {
        cursor_forward: false,
        cursor_blend: plan.gamescope_cursor,
        min_qp: crate::encode::MinQp::Off,
        ..plan
    }
}

/// The display of one further screen and what each pipeline built on it asks for.
struct ScreenDisplay {
    vd: Box<dyn crate::vdisplay::VirtualDisplay>,
    plan: crate::session_plan::SessionPlan,
    intent: crate::native::geometry::Intent,
    /// The screen's display identity ([`screen_identity`]).
    who: Option<[u8; 32]>,
    glass: crate::vdisplay::Glass,
}

impl ScreenDisplay {
    /// What a build asks for: a pipeline whose first access unit is numbered `au_seq`, at the
    /// rate and share now.
    fn request(&self, base: &ScreenBase, run: &ScreenRun, au_seq: u32) -> BuildRequest {
        BuildRequest {
            terms: base.terms.clone(),
            intent: self.intent,
            bitrate_kbps: base.live_bitrate.load(Ordering::Relaxed),
            bitrate_auto: false,
            bit_depth: base.bit_depth,
            enc_of: enc_of(base, run),
            plan: self.plan,
            wire_seq_base: au_seq,
            screen: run.index,
            who: self.who,
            glass: self.glass,
        }
    }

    /// Build [`Self::request`] over `attempts`, on a display of this screen's own.
    fn build(
        &mut self,
        base: &ScreenBase,
        run: &ScreenRun,
        au_seq: u32,
        attempts: std::ops::RangeInclusive<u32>,
    ) -> Result<Pipeline> {
        let _idd_setup = crate::windows::idd::setup_guard(
            self.plan.capture,
            self.who,
            (run.mode.width, run.mode.height),
            &run.stop,
        )?;
        let req = self.request(base, run, au_seq);
        let quit = &base.life.lease_quit();
        build_pipeline_with_retry(&mut self.vd, &req, quit, &run.stop, None, attempts, None)
    }

    /// The encoder alone, opened at `kbps` on the live capture, as the first screen opens one
    /// that takes no new rate in place. Its first access unit is numbered `au_seq`. An error if it
    /// would encode another size than `geometry`, which is the size the client was told.
    fn encoder_at(
        &self,
        base: &ScreenBase,
        capturer: &dyn crate::capture::Capturer,
        frame: &crate::capture::CapturedFrame,
        geometry: &crate::native::geometry::Geometry,
        kbps: u32,
        au_seq: u32,
    ) -> Result<Box<dyn crate::encode::Encoder>> {
        let (enc, framing) = crate::session_plan::open_session_encoder_with(
            &base.terms.encoder,
            &self.plan,
            capturer,
            frame,
            geometry.intent().framing(),
            geometry.hz(),
            |_| u64::from(kbps) * 1000,
            base.bit_depth,
            base.terms.client_hdr(),
            au_seq,
            open_video,
        )?;
        anyhow::ensure!(
            framing == geometry.reframe(),
            "opened at {:?}, the client was told {:?}",
            framing.out,
            geometry.encoded()
        );
        Ok(enc)
    }
}

/// A further screen's side of [`rebuild_after_capture_loss`]. The first screen follows the live
/// session to another compositor, and then restarts this screen on it ([`ScreenSet::rebase`]).
struct ScreenLoss<'a> {
    base: &'a ScreenBase,
    run: &'a ScreenRun,
    display: &'a mut ScreenDisplay,
    au_seq: u32,
    /// Another session captures the source: no later build may take it back.
    taken: bool,
    #[cfg(target_os = "linux")]
    lease: Option<crate::capture::OutputLease>,
}

impl CaptureLossRebuild for ScreenLoss<'_> {
    type Built = Pipeline;

    fn plane(&self) -> crate::events::Plane {
        self.base.plane
    }

    #[cfg(target_os = "linux")]
    fn reattach(&mut self, keepalive: Box<dyn Send>) -> Option<Pipeline> {
        let lease = self.lease.take()?;
        let req = self.display.request(self.base, self.run, self.au_seq);
        reattach_pipeline(&mut self.display.vd, lease, keepalive, &req)
            .inspect_err(|e| {
                tracing::warn!(screen = self.run.index, error = %format!("{e:#}"),
                    "screen's live output not captured again — creating another")
            })
            .ok()
    }

    /// Only a Linux capturer hands back a keepalive.
    #[cfg(not(target_os = "linux"))]
    fn reattach(&mut self, _keepalive: Box<dyn Send>) -> Option<Pipeline> {
        None
    }

    fn build(&mut self, first: bool) -> Result<Pipeline> {
        // Attempt 1 takes the short first-frame wait, attempt 2 the capturer's own.
        let attempts = if first { 1..=1 } else { 2..=2 };
        self.display
            .build(self.base, self.run, self.au_seq, attempts)
            .inspect_err(|e| self.taken = capture_taken(e))
    }

    fn ending(&self) -> bool {
        self.taken || self.run.leaving(self.base)
    }

    fn budget_compositor(&self) -> Option<crate::vdisplay::Compositor> {
        Some(self.base.compositor)
    }
}

/// Tell the client what `pipe` delivers under its epoch and stream it, then the pipeline built
/// after each loss ([`rebuild_after_capture_loss`]) and each move of its source, until the screen
/// stops or the rebuilds are spent. The slot's next loop continues the epoch and the frame index.
fn run_pipelines(
    base: &ScreenBase,
    run: &mut ScreenRun,
    display: &mut ScreenDisplay,
    mut pipe: Pipeline,
) {
    let (mut epoch, mut au_seq, mut rebuilds) = (
        run.seq.epoch.load(Ordering::Relaxed),
        run.seq.au_seq.load(Ordering::Relaxed),
        0u32,
    );
    loop {
        let delivered = pipe.geometry.delivered();
        let (x, y) = place(&mut *display.vd, pipe.display_gen, false);
        let mut cfg = StreamConfig {
            stream: run.stream,
            epoch,
            mode: delivered,
            picture: pipe.geometry.picture().wire(delivered),
            ..Default::default()
        };
        cfg.set_format(super::state::format_of(
            &display.plan,
            &*pipe.capturer,
            base.bit_depth,
        ));
        // Built and configured under the lock the set stops a loop under: every layout after the
        // config names this screen until it stops, and no config follows one that dropped it.
        {
            let mut built = run.built.lock().unwrap_or_else(|e| e.into_inner());
            if run.leaving(base) {
                break;
            }
            *built = Some(Screen {
                index: run.index,
                stream: run.stream,
                mode: delivered,
                x,
                y,
                primary: false,
                view: None,
                ..Default::default()
            });
            run.set_encodes(Some(pipe.geometry.picture()));
            let _ = base.tell.send(ScreenTell::Config(cfg));
        }
        tracing::info!(screen = run.index, ?delivered, x, y, "screen built");
        let ended = stream_screen(
            base,
            run,
            display,
            &mut pipe,
            epoch,
            &mut au_seq,
            &mut rebuilds,
        );
        let lost = match ended {
            Ended::Stop => break,
            Ended::Moved => None,
            Ended::Lost(e) if capture_taken(&e) => break,
            Ended::Lost(e) => Some(e),
        };
        epoch = epoch.wrapping_add(1);
        if run.leaving(base) {
            break;
        }
        if base.desk.is_some() {
            // The rebuild can take over a minute, and the eyes get the share back meanwhile.
            run.set_encodes(None);
        }
        // The old capture and its encoder close before the next ones open. The layout keeps the
        // screen, so the client shows its last picture until then.
        let rebuilt = if let Some(lost) = lost {
            let budget = RebuildBudget::start();
            count_capture_loss(base.plane, &mut rebuilds, lost, &mut *pipe.capturer).and_then(
                |keepalive| {
                    let mut loss = ScreenLoss {
                        base,
                        run,
                        display,
                        au_seq,
                        taken: false,
                        #[cfg(target_os = "linux")]
                        lease: pipe.lease.take(),
                    };
                    drop(pipe);
                    rebuild_after_capture_loss(&mut loss, keepalive, &budget)
                },
            )
        } else {
            drop(pipe);
            display.build(base, run, au_seq, 1..=4)
        };
        pipe = match rebuilt {
            Ok(p) => p,
            Err(e) if capture_taken(&e) => break,
            Err(e) => {
                tracing::warn!(screen = run.index, error = %format!("{e:#}"), "screen is left out");
                break;
            }
        };
    }
    run.seq
        .epoch
        .store(epoch.wrapping_add(1), Ordering::Relaxed);
    run.seq.au_seq.store(au_seq, Ordering::Relaxed);
}

/// A further screen the client may ask for: a slot past the first, at a mode the handshake
/// and a Reconfigure would accept for the first screen. The size reaches the compositor as a
/// virtual output before any encoder can refuse it.
fn screen_fits(s: &Screen, encoder: &crate::encode::Resolved, codec: crate::encode::Codec) -> bool {
    s.index > 0
        && usize::from(s.index) < SCREENS_MAX
        && encoder
            .validate_dimensions(codec, s.mode.width, s.mode.height)
            .is_ok()
        && crate::encode::validate_refresh(s.mode.refresh_hz).is_ok()
}

/// Over the host's `max_displays` with this screen of `device`, by [`held_against`].
fn over_budget(device: Option<[u8; 32]>) -> Option<String> {
    let max = crate::vdisplay::policy::prefs()
        .get()
        .effective()
        .max_displays;
    let displays = crate::vdisplay::registry::snapshot().displays;
    let me = crate::vdisplay::policy::fp_hex(device);
    let held = held_against(&displays, crate::vdisplay::slot_device, me.as_deref());
    (held >= max)
        .then(|| format!("host display budget exhausted: {held} live, max_displays = {max}"))
}

/// The displays that count against `max_displays` for a screen of device `me`: live and
/// pinned, less the pinned ones of `me`, which the screen's create takes back. `device_of`
/// names the device behind an identity slot.
fn held_against(
    displays: &[crate::vdisplay::registry::DisplayInfo],
    device_of: impl Fn(Option<u32>) -> Option<String>,
    me: Option<&str>,
) -> u32 {
    let own = |d: &crate::vdisplay::registry::DisplayInfo| {
        d.state == "pinned" && me.is_some() && device_of(d.identity_slot).as_deref() == me
    };
    let held = displays
        .iter()
        .filter(|d| d.state != "lingering" && !own(d));
    held.count() as u32
}

/// The rate derivation at this screen's share and the FEC in force.
fn enc_of(base: &ScreenBase, run: &ScreenRun) -> EncDerive {
    EncDerive::new(
        &base.terms,
        base.hz,
        base.fec_target.load(Ordering::Relaxed),
        run.share.load(Ordering::Relaxed),
    )
}

/// One pipeline's frames, each on arrival and a repeat when none comes
/// ([`wait_next_tick`](crate::send_pacing::wait_next_tick)), until stopped or its capture is
/// lost. An encoder that stops answering is reset in place ([`EncoderWatchdog::on_stall`]); one
/// that cannot be takes a new pipeline. A full encoder is polled first, and one still full gets
/// no frame that tick; a new frame it did not get is still new at the next. The keyframe asks
/// of the client and of the source go through a [`KeyframeGate`], and the client's ends the
/// wait. A frame delivered and encoded clears `rebuilds`, and in a pause one delivered. An
/// encoder that takes no new rate in place is opened anew at it under the same epoch, as often as
/// the first screen's ([`rebuild_due`](crate::native::abr::rebuild_due)); one that does not open
/// leaves the old one running at its rate. A screen the client moved is placed again on
/// `display`, with no rebuild; a display whose own source moved ends the loop. The encoder draws
/// the live pointer into a room screen whose gamescope paints none. While the client shows no
/// video the encoder gets no frame ([`super::pause`]), and the loop starts again on a keyframe
/// once the first screen has started.
fn stream_screen(
    base: &ScreenBase,
    run: &mut ScreenRun,
    display: &mut ScreenDisplay,
    pipe: &mut Pipeline,
    epoch: u8,
    au_seq: &mut u32,
    rebuilds: &mut u32,
) -> Ended {
    let Pipeline {
        capturer,
        enc,
        frame,
        geometry,
        display_gen,
        ..
    } = pipe;
    let interval = geometry.interval();
    // The frames handed to the encoder and not yet polled: capture time, and whether it repeats.
    let mut inflight = std::collections::VecDeque::<(u64, bool)>::new();
    // A full encoder did not get the newest frame.
    let mut unsent = false;
    let mut watchdog = EncoderWatchdog::new();
    let mut asks = SourceAsks::default();
    // The source delivered past the frame this pipeline was built on.
    let mut delivered = false;
    let mut rate = (base.live_bitrate.load(Ordering::Relaxed), enc_of(base, run));
    // When the encoder was opened anew for `rate`, which it took no other way.
    let mut reopened: Option<std::time::Instant> = None;
    // The pipeline opened on a keyframe.
    let mut keyframes = KeyframeGate::new(keyframe_coalesce_window(interval));
    keyframes.emitted(std::time::Instant::now());
    let mut next = std::time::Instant::now();
    let mut credit = CaptureCredit::new(next);
    let mut paused = Paused::begins(base.wire.pause.get().of_further_screen());
    if let Some(slot) = base.wire.poke(run.stream) {
        crate::capture::publish_poke(&mut **capturer, slot);
    }
    loop {
        if run.leaving(base) {
            return Ended::Stop;
        }
        if display.vd.source_moved() {
            return Ended::Moved;
        }
        let moved = run.moved.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(ask) = moved {
            run.ask = ask;
            let (x, y) = place(&mut *display.vd, *display_gen, true);
            if let Some(b) = run.built.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                (b.x, b.y) = (x, y);
            }
            tracing::info!(screen = run.index, x, y, "screen moved");
        }
        let now_rate = (base.live_bitrate.load(Ordering::Relaxed), enc_of(base, run));
        let key = |r: &(u32, EncDerive)| (r.0, r.1.share_permille(), r.1.fec_target());
        let kbps = |r: &(u32, EncDerive)| r.1.enc_kbps(r.0);
        let (from_kbps, to_kbps) = (kbps(&rate), kbps(&now_rate));
        let due = |at: std::time::Instant| {
            crate::native::abr::rebuild_due(from_kbps, to_kbps, at.elapsed())
        };
        if key(&now_rate) != key(&rate) && reopened.is_none_or(due) {
            (rate, reopened) = (now_rate, None);
            let taken = enc.reconfigure_bitrate(u64::from(to_kbps) * 1000);
            if !taken && to_kbps != from_kbps {
                reopened = Some(std::time::Instant::now());
                match display.encoder_at(base, &**capturer, frame, geometry, to_kbps, *au_seq) {
                    Ok(anew) => {
                        *enc = anew;
                        inflight.clear();
                        watchdog.on_au();
                        keyframes.emitted(std::time::Instant::now());
                        tracing::info!(
                            screen = run.index,
                            from_kbps,
                            to_kbps,
                            "screen encoder rebuilt at new bitrate"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(screen = run.index, error = %format!("{e:#}"), to_kbps,
                            "screen encoder rebuild at new bitrate failed — keeping the current rate")
                    }
                }
            }
        }
        let t_cap = std::time::Instant::now();
        let grabbed = grab_frame(&mut **capturer, &mut asks, enc.telemetry());
        run_parked_stage(
            &mut **capturer,
            &mut asks,
            &mut **enc,
            &mut watchdog,
            || {
                inflight.clear();
                keyframes.emitted(std::time::Instant::now());
            },
        );
        let fresh = match grabbed {
            Ok(Some(f)) => {
                delivered |= f.provenance.origin == pf_frame::FrameOrigin::Source;
                *frame = f;
                true
            }
            Ok(None) => false,
            Err(e) => return Ended::Lost(e),
        };
        if base.desk.is_some()
            && base.plan.gamescope_cursor
            && let Some(c) = capturer.cursor()
        {
            c.set_forward(false);
            frame.cursor = c.overlay().filter(|c| c.visible);
        }
        let pause = base.wire.pause.get();
        let holds = paused.holds(pause.of_further_screen());
        if holds {
            // No access unit refills the budget in a pause, so the source's frame does.
            if delivered {
                *rebuilds = 0;
            }
            if super::pause::close_remote(enc) {
                paused.closed = true;
                inflight.clear();
            }
            if inflight.is_empty() && pause.of_further_screen().on {
                base.wire.pause.wait(pause, PAUSED_TURN);
                continue;
            }
        }
        // The pause is over, and the encoder owes nothing from before it.
        let starts = holds && inflight.is_empty();
        if starts {
            paused.ends(pause);
            if std::mem::take(&mut paused.closed) {
                let kbps = kbps(&rate);
                *enc = match display.encoder_at(base, &**capturer, frame, geometry, kbps, *au_seq) {
                    Ok(anew) => anew,
                    Err(e) => return Ended::Lost(e),
                };
            }
            keyframes.last = None;
            watchdog.on_au();
            next = std::time::Instant::now();
        }
        // A torn reference and a closed outage each cost the picture until a keyframe.
        let asked = base.wire.take_keyframe(run.stream)
            | std::mem::take(&mut asks.idr)
            | asks.outage.take().is_some()
            | starts;
        if keyframes.due(asked, std::time::Instant::now()) {
            enc.request_keyframe();
        }
        let now = now_ns();
        unsent |= fresh;
        let capture_ns = if unsent && frame.pts_ns > 0 && frame.pts_ns <= now {
            frame.pts_ns
        } else {
            now
        };
        // The driver's access units are waited for after a new frame, never on a repeat.
        let au_wait = if fresh { t_cap + interval } else { t_cap };
        let mut owed = None;
        let mut submitted = false;
        let mut poll_err = None;
        while !submitted && poll_err.is_none() {
            let drains = holds && !starts;
            submitted = drains || enc.can_submit();
            if submitted && !drains {
                owed = crate::send_pacing::owed_aus(frame, &mut **enc, au_wait);
                if owed.is_none() {
                    let wire_index = au_seq.wrapping_add(inflight.len() as u32);
                    if let Err(e) = enc.submit_indexed(frame, wire_index) {
                        tracing::warn!(screen = run.index, error = %format!("{e:#}"), "screen encode failed — rebuilding");
                        return Ended::Lost(e);
                    }
                }
                let repeat = !std::mem::take(&mut unsent);
                for _ in 0..owed.unwrap_or(1) {
                    inflight.push_back((capture_ns, repeat));
                }
            }
            while !inflight.is_empty() {
                let au = match enc.poll() {
                    Ok(Some(au)) => au,
                    Ok(None) => break,
                    Err(e) if e.is::<crate::encode::FrameDropped>() => {
                        inflight.pop_front();
                        continue;
                    }
                    Err(e) => {
                        poll_err = Some(e);
                        break;
                    }
                };
                watchdog.on_au();
                // An encoder that numbers its own units leaves out a frame it dropped, and the
                // client reads that gap as the loss it is.
                *au_seq = enc.wire_index().unwrap_or(*au_seq);
                if delivered {
                    *rebuilds = 0;
                }
                let (cap, repeat) = inflight.pop_front().unwrap_or((now, false));
                let qp = enc.last_avg_qp().filter(|_| !repeat);
                let qp = qp.map(|qp| base.counters.encoder_qp.add(base.plan.codec.bit(), qp));
                if au.keyframe {
                    keyframes.emitted(std::time::Instant::now());
                }
                let msg = FrameMsg {
                    meta: AuMeta {
                        capture_ns: if owed.is_some() && au.pts_ns > 0 {
                            au.pts_ns
                        } else {
                            cap
                        },
                        flags: super::encode::unit_flags(
                            au.keyframe,
                            au.recovery_point,
                            au.recovery_close,
                            au.recovery_anchor,
                            au.chunk_aligned,
                        ),
                        epoch,
                        stream: run.stream,
                        frame_index: *au_seq,
                        encode_us: 0,
                        queue_us: 0,
                        cap_us: 0,
                        submit_us: 0,
                        wait_us: 0,
                        service_us: None,
                        held: false,
                        qp,
                        repeat,
                        was_measured: false,
                        driver: None,
                    },
                    data: au.data,
                };
                if !hand_to_send(base, run, msg) {
                    return Ended::Stop;
                }
                *au_seq = au_seq.wrapping_add(1);
            }
            if !submitted && !enc.can_submit() {
                break;
            }
        }
        let stalled = watchdog.on_stall(inflight.len(), interval, poll_err, &mut **enc, || {
            inflight.clear();
            keyframes.emitted(std::time::Instant::now());
        });
        match stalled {
            Ok(None) => {}
            Ok(Some(backoff)) => {
                next = std::time::Instant::now() + backoff;
                std::thread::sleep(backoff);
                continue;
            }
            Err(e) => {
                tracing::warn!(screen = run.index, error = %format!("{e:#}"), "screen encoder failed — rebuilding");
                return Ended::Lost(e);
            }
        }
        next += interval;
        crate::send_pacing::wait_next_tick(
            &mut **capturer,
            &mut **enc,
            frame,
            &mut credit,
            &mut next,
            fresh.then_some(t_cap),
            interval,
            None,
        );
    }
}

/// Queue `msg` on the send thread, waiting while its queue is full. `false` once the thread is
/// gone or this loop is leaving.
fn hand_to_send(base: &ScreenBase, run: &ScreenRun, msg: FrameMsg) -> bool {
    let mut msg = SendMsg::Frame(msg);
    loop {
        match base.send.try_send(msg) {
            Ok(()) => return true,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return false,
            Err(std::sync::mpsc::TrySendError::Full(back)) => {
                if run.leaving(base) {
                    return false;
                }
                msg = back;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device's own pinned displays leave room for its screens; another's do not.
    #[test]
    fn a_devices_own_pinned_screens_leave_room() {
        let row = |state: &str, slot| crate::vdisplay::registry::DisplayInfo {
            slot: 0,
            backend: "kwin".into(),
            mode: (1920, 1080, 60),
            state: state.into(),
            expires_in_ms: None,
            sessions: 0,
            client: None,
            group: 1,
            display_index: 0,
            position: (0, 0),
            scale: 1.0,
            identity_slot: Some(slot),
            topology: "exclusive".into(),
        };
        let rows = [
            row("active", 1),
            row("pinned", 2),
            row("pinned", 3),
            row("pinned", 4),
            row("lingering", 5),
        ];
        let device_of = |slot: Option<u32>| match slot {
            Some(1..=3) => Some("aa".to_string()),
            Some(_) => Some("bb".to_string()),
            None => None,
        };
        assert_eq!(held_against(&rows, device_of, Some("aa")), 2);
        assert_eq!(held_against(&rows, device_of, Some("bb")), 3);
        assert_eq!(held_against(&rows, device_of, None), 4);
    }

    /// A further screen is held to the first screen's mode rules before any display is made.
    #[test]
    fn a_further_screen_asks_a_mode_the_first_would_get() {
        let screen = |index, width, height, refresh_hz| Screen {
            index,
            mode: punktfunk_core::Mode {
                width,
                height,
                refresh_hz,
                refresh_mhz: 0,
            },
            ..Default::default()
        };
        let encoder = crate::encode::resolve();
        let fits = |s: &Screen| screen_fits(s, &encoder, crate::encode::Codec::H265);
        assert!(fits(&screen(1, 1920, 1080, 60)));
        assert!(!fits(&screen(0, 1920, 1080, 60)), "the first screen");
        assert!(!fits(&screen(1, 65_535, 65_535, 60)));
        assert!(!fits(&screen(1, 1921, 1080, 60)), "odd width");
        assert!(!fits(&screen(1, 1920, 0, 60)));
        assert!(!fits(&screen(1, 1920, 1080, 0)));
    }

    fn mode(width: u32, height: u32, refresh_hz: u32) -> punktfunk_core::Mode {
        punktfunk_core::Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: 0,
        }
    }

    /// One screen takes the whole video; two take it by pixel rate.
    #[test]
    fn screens_share_the_video_by_pixel_rate() {
        assert_eq!(shares(mode(1920, 1080, 60), &[]), (SHARE_ALL, vec![]));
        let (first, rest) = shares(mode(1920, 1080, 60), &[mode(1920, 1080, 60)]);
        assert_eq!((first, rest), (500, vec![500]));
        let (first, rest) = shares(mode(3840, 2160, 60), &[mode(1920, 1080, 60)]);
        assert_eq!((first, rest), (800, vec![200]));
        let (first, rest) = shares(mode(2560, 1440, 144), &[mode(1920, 1080, 60)]);
        assert!(first + rest[0] <= SHARE_ALL && first > rest[0] * 3);
    }

    /// A KWin session's base for a set under test, with the ends its frames and layouts reach.
    /// Hold the frame end for the test's length.
    fn kwin_base() -> (
        ScreenBase,
        std::sync::mpsc::Receiver<SendMsg>,
        tokio::sync::mpsc::UnboundedReceiver<ScreenTell>,
        Arc<ScreenWire>,
    ) {
        let (send, frames) = std::sync::mpsc::sync_channel(3);
        let (tell, told) = tokio::sync::mpsc::unbounded_channel();
        let wire = Arc::new(ScreenWire::new());
        let mut terms = crate::native::handshake::tests::terms_for(
            crate::native::handshake::tests::hello_at(mode(1920, 1080, 60)),
            crate::encode::resolve(),
        );
        (terms.audio_kbps, terms.shard_payload) = (512, 1408);
        let base = ScreenBase {
            terms: Arc::new(terms),
            compositor: crate::vdisplay::Compositor::Kwin,
            plane: crate::events::Plane::Native,
            params: crate::vdisplay::SessionParams {
                screen: None,
                topology: None,
                client_fp: Some([3; 32]),
                screen_of: None,
                client_hdr: None,
                display_mm: None,
                monitor_mm: None,
                hdr: false,
                hw_cursor: true,
                join_live: false,
                quit: crate::vdisplay::QuitFlag::always(Arc::default()),
                launch: Some("steam:570".into()),
                game_kept: false,
                route: None,
                isolation: None,
                start_report: None,
            },
            plan: crate::session_plan::SessionPlan {
                capture: crate::session_plan::CaptureBackend::Portal,
                topology: crate::session_plan::SessionTopology::SingleProcess,
                encoder: crate::session_plan::EncoderBackend::Software,
                bit_depth: 8,
                hdr: false,
                chroma: crate::encode::ChromaFormat::Yuv420,
                codec: crate::encode::Codec::H265,
                wire_chunk: None,
                pyrowave_bpp: 0.0,
                cursor_blend: false,
                cursor_forward: true,
                gamescope_cursor: false,
                sdr10_native: false,
                slices: 1,
                single_reference: false,
                mirrored: false,
                rgb_full_range: crate::encode::RgbFullRange::BOTH,
                studio_asked: crate::session_plan::StudioAsk::default(),
                min_qp: crate::encode::MinQp::Off,
            },
            bit_depth: 8,
            hz: 60,
            fec_target: Arc::new(AtomicU8::new(10)),
            live_bitrate: Arc::new(AtomicU32::new(40_000)),
            send: Arc::new(send),
            tell,
            wire: wire.clone(),
            counters: Arc::new(crate::session_status::SessionCounters::default()),
            life: crate::lifecycle::Lifecycle::new(),
            desk: None,
        };
        (base, frames, told, wire)
    }

    fn asked(index: u8, mode: punktfunk_core::Mode) -> Screen {
        Screen {
            index,
            mode,
            ..Default::default()
        }
    }

    /// A set asked for a second screen splits the video and tells a layout of what is built,
    /// screen 0 alone until the second builds; dropping the second stops its loop, hands the
    /// whole video back and is answered with the layout, unchanged as it is.
    #[test]
    fn the_set_follows_the_clients_screens() {
        let (base, _frames, mut told, wire) = kwin_base();
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let one = mode(1920, 1080, 60);
        let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, one), asked(1, one)]);
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), 500);
        set.poll(one, Picture::of(one));
        let Ok(ScreenTell::Layout(layout)) = told.try_recv() else {
            panic!("a layout is told at once");
        };
        assert_eq!(layout.len(), 1, "only screen 0 is built yet");
        assert_eq!(
            (layout[0].index, layout[0].stream, layout[0].mode),
            (0, 0, one)
        );
        screens_tx.send(vec![asked(0, one)]).unwrap();
        set.poll(one, Picture::of(one));
        assert!(set.loops.is_empty(), "screen 1's loop stopped");
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), SHARE_ALL);
        let Ok(ScreenTell::Layout(again)) = told.try_recv() else {
            panic!("an ask is answered with a layout");
        };
        assert_eq!(again, layout);
        set.poll(one, Picture::of(one));
        assert!(
            told.try_recv().is_err(),
            "no ask and no change, nothing told"
        );
        set.shutdown();
        assert!(set.base.is_none());
    }

    /// A client that promised screens but asked for none at Hello: screen 0 is told once and
    /// then nothing, and a screen asked for later starts as one asked at Hello.
    #[test]
    fn a_set_with_no_ask_waits_quietly() {
        let (base, _frames, mut told, wire) = kwin_base();
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let one = mode(1920, 1080, 60);
        let mut set = ScreenSet::new(base, screens_rx, Vec::new());
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), SHARE_ALL);
        set.poll(one, Picture::of(one));
        let Ok(ScreenTell::Layout(layout)) = told.try_recv() else {
            panic!("screen 0 is told at once");
        };
        assert_eq!((layout.len(), layout[0].index, layout[0].mode), (1, 0, one));
        set.poll(one, Picture::of(one));
        assert!(told.try_recv().is_err(), "nothing moved, nothing told");
        screens_tx.send(vec![asked(0, one), asked(1, one)]).unwrap();
        set.poll(one, Picture::of(one));
        assert_eq!(set.loops.len(), 1, "screen 1's loop started");
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), 500);
        set.shutdown();
    }

    /// The room screen of a VR session: the ask waits, its rate at the session's, while the
    /// screen may not show, starts when it may and waits again after. The VR stream gives up a
    /// share only while the room screen encodes. No other further screen is taken.
    #[test]
    fn the_room_screen_runs_only_while_it_may_show() {
        let (mut base, _frames, _told, wire) = kwin_base();
        base.compositor = crate::vdisplay::Compositor::Gamescope;
        base.hz = 90;
        base.desk = Some(Arc::new(|| None));
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let (eyes, one) = (mode(4000, 2040, 90), mode(2560, 1440, 120));
        let asks = vec![asked(0, eyes), asked(1, one), asked(2, one)];
        let room = asked(1, mode(2560, 1440, 90));
        let share = || wire.primary_share.load(Ordering::Relaxed);
        let mut set = ScreenSet::new(base, screens_rx, asks.clone());
        let poll = |set: &mut ScreenSet| set.poll(eyes, Picture::of(eyes));
        assert!(set.loops.is_empty() && set.wanted());
        assert_eq!(set.pending, [room]);
        poll(&mut set);
        assert!(set.loops.is_empty(), "a poll started it");

        set.show(true);
        assert!(set.pending.is_empty());
        let running: Vec<Screen> = set.loops.iter().map(|h| h.ask).collect();
        assert_eq!(running, [room]);
        poll(&mut set);
        assert_eq!(share(), SHARE_ALL, "it encodes nothing yet");
        let own = set.loops[0].share.load(Ordering::Relaxed);
        let (first, rest) = shares(eyes, &[room.mode]);
        assert_eq!(vec![own], rest, "what its encoder opens at");
        *set.loops[0].encodes.lock().unwrap() = Some(Picture::of(room.mode));
        poll(&mut set);
        assert_eq!(share(), first, "it encodes");
        assert!((SHARE_ALL - 2..=SHARE_ALL).contains(&(first + own)));
        *set.loops[0].encodes.lock().unwrap() = None;
        poll(&mut set);
        assert_eq!(share(), SHARE_ALL, "its desk went");

        set.show(false);
        assert!(set.loops.is_empty(), "it may not show");
        assert_eq!(set.pending, [room]);
        set.show(true);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while set.loops.is_empty() && std::time::Instant::now() < end {
            assert_eq!(set.pending, [room], "it waits for its old loop");
            std::thread::sleep(std::time::Duration::from_millis(5));
            poll(&mut set);
        }
        assert_eq!(set.loops.len(), 1);

        screens_tx.send(asks[..1].to_vec()).unwrap();
        poll(&mut set);
        assert!(!set.wanted(), "the client closed it");
        set.show(false);
        set.show(true);
        assert!(set.loops.is_empty() && set.pending.is_empty());
        set.shutdown();
    }

    /// The eyes get the room screen's share back while it builds again after its desk went, and
    /// give it up again once the desk is back. A desk that shows another monitor is built again
    /// under the next epoch. The loop runs, and the client keeps the screen, throughout.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_room_screen_that_rebuilds_holds_no_share() {
        use super::super::fake_desk;
        let (mut base, frames, mut told, wire) = kwin_base();
        std::thread::spawn(move || frames.iter().for_each(drop));
        base.desk = Some(Arc::new(fake_desk::open));
        let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
        let (eyes, one) = (mode(4000, 2040, 60), mode(1280, 720, 60));
        let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, eyes), asked(1, one)]);
        let whole = |set: &mut ScreenSet, want: bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                set.poll(eyes, Picture::of(eyes));
                if (wire.primary_share.load(Ordering::Relaxed) == SHARE_ALL) == want {
                    return;
                }
                assert!(std::time::Instant::now() < end, "never {want}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        fake_desk::UP.store(true, Ordering::SeqCst);
        set.show(true);
        whole(&mut set, false);
        fake_desk::UP.store(false, Ordering::SeqCst);
        whole(&mut set, true);
        assert!(set.loops[0].built().is_some(), "it builds again");
        fake_desk::UP.store(true, Ordering::SeqCst);
        whole(&mut set, false);

        let config = |t: ScreenTell| match t {
            ScreenTell::Config(cfg) => Some(cfg.epoch),
            _ => None,
        };
        // A build is told under the lock `built` takes: every one so far is in the channel.
        let mut newest = |set: &ScreenSet| {
            assert!(set.loops[0].built().is_some(), "the client keeps it");
            let told = std::iter::from_fn(|| told.try_recv().ok());
            told.filter_map(config).last()
        };
        let before = newest(&set).expect("two builds were told");
        // The other monitor sends no picture at first.
        fake_desk::FAILS.store(true, Ordering::SeqCst);
        fake_desk::MOVED.store(true, Ordering::SeqCst);
        whole(&mut set, true);
        assert_eq!(newest(&set), None, "nothing built on the other yet");
        fake_desk::FAILS.store(false, Ordering::SeqCst);
        whole(&mut set, false);
        assert_eq!(newest(&set), Some(before.wrapping_add(1)));
        set.shutdown();
    }

    /// A display kept for SteamVR takes the room screen's size, at the headset's rate at most.
    /// Without an ask that an encoder can take there is no size.
    #[test]
    fn the_room_screens_mode_is_the_ask_at_the_headsets_rate() {
        let hevc = crate::encode::Codec::H265;
        let eyes = mode(4000, 2040, 90);
        let encoder = crate::encode::resolve();
        let room = |asks: &[Screen]| room_mode(asks, eyes, &encoder, hevc);
        let ask = |hz| [asked(0, eyes), asked(1, mode(2560, 1440, hz))];
        assert_eq!(room(&ask(120)), Some(mode(2560, 1440, 90)));
        assert_eq!(room(&ask(60)), Some(mode(2560, 1440, 60)));
        assert_eq!(room(&ask(0)), None);
        assert_eq!(room(&ask(60)[..1]), None);
        assert_eq!(room(&[]), None);
    }

    /// Each screen of a client has one identity, apart from its other screens' and from
    /// another client's.
    #[test]
    fn a_screen_keeps_its_own_identity() {
        let fp = Some([7u8; 32]);
        assert_eq!(screen_identity(fp, 1), screen_identity(fp, 1));
        assert_ne!(screen_identity(fp, 1), screen_identity(fp, 2));
        assert_ne!(screen_identity(fp, 1), screen_identity(Some([8u8; 32]), 1));
        assert_ne!(screen_identity(fp, 1), [7u8; 32]);
    }

    /// One client list against the further screens running and retiring: the first record the
    /// set keeps (`None`: the old one), the loops it stops, the screens it starts and the ones
    /// that wait for their index's old loop.
    struct PlanRow {
        name: &'static str,
        running: Vec<Screen>,
        retiring: Vec<u8>,
        want: Vec<Screen>,
        first: Option<Screen>,
        stop: Vec<u8>,
        start: Vec<Screen>,
        wait: Vec<Screen>,
    }

    fn plan_rows() -> Vec<PlanRow> {
        let (one, two) = (mode(1920, 1080, 60), mode(2560, 1440, 60));
        let moved = Screen {
            x: 1920,
            ..asked(1, one)
        };
        let viewed = Screen {
            view: Some((1280, 720)),
            ..asked(1, one)
        };
        let row =
            |name, running: &[Screen], want: &[Screen], stop: &[u8], start: &[Screen]| PlanRow {
                name,
                running: running.to_vec(),
                retiring: Vec::new(),
                want: want.to_vec(),
                first: want.iter().find(|s| s.index == 0).copied(),
                stop: stop.to_vec(),
                start: start.to_vec(),
                wait: Vec::new(),
            };
        vec![
            row(
                "a list that adds a screen starts its loop",
                &[],
                &[asked(0, one), asked(1, one)],
                &[],
                &[asked(1, one)],
            ),
            row(
                "a list that drops a screen stops its loop",
                &[asked(1, one)],
                &[asked(0, one)],
                &[1],
                &[],
            ),
            PlanRow {
                wait: vec![asked(1, two)],
                ..row(
                    "S8-6: a resized screen's new loop waits for its old one to end",
                    &[asked(1, one)],
                    &[asked(0, one), asked(1, two)],
                    &[1],
                    &[],
                )
            },
            PlanRow {
                wait: vec![viewed],
                ..row(
                    "a screen shown at another view restarts its loop like a resized one",
                    &[asked(1, one)],
                    &[asked(0, one), viewed],
                    &[1],
                    &[],
                )
            },
            PlanRow {
                retiring: vec![1],
                wait: vec![asked(1, two)],
                ..row(
                    "S8-6: a screen asked while its index retires waits, the others start",
                    &[],
                    &[asked(0, one), asked(1, two), asked(2, one)],
                    &[],
                    &[asked(2, one)],
                )
            },
            PlanRow {
                retiring: vec![1],
                ..row(
                    "a retiring index the list leaves out holds nothing back",
                    &[asked(2, one)],
                    &[asked(0, one), asked(2, one)],
                    &[],
                    &[],
                )
            },
            row(
                "a list that repeats the running screens keeps their loops",
                &[asked(1, one), asked(2, one)],
                &[asked(0, one), asked(1, one), asked(2, one)],
                &[],
                &[],
            ),
            row(
                "a screen moved but not resized keeps its loop",
                &[asked(1, one)],
                &[asked(0, one), moved],
                &[],
                &[],
            ),
            row(
                "an index the list repeats is the first of it",
                &[],
                &[asked(0, one), asked(1, one), asked(1, two)],
                &[],
                &[asked(1, one)],
            ),
            row(
                "index 0 is the first screen, the first of it in the list, never a further one",
                &[],
                &[asked(0, two), asked(0, one)],
                &[],
                &[],
            ),
            row(
                "a list without screen 0 keeps the first record",
                &[asked(1, one)],
                &[asked(1, one)],
                &[],
                &[],
            ),
            row(
                "an empty list stops every further screen",
                &[asked(1, one), asked(2, two)],
                &[],
                &[1, 2],
                &[],
            ),
            row(
                "an index past the last slot stays out",
                &[],
                &[asked(0, one), asked(SCREENS_MAX as u8, one)],
                &[],
                &[],
            ),
            row(
                "S8-4: a screen at a mode the first screen would not get stays out",
                &[],
                &[
                    asked(0, one),
                    asked(1, mode(1921, 1080, 60)),
                    asked(2, mode(1920, 1080, 0)),
                    asked(3, mode(65_535, 65_535, 60)),
                ],
                &[],
                &[],
            ),
            row(
                "S8-4: a running screen resized past the rules stops and stays out",
                &[asked(1, one)],
                &[asked(0, one), asked(1, mode(1920, 0, 60))],
                &[1],
                &[],
            ),
            row(
                "S8-4: a refused screen leaves its index to the next of it",
                &[],
                &[asked(0, one), asked(1, mode(1921, 1080, 60)), asked(1, two)],
                &[],
                &[asked(1, two)],
            ),
        ]
    }

    /// A loop in a build that does not look at its stop until `gate` drops.
    fn building(ask: Screen) -> (ScreenHandle, std::sync::mpsc::Sender<()>) {
        let (gate, held) = std::sync::mpsc::channel::<()>();
        let stop = Arc::new(AtomicBool::new(false));
        let ran = stop.clone();
        let thread = std::thread::spawn(move || {
            let _ran = ran;
            let _ = held.recv_timeout(std::time::Duration::from_secs(10));
        });
        let handle = ScreenHandle {
            ask,
            share: Arc::default(),
            stop,
            moved: Arc::default(),
            built: Arc::default(),
            encodes: Arc::default(),
            thread: Some(thread),
        };
        (handle, gate)
    }

    /// The first record, the stopped loops, the started screens and the waiting ones after a
    /// set running `row.running` past a 1080p60 first screen, with `row.retiring` mid-build,
    /// applies `row.want`.
    fn applied(row: &PlanRow) -> (Screen, Vec<u8>, Vec<Screen>, Vec<Screen>) {
        let (base, _frames, _told, _wire) = kwin_base();
        let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
        let first = asked(0, mode(1920, 1080, 60));
        let at_hello = std::iter::once(first).chain(row.running.iter().copied());
        let mut set = ScreenSet::new(base, screens_rx, at_hello.collect());
        let running: Vec<Screen> = set.loops.iter().map(|h| h.ask).collect();
        assert_eq!(running, row.running, "{}: the running screens", row.name);
        let mut gates = Vec::new();
        for &index in &row.retiring {
            let (handle, gate) = building(asked(index, first.mode));
            set.retiring.push(handle);
            gates.push(gate);
        }
        let before: Vec<(u8, Arc<AtomicBool>)> = set
            .loops
            .iter()
            .map(|h| (h.ask.index, h.stop.clone()))
            .collect();
        set.apply(row.want.clone());
        let stopped = before
            .iter()
            .filter(|(_, stop)| stop.load(Ordering::SeqCst))
            .map(|(index, _)| *index)
            .collect();
        let started = set
            .loops
            .iter()
            .filter(|h| !before.iter().any(|(_, stop)| Arc::ptr_eq(stop, &h.stop)))
            .map(|h| h.ask)
            .collect();
        let (kept, waiting) = (set.first, set.pending.clone());
        drop(gates);
        set.shutdown();
        (kept, stopped, started, waiting)
    }

    /// Every row, as the plan decides it for an HEVC session.
    #[test]
    fn each_list_plans_as_its_row_says() {
        let encoder = crate::encode::resolve();
        for row in plan_rows() {
            let plan = ScreenSet::plan(
                &row.want,
                &row.running,
                &row.retiring,
                &encoder,
                crate::encode::Codec::H265,
            );
            let expect = ScreenPlan {
                first: row.first,
                stop: row.stop.clone(),
                start: row.start.clone(),
                wait: row.wait.clone(),
            };
            assert_eq!(plan, expect, "{}", row.name);
        }
    }

    /// A Mac lists its screens in its own order. The 4K beside screen 0 builds before the
    /// MacBook beyond it, so the MacBook is placed against a screen that stands.
    #[test]
    fn screens_start_outward_from_screen_0() {
        let at = |index, x, mode| Screen {
            x,
            ..asked(index, mode)
        };
        let want = [
            at(0, 0, mode(2560, 1440, 60)),
            at(1, 5120, mode(3024, 1964, 60)),
            at(2, 2560, mode(3840, 2160, 60)),
        ];
        let encoder = crate::encode::resolve();
        let plan = ScreenSet::plan(&want, &[], &[], &encoder, crate::encode::Codec::H265);
        let order: Vec<u8> = plan.start.iter().map(|s| s.index).collect();
        assert_eq!(order, [2, 1]);
    }

    /// Every row, as the set applies it.
    #[test]
    fn the_set_applies_each_list_as_its_row_says() {
        for row in plan_rows() {
            let first = row.first.unwrap_or(asked(0, mode(1920, 1080, 60)));
            assert_eq!(
                applied(&row),
                (first, row.stop.clone(), row.start.clone(), row.wait.clone()),
                "{}",
                row.name
            );
        }
    }

    /// S8-6: a removed screen mid-build retires off the first screen's tick; asked again, it
    /// waits without a build slot until its old loop has ended, then starts.
    #[test]
    fn s8_6_a_removed_screen_retires_off_the_tick() {
        let (base, _frames, _told, _wire) = kwin_base();
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let one = mode(1920, 1080, 60);
        let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, one)]);
        let (handle, gate) = building(asked(1, one));
        set.loops.push(handle);
        screens_tx.send(vec![asked(0, one)]).unwrap();
        set.poll(one, Picture::of(one));
        assert!(set.loops.is_empty(), "screen 1 still runs");
        assert_eq!(set.retiring.len(), 1, "screen 1 was joined on the tick");
        let next_build = set.next_build;
        screens_tx.send(vec![asked(0, one), asked(1, one)]).unwrap();
        set.poll(one, Picture::of(one));
        assert!(set.loops.is_empty(), "screen 1 started beside its old loop");
        assert_eq!(set.pending, vec![asked(1, one)]);
        assert_eq!(
            set.next_build, next_build,
            "a waiting start took a build slot"
        );
        drop(gate);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while set.loops.is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "screen 1 never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            set.poll(one, Picture::of(one));
        }
        assert!(set.retiring.is_empty() && set.pending.is_empty());
        assert_eq!(set.loops[0].ask, asked(1, one));
        set.shutdown();
    }

    /// A screen the client moves at its mode keeps its loop, which is handed the record to
    /// place again, as when the first moves; a primary flag alone places nothing and reaches
    /// the layout.
    #[test]
    fn a_moved_screen_keeps_its_loop_and_places_again() {
        let (base, _frames, mut told, _wire) = kwin_base();
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let one = mode(1920, 1080, 60);
        let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, one)]);
        let (handle, gate) = building(asked(1, one));
        let (stop, moved) = (handle.stop.clone(), handle.moved.clone());
        *handle.built.lock().unwrap() = Some(Screen {
            stream: 2,
            ..asked(1, one)
        });
        set.loops.push(handle);
        let right = Screen {
            x: 1920,
            ..asked(1, one)
        };
        screens_tx.send(vec![asked(0, one), right]).unwrap();
        set.poll(one, Picture::of(one));
        assert!(!stop.load(Ordering::SeqCst), "a move stopped the loop");
        assert_eq!(moved.lock().unwrap().take(), Some(right));
        let primary = Screen {
            primary: true,
            ..right
        };
        screens_tx.send(vec![asked(0, one), primary]).unwrap();
        set.poll(one, Picture::of(one));
        assert_eq!(*moved.lock().unwrap(), None, "a primary flag placed it");
        let mut layout = None;
        while let Ok(tell) = told.try_recv() {
            if let ScreenTell::Layout(l) = tell {
                layout = Some(l);
            }
        }
        assert_eq!(layout.map(|l| l[1].primary), Some(true));
        let first_left = Screen {
            x: -1920,
            ..asked(0, one)
        };
        screens_tx.send(vec![first_left, primary]).unwrap();
        set.poll(one, Picture::of(one));
        assert_eq!(*moved.lock().unwrap(), Some(primary), "the first moved");
        drop(gate);
        set.shutdown();
    }

    /// Shutdown waits for a retiring loop as for a running one.
    #[test]
    fn shutdown_joins_a_retiring_loop() {
        let (base, _frames, _told, _wire) = kwin_base();
        let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
        let mut set = ScreenSet::new(base, screens_rx, Vec::new());
        let (handle, gate) = building(asked(1, mode(1920, 1080, 60)));
        let stop = handle.stop.clone();
        set.retiring.push(handle);
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(gate);
        });
        set.shutdown();
        assert_eq!(
            Arc::strong_count(&stop),
            1,
            "a retiring loop outlived shutdown"
        );
        release.join().unwrap();
    }

    /// S8-3: a session that moved under its screens restarts each on the new base with the
    /// client's list unchanged, and drops one the new codec refuses (S8-4).
    #[test]
    fn s8_3_a_rebase_restarts_every_screen_on_the_new_base() {
        let (base, _frames, _told, _wire) = kwin_base();
        let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
        let (one, wide) = (mode(1920, 1080, 60), mode(5120, 1440, 60));
        let list = vec![asked(0, one), asked(1, one), asked(2, wide)];
        let mut set = ScreenSet::new(base, screens_rx, list);
        let old: Vec<Arc<AtomicBool>> = set.loops.iter().map(|h| h.stop.clone()).collect();
        assert_eq!(old.len(), 2, "both screens fit HEVC");
        set.rebase(|b| b.plan.codec = crate::encode::Codec::H264);
        for stop in &old {
            assert!(stop.load(Ordering::SeqCst), "an old loop was left running");
            assert_eq!(Arc::strong_count(stop), 1, "an old loop had not ended");
        }
        let asks: Vec<Screen> = set.loops.iter().map(|h| h.ask).collect();
        assert_eq!(asks, vec![asked(1, one)], "5120 px is past H.264's limit");
        assert_eq!(
            set.base.as_ref().map(|b| b.plan.codec),
            Some(crate::encode::Codec::H264)
        );
        set.shutdown();
    }

    /// On gamescope every further screen waits: the layout names screen 0 alone, which keeps
    /// the whole video, and a new list only changes what waits. A rebase onto KWin starts the
    /// waiting screens; a rebase back onto gamescope stops them and they wait again.
    #[test]
    fn gamescope_parks_further_screens_until_a_desktop() {
        use crate::vdisplay::Compositor::{Gamescope, Kwin};
        let (mut base, _frames, mut told, wire) = kwin_base();
        base.compositor = Gamescope;
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let one = mode(1920, 1080, 60);
        let three = vec![asked(0, one), asked(1, one), asked(2, one)];
        let mut set = ScreenSet::new(base, screens_rx, three.clone());
        assert!(set.loops.is_empty(), "a screen started on gamescope");
        assert_eq!(set.pending, three[1..]);
        set.poll(one, Picture::of(one));
        let Ok(ScreenTell::Layout(layout)) = told.try_recv() else {
            panic!("a layout is told at once");
        };
        assert_eq!(layout.len(), 1, "only screen 0 runs on gamescope");
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), SHARE_ALL);
        screens_tx.send(three[..2].to_vec()).unwrap();
        set.poll(one, Picture::of(one));
        assert!(
            set.loops.is_empty(),
            "a new list started a screen on gamescope"
        );
        assert_eq!(set.pending, three[1..2]);
        screens_tx.send(three.clone()).unwrap();
        set.poll(one, Picture::of(one));
        set.rebase(|b| b.compositor = Kwin);
        let running: Vec<Screen> = set.loops.iter().map(|h| h.ask).collect();
        assert_eq!(
            running,
            three[1..],
            "the desktop starts the waiting screens"
        );
        assert!(set.pending.is_empty());
        let started: Vec<Arc<AtomicBool>> = set.loops.iter().map(|h| h.stop.clone()).collect();
        set.rebase(|b| b.compositor = Gamescope);
        for stop in &started {
            assert_eq!(Arc::strong_count(stop), 1, "a loop outlived the switch");
        }
        assert!(set.loops.is_empty(), "a screen kept running on gamescope");
        assert_eq!(set.pending, three[1..], "the screens wait again");
        set.shutdown();
    }

    /// A further screen keeps only a view its mode can be scaled to, and weighs in the split at
    /// the picture it encodes.
    #[test]
    fn a_further_screen_is_framed_only_for_a_view_inside_its_mode() {
        let (one, qhd) = (mode(1920, 1080, 60), mode(2560, 1440, 60));
        let set_at = |view| {
            let (base, _frames, _told, wire) = kwin_base();
            let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
            let second = Screen {
                view: Some(view),
                ..asked(1, qhd)
            };
            let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, one), second]);
            let kept = set.loops[0].ask.view;
            set.shutdown();
            (kept, wire.primary_share.load(Ordering::Relaxed))
        };
        assert_eq!(set_at((1920, 1080)), (Some((1920, 1080)), 500));
        for too_big in [(3840, 2160), (2560, 1440), (1921, 1080)] {
            assert_eq!(set_at(too_big), (None, 360), "{too_big:?}");
        }
    }

    /// One split: the first screen's mode and the picture its encoder takes it to, a further
    /// screen's ask and the picture its build encodes; the first's share after the set polls.
    struct SplitRow {
        name: &'static str,
        first: (punktfunk_core::Mode, punktfunk_core::Mode),
        further: (Screen, Option<punktfunk_core::Mode>),
        first_share: u16,
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn split_rows() -> Vec<SplitRow> {
        use crate::native::tests::Verdict::Wanted;
        let (one, qhd, uhd) = (mode(1920, 1080, 60), mode(2560, 1440, 60), mode(3840, 2160, 60));
        let viewed = |mode, view| Screen { view: Some(view), ..asked(1, mode) };
        let row = |name, first, further, first_share, verdict| SplitRow {
            name, first, further, first_share, verdict,
        };
        vec![
            row("two screens at one size: half each", (one, one), (asked(1, one), None), 500,
                Wanted),
            row("a first screen framed at its view weighs the view", (uhd, one),
                (asked(1, one), None), 500, Wanted),
            row("a first screen whose framing fell back weighs what it encodes", (uhd, uhd),
                (asked(1, one), None), 800, Wanted),
            row("a further screen framed at its view weighs the view", (one, one),
                (viewed(qhd, (1920, 1080)), Some(one)), 500, Wanted),
            row("a further screen whose framing fell back weighs what it encodes",
                (one, one), (viewed(qhd, (1920, 1080)), Some(qhd)), 360, Wanted),
        ]
    }

    /// The split of the video between the first screen and a further one, each at the
    /// picture its encoder takes; a further one not yet built at the view it asked.
    #[test]
    fn geometry_rows() {
        for r in split_rows() {
            let (base, _frames, _told, wire) = kwin_base();
            let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
            let (first_mode, first_picture) = r.first;
            let (further, encodes) = r.further;
            let list = vec![asked(0, first_mode), further];
            let mut set = ScreenSet::new(base, screens_rx, list);
            *set.loops[0].encodes.lock().unwrap() = encodes.map(Picture::of);
            set.poll(first_mode, Picture::of(first_picture));
            let share = wire.primary_share.load(Ordering::Relaxed);
            set.shutdown();
            assert_eq!(share, r.first_share, "{} ({:?})", r.name, r.verdict);
        }
    }

    /// U7: a further screen is priced at its asked view until it builds, then at what its
    /// build encodes: one whose framing fell back to 2560×1440 weighs 2560×1440 from the next
    /// poll.
    #[test]
    fn a_further_screen_is_priced_at_what_it_encodes() {
        let verdict = crate::native::tests::Verdict::Wanted;
        let (one, qhd) = (mode(1920, 1080, 60), mode(2560, 1440, 60));
        let (base, _frames, _told, wire) = kwin_base();
        let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
        let further = Screen {
            view: Some((1920, 1080)),
            ..asked(1, qhd)
        };
        let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, one), further]);
        set.poll(one, Picture::of(one));
        let asked_share = wire.primary_share.load(Ordering::Relaxed);
        *set.loops[0].encodes.lock().unwrap() = Some(Picture::of(qhd));
        set.poll(one, Picture::of(one));
        let share = wire.primary_share.load(Ordering::Relaxed);
        set.shutdown();
        assert_eq!((asked_share, share), (500, 360), "{verdict:?}");
    }

    /// S8-5: the first screen's new mode re-splits the video with no new list.
    #[test]
    fn s8_5_the_first_screens_new_mode_re_splits_the_video() {
        let (base, _frames, _told, wire) = kwin_base();
        let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
        let one = mode(1920, 1080, 60);
        let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, one), asked(1, one)]);
        set.poll(one, Picture::of(one));
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), 500);
        let uhd = mode(3840, 2160, 60);
        set.poll(uhd, Picture::of(uhd));
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), 800);
        // Shown at 1080p, the first screen weighs what it encodes.
        set.poll(uhd, Picture::of(one));
        assert_eq!(wire.primary_share.load(Ordering::Relaxed), 500);
        set.shutdown();
    }

    /// S8-7: a restarted screen continues its index's stream, so its old loop has ended before
    /// the new one runs: one loop holds the index's sequence.
    #[test]
    fn s8_7_a_restarted_screen_runs_after_its_old_loop_ended() {
        let (base, _frames, _told, _wire) = kwin_base();
        let (_screens_tx, screens_rx) = std::sync::mpsc::channel();
        let (one, two) = (mode(1920, 1080, 60), mode(2560, 1440, 60));
        let mut set = ScreenSet::new(base, screens_rx, vec![asked(0, one), asked(1, one)]);
        let old = set.loops[0].stop.clone();
        set.apply(vec![asked(0, one), asked(1, two)]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !set.loops.iter().any(|h| h.ask == asked(1, two)) {
            assert!(
                std::time::Instant::now() < deadline,
                "screen 1 never restarted"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            set.poll(one, Picture::of(one));
        }
        assert_eq!(
            Arc::strong_count(&old),
            1,
            "the old loop ran beside the new"
        );
        assert_eq!(
            Arc::strong_count(&set.seqs[1]),
            2,
            "two loops held one sequence"
        );
        set.shutdown();
    }

    /// What a fake further screen's encoder was asked.
    #[derive(Default)]
    struct EncAsks {
        /// The wire index of each submit.
        submits: Vec<u32>,
        /// How many submits came before each in-place reset.
        resets: Vec<usize>,
        keyframes: u32,
    }

    /// An encoder that logs what it is asked and stops the loop once `until` holds. It answers
    /// each submit with one access unit when it `encodes`, and never answers when it does not.
    struct LoggedEnc<F> {
        asks: Arc<std::sync::Mutex<EncAsks>>,
        encodes: bool,
        owed: usize,
        /// The index of its last unit, from an encoder that numbers its own and leaves out every
        /// second one.
        own: Option<u32>,
        until: F,
        wire: Arc<ScreenWire>,
        stop: Arc<AtomicBool>,
    }

    impl<F: Fn(&EncAsks, &ScreenWire) -> bool + Send> crate::encode::Encoder for LoggedEnc<F> {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
            unreachable!("the loop numbers every submit")
        }
        fn submit_indexed(
            &mut self,
            _frame: &crate::capture::CapturedFrame,
            wire_index: u32,
        ) -> Result<()> {
            let mut asks = self.asks.lock().unwrap();
            asks.submits.push(wire_index);
            self.owed += 1;
            if (self.until)(&asks, &self.wire) {
                self.stop.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<crate::encode::EncodedFrame>> {
            if !self.encodes || self.owed == 0 {
                return Ok(None);
            }
            self.owed -= 1;
            self.own = self.own.map(|i| i + 2);
            Ok(Some(crate::encode::EncodedFrame {
                data: vec![0; 8],
                pts_ns: 0,
                keyframe: false,
                recovery_anchor: false,
                recovery_point: false,
                recovery_close: false,
                chunk_aligned: false,
            }))
        }
        fn wire_index(&self) -> Option<u32> {
            self.own
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
        fn reset(&mut self) -> bool {
            let mut asks = self.asks.lock().unwrap();
            let submits = asks.submits.len();
            asks.resets.push(submits);
            self.owed = 0;
            true
        }
        fn request_keyframe(&mut self) {
            self.asks.lock().unwrap().keyframes += 1;
        }
    }

    /// A display that never comes up. Its `last` create stops the screen's loop.
    #[derive(Default)]
    struct DownDisplay {
        creates: Arc<AtomicU32>,
        last: u32,
        stop: Arc<AtomicBool>,
    }

    impl crate::vdisplay::VirtualDisplay for DownDisplay {
        fn kind(&self) -> crate::vdisplay::DisplayKind {
            crate::vdisplay::DisplayKind::Own(crate::vdisplay::Compositor::Kwin)
        }
        fn create(
            &mut self,
            _screen: &crate::vdisplay::Screen,
        ) -> Result<crate::vdisplay::VirtualOutput> {
            if self.creates.fetch_add(1, Ordering::SeqCst) + 1 == self.last {
                self.stop.store(true, Ordering::SeqCst);
            }
            anyhow::bail!("the compositor is not up")
        }
    }

    /// `run`'s display, on `vd`.
    fn shown_on(vd: DownDisplay, base: &ScreenBase, run: &ScreenRun) -> ScreenDisplay {
        ScreenDisplay {
            vd: Box::new(vd),
            plan: base.plan,
            intent: screen_intent(&run.ask, base),
            who: Some([4; 32]),
            glass: Default::default(),
        }
    }

    /// Screen 1 as its loop holds it, not yet built.
    fn screen_run() -> ScreenRun {
        let ask = asked(1, mode(1920, 1080, 60));
        ScreenRun {
            index: ask.index,
            stream: punktfunk_core::packet::screen_stream(ask.index),
            ask,
            mode: ask.mode,
            share: Arc::new(AtomicU16::new(SHARE_ALL / 2)),
            stop: Arc::default(),
            moved: Arc::default(),
            built: Arc::default(),
            encodes: Arc::default(),
            seq: Arc::default(),
            not_before: std::time::Instant::now(),
        }
    }

    /// The frame interval of a fake further screen.
    const TICK: std::time::Duration = std::time::Duration::from_millis(4);

    /// A pipeline of `capturer` and `enc` that delivers a frame every [`TICK`].
    fn pipeline(
        capturer: impl crate::capture::Capturer + 'static,
        enc: impl crate::encode::Encoder + 'static,
    ) -> Pipeline {
        use super::super::swap::tests::{frame, SMALL};
        use crate::native::geometry::{Geometry, Intent};
        let intent = Intent::of(mode(SMALL.0, SMALL.1, 60), None);
        Pipeline {
            capturer: Box::new(capturer),
            enc: Box::new(enc),
            frame: frame(SMALL),
            geometry: Geometry::of(intent, SMALL, TICK, Default::default()),
            node_id: 1,
            display_gen: None,
            bitrate_kbps: 20_000,
            #[cfg(target_os = "linux")]
            lease: None,
        }
    }

    /// Screen 1's loop on `capturer` until `until` holds at a submit; what its encoder was
    /// asked. The encoder answers when it `encodes`.
    fn streamed(
        capturer: impl crate::capture::Capturer + 'static,
        encodes: bool,
        until: impl Fn(&EncAsks, &ScreenWire) -> bool + Send + 'static,
    ) -> EncAsks {
        streamed_after(&mut 0, None, &mut 0, capturer, encodes, until)
    }

    /// [`streamed`] from unit `au_seq`, on the pipeline built after `rebuilds` losses. `own` is
    /// [`LoggedEnc::own`].
    fn streamed_after(
        au_seq: &mut u32,
        own: Option<u32>,
        rebuilds: &mut u32,
        capturer: impl crate::capture::Capturer + 'static,
        encodes: bool,
        until: impl Fn(&EncAsks, &ScreenWire) -> bool + Send + 'static,
    ) -> EncAsks {
        let (mut base, _frames, _told, wire) = kwin_base();
        let (send, _sent) = std::sync::mpsc::sync_channel(4096);
        base.send = Arc::new(send);
        let mut run = screen_run();
        let asks = Arc::new(std::sync::Mutex::new(EncAsks::default()));
        let enc = LoggedEnc {
            asks: asks.clone(),
            encodes,
            owed: 0,
            own,
            until,
            wire,
            stop: run.stop.clone(),
        };
        let mut pipe = pipeline(capturer, enc);
        let mut display = shown_on(DownDisplay::default(), &base, &run);
        stream_screen(
            &base,
            &mut run,
            &mut display,
            &mut pipe,
            0,
            au_seq,
            rebuilds,
        );
        std::mem::take(&mut *asks.lock().unwrap())
    }

    /// A source that delivers nothing and whose waits end at once.
    fn quick_source() -> pf_capture::FakeCapturer {
        pf_capture::FakeCapturer {
            feed: Some(Default::default()),
            ..Default::default()
        }
    }

    /// A unit from an encoder that numbers its own goes out under that index, and the next
    /// submit is numbered on from it.
    #[test]
    fn a_further_screen_follows_its_encoders_numbers() {
        let mut au_seq = 0;
        let until = |a: &EncAsks, _: &ScreenWire| a.submits.len() == 3;
        let asks = streamed_after(&mut au_seq, Some(0), &mut 0, quick_source(), true, until);
        assert_eq!((asks.submits, au_seq), (vec![0, 3, 5], 7));
    }

    /// A further screen's encoder that stops answering is rebuilt in place and asked for a
    /// keyframe, as the first screen's is.
    #[test]
    fn a_further_screens_silent_encoder_is_reset() {
        let until = |a: &EncAsks, _: &ScreenWire| !a.resets.is_empty() || a.submits.len() == 1000;
        let asks = streamed(quick_source(), false, until);
        assert_eq!(
            (asks.resets.len(), asks.keyframes),
            (1, 1),
            "resets and keyframe asks after {} submits with no access unit",
            asks.submits.len()
        );
    }

    /// The frames an encoder owes stay within what the stall window explains, and a reset
    /// drops them: the next submit is numbered from the last access unit again.
    #[test]
    fn a_further_screens_owed_frames_stay_bounded() {
        let until = |a: &EncAsks, _: &ScreenWire| {
            a.resets.first().is_some_and(|&at| a.submits.len() > at) || a.submits.len() == 1000
        };
        let asks = streamed(quick_source(), false, until);
        let most = asks.submits.iter().max().copied().unwrap_or_default();
        assert!(
            most <= 502,
            "{most} frames owed at 250 fps, 2 s explain 500"
        );
        assert_eq!(asks.submits.last(), Some(&0), "a reset kept what it owed");
    }

    /// A pause stops a further screen's frames until the client wants video again and the first
    /// screen has started. The next frame is a keyframe.
    #[test]
    fn a_further_screen_pauses_until_the_first_has_started() {
        use std::time::{Duration, Instant};
        let (mut base, _frames, _told, wire) = kwin_base();
        let (send, _sent) = std::sync::mpsc::sync_channel(4096);
        base.send = Arc::new(send);
        let mut run = screen_run();
        let submits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let until = {
            let (submits, wire) = (submits.clone(), wire.clone());
            move |a: &EncAsks, _: &ScreenWire| {
                submits.lock().unwrap().push((Instant::now(), a.keyframes));
                if a.submits.len() == 3 {
                    wire.pause.set(true);
                    let wire = wire.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(50));
                        wire.pause.set(false);
                        std::thread::sleep(Duration::from_millis(200));
                        wire.pause.first_started(wire.pause.get());
                    });
                }
                a.submits.len() == 5
            }
        };
        let enc = LoggedEnc {
            asks: Arc::default(),
            encodes: true,
            owed: 0,
            own: None,
            until,
            wire,
            stop: run.stop.clone(),
        };
        let mut pipe = pipeline(quick_source(), enc);
        let mut display = shown_on(DownDisplay::default(), &base, &run);
        stream_screen(&base, &mut run, &mut display, &mut pipe, 0, &mut 0, &mut 0);
        let submits = submits.lock().unwrap();
        let [_, _, (before, asked), (after, anew), (_, last)] = submits[..] else {
            panic!("{} submits", submits.len());
        };
        assert!(after - before >= Duration::from_millis(250), "ran on");
        assert_eq!((anew, last), (asked + 1, asked + 1), "one keyframe");
    }

    /// A further screen's capture that delivers in a pause has the whole rebuild budget again.
    /// One that dies before its first frame does not.
    #[test]
    fn a_further_screen_that_delivers_in_a_pause_has_the_whole_budget() {
        use super::super::swap::tests::{frame, SMALL};
        for (delivers, left) in [(true, 0), (false, 3)] {
            let (base, _frames, _told, wire) = kwin_base();
            wire.pause.set(true);
            let mut run = screen_run();
            let gone = Err(anyhow!("the capture is gone"));
            let frames = delivers.then(|| Ok(Some(frame(SMALL))));
            let capturer = pf_capture::FakeCapturer {
                frames: frames.into_iter().chain([gone]).collect(),
                ..quick_source()
            };
            let enc = LoggedEnc {
                asks: Arc::default(),
                encodes: true,
                owed: 0,
                own: None,
                until: |_: &EncAsks, _: &ScreenWire| panic!("a frame in the pause"),
                wire,
                stop: run.stop.clone(),
            };
            let mut pipe = pipeline(capturer, enc);
            let mut display = shown_on(DownDisplay::default(), &base, &run);
            let rebuilds = &mut 3;
            let ended = stream_screen(
                &base,
                &mut run,
                &mut display,
                &mut pipe,
                0,
                &mut 0,
                rebuilds,
            );
            assert!(matches!(ended, Ended::Lost(_)));
            assert_eq!(*rebuilds, left, "delivers {delivers}");
        }
    }

    /// A full further-screen encoder is polled before it gets a frame and gets none while it
    /// stays full. A frame it dropped is forgotten, with no reset and no keyframe. The new
    /// frame of the full tick goes out as new, at its own capture time.
    #[test]
    fn a_full_further_screen_encoder_is_polled_before_it_gets_a_frame() {
        use crate::encode_recovery::tests::{TwoSlots, FULL_THEN_DROPPED};
        let (mut base, _frames, _told, _wire) = kwin_base();
        let (send, sent) = std::sync::mpsc::sync_channel(64);
        base.send = Arc::new(send);
        let mut run = screen_run();
        let new = crate::capture::CapturedFrame {
            pts_ns: 7,
            ..super::super::swap::tests::frame(super::super::swap::tests::SMALL)
        };
        let source = pf_capture::FakeCapturer {
            frames: [Ok(None), Ok(None), Ok(Some(new))].into(),
            ..quick_source()
        };
        let (enc, asks) = TwoSlots::new(&FULL_THEN_DROPPED, run.stop.clone());
        let mut pipe = pipeline(source, enc);
        let mut display = shown_on(DownDisplay::default(), &base, &run);
        stream_screen(&base, &mut run, &mut display, &mut pipe, 0, &mut 0, &mut 0);
        let asks = asks.lock().unwrap();
        assert_eq!(asks.submits, [0, 1, 1, 2, 3]);
        assert_eq!((asks.resets, asks.keyframes), (0, 0));
        let sent: Vec<_> = (sent.try_iter())
            .filter_map(|m| match m {
                SendMsg::Frame(f) => {
                    Some((f.meta.frame_index, f.meta.repeat, f.meta.capture_ns == 7))
                }
                _ => None,
            })
            .collect();
        assert_eq!(sent, [(0, true, false), (1, false, true)]);
    }

    /// A further screen records each fresh frame's average quantizer into the session's shared
    /// counters and skips repeats of an unchanged picture.
    #[test]
    fn a_further_screen_records_fresh_qps_and_skips_repeats() {
        struct QpScreen {
            qps: std::collections::VecDeque<u32>,
            last_qp: Option<u32>,
            owed: usize,
            stop: Arc<AtomicBool>,
        }
        impl crate::encode::Encoder for QpScreen {
            fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
                self.owed += 1;
                Ok(())
            }
            fn poll(&mut self) -> Result<Option<crate::encode::EncodedFrame>> {
                if self.owed == 0 {
                    return Ok(None);
                }
                self.owed -= 1;
                self.last_qp = self.qps.pop_front();
                if self.qps.is_empty() {
                    self.stop.store(true, Ordering::Relaxed);
                }
                Ok(Some(crate::encode::EncodedFrame {
                    data: vec![0; 4],
                    pts_ns: 0,
                    keyframe: false,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }
            fn last_avg_qp(&self) -> Option<u32> {
                self.last_qp
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }
        let (mut base, _frames, _told, _wire) = kwin_base();
        let (send, sent) = std::sync::mpsc::sync_channel(16);
        base.send = Arc::new(send);
        let mut run = screen_run();
        let fresh = || super::super::swap::tests::frame(super::super::swap::tests::SMALL);
        // Fresh (22), repeat (48 -> skipped), fresh (34).
        let source = pf_capture::FakeCapturer {
            frames: [Ok(Some(fresh())), Ok(None), Ok(Some(fresh()))].into(),
            ..quick_source()
        };
        let enc = QpScreen {
            qps: [22, 48, 34].into(),
            last_qp: None,
            owed: 0,
            stop: run.stop.clone(),
        };
        let mut pipe = pipeline(source, enc);
        let mut display = shown_on(DownDisplay::default(), &base, &run);
        stream_screen(&base, &mut run, &mut display, &mut pipe, 0, &mut 0, &mut 0);
        assert_eq!(
            base.counters.encoder_qp.take(),
            Some((
                base.plan.codec.bit(),
                crate::telemetry::encoder_qp::QpSummary {
                    frames: 2,
                    mean: 28,
                    p90: 34,
                    max: 34,
                }
            ))
        );
        let qps = sent.try_iter().filter_map(|m| match m {
            SendMsg::Frame(f) => Some(f.meta.qp),
            _ => None,
        });
        assert_eq!(qps.collect::<Vec<_>>(), [Some(22), None, Some(34)]);
    }

    /// An encoder that cuts its units to the wire's shards once it knows their size, as
    /// PyroWave's does. Its second unit ends the loop.
    struct Sharded {
        shard: Option<usize>,
        owed: usize,
        sent: usize,
        stop: Arc<AtomicBool>,
    }

    impl crate::encode::Encoder for Sharded {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
            self.owed += 1;
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<crate::encode::EncodedFrame>> {
            if self.owed == 0 {
                return Ok(None);
            }
            self.owed -= 1;
            self.sent += 1;
            self.stop.store(self.sent == 2, Ordering::SeqCst);
            Ok(Some(crate::encode::EncodedFrame {
                data: vec![0; 8],
                pts_ns: 0,
                keyframe: true,
                recovery_anchor: false,
                recovery_point: false,
                recovery_close: false,
                chunk_aligned: self.shard.is_some(),
            }))
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
        fn set_wire_chunking(&mut self, shard_payload: usize) {
            self.shard = Some(shard_payload);
        }
    }

    /// A PyroWave session's further screen tells the client that its units are cut to the wire's
    /// shards, as the first screen does. The client refuses a unit that does not say so.
    #[test]
    fn a_further_pyrowave_screen_marks_its_units_shard_aligned() {
        use punktfunk_core::packet::USER_FLAG_CHUNK_ALIGNED;
        let picture = u32::from(FLAG_PIC | FLAG_SOF);
        for (shard, flags) in [
            (None, picture),
            (Some(1408), picture | USER_FLAG_CHUNK_ALIGNED),
        ] {
            let (mut base, _frames, _told, _wire) = kwin_base();
            let (send, sent) = std::sync::mpsc::sync_channel(64);
            base.send = Arc::new(send);
            let mut run = screen_run();
            let plan = crate::session_plan::SessionPlan {
                codec: crate::encode::Codec::PyroWave,
                wire_chunk: shard,
                ..base.plan
            };
            let mut pipe = pipeline(quick_source(), super::super::swap::tests::NullEnc);
            let stop = run.stop.clone();
            let (enc, _) = crate::session_plan::open_session_encoder_with(
                &base.terms.encoder,
                &plan,
                &*pipe.capturer,
                &pipe.frame,
                None,
                60,
                |_| 20_000_000,
                8,
                None,
                0,
                |_, _| {
                    Ok(Box::new(Sharded {
                        shard: None,
                        owed: 0,
                        sent: 0,
                        stop: stop.clone(),
                    }))
                },
            )
            .expect("the encoder opens");
            pipe.enc = enc;
            let mut display = shown_on(DownDisplay::default(), &base, &run);
            stream_screen(&base, &mut run, &mut display, &mut pipe, 0, &mut 0, &mut 0);
            let sent: Vec<_> = (sent.try_iter())
                .filter_map(|m| match m {
                    SendMsg::Frame(f) => Some(f.meta.flags),
                    _ => None,
                })
                .collect();
            assert_eq!(sent, [flags; 2], "wire shards of {shard:?} bytes");
        }
    }

    /// A further screen's encoder that takes no new rate in place is opened anew at its share of
    /// it, under the same epoch and frame count. One that would encode another size than the
    /// client was told is not taken: the old encoder runs on, and the next rate waits its turn.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_further_screen_reopens_an_encoder_that_refuses_a_rate() {
        use super::super::{fake_desk, swap::tests::frame};
        use crate::native::geometry::{Geometry, Intent};
        use punktfunk_core::video_fit::Reframe;
        const TICKS: usize = 12;
        for (told, taken) in [(fake_desk::SIZE, true), ((320, 180), false)] {
            let (mut base, _frames, _told, wire) = kwin_base();
            let (send, sent) = std::sync::mpsc::sync_channel(64);
            base.send = Arc::new(send);
            let mut run = screen_run();
            let live = base.live_bitrate.clone();
            let enc = LoggedEnc {
                asks: Arc::default(),
                encodes: true,
                owed: 0,
                own: None,
                // The rate moves before the second frame and the fourth.
                until: move |a: &EncAsks, _: &ScreenWire| {
                    match a.submits.len() {
                        1 => live.store(30_000, Ordering::Relaxed),
                        3 => live.store(29_000, Ordering::Relaxed),
                        _ => {}
                    }
                    false
                },
                wire,
                stop: run.stop.clone(),
            };
            // The loop ends with the last frame of its source.
            let mut frames: std::collections::VecDeque<_> = (0..TICKS)
                .map(|_| Ok(Some(frame(fake_desk::SIZE))))
                .collect();
            frames.push_back(Err(anyhow::anyhow!("the output went away")));
            let source = pf_capture::FakeCapturer {
                frames,
                ..quick_source()
            };
            let mut pipe = pipeline(source, enc);
            let (w, h) = fake_desk::SIZE;
            pipe.frame = frame(fake_desk::SIZE);
            pipe.geometry = Geometry::of(
                Intent::of(mode(w, h, 60), None),
                fake_desk::SIZE,
                TICK,
                Reframe::full(told),
            );
            fake_desk::captured();
            let mut display = shown_on(DownDisplay::default(), &base, &run);
            let log = crate::encode_recovery::tests::logged(|| {
                stream_screen(&base, &mut run, &mut display, &mut pipe, 3, &mut 0, &mut 0);
            });
            let sent: Vec<_> = (sent.try_iter())
                .filter_map(|m| match m {
                    SendMsg::Frame(f) => Some(f),
                    _ => None,
                })
                .collect();
            let numbered: Vec<_> = (sent.iter())
                .map(|f| (f.meta.epoch, f.meta.frame_index))
                .collect();
            let want: Vec<_> = (0..TICKS as u32).map(|i| (3, i)).collect();
            assert_eq!(numbered, want, "told {told:?}: {log}");
            // The desk's encoder writes its rate first; the refusing one writes eight zeros.
            let rates: Vec<_> = (sent.iter())
                .map(|f| u64::from_le_bytes(f.data[..8].try_into().unwrap()))
                .collect();
            let bps = u64::from(enc_of(&base, &run).enc_kbps(30_000)) * 1000;
            let anew = rates.iter().skip(1).all(|&r| r != 0) && rates[1] == bps;
            assert_eq!((rates[0], anew), (0, taken), "told {told:?}: {rates:?}");
            assert_eq!(
                log.matches("rebuilt at new bitrate").count(),
                usize::from(taken)
            );
            assert_eq!(
                log.matches("keeping the current rate").count(),
                usize::from(!taken),
                "{log}"
            );
        }
    }

    /// A still desktop: a source that delivers nothing, so each wait runs to its deadline.
    /// `pokes` counts what its poke was fired.
    #[derive(Default)]
    struct StillSource {
        pokes: Arc<AtomicU32>,
    }

    impl crate::capture::Capturer for StillSource {
        fn next_frame(
            &mut self,
            _: pf_capture::FirstFrame,
        ) -> Result<crate::capture::CapturedFrame> {
            anyhow::bail!("a still desktop")
        }
        fn try_latest(&mut self) -> Result<Option<crate::capture::CapturedFrame>> {
            Ok(None)
        }
        fn feed(&mut self) -> Option<&mut dyn pf_capture::Feed> {
            Some(self)
        }
    }

    impl pf_capture::Feed for StillSource {
        fn wait_arrival(&mut self, deadline: std::time::Instant) {
            std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
        }
        fn arrival_poke(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
            let pokes = self.pokes.clone();
            Some(Arc::new(move || {
                pokes.fetch_add(1, Ordering::SeqCst);
            }))
        }
    }

    /// A keyframe asked inside the window of the last one is served once the window passes,
    /// with no second ask.
    #[test]
    fn a_further_screens_keyframe_ask_is_kept_until_its_window_opens() {
        // The clock starts at the first submit: the setup before it can outlast the limit.
        let begun = std::sync::OnceLock::new();
        let until = move |a: &EncAsks, wire: &ScreenWire| {
            if a.submits.len() == 1 {
                wire.ask_keyframe(punktfunk_core::packet::screen_stream(1));
            }
            let begun = begun.get_or_init(std::time::Instant::now);
            a.keyframes > 0 || begun.elapsed() > std::time::Duration::from_millis(500)
        };
        let asks = streamed(StillSource::default(), true, until);
        assert_eq!(asks.keyframes, 1, "the ask was dropped");
    }

    /// A capture lost while its compositor is down is rebuilt until the compositor is back: the
    /// screen outlasts the four tries of one build.
    #[test]
    fn a_further_screen_outlasts_a_capture_outage() {
        let (base, _frames, _told, _wire) = kwin_base();
        let mut run = screen_run();
        let creates = Arc::new(AtomicU32::new(0));
        let vd = DownDisplay {
            creates: creates.clone(),
            last: 5,
            stop: run.stop.clone(),
        };
        let mut display = shown_on(vd, &base, &run);
        let lost = pf_capture::FakeCapturer {
            frames: [Err(anyhow::anyhow!("the output went away"))].into(),
            ..Default::default()
        };
        let pipe = pipeline(lost, super::super::swap::tests::NullEnc);
        run_pipelines(&base, &mut run, &mut display, pipe);
        assert_eq!(creates.load(Ordering::SeqCst), 5, "displays asked for");
    }

    /// A rung the source's recovery ladder leaves to the loop runs: here the encoder reset.
    #[test]
    fn a_further_screen_runs_its_sources_recovery_rung() {
        let source = pf_capture::FakeCapturer {
            events: [vec![pf_capture::SourceEvent::RunStage(
                pf_frame::recovery::Stage::EncoderReset,
            )]]
            .into(),
            supervised: Some(Default::default()),
            ..quick_source()
        };
        let asks = streamed(source, true, |a, _| a.submits.len() == 5);
        assert_eq!(
            asks.resets,
            [0],
            "the rung waited for a loop that never ran it"
        );
    }

    /// Only a frame the source delivered after the rebuild, and the encoder took, clears the
    /// loss count: a capture that dies again on its first frame runs the count out.
    #[test]
    fn a_further_screens_loss_count_clears_on_a_delivered_frame() {
        use super::super::swap::tests::{frame, SMALL};
        for (first, left) in [(Some(frame(SMALL)), 0), (None, 3)] {
            let mut rebuilds = 3;
            let source = pf_capture::FakeCapturer {
                frames: [Ok(first), Err(anyhow::anyhow!("the output went away"))].into(),
                ..quick_source()
            };
            streamed_after(&mut 0, None, &mut rebuilds, source, true, |_, _| false);
            assert_eq!(rebuilds, left);
        }
    }

    /// A still desktop costs a further screen a quarter of its rate once its repeats have
    /// sharpened the picture, as it costs the first screen.
    #[test]
    fn a_further_screen_slows_down_on_a_still_desktop() {
        let begun = std::time::Instant::now();
        let until = move |_: &EncAsks, _: &ScreenWire| {
            begun.elapsed() > std::time::Duration::from_millis(400)
        };
        let asks = streamed(StillSource::default(), true, until);
        let submits = asks.submits.len();
        assert!(
            submits < 50,
            "{submits} frames in 400 ms, 100 are the full rate"
        );
    }

    /// A keyframe ask ends the wait of the further screen it names, which is long on a still
    /// desktop.
    #[test]
    fn a_keyframe_ask_wakes_a_further_screen() {
        let source = StillSource::default();
        let pokes = source.pokes.clone();
        let until = |a: &EncAsks, wire: &ScreenWire| {
            wire.ask_keyframe(punktfunk_core::packet::screen_stream(1));
            a.submits.len() == 1
        };
        streamed(source, true, until);
        assert_eq!(pokes.load(Ordering::SeqCst), 1);
    }
}
