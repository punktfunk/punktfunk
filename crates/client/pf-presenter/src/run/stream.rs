//! One stream's life: start, the session events, mode switches, and the quick-action ring.

use super::events::touch_devices;
use super::pace::{bump_stats_tier, frame_interval_ns};
use super::restart::{restart_for, Dial, Restart, RestartFacts};
use super::*;
use pf_client_core::connect::ConnectOutcome;
use pf_client_core::session::launch_refusal;
use pf_client_core::shortcuts::Phase;
pub(super) use pf_client_core::sides::stream::{
    mic_taker, side_ask, side_lean, window_mode, SizeAsk,
};

impl StreamState {
    /// `wake` pushes a [`FrameWake`] when a frame lands in the empty queue ([`FrameQueue`]),
    /// so the run loop can block in `wait_event_timeout` and still present the instant a
    /// frame arrives.
    pub(super) fn new(
        params: SessionParams,
        force_software: Arc<AtomicBool>,
        wake: sdl3::event::EventSender,
        priority: PresentPriority,
        native_refresh_hz: u32,
        knobs: &crate::knobs::Knobs,
        chosen: Chosen,
    ) -> StreamState {
        let preset = params.hud_preset();
        // Rate we asked for, until Welcome resolves it. No frames flow before that,
        // so this only has to be sane, not right.
        let source_interval_ns = frame_interval_ns(
            params.mode.millihz(),
            native_refresh_hz.saturating_mul(1000),
        );
        let retry_params = params.clone();
        let handle = session::start(params);
        let frames = FrameQueue::new(
            handle.frames.clone(),
            std::task::Waker::from(Arc::new(FrameWaker(wake))),
        );
        StreamState::from_parts(
            handle,
            frames,
            retry_params,
            force_software,
            priority,
            knobs,
            chosen,
            preset,
            source_interval_ns,
        )
    }

    #[cfg(test)]
    pub(super) fn from_handle_for_test(
        handle: SessionHandle,
        params: SessionParams,
        force_software: Arc<AtomicBool>,
    ) -> StreamState {
        let preset = params.hud_preset();
        let frames = FrameQueue::new(handle.frames.clone(), std::task::Waker::noop().clone());
        let knobs = crate::knobs::read();
        StreamState::from_parts(
            handle,
            frames,
            params,
            force_software,
            PresentPriority::resolve("", 0),
            &knobs,
            Chosen {
                video_fit: VideoFit::default(),
                stats: StatsVerbosity::from_index(0),
                touch_mode: TouchMode::from_name(""),
                mouse_mode: MouseMode::from_name(""),
                invert_scroll: false,
            },
            preset,
            16_666_666,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        handle: SessionHandle,
        frames: FrameQueue,
        params: SessionParams,
        force_software: Arc<AtomicBool>,
        priority: PresentPriority,
        knobs: &crate::knobs::Knobs,
        chosen: Chosen,
        preset: Option<String>,
        source_interval_ns: i64,
    ) -> StreamState {
        let retry_params = params;
        StreamState {
            handle,
            frames,
            connector: None,
            capture: None,
            caps: None,
            cursor_chan: None,
            access: pf_client_core::access::SessionAccess::default(),
            session_notice: None,
            sends: Vec::new(),
            limited_said: false,
            launch_told: None,
            ending_game: None,
            host_notice: None,
            touch_mouse: crate::touch::SteamTouchMouse::new(in_gamescope()),
            cursor: crate::cursor_model::CursorModel::new(Instant::now()),
            force_software,
            canceled: false,
            user_stopping: false,
            redial: Redial::default(),
            ready_announced: false,
            hdr_meta: None,
            start_said: None,
            mode_line: String::new(),
            fp_hex: String::new(),
            native_mode: (0, 0, 0),
            native_mhz: 0,
            preset,
            clock_offset: None,
            video_e2e: None,
            _battery: None,
            hdr: false,
            hdr_untonemapped: false,
            win: PresentWindow::new(),
            last_snap: None,
            facts: DecodeFacts::default(),
            health_seen: None,
            store: FrameStore::new(usize::from(priority.fifo_capacity())),
            pacer: SourcePacer::new(knobs.pace_tail, knobs.vrr_pace),
            source_interval_ns,
            last_displayed_ns: 0,
            last_shown_pts_ns: 0,
            newest_turn: None,
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            pyro_latency_forced: false,
            health: PresentHealth::default(),
            osd: None,
            resize_pending: None,
            resize_sent_at: None,
            resize_requested: None,
            waits_sdr: false,
            mic_open: false,
            lone_size: (0, 0),
            split_sized: false,
            contain: false,
            shown_mode: None,
            titled: None,
            #[cfg(windows)]
            clock_boost: Default::default(),
            resize_overlay: ResizeIndicator::default(),
            last_video: None,
            screens: Default::default(),
            chosen,
            params: retry_params,
        }
    }

    /// How the picture fills its side: whole while a size the sides asked is on its way
    /// ([`Self::contain`]), else as the launch chose.
    pub(super) fn fit(&self) -> punktfunk_core::video_fit::VideoFit {
        match self.contain {
            true => punktfunk_core::video_fit::VideoFit::Fit,
            false => self.chosen.video_fit,
        }
    }

    /// Stop the pump and join its thread before any device-wide idle: the pump submits
    /// decode work to the shared device. The presenter lets go of the frame it holds for
    /// `side` first, so the decoder's teardown gets it back instead of freeing it under a
    /// redraw.
    /// The queued frames go before the join too: the pump's decoder waits for their tokens
    /// while this thread joins it. The pump notices `stop` within one frame-receive timeout.
    pub(super) fn shutdown(mut self, presenter: &mut Presenter, side: SideId) {
        self.screens = Default::default();
        self.handle.stop.store(true, Ordering::SeqCst);
        presenter.drop_video(side);
        self.store.clear();
        drop_queued(&self.handle.frames);
        if let Some(t) = self.handle.thread.take() {
            let _ = t.join();
        }
    }

    /// User exit: release capture, close with QUIT_CLOSE_CODE so the host tears down
    /// instead of lingering, stop the pump. The pump then emits `Ended(None)`.
    pub(super) fn request_quit(&mut self) {
        self.user_stopping = true;
        if let Some(cap) = &mut self.capture {
            cap.release(true);
        }
        if let Some(c) = &self.connector {
            c.disconnect_quit();
        }
        self.handle.stop.store(true, Ordering::SeqCst);
    }

    /// Ask the host for `mode` itself. A new size is shown at it, with no view. A rate change
    /// keeps the size, and core keeps the view of it. Without a connection it asks nothing.
    pub(super) fn ask_mode(&mut self, mode: Mode) -> Result<()> {
        let Some(c) = &self.connector else {
            return Ok(());
        };
        let live = c.mode();
        c.request_mode(mode)?;
        if (live.width, live.height) != (mode.width, mode.height) {
            self.params.view = None;
        }
        Ok(())
    }
}

/// Close a frame channel and drop what it still holds. A frame's release guard returns its
/// decoder slot as it drops, so the decoder's teardown never waits on a queue nobody reads;
/// a producer that sends after this gets its frame back and drops it.
pub(super) fn drop_queued<T>(frames: &async_channel::Receiver<T>) {
    frames.close();
    while frames.try_recv().is_ok() {}
}

type ArmedRecv<T> = std::pin::Pin<Box<dyn Future<Output = Result<T, async_channel::RecvError>>>>;

/// A decoder's frame channel, read so that each frame wakes the run loop. While the channel
/// is empty a receive stays armed with a waker that pushes [`FrameWake`]. The decoder's send
/// runs that waker on the decoder's own thread, so SDL's wait ends with no thread between.
/// The channel is the decoder's: depth 2, newest wins.
pub(super) struct FrameQueue<T: 'static = DecodedFrame> {
    rx: async_channel::Receiver<T>,
    armed: Option<ArmedRecv<T>>,
    waker: std::task::Waker,
}

impl<T: 'static> FrameQueue<T> {
    pub(super) fn new(rx: async_channel::Receiver<T>, waker: std::task::Waker) -> FrameQueue<T> {
        FrameQueue {
            rx,
            armed: None,
            waker,
        }
    }

    /// The oldest queued frame. `None` on an open channel leaves a receive armed, so the next
    /// send wakes the loop.
    pub(super) fn try_recv(&mut self) -> Option<T> {
        if self.armed.is_none() {
            match self.rx.try_recv() {
                Ok(frame) => return Some(frame),
                Err(async_channel::TryRecvError::Closed) => return None,
                Err(async_channel::TryRecvError::Empty) => {
                    let rx = self.rx.clone();
                    self.armed = Some(Box::pin(async move { rx.recv().await }));
                }
            }
        }
        let armed = self.armed.as_mut()?;
        let polled = armed
            .as_mut()
            .poll(&mut std::task::Context::from_waker(&self.waker));
        match polled {
            std::task::Poll::Ready(received) => {
                self.armed = None;
                received.ok()
            }
            std::task::Poll::Pending => None,
        }
    }

    /// The waker this queue arms with, for another decoder's queue.
    pub(super) fn waker(&self) -> &std::task::Waker {
        &self.waker
    }
}

/// Pushes [`FrameWake`]. It runs on the thread that sends into, or closes, a frame channel
/// with a receive armed.
struct FrameWaker(sdl3::event::EventSender);

impl std::task::Wake for FrameWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let _ = self.0.push_custom_event(FrameWake);
    }
}

/// Replace the params' requested w/h with `pw`×`ph`, the side's physical pixels (the whole
/// window with one side), × the render scale — even-floored (the host's
/// `validate_dimensions` rejects odd) and clamped to a sane minimum — keeping the resolved
/// refresh. Above 1x the view is the side's own pixels. Fullscreen, the window is the display.
pub(super) fn apply_match_window(
    params: &mut SessionParams,
    (pw, ph): (u32, u32),
    render_scale: f64,
    max_dim: u32,
) {
    let ((w, h), view) = window_mode(pw, ph, render_scale, max_dim);
    params.mode.width = w;
    params.mode.height = h;
    params.view = view;
    tracing::info!(
        w,
        h,
        ?view,
        "match-window: requesting the scaled window pixel size"
    );
}

/// `1920×1080@59.94`: a session's mode, for the title and the log.
fn mode_line(m: &Mode) -> String {
    let hz = punktfunk_core::config::hz_label(m.millihz());
    format!("{}×{}@{hz}", m.width, m.height)
}

/// Follow the live mode slot (any accepted ack — follower, another trigger, or rollback), title
/// the window with the picture on screen, and on Windows hold the compositor clock boosted while
/// that mode's rate needs it.
pub(super) fn hud_mode_tick(
    st: &mut StreamState,
    window: &mut sdl3::video::Window,
    title_base: &str,
) {
    let Some(c) = &st.connector else {
        return;
    };
    let m = c.mode();
    #[cfg(windows)]
    st.clock_boost
        .follow(crate::win32::window_monitor(window), m.millihz());
    // The title names the picture on screen: a host that scales sends less than its mode.
    let picture = st.last_video.unwrap_or((m.width, m.height));
    if st.titled != Some((picture, m.millihz())) {
        st.titled = Some((picture, m.millihz()));
        let (w, h) = picture;
        let hz = punktfunk_core::config::hz_label(m.millihz());
        let _ = window.set_title(&format!("{title_base} · {w}×{h}@{hz}"));
    }
    if st.shown_mode.is_some_and(|prev| prev != m) {
        st.mode_line = mode_line(&m);
        tracing::info!(mode = %st.mode_line, "stream mode switched");
        // A switch is a full host-side rebuild: the interval the cushion is bounded by
        // can change, and the gap must re-anchor the cadence estimate rather than slew over.
        st.source_interval_ns = frame_interval_ns(m.millihz(), 0);
        st.pacer.reset();
    }
    st.shown_mode = Some(m);
}

/// The size `mode` has on `window`'s panel as `fit` places it over `shown` pixels of the
/// window, and the size of that whole panel. Neither when the panel states no size or the
/// display's mode is unknown.
fn resized_on_glass(
    window: &sdl3::video::Window,
    mode: (u32, u32),
    shown: (u32, u32),
    fit: punktfunk_core::video_fit::VideoFit,
) -> crate::display_size::OnGlass {
    let Some(desktop) = super::shell::native_mode_of(window) else {
        return Default::default();
    };
    let desktop = (desktop.width, desktop.height);
    let panel = window_panel_mm(window);
    crate::display_size::OnGlass::of(mode, shown, desktop, panel, fit)
}

/// The size and view the stream launched with `p` asks for in `part` ([`side_ask`]), at that
/// launch's own Match-window and render scale.
fn stream_ask(
    p: &SessionParams,
    split: bool,
    split_sized: bool,
    part: (u32, u32),
    lone: (u32, u32),
) -> Option<SizeAsk> {
    let (scale, max_dim) = (p.render_scale, p.render_scale_max_dim);
    side_ask(
        split,
        p.match_window,
        split_sized,
        part,
        lone,
        scale,
        max_dim,
    )
}

/// Fire the debounced `Reconfigure` toward `target` ([`side_ask`]) once [`resize_decision`]
/// settles, with the size the picture then has over `shown` pixels of the glass.
/// [`resize_decision`] owns the debounce, the spacing between requests (the accept ack
/// round-trips in milliseconds, so the spacing also keeps ~one request outstanding), the
/// clamp, and the once-per-ask rule. `persist` hears the window's logical size at each settle.
/// `true` when an ask went out.
pub(super) fn resize_tick(
    st: &mut StreamState,
    window: &sdl3::video::Window,
    target: SizeAsk,
    shown: (u32, u32),
    persist: Option<&mut dyn FnMut(u32, u32)>,
) -> bool {
    let Some(c) = &st.connector else {
        return false; // not connected yet — the pending stamp survives until we are
    };
    let m = c.mode();
    match resize_decision(
        Instant::now(),
        &mut st.resize_pending,
        st.resize_sent_at,
        st.resize_requested,
        ((m.width, m.height), st.params.view),
        target,
    ) {
        ResizeAction::Wait => false,
        ResizeAction::Settled(target) => {
            // Persist the window's logical size for the next launch even when no request
            // goes out (e.g. resized back to the streamed size).
            if let Some(persist) = persist {
                let (lw, lh) = window.size();
                persist(lw, lh);
            }
            let Some(((w, h), view)) = target else {
                return false;
            };
            tracing::info!(w, h, ?view, "window resized — requesting mode switch");
            // The live rate stays, fraction and all.
            let mode = Mode {
                width: w,
                height: h,
                ..m
            };
            // The mode follows the window, so the picture covers it.
            let on = resized_on_glass(window, (w, h), shown, st.params.video_fit);
            let size = punktfunk_core::quic::DisplaySize::changed(on.picture);
            let monitor = punktfunk_core::quic::DisplaySize::changed(on.monitor);
            if c.request_mode_on_monitor(mode, Some(view.unwrap_or((w, h))), size, monitor)
                .is_err()
            {
                tracing::warn!("mode-switch request dropped — control channel closed");
            }
            // A redial asks for the connector's mode; the view and the sizes ride beside it.
            (st.params.view, st.params.display_mm) = (view, on.picture);
            st.params.monitor_mm = on.monitor;
            st.resize_requested = Some(((w, h), view));
            st.resize_sent_at = Some(Instant::now());
            // Scrim + spinner until a frame at this size lands: the live drag stays
            // sharp; only the host's rebuild gap is covered.
            st.resize_overlay.steering((w, h), view, Instant::now());
            true
        }
    }
}

/// What one [`resize_decision`] tick decided.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ResizeAction {
    /// Nothing to do yet — the pending stamp is kept so a later tick retries.
    Wait,
    /// Debounce settled (caller persists the window size). `None` when the ask needs no
    /// switch (equal to the streamed mode and view, or this exact ask was already sent).
    Settled(Option<SizeAsk>),
}

/// Debounce to resize-end, ≥ 1 s between requests, physical pixels even-floored and
/// clamped ≥ 320×200, skip when the mode and view are what streams, each distinct ask at
/// most once (covers rejected sizes and host-side rollbacks). A clamped mode still moves
/// its view.
pub(super) fn resize_decision(
    now: Instant,
    pending: &mut Option<Instant>,
    sent_at: Option<Instant>,
    requested: Option<SizeAsk>,
    current: SizeAsk,
    (pixel_size, view): SizeAsk,
) -> ResizeAction {
    const DEBOUNCE: Duration = Duration::from_millis(400);
    const SPACING: Duration = Duration::from_secs(1);
    let Some(since) = *pending else {
        return ResizeAction::Wait;
    };
    if now.duration_since(since) < DEBOUNCE {
        return ResizeAction::Wait;
    }
    if sent_at.is_some_and(|at| now.duration_since(at) < SPACING) {
        return ResizeAction::Wait; // keep the pending stamp — a later tick retries
    }
    *pending = None;
    let target = (
        ((pixel_size.0 & !1).max(320), (pixel_size.1 & !1).max(200)),
        view,
    );
    if current == target || requested == Some(target) {
        return ResizeAction::Settled(None);
    }
    ResizeAction::Settled(Some(target))
}

/// The host runs on another compositor, which may take the size the last one refused: forget
/// the last ask and restamp the debounce. [`resize_decision`] still skips a size that streams.
/// Game Mode (`pinned`) starts at the size last asked, or keeps its own, so arriving there asks
/// nothing and shows no scrim; leaving it asks.
fn ask_again(
    pinned: bool,
    pending: &mut Option<Instant>,
    requested: &mut Option<SizeAsk>,
    now: Instant,
) {
    if pinned {
        return;
    }
    *requested = None;
    *pending = Some(now);
}

/// Whether the host forwards its pointer to this client. `offered`: this session asked for it
/// at connect, which it does in Desktop mouse mode only.
fn forwards_cursor(offered: bool, host_caps: u8) -> bool {
    offered && host_caps & punktfunk_core::quic::HOST_CAP_CURSOR != 0
}

/// Resize-in-progress overlay. A mid-stream Match-window switch takes the host a rebuild
/// of virtual display + encoder; the first new-mode frame is an IDR the decoder re-inits
/// on. A scrim + spinner from request until the sharp new-resolution frame is on screen.
///
/// Driven by signals the presenter already has (no new protocol):
/// * START — [`resize_tick`] reports the mode and view it just requested (`steering`).
/// * END — decode reports each frame's dimensions; when they reach either (`decoded`): a
///   host that reads the view encodes it, any other host the mode. The accepted-switch ack
///   alone cannot end it: the ack round-trips in milliseconds, ahead of the host's rebuild.
/// * REFUSED — the host refused a switch (`refusals`): no frame at the target is coming.
/// * TIMEOUT — a switch that never delivers the exact target (cap, or corrective ack);
///   `tick` clears it after [`ResizeIndicator::TIMEOUT`].
///
/// Pure + clock-injected so the transition logic is unit-tested without a live session.
#[derive(Default)]
pub(super) struct ResizeIndicator {
    /// The mode and the view the follower is steering toward — `Some` ⇔ show the scrim +
    /// spinner. Without a view both are the mode.
    target: Option<[(u32, u32); 2]>,
    /// When the current active span began — the timeout is measured from here.
    since: Option<Instant>,
    /// The connector's refusal count as last read.
    refused: u32,
}

impl ResizeIndicator {
    /// How long to keep the overlay up if the target frame never arrives.
    const TIMEOUT: Duration = Duration::from_millis(2500);

    pub(super) fn active(&self) -> bool {
        self.target.is_some()
    }

    /// A switch to `mode`, shown at `view`, was just requested. The timeout re-arms only when
    /// the target actually changes, so a drag through several sizes never trips it
    /// mid-gesture.
    pub(super) fn steering(&mut self, mode: (u32, u32), view: Option<(u32, u32)>, now: Instant) {
        let target = [mode, view.unwrap_or(mode)];
        if self.target != Some(target) {
            self.since = Some(now);
        }
        self.target = Some(target);
    }

    /// A decoded frame at `w`×`h`. Clears once it matches the steered mode or view.
    pub(super) fn decoded(&mut self, w: u32, h: u32) {
        if self.target.is_some_and(|t| t.contains(&(w, h))) {
            self.target = None;
            self.since = None;
        }
    }

    /// The connector's [`mode_refusals`](NativeClient::mode_refusals): a new
    /// refusal drops the scrim at once.
    pub(super) fn refusals(&mut self, count: u32) {
        if std::mem::replace(&mut self.refused, count) != count {
            self.target = None;
            self.since = None;
        }
    }

    /// Stop showing once [`TIMEOUT`](Self::TIMEOUT) has elapsed with no matching frame.
    pub(super) fn tick(&mut self, now: Instant) {
        if self
            .since
            .is_some_and(|s| now.duration_since(s) >= Self::TIMEOUT)
        {
            self.target = None;
            self.since = None;
        }
    }
}

/// What the window's screen shows while streams play side by side. One side without HDR means
/// SDR for all, sent by the hosts. A picture still in HDR on an SDR screen is tone-mapped until
/// its host has turned it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScreenMode {
    /// Every stream in the HDR its connect asked for.
    #[default]
    Hdr,
    /// Every stream that shows HDR is asked for SDR.
    Sdr,
}

/// One playing side, as [`screen_step`] reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Playing {
    /// Its picture is SDR, or its first picture waits as SDR.
    pub sdr: bool,
    /// It is SDR without having been asked for it.
    pub own_sdr: bool,
}

/// The screen's next mode. HDR turns SDR once two sides or more play and one of them is SDR.
/// SDR turns back only when a side closes (`closed`), and only when fewer than two sides play
/// or none left is SDR of its own: the new sizes and the new mode then come together, and
/// the screen changes mode once.
pub(super) fn screen_step(mode: ScreenMode, playing: &[Playing], closed: bool) -> ScreenMode {
    let any = |f: fn(&Playing) -> bool| playing.iter().any(f);
    match mode {
        ScreenMode::Hdr if playing.len() > 1 && any(|p| p.sdr) => ScreenMode::Sdr,
        ScreenMode::Sdr if closed && (playing.len() < 2 || !any(|p| p.own_sdr)) => ScreenMode::Hdr,
        mode => mode,
    }
}

/// What a stream is asked for on a `screen` in this mode: whether to show HDR, `None` to leave
/// it alone. `wants` is the HDR asked last or the connect's, `shows` whether its picture is
/// HDR. An ask costs the host a rebuild, so a stream already in SDR gets none.
fn hdr_ask(screen: ScreenMode, wants: bool, shows: bool) -> Option<bool> {
    match screen {
        ScreenMode::Sdr => (wants && shows).then_some(false),
        ScreenMode::Hdr => (!wants).then_some(true),
    }
}

/// The ring's session facts for this frame.
pub(super) fn ring_facts(
    st: &StreamState,
    opts: &SessionOpts,
    mic_muted: bool,
    ring_opener: Option<u8>,
    pad_type: punktfunk_core::config::GamepadPref,
) -> RingFacts {
    let c = st.connector.as_ref().expect("filtered on connector");
    let m = c.mode();
    let target = pad_mouse_target(c, ring_opener);
    RingFacts {
        overlay_actions: st.params.overlay_actions.clone(),
        touch_mode: st
            .capture
            .as_ref()
            .map_or(TouchMode::Trackpad, Capture::touch_mode)
            .as_name()
            .into(),
        invert_scroll: c.invert_scroll(),
        host_accepts_touch: c.host_caps2() & punktfunk_core::quic::HOST_CAP2_TOUCH != 0,
        stats_tier: st.chosen.stats.label().into(),
        // The mic control answers `toggle` with `None` when no uplink runs; a session
        // with a mic is one whose settings asked for it.
        mic_available: st.params.mic_enabled,
        mic_muted,
        pad_mouse_target: target,
        pad_mouse: c.pad_mouse_mode(target),
        audio_mute: c.audio_mute(),
        pointer_granted: c.access_grants() & punktfunk_core::quic::GRANT_POINTER != 0,
        // Gamescope owns the one surface: nothing to minimize or leave fullscreen into.
        windowed: !in_gamescope(),
        pointer_capture: st.capture.is_some(),
        pad_type,
        mode: (m.width, m.height, m.refresh_hz),
        native_mode: st.native_mode,
        mode_refusals: c.mode_refusals(),
        measured: st.last_snap.as_ref().map(Into::into).unwrap_or_default(),
        addr: st.params.host.clone(),
        mgmt_port: c.mgmt_port(),
        fp_hex: st.fp_hex.clone(),
        host_name: opts.window_title.clone(),
        streamed_game: streamed_game(&st.fp_hex),
        sending: !st.sends.is_empty(),
    }
}

/// The game this device launched that this stream plays, from the running cache. The
/// stream's 1 Hz window close keeps that cache fresh.
pub(super) fn streamed_game(fp_hex: &str) -> Option<(String, String)> {
    pf_client_core::library::running(fp_hex)
        .into_iter()
        .find(|g| g.streamed_here())
        .and_then(|g| Some((g.app_id?, g.title)))
}

/// Pads the controller-mouse toggle acts on: the pad that opened the ring, else every live pad.
pub(super) fn pad_mouse_target(c: &NativeClient, ring_opener: Option<u8>) -> u16 {
    ring_opener.map_or_else(
        || c.live_pads(),
        |pad| 1u16.checked_shl(pad.into()).unwrap_or(0),
    )
}

/// Step the target pads to the next controller-mouse mode: off, touchpad, full.
pub(super) fn cycle_pad_mouse(c: &NativeClient, ring_opener: Option<u8>) {
    if let Err(e) = c.cycle_pad_mouse(pad_mouse_target(c, ring_opener)) {
        tracing::warn!(error = %e, "ring: controller mouse");
    }
}

impl Shell {
    /// Drain the pump's session events of `side`'s stream. A terminal event restarts the
    /// stream ([`restart_for`]) or ends it; either replaces the stream mid-drain, so each
    /// event re-borrows it and a terminal one stops the drain. `others`: another side has a
    /// stream. `Break` is a single-mode stream ending the loop ([`aim::on_end`]).
    pub(super) fn drain_session_events(
        &mut self,
        side: &mut Side,
        others: bool,
    ) -> Result<ControlFlow<Outcome>> {
        let id = side.id;
        while let Some(st) = side.stream.as_mut() {
            let Ok(ev) = st.handle.events.try_recv() else {
                break;
            };
            if let SessionEvent::HostNotReady(said) = &ev {
                tracing::info!(host_said = %said, "host not ready to stream");
            }
            if let Some(r) = restart_for(&ev, &RestartFacts::of(st)) {
                self.restart(side, r, !others);
                break;
            }
            match ev {
                SessionEvent::DeviceLost(msg) => {
                    return Err(anyhow::Error::new(ash::vk::Result::ERROR_DEVICE_LOST).context(msg));
                }
                // The host parked the dial for its operator: the parent shell and the console
                // both show the approval wait.
                SessionEvent::AwaitingApproval(code) => {
                    emit(SessionLine::AwaitingApproval(&code));
                    if let Some(o) = self.overlay.as_mut() {
                        o.session_phase(id, SessionPhase::AwaitingApproval(&code));
                    }
                }
                SessionEvent::Connected {
                    connector,
                    mode,
                    fingerprint,
                    at,
                } => {
                    (st.params.host, st.params.port) = at;
                    st.redial.streamed(Instant::now());
                    self.on_connected(id, st, connector, mode, fingerprint)
                }
                SessionEvent::DecodeFacts(f) => st.facts = f,
                SessionEvent::Notice(n) => {
                    // A new launch verdict the host started nothing on ends the hold, once.
                    let verdict = (st.connector.as_ref()).and_then(|c| c.launch_outcome());
                    if verdict.is_some() && verdict != st.launch_told {
                        st.launch_told = verdict;
                        let line = st.launch_told.as_ref().and_then(launch_refusal);
                        if let (Some(line), Some(o)) = (line, self.overlay.as_mut()) {
                            o.session_phase(id, SessionPhase::LaunchRefused(&line));
                        }
                    }
                    st.session_notice = Some((n, Instant::now()));
                }
                SessionEvent::Access { access, notice } => {
                    let ring_open = side.ring_was_open;
                    self.on_access(st, ring_open, access, notice)
                }
                SessionEvent::Failed {
                    msg,
                    trust_rejected,
                    refused,
                } => return Ok(self.on_failed(side, others, msg, trust_rejected, refused)),
                SessionEvent::JoinFailed { msg, why } => {
                    if aim::on_end(self.browse, others) == aim::End::Exit {
                        return Ok(ControlFlow::Break(Outcome::JoinFailed { msg, why }));
                    }
                    let end = match st.canceled {
                        true => ConnectOutcome::Cancelled,
                        false => ConnectOutcome::JoinFailed { msg, why },
                    };
                    self.capture_off_for(id);
                    self.end_stream(side, SessionPhase::Ended(end));
                    break;
                }
                SessionEvent::Ended(reason) | SessionEvent::Lost(reason) => {
                    let scans = (st.connector.as_ref()).map_or(0, |c| c.wifi_scan_stalled());
                    if let (true, Some(o)) = (scans > 0, self.overlay.as_mut()) {
                        o.wifi_scan_stalled(id);
                    }
                    self.release_stream(id, st);
                    if aim::on_end(self.browse, others) == aim::End::Exit {
                        return Ok(ControlFlow::Break(Outcome::Ended(reason)));
                    }
                    self.window.set_title(&self.opts.window_title).ok();
                    let end = match st.canceled {
                        true => ConnectOutcome::Cancelled,
                        false => ConnectOutcome::Ended(reason),
                    };
                    self.end_stream(side, SessionPhase::Ended(end));
                    break;
                }
                // A restart the model declined: the player cancelled the dial.
                SessionEvent::HostNotReady(_)
                | SessionEvent::CodecFallback { .. }
                | SessionEvent::HdrRestart { .. } => {
                    self.release_stream(id, st);
                    self.end_stream(side, SessionPhase::Ended(ConnectOutcome::Cancelled));
                    break;
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Dial the stream's host again as `r` says, on a clone of its params in the HDR `r` names
    /// and with a fresh demote flag: the old one would open a software decoder on good
    /// hardware. The host, port and `launch` ride along verbatim: the resume id is keyed on the
    /// host and port, and pf-vdisplay's reuse keys leave the launch command out, so a kept
    /// display is reused. Every restart keeps the stream's redial budget; only a dial the
    /// player starts takes a new one. `alone`: no other side has a stream.
    fn restart(&mut self, side: &mut Side, r: Restart<'_>, alone: bool) {
        let Some(st) = side.stream.as_mut() else {
            return;
        };
        if r.release {
            self.release_stream(side.id, st);
        }
        let mut params = st.params.clone();
        if r.connector_mode
            && let Some(c) = &st.connector
        {
            params.mode = c.mode();
        }
        params.redial_wait = r.dial.wait();
        params.sdr = r.sdr;
        let redial = match r.dial {
            Dial::Redial { wait, redial } => {
                tracing::info!(
                    attempt = redial.asked(),
                    wait_ms = wait.as_millis() as u64,
                    "connection lost — dialing the host again"
                );
                redial
            }
            Dial::Wake { settle_until } => {
                params.settle_until = Some(settle_until);
                st.redial.clone()
            }
            Dial::Fallback { exclude } => {
                tracing::warn!(
                    msg = r.phase,
                    exclude_codecs = exclude,
                    "decode ladder exhausted — reconnecting with reduced codec caps"
                );
                params.exclude_codecs = exclude;
                st.redial.clone()
            }
            Dial::Hdr => {
                tracing::info!(
                    sdr = r.sdr,
                    "the host can't turn the stream's HDR live — dialing again"
                );
                st.redial.clone()
            }
        };
        let force_software = Arc::new(AtomicBool::new(false));
        params.force_software = force_software.clone();
        let chosen = st.chosen;
        self.end_stream(side, SessionPhase::Reconnecting(r.phase));
        self.presenter.set_video_fit(side.id, chosen.video_fit);
        let mut next = self.start_stream(side.id, params, force_software, None, alone);
        next.redial = redial;
        next.chosen = chosen;
        side.stream = Some(next);
    }

    /// Welcome's access first, then every mid-session update. Live capture is re-gated: a
    /// removed pointer or keyboard grant releases the lock it backed, and with neither left
    /// the capture drops (auto-release, so a later re-grant re-engages on click). `ring_open`
    /// is whether the side's ring is up.
    fn on_access(
        &mut self,
        st: &mut StreamState,
        ring_open: bool,
        access: pf_client_core::access::SessionAccess,
        notice: Option<String>,
    ) {
        st.access = access;
        if let Some(n) = notice {
            tracing::info!(notice = %n, "session access changed");
            st.session_notice = Some((n, Instant::now()));
        }
        if let Some(cap) = st.capture.as_mut() {
            cap.set_grants(access.grants);
            if cap.captured() {
                // With the ring up the pointer stays the ring's; its close re-applies.
                if cap.can_capture() && !ring_open {
                    self.capture_on(cap);
                } else if !cap.can_capture() {
                    cap.release(false);
                    self.capture_off();
                }
            }
        }
    }

    /// The host changed what this session may do, for example because it went from Game Mode to
    /// a desktop: every pick and ask made against its old answer is made again. Runs before
    /// [`Shell::cursor_tick`], which says who draws the pointer. Only the keyboard's side holds
    /// the window's grab, and with the ring up the pointer stays the ring's.
    pub(super) fn caps_tick(&mut self, side: &mut Side) {
        let split = self.layout.count() > 1;
        let (id, ring_open) = (side.id, side.ring_was_open);
        let Some(st) = side.stream.as_mut() else {
            return;
        };
        let (Some(c), Some(seen), Some(cap), Some(chan)) = (
            st.connector.as_ref(),
            st.caps.as_mut(),
            st.capture.as_mut(),
            st.cursor_chan.as_mut(),
        ) else {
            return;
        };
        let Some(switched) = seen.step(c.caps_seq(), || c.resolved_compositor()) else {
            return;
        };
        let now = Instant::now();
        let fell_back = cap.touch_fell_back();
        let flipped = cap.follow_host(switched);
        let turned = chan.follow(c, forwards_cursor(st.params.cursor_forward, c.host_caps()));
        let picked = switched.then(|| cap.picked_desktop());
        st.cursor.host_changed(picked, now);
        if cap.touch_fell_back() && !fell_back {
            st.session_notice = Some((pf_l10n::client::notice_touch_unsupported().into(), now));
        }
        // The streams a new window size restamps, and the one still on its way out of a split.
        if switched && (split || st.params.match_window || st.split_sized) {
            let (pending, requested) = (&mut st.resize_pending, &mut st.resize_requested);
            ask_again(cap.pinned(), pending, requested, now);
        }
        tracing::info!(
            compositor = c.resolved_compositor().as_str(),
            desktop = cap.desktop(),
            touch = cap.touch_mode().as_name(),
            cursor = chan.negotiated(),
            "session follows the host"
        );
        if (flipped || turned) && cap.captured() && id == self.layout.keyboard() {
            match ring_open {
                true => self.capture_off(),
                false => self.capture_on(cap),
            }
        }
    }

    /// A dial that is not dialled again. A single stream alone ends on it; otherwise the side's
    /// console gets its typed end, which routes a refusal by its reason, and the window's grab
    /// lifts if the side holds the keyboard. A dial the player cancelled ends silent.
    /// `others`: another side has a stream.
    fn on_failed(
        &mut self,
        side: &mut Side,
        others: bool,
        msg: String,
        trust_rejected: bool,
        refused: Option<punktfunk_core::reject::RejectReason>,
    ) -> ControlFlow<Outcome> {
        if aim::on_end(self.browse, others) == aim::End::Exit {
            return ControlFlow::Break(Outcome::ConnectFailed {
                msg,
                trust_rejected,
                refused,
            });
        }
        tracing::warn!(%msg, "connect failed — back to the console");
        let canceled = side.stream.as_ref().is_some_and(|st| st.canceled);
        let end = match (canceled, trust_rejected, refused) {
            (true, ..) => ConnectOutcome::Cancelled,
            (_, true, _) => ConnectOutcome::TrustRejected(msg),
            (_, _, Some(reason)) => ConnectOutcome::Refused { msg, reason },
            _ => ConnectOutcome::ConnectFailed(msg),
        };
        self.capture_off_for(side.id);
        self.end_stream(side, SessionPhase::Ended(end));
        ControlFlow::Continue(())
    }

    /// The dial of `side`'s stream landed: title, pads, capture and the cursor channel come
    /// up for `c`. A connect canceled from the console quit-closes the host instead.
    fn on_connected(
        &mut self,
        side: SideId,
        st: &mut StreamState,
        c: Arc<NativeClient>,
        m: Mode,
        fingerprint: [u8; 32],
    ) {
        if st.canceled {
            // The dial won the race against the cancel: quit-close the host
            // now; the stop flag (already set) ends the pump without engaging.
            c.disconnect_quit();
            return;
        }
        st.mode_line = mode_line(&m);
        st.native_mode = (m.width, m.height, m.refresh_hz);
        st.native_mhz = m.millihz();
        st.fp_hex = pf_client_core::trust::hex(&fingerprint);
        // Pre-fetch the ring's host-action slots here, never when it opens.
        let host_addr = st.params.host.clone();
        let ports = (c.mgmt_port(), st.params.port);
        // A joined host has no address: its management API is out of reach.
        if !host_addr.is_empty() {
            pf_client_core::host_actions::refresh(&host_addr, ports.0, ports.1, &st.fp_hex);
            pf_client_core::library::refresh_running(&host_addr, ports.0, ports.1, &st.fp_hex);
        }
        // The resolved rate — a `0 = native` request becomes a real number
        // here, last moment before frames start arriving.
        st.source_interval_ns = frame_interval_ns(m.millihz(), self.native.millihz());
        tracing::info!(mode = %st.mode_line, "connected");
        // Which touch devices SDL sees. Under gamescope this is the tell
        // for whether Steam Input hands the touchscreen through as touch:
        // no DIRECT device, no twist can arrive.
        tracing::info!(
            devices = ?touch_devices(),
            gamescope = in_gamescope(),
            "touch devices"
        );
        self.window
            .set_title(&format!("{} · {}", self.opts.window_title, st.mode_line))
            .ok();
        self.gamepad.attach(side, c.clone());
        st.clock_offset = Some(c.clock_offset_shared());
        st.video_e2e = Some(c.video_e2e_shared());
        st._battery = Some(battery::BatteryWatch::start(c.hud_shared()));
        // Before the capture reads the host, so a change in between shows in `caps_tick`.
        let seq = c.caps_seq();
        let compositor = c.resolved_compositor();
        st.caps = Some(crate::live_caps::CapsSeen::new(seq, compositor));
        // Access off the Welcome. The pump's Access event lands in this drain,
        // but capture below must be built gated, not re-gated a beat later.
        st.access = pf_client_core::access::SessionAccess::from_connector(&c);
        let mut cap = Capture::new(
            c.clone(),
            st.chosen.touch_mode,
            st.chosen.invert_scroll,
            st.chosen.mouse_mode,
            st.access.grants,
            st.params.inhibit_shortcuts,
        );
        if cap.touch_fell_back() {
            st.session_notice = Some((
                pf_l10n::client::notice_touch_unsupported().into(),
                Instant::now(),
            ));
        }
        if cap.pinned() && cap.picked_desktop() {
            tracing::info!("desktop mouse mode waits — Game Mode keeps the mouse captured");
        }
        // Capture engages when the stream starts unless access covers neither
        // pointer nor keyboard, where `engage` refuses and the pointer stays free.
        if cap.engage() {
            self.capture_on(&cap);
        }
        st.capture = Some(cap);
        let forwards = forwards_cursor(st.params.cursor_forward, c.host_caps());
        st.cursor_chan = Some(crate::cursor::CursorChannel::new(forwards));
        // Read the mgmt port before `c` is moved into `st` — the Welcome's
        // library address, which the binary persists so it survives without mDNS.
        let mgmt_port = c.mgmt_port();
        st.connector = Some(c);
        if let Some(f) = self.opts.on_connected.as_mut() {
            f(fingerprint, mgmt_port);
        }
        if let Some(o) = self.overlay.as_mut() {
            o.session_phase(side, SessionPhase::Streaming);
        }
    }

    /// A new stream on `params` for `side`, sized to the side's part at the launch's render
    /// scale while the window is split or the launch asks for Match-window, with the size its
    /// picture has on the glass. `asked` is a window
    /// size requested just before, which the window may not have yet. `alone`: no other side
    /// has a stream, so the window's clock starts over with this one.
    pub(super) fn start_stream(
        &mut self,
        side: SideId,
        mut params: SessionParams,
        force_software: Arc<AtomicBool>,
        asked: Option<(u32, u32)>,
        alone: bool,
    ) -> StreamState {
        let split = self.layout.count() > 1;
        if split {
            params.audio_name = self.overlay.as_ref().and_then(|o| o.plays_name(side));
        }
        let lone = match (params.mode.width, params.mode.height) {
            (0, _) | (_, 0) => (self.native.width, self.native.height),
            size => size,
        };
        let part = self.part(side);
        let scale = (params.render_scale, params.render_scale_max_dim);
        if params.match_window || split {
            apply_match_window(&mut params, (part.w, part.h), scale.0, scale.1);
        }
        let on = self.on_glass(&params, asked, (part.w, part.h));
        (params.display_mm, params.monitor_mm) = (on.picture, on.monitor);
        let mut screens = screens::ScreenWindows::default();
        params.screens = self.plan_screens(&mut screens, params.shows_screens, params.mode, scale);
        let mut st = StreamState::new(
            params,
            force_software,
            self.sdl_events.event_sender(),
            self.present_priority,
            self.native.refresh_hz,
            &self.knobs,
            self.chosen(),
        );
        st.screens = screens;
        (st.lone_size, st.split_sized) = (lone, split);
        if alone {
            self.clock = WindowClock::new(self.native.refresh_hz);
        }
        st
    }

    /// The size `p.mode` has on the window's panel, as `p.video_fit` places it over the size
    /// the client asked for ([`crate::display_size::shown_px`]) of `part`, the side's pixels,
    /// then the size of that whole panel. Under Match-window the first is the side's own size,
    /// and each resize sends the next ([`resize_tick`]).
    fn on_glass(
        &self,
        p: &SessionParams,
        asked: Option<(u32, u32)>,
        part: (u32, u32),
    ) -> crate::display_size::OnGlass {
        let panel = window_panel_mm(&self.window);
        let desktop = super::shell::native_mode_of(&self.window).unwrap_or(self.native);
        let desktop = (desktop.width, desktop.height);
        let shown = crate::display_size::shown_px(self.fullscreen, desktop, asked, part);
        let mode = (p.mode.width, p.mode.height);
        let on = crate::display_size::OnGlass::of(mode, shown, desktop, panel, p.video_fit);
        let (mm, monitor) = (on.picture, on.monitor);
        tracing::info!(?panel, ?mm, ?monitor, "picture size for the host's display");
        on
    }

    /// What a stream started now chooses: this launch's settings, as [`Shell::adopt_launch`]
    /// took them.
    fn chosen(&self) -> Chosen {
        let o = &self.opts;
        Chosen {
            video_fit: o.video_fit,
            stats: self.stats_verbosity,
            touch_mode: o.touch_mode,
            mouse_mode: o.mouse_mode,
            invert_scroll: o.invert_scroll,
        }
    }

    /// Take the settings a console launch on `side` resolved: the console outlives every
    /// stream, and the player may change them between two. Not in `start_stream`: a retry
    /// rebuilds from a clone of these params and would undo a stats chord the player just made.
    /// The present mode and the upscaler are the window's: only a launch with no other side
    /// streaming (`alone`) sets them and renews the swapchain.
    fn adopt_launch(&mut self, side: SideId, p: &SessionParams, alone: bool) {
        self.stats_verbosity = p.stats_verbosity;
        if self.pacing_active {
            self.present_priority = p.present_priority;
        }
        let o = &mut self.opts;
        o.touch_mode = p.touch_mode;
        o.mouse_mode = p.mouse_mode;
        o.invert_scroll = p.invert_scroll;
        if alone {
            o.vsync = p.vsync;
            o.allow_vrr = p.allow_vrr;
        }
        o.video_fit = p.video_fit;
        self.presenter.set_video_fit(side, p.video_fit);
        if alone {
            self.presenter.set_upscale(p.upscale);
        }
        if p.fullscreen && !self.fullscreen {
            self.fullscreen = true;
            if let Err(e) = self.window.set_fullscreen(true) {
                tracing::warn!(error = %e, "fullscreen did not engage");
            }
        }
        let fullscreen = self.fullscreen;
        let (vsync, vrr) = (self.opts.vsync, self.opts.allow_vrr);
        if let (true, Err(e)) = (
            alone,
            (self.presenter).set_present_pref(&self.window, vsync, vrr, fullscreen),
        ) {
            tracing::warn!(error = %format!("{e:#}"), "present mode did not change");
        }
        #[cfg(windows)]
        if alone {
            self.renew_swapchain("stream start");
        }
    }

    /// A fresh swapchain while the window covers its monitor, then a redraw. AMD's Windows
    /// driver takes such a window fullscreen on its own and, after two failures, presents it
    /// windowed for that swapchain's life. A failed renewal leaves no swapchain standing; the
    /// next frame builds one.
    #[cfg(windows)]
    pub(super) fn renew_swapchain(&mut self, reason: &str) {
        if !self.fullscreen {
            return;
        }
        let renewed = (self.presenter.renew_swapchain(&self.window, reason))
            .and_then(|()| self.present_sides(|_| FrameInput::Redraw).map(drop));
        if let Err(e) = renewed {
            tracing::warn!(error = %format!("{e:#}"), reason, "swapchain renewal failed");
        }
    }

    /// Hand back what the stream of `side` held: that side's pads, then its capture.
    pub(super) fn release_stream(&mut self, side: SideId, st: &mut StreamState) {
        self.gamepad.detach(side);
        if let Some(cap) = &mut st.capture {
            cap.release(true);
        }
        self.capture_off_for(side);
    }

    /// Stop the pump of `side`'s stream and show the console `phase`. The ring's Keyboard slot
    /// goes off if this side turned it on.
    fn end_stream(&mut self, side: &mut Side, phase: SessionPhase<'_>) {
        if let Some(st) = side.stream.take() {
            st.shutdown(&mut self.presenter, side.id);
        }
        self.ring_keyboard = events::ring_keyboard_ended(self.ring_keyboard, side.id);
        if let Some(o) = self.overlay.as_mut() {
            o.session_phase(side.id, phase);
        }
    }
}

impl Shell {
    /// Browse mode's console on `side`: the action the console took; a launch refused before
    /// its dial ends the console's connect. Its menu events come from [`Shell::menu_tick`].
    /// `others`: another side has a stream. `Break` is the console's Quit.
    pub(super) fn browse_tick(
        &mut self,
        side: &mut Side,
        others: bool,
        on_action: &mut OnAction<'_>,
    ) -> ControlFlow<Outcome> {
        let (id, stream) = (side.id, &mut side.stream);
        if let Some(feel) = self.overlay.as_mut().and_then(|o| o.take_feel(id)) {
            self.gamepad.feel(id, feel);
        }
        if let Some(action) = self.overlay.as_mut().and_then(|o| o.take_action(id)) {
            match action {
                OverlayAction::CancelConnect => {
                    if let Some(st) = stream {
                        if st.connector.is_none() && !st.canceled {
                            tracing::info!("connect canceled from the console");
                            st.canceled = true;
                            st.handle.stop.store(true, Ordering::SeqCst);
                        } else if st.connector.is_some() && !st.ready_announced {
                            // The host answered, but its card was still up: the stream ends.
                            tracing::info!("connect canceled from the console before a picture");
                            st.request_quit();
                            self.capture_off();
                        }
                    }
                }
                // The console already toasted "Link copied"; a clipboard SDL refuses
                // is a log line, not a contradiction of the toast.
                OverlayAction::CopyText(text) => {
                    if let Err(e) = self.sdl_video.clipboard().set_clipboard_text(&text) {
                        tracing::warn!(error = %e, "copying to the clipboard");
                    }
                }
                action => {
                    let force_software = Arc::new(AtomicBool::new(false));
                    let vulkan = self.presenter.vulkan_decode();
                    match on_action(
                        id,
                        action,
                        &self.gamepad,
                        self.native,
                        window_display_hdr(&self.window, vulkan.as_ref().map(|v| v.vendor_id)),
                        force_software.clone(),
                        vulkan,
                    ) {
                        ActionOutcome::Handled => {}
                        ActionOutcome::Refused => {
                            if let Some(o) = self.overlay.as_mut() {
                                let ended = SessionPhase::Ended(ConnectOutcome::Ended(None));
                                o.session_phase(id, ended);
                            }
                        }
                        ActionOutcome::Start(params) => {
                            // A live pump here would be detached by the assignment —
                            // `StreamState` has no `Drop`, so its thread would keep
                            // decoding onto the shared Vulkan device. Every other
                            // replacement site takes-and-shuts-down; so does this one.
                            if let Some(prev) = stream.take() {
                                tracing::warn!(
                                    "launch while a session was still attached — \
                                     stopping it first"
                                );
                                prev.shutdown(&mut self.presenter, id);
                            }
                            let ring = self.overlay.is_some();
                            (side.shortcuts, side.keys) =
                                super::shortcuts::adopt(&params.shortcuts, &self.gamepad, id, ring);
                            self.adopt_launch(id, &params, !others);
                            let st = self.start_stream(id, *params, force_software, None, !others);
                            *stream = Some(st);
                            if let Some(o) = self.overlay.as_mut() {
                                o.session_phase(id, SessionPhase::Connecting);
                            }
                        }
                        ActionOutcome::Quit => return ControlFlow::Break(Outcome::Ended(None)),
                    }
                }
            }
        }
        if self.opts.until_no_pads {
            let idle = stream.is_none() && !others;
            let pads = idle.then(|| self.gamepad.pads().len());
            if self.pad_absence.tick(pads, Instant::now()) {
                tracing::info!("no controller left — returning to the desktop");
                return ControlFlow::Break(Outcome::Ended(None));
            }
        }
        ControlFlow::Continue(())
    }
}

/// Words what the stream's file sends report into its notice line: how far one is, then
/// where its files are or why they are not. `host` is the host's name.
fn files_tick(st: &mut StreamState, host: &str) {
    use punktfunk_core::files::FileEvent;
    let Some(c) = &st.connector else { return };
    while let Ok(event) = c.next_file_event(Duration::ZERO) {
        let said = match event {
            FileEvent::Progress { sent, total, .. } => {
                pf_client_core::file_send::progress(sent, total, host)
            }
            FileEvent::Ended { send, report } => {
                st.sends.retain(|running| *running != send);
                pf_client_core::file_send::ended(&report, host)
            }
            // This client starts no pull and asks about no drag.
            FileEvent::Pulling { .. } | FileEvent::Pulled { .. } | FileEvent::Dragged { .. } => {
                continue
            }
        };
        st.session_notice = Some((said, Instant::now()));
    }
}

impl Shell {
    /// Sends the files and folders at `paths` to `side`'s host, or says why its session
    /// can't. The notice line carries the answer either way.
    pub(super) fn send_files(&mut self, side: &mut Side, paths: Vec<std::path::PathBuf>) {
        let Some(st) = side.stream.as_mut() else {
            return;
        };
        let Some(c) = st.connector.as_ref().filter(|_| !paths.is_empty()) else {
            return;
        };
        let host = &self.opts.window_title;
        let said = match pf_client_core::file_send::closed(c.file_gate(), host) {
            Some(why) => why,
            None => match c.send_files(paths) {
                Ok(send) => {
                    st.sends.push(send);
                    pf_client_core::file_send::progress(0, 1, host)
                }
                // The session ended under the drop: its own end message says so.
                Err(_) => return,
            },
        };
        st.session_notice = Some((said, Instant::now()));
    }

    /// Per-pass upkeep of `side`'s stream: the HUD/title mode, the size it asks for
    /// ([`side_ask`]), the resize scrim's timeout and the touch long-press clock.
    pub(super) fn stream_tick(&mut self, side: SideId, st: &mut StreamState) {
        // HUD/title follow the live mode slot on any accepted switch — also when the
        // match-window follower is off (another trigger, or a host-side rollback).
        hud_mode_tick(st, &mut self.window, &self.opts.window_title);
        self.size_tick(side, st);
        // A switch the host rejected/capped never delivers the exact target frame —
        // drop the scrim so it cannot linger.
        if let Some(c) = &st.connector {
            st.resize_overlay.refusals(c.mode_refusals());
        }
        st.resize_overlay.tick(Instant::now());
        if st.contain && !st.resize_overlay.active() {
            st.contain = false;
            self.presenter.set_video_fit(side, st.fit());
        }
        self.start_tick(side, st);
        files_tick(st, &self.opts.window_title);
        // Touch long-press: a still finger raises no SDL event, so the gesture engine
        // needs the clock — SDL ticks, the millisecond base the finger timestamps use.
        if let Some(cap) = st.capture.as_mut() {
            cap.tick(sdl3::timer::ticks() as f64);
        }
    }

    /// Once a pass: the screen's mode over the playing sides ([`screen_step`]), then each
    /// stream that can show HDR is asked for what [`hdr_ask`] says. A way back to HDR waits for
    /// the stream's size ask to go out first, so the host turns both at once.
    pub(super) fn screen_tick(&mut self, sides: &mut [Side]) {
        let was = self.screen;
        let mut playing = Vec::new();
        for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
            if st.connector.is_none() {
                continue;
            }
            let sdr = (st.ready_announced && !st.hdr) || st.waits_sdr;
            playing.push(Playing {
                sdr,
                own_sdr: sdr && st.handle.wants_hdr(),
            });
        }
        let closed = std::mem::take(&mut self.side_closed);
        self.screen = screen_step(was, &playing, closed);
        if self.screen != was {
            tracing::info!(mode = ?self.screen, sides = playing.len(), "screen mode");
        }
        for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
            let can = st.params.video_caps & punktfunk_core::quic::VIDEO_CAP_HDR != 0;
            let shows = st.ready_announced && st.hdr;
            match hdr_ask(self.screen, st.handle.wants_hdr(), shows).filter(|_| can) {
                Some(true) if st.resize_pending.is_some() => {}
                Some(hdr) => st.handle.ask_hdr(hdr),
                None => {}
            }
        }
    }

    /// Once a pass. While the window is split, the microphone stays open on the side that
    /// opened it last ([`mic_taker`]); every other side's is muted, and the player's saved
    /// mute is left alone. One side keeps its microphone as before.
    pub(super) fn mic_tick(&self, sides: &mut [Side]) {
        let streams: Vec<_> = sides.iter_mut().filter_map(|s| s.stream.as_mut()).collect();
        let open = |st: &StreamState| st.handle.mic.live() && !st.handle.mic.muted();
        let seen: Vec<_> = streams.iter().map(|st| (st.mic_open, open(st))).collect();
        let taker = (self.layout.count() > 1)
            .then(|| mic_taker(&seen))
            .flatten();
        for (i, st) in streams.into_iter().enumerate() {
            if taker.is_some_and(|t| t != i) && seen[i].1 {
                st.handle.mic.set_muted(true);
            }
            st.mic_open = open(st);
        }
    }

    /// Once a pass: each side's sound leans toward the side's half of the window
    /// ([`side_lean`]).
    pub(super) fn lean_tick(&self, sides: &[Side]) {
        let width = self.window.size_in_pixels().0;
        for side in sides {
            if let Some(st) = &side.stream {
                st.handle.lean(side_lean(self.part(side.id), width));
            }
        }
    }

    /// Once a pass. While the window is split, only the keyboard's side shares the clipboard
    /// with its host. One side shares it as before.
    pub(super) fn clipboard_tick(&self, sides: &[Side]) {
        let split = self.layout.count() > 1;
        for side in sides {
            if let Some(st) = &side.stream {
                (st.handle).share_clipboard(!split || side.id == self.layout.keyboard());
            }
        }
    }

    /// The size `side`'s stream asks for ([`stream_ask`]) once its stamp settles. An ask the
    /// sides made shows the picture whole until the new size arrives.
    fn size_tick(&mut self, side: SideId, st: &mut StreamState) {
        let split = self.layout.count() > 1;
        let part = self.part(side);
        let ask = stream_ask(
            &st.params,
            split,
            st.split_sized,
            (part.w, part.h),
            st.lone_size,
        );
        let Some(target) = ask else {
            return;
        };
        // Not a fullscreen size: the next windowed start would open at the display's.
        let persist = (st.params.match_window && !self.fullscreen)
            .then_some(self.opts.on_window_size.as_mut() as &mut dyn FnMut(u32, u32));
        if !resize_tick(st, &self.window, target, (part.w, part.h), persist) {
            return;
        }
        if split || st.split_sized {
            (st.split_sized, st.contain) = (split, true);
            self.presenter.set_video_fit(side, st.fit());
        }
    }

    /// Pass on what the host waits on before the first picture: to the shell on stdout and to
    /// the overlay's connect card. Each change once.
    fn start_tick(&mut self, side: SideId, st: &mut StreamState) {
        if st.ready_announced {
            return;
        }
        let Some(status) = st.connector.as_ref().and_then(|c| c.start_status()) else {
            return;
        };
        if st.start_said.replace(status) == Some(status) {
            return;
        }
        if self.opts.json_status {
            emit(SessionLine::Start(status));
        }
        if let Some(o) = self.overlay.as_mut() {
            o.start_status(side, status);
        }
    }

    /// The ring's commands this pass ([`Shell::run_ring_command`]).
    pub(super) fn ring_tick(&mut self, side: &mut Side) {
        let mut ring_cmds = Vec::new();
        if let (Some(o), true) = (self.overlay.as_mut(), side.stream.is_some()) {
            while let Some(cmd) = o.take_ring_command(side.id) {
                ring_cmds.push(cmd);
            }
        }
        for cmd in ring_cmds {
            tracing::info!(?cmd, "ring");
            let opener = side.ring_opener;
            self.run_ring_command(side, cmd, opener);
        }
    }

    /// One command from the ring or a shortcut. Stats tier, keyboard, pad mouse, controller
    /// type, stream mute and system buttons are the loop's; the rest go to
    /// [`Shell::ring_command`]. `opener` is the pad the command came from.
    pub(super) fn run_ring_command(
        &mut self,
        side: &mut Side,
        cmd: RingCommand,
        opener: Option<u8>,
    ) {
        let stream = &mut side.stream;
        match cmd {
            RingCommand::CycleStats => {
                bump_stats_tier(stream);
            }
            RingCommand::Keyboard => {
                self.ring_keyboard = events::ring_keyboard_pressed(self.ring_keyboard, side.id);
            }
            RingCommand::CyclePadMouse => {
                if let Some(c) = stream.as_ref().and_then(|st| st.connector.as_ref()) {
                    cycle_pad_mouse(c, opener);
                }
            }
            RingCommand::ToggleStreamMute => {
                if let Some(c) = stream.as_ref().and_then(|st| st.connector.as_ref()) {
                    let on = c.audio_mute() & punktfunk_core::client::AUDIO_MUTE_LOCAL != 0;
                    c.set_audio_muted(!on);
                }
            }
            // The pad worker owns the wire index and the owed release, so this one is
            // the service's, not `ring_command`'s.
            RingCommand::TapButton(bit) => self.gamepad.tap_button(side.id, bit),
            // This side's controllers only: the next connect reads the saved setting again.
            RingCommand::CyclePadType => {
                let now = self.gamepad.kind_override(side.id);
                let next = pf_client_core::overlay_actions::next_pad_type(now);
                self.gamepad.set_kind_override(side.id, next);
            }
            other => {
                if let Some(st) = stream.as_mut() {
                    self.ring_command(other, st);
                }
            }
        }
    }
}

impl Shell {
    /// Run one ring command against the live session (stats tier, keyboard, system buttons,
    /// controller mouse and controller type are [`Shell::run_ring_command`]'s).
    pub(super) fn ring_command(&mut self, cmd: RingCommand, st: &mut StreamState) {
        match cmd {
            RingCommand::EndStream => {
                st.request_quit();
                self.capture_off();
            }
            RingCommand::EndGame { app_id, title } => {
                // Blocking HTTPS off the render thread; the loop reads the answer.
                let Some(c) = &st.connector else { return };
                let (tx, rx) = std::sync::mpsc::channel();
                let (addr, mgmt, fp) = (st.params.host.clone(), c.mgmt_port(), st.fp_hex.clone());
                // Always named: another window may stream a second profile of the same host, and
                // an unnamed call reaches the seat this device was sent to last.
                let (port, profile) = (st.params.port, st.params.profile.clone());
                std::thread::Builder::new()
                    .name("punktfunk-endgame".into())
                    .spawn(move || {
                        let answer = match pf_client_core::trust::load_or_create_identity() {
                            Ok(id) => pf_client_core::library::end_game(
                                &addr,
                                mgmt,
                                port,
                                &id,
                                pf_client_core::trust::parse_hex32(&fp),
                                &app_id,
                                profile.as_deref(),
                            ),
                            Err(e) => pf_client_core::library::GameEnd::Failed(e.to_string()),
                        };
                        tracing::info!(app = %app_id, ?answer, "ring: end game");
                        let _ = tx.send(answer);
                    })
                    .ok();
                st.ending_game = Some((title, rx));
            }
            RingCommand::DisconnectLinger => {
                // Leave without the quit close code: the host lingers for a reconnect.
                st.user_stopping = true;
                if let Some(cap) = &mut st.capture {
                    cap.release(true);
                }
                st.handle.stop.store(true, Ordering::SeqCst);
                self.capture_off();
            }
            RingCommand::ToggleMic => {
                // The one toggle: every ring slot, shortcut and pad chord lands here, and the
                // next session starts from the mute it saves.
                if let Some(muted) = st.handle.mic.toggle() {
                    pf_client_core::trust::Settings::update(|s| {
                        s.set_mic_muted(muted);
                        true
                    });
                }
            }
            RingCommand::ToggleScrollInvert => {
                if let Some(c) = st
                    .connector
                    .as_ref()
                    .filter(|c| c.access_grants() & punktfunk_core::quic::GRANT_POINTER != 0)
                {
                    c.set_invert_scroll(!c.invert_scroll());
                    // Inverted scroll keeps the fingers off the host's touchpad.
                    if let Some(cap) = &mut st.capture {
                        cap.follow_touch_mode();
                    }
                }
            }
            RingCommand::CycleTouchMode => {
                let accepts_touch = st
                    .connector
                    .as_ref()
                    .is_some_and(|c| c.host_caps2() & punktfunk_core::quic::HOST_CAP2_TOUCH != 0);
                if let Some(cap) = &mut st.capture {
                    let next = match (cap.touch_mode(), accepts_touch) {
                        (TouchMode::Trackpad, _) => TouchMode::Pointer,
                        (TouchMode::Pointer, true) => TouchMode::Touch,
                        (TouchMode::Pointer, false) | (TouchMode::Touch, _) => TouchMode::Off,
                        (TouchMode::Off, _) => TouchMode::Trackpad,
                    };
                    cap.set_touch_mode(next);
                }
            }
            // The ring's own rate is the one this session connected at, fraction and all;
            // every other rate it offers is whole hertz.
            RingCommand::RequestMode {
                width,
                height,
                refresh_hz,
            } => {
                let mhz = if refresh_hz == st.native_mode.2 {
                    st.native_mhz
                } else {
                    refresh_hz.saturating_mul(1000)
                };
                if let Err(e) = st.ask_mode(Mode::exact(width, height, mhz)) {
                    tracing::warn!(error = %e, "ring: mode request");
                }
            }
            RingCommand::Shortcut(keys) => {
                if let Some(cap) = &mut st.capture {
                    cap.send_keys(&keys, Phase::Tap);
                }
            }
            RingCommand::ToggleCapture => self.toggle_capture(st),
            RingCommand::ToggleMouseMode => self.toggle_mouse_mode(st),
            RingCommand::ToggleFullscreen => self.toggle_fullscreen(Some(st)),
            // Each send answers with its own end, which `files_tick` words.
            RingCommand::StopSend => {
                for send in &st.sends {
                    if let Some(c) = &st.connector {
                        let _ = c.cancel_send(*send);
                    }
                }
            }
            RingCommand::Minimize => {
                if let Some(cap) = &mut st.capture {
                    cap.release(true);
                }
                self.capture_off();
                self.window.minimize();
            }
            RingCommand::CycleStats
            | RingCommand::Keyboard
            | RingCommand::TapButton(_)
            | RingCommand::CyclePadMouse
            | RingCommand::CyclePadType
            | RingCommand::ToggleStreamMute => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_decision_follows_the_d2_discipline() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let at = |w, h| ((w, h), None);

        let mut pending = None;
        assert_eq!(
            resize_decision(t0, &mut pending, None, None, at(1280, 720), at(1000, 600)),
            ResizeAction::Wait
        );

        // Still debouncing → wait, pending kept.
        let mut pending = Some(t0);
        assert_eq!(
            resize_decision(
                t0 + ms(399),
                &mut pending,
                None,
                None,
                ((1280, 720), None),
                ((1000, 600), None)
            ),
            ResizeAction::Wait
        );
        assert!(pending.is_some(), "pending survives the wait");

        // Debounce settled → request the even-floored, clamped pixel size.
        assert_eq!(
            resize_decision(
                t0 + ms(400),
                &mut pending,
                None,
                None,
                ((1280, 720), None),
                ((1001, 601), None)
            ),
            ResizeAction::Settled(Some(((1000, 600), None))),
            "odd pixels floor to even"
        );
        assert!(pending.is_none(), "pending consumed");

        // Spacing: a request went out < 1 s ago → wait without dropping the pending
        // stamp, so a later tick retries.
        let mut pending = Some(t0);
        assert_eq!(
            resize_decision(
                t0 + ms(900),
                &mut pending,
                Some(t0),
                Some(((1000, 600), None)),
                ((1280, 720), None),
                ((800, 500), None)
            ),
            ResizeAction::Wait
        );
        assert!(pending.is_some());
        assert_eq!(
            resize_decision(
                t0 + ms(1000),
                &mut pending,
                Some(t0),
                Some(((1000, 600), None)),
                ((1280, 720), None),
                ((800, 500), None)
            ),
            ResizeAction::Settled(Some(((800, 500), None)))
        );

        // Equal to the streamed mode → settle (persist) but no request.
        let mut pending = Some(t0);
        assert_eq!(
            resize_decision(
                t0 + ms(400),
                &mut pending,
                None,
                None,
                ((1280, 720), None),
                ((1280, 720), None)
            ),
            ResizeAction::Settled(None)
        );

        // A size already requested once (rejected, or rolled back host-side) is never
        // re-asked — no request → rollback → request loop.
        let mut pending = Some(t0);
        assert_eq!(
            resize_decision(
                t0 + ms(400),
                &mut pending,
                None,
                Some(((1000, 600), None)),
                ((1280, 720), None),
                ((1000, 600), None)
            ),
            ResizeAction::Settled(None)
        );

        // Tiny windows clamp to the host's floor.
        let mut pending = Some(t0);
        assert_eq!(
            resize_decision(
                t0 + ms(400),
                &mut pending,
                None,
                None,
                ((1280, 720), None),
                ((100, 80), None)
            ),
            ResizeAction::Settled(Some(((320, 200), None)))
        );

        // A clamped mode with a new view is an ask of its own.
        let mut pending = Some(t0);
        let viewed = ((1280, 720), Some((960, 540)));
        assert_eq!(
            resize_decision(
                t0 + ms(400),
                &mut pending,
                None,
                None,
                at(1280, 720),
                viewed
            ),
            ResizeAction::Settled(Some(viewed))
        );
    }

    /// A size Game Mode refused is asked again once the host is on a desktop, and only once.
    #[test]
    fn a_new_compositor_gets_the_refused_ask_once() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let (streams, window) = (((1280, 720), None), ((1000, 600), None));
        let (mut pending, mut requested) = (Some(t0), Some(window));
        let ask = |pending: &mut Option<Instant>, requested, at| {
            resize_decision(at, pending, Some(t0), requested, streams, window)
        };
        let at = t0 + ms(2000);
        let refused = ask(&mut pending, requested, at);
        assert_eq!(refused, ResizeAction::Settled(None), "asked already");
        ask_again(true, &mut pending, &mut requested, at);
        let arrived = ask(&mut pending, requested, at + ms(400));
        assert_eq!(arrived, ResizeAction::Wait, "Game Mode is not asked");
        ask_again(false, &mut pending, &mut requested, at);
        let again = ask(&mut pending, requested, at + ms(400));
        assert_eq!(again, ResizeAction::Settled(Some(window)));
        let next = ask(&mut pending, Some(window), at + ms(4000));
        assert_eq!(next, ResizeAction::Wait, "nothing pending");
    }

    #[test]
    fn the_cursor_channel_needs_the_offer_and_the_hosts_bit() {
        let bit = punktfunk_core::quic::HOST_CAP_CURSOR;
        assert!(forwards_cursor(true, bit));
        assert!(!forwards_cursor(true, !bit));
        assert!(!forwards_cursor(false, bit), "never offered, never on");
    }

    #[test]
    fn resize_indicator_shows_until_the_target_frame_or_timeout() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;

        let mut ind = ResizeIndicator::default();
        assert!(!ind.active());

        ind.steering((1000, 600), None, t0);
        assert!(ind.active());

        // A stale old-mode frame still draining does not lift it.
        ind.decoded(1280, 720);
        assert!(ind.active(), "an off-target frame keeps the scrim up");

        ind.decoded(1000, 600);
        assert!(!ind.active(), "the target frame lifts the scrim");
        ind.tick(t0 + ms(10_000)); // a late tick after clearing is inert
        assert!(!ind.active());

        // A switch whose target frame never arrives (rejected / host-capped) times out.
        let mut ind = ResizeIndicator::default();
        ind.steering((1000, 600), None, t0);
        ind.tick(t0 + ResizeIndicator::TIMEOUT - ms(1));
        assert!(ind.active(), "still within the timeout window");
        ind.tick(t0 + ResizeIndicator::TIMEOUT);
        assert!(!ind.active(), "timeout lifts a switch that never delivered");

        // A refusal lifts it at once; an unchanged count does not.
        let mut ind = ResizeIndicator::default();
        ind.steering((1000, 600), None, t0);
        ind.refusals(0);
        assert!(ind.active(), "no refusal yet");
        ind.refusals(1);
        assert!(!ind.active(), "the host refused the switch");
    }

    #[test]
    fn resize_indicator_retargets_and_rearms_the_timeout_mid_drag() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;

        // A drag through sizes re-arms the timeout, so a slow gesture never trips it.
        let mut ind = ResizeIndicator::default();
        ind.steering((1000, 600), None, t0);
        let near = t0 + ResizeIndicator::TIMEOUT - ms(1);
        ind.steering((1200, 700), None, near); // new target → timeout re-armed from `near`
        ind.tick(t0 + ResizeIndicator::TIMEOUT + ms(1)); // past A's window, within B's
        assert!(
            ind.active(),
            "retarget re-armed the timeout — no mid-drag flicker"
        );

        // Re-steering the same size does not re-arm (a repeated identical request cannot
        // hold the scrim open forever).
        let mut ind = ResizeIndicator::default();
        ind.steering((1000, 600), None, t0);
        ind.steering((1000, 600), None, t0 + ms(500)); // same target, later — `since` unchanged
        ind.tick(t0 + ResizeIndicator::TIMEOUT);
        assert!(
            !ind.active(),
            "an unchanged target keeps the original timeout"
        );
    }

    /// HDR while every playing stream is; one SDR side turns the screen SDR; the way back is
    /// taken only when a side closes, and only with no SDR of its own left beside another.
    #[test]
    fn the_screen_is_hdr_only_while_every_side_is() {
        use ScreenMode::{Hdr, Sdr};
        let hdr = Playing {
            sdr: false,
            own_sdr: false,
        };
        let asked = Playing {
            sdr: true,
            own_sdr: false,
        };
        let own = Playing {
            sdr: true,
            own_sdr: true,
        };
        let rows: [(&str, ScreenMode, &[Playing], bool, ScreenMode); 12] = [
            ("one side in SDR asks nothing", Hdr, &[own], false, Hdr),
            ("two in HDR", Hdr, &[hdr, hdr], false, Hdr),
            ("an SDR side joins", Hdr, &[hdr, own], false, Sdr),
            (
                "a first picture waits as SDR",
                Hdr,
                &[hdr, asked],
                false,
                Sdr,
            ),
            ("SDR holds while both play", Sdr, &[asked, own], false, Sdr),
            ("a game ends: no side closed", Sdr, &[asked], false, Sdr),
            ("the SDR side closes", Sdr, &[asked], true, Hdr),
            ("one side left, SDR of its own", Sdr, &[own], true, Hdr),
            (
                "another side closes, SDR stays",
                Sdr,
                &[asked, own],
                true,
                Sdr,
            ),
            (
                "a side closes, none SDR of its own",
                Sdr,
                &[asked, asked],
                true,
                Hdr,
            ),
            ("the last stream closes", Sdr, &[], true, Hdr),
            ("nothing plays", Hdr, &[], false, Hdr),
        ];
        for (name, was, playing, closed, want) in rows {
            assert_eq!(screen_step(was, playing, closed), want, "{name}");
        }
    }

    /// Only a stream that shows HDR is asked down, and only one asked down is asked back.
    #[test]
    fn a_stream_already_in_sdr_is_left_alone() {
        use ScreenMode::{Hdr, Sdr};
        for (screen, wants, shows, ask) in [
            (Sdr, true, true, Some(false)),
            (Sdr, true, false, None),
            (Sdr, false, true, None),
            (Hdr, false, false, Some(true)),
            (Hdr, true, false, None),
            (Hdr, true, true, None),
        ] {
            let name = format!("{screen:?}, wants {wants}, shows {shows}");
            assert_eq!(hdr_ask(screen, wants, shows), ask, "{name}");
        }
    }

    /// A host that reads the view sends a frame at it, any other host one at the mode:
    /// either lifts the scrim, a stale frame at the old size does not.
    #[test]
    fn resize_indicator_lifts_on_the_view_or_the_mode() {
        let t0 = Instant::now();
        for frame in [(1600, 900), (3200, 1800)] {
            let mut ind = ResizeIndicator::default();
            ind.steering((3200, 1800), Some((1600, 900)), t0);
            ind.decoded(1920, 1080);
            assert!(ind.active(), "an old-size frame keeps the scrim up");
            ind.decoded(frame.0, frame.1);
            assert!(!ind.active(), "{frame:?} lifts the scrim");
        }
    }

    /// A queued frame holds its decoder slot until it drops, and a producer that sends after
    /// the close gets its frame back at once.
    #[test]
    fn drop_queued_releases_the_queue_and_refuses_more() {
        let slot = std::sync::Arc::new(());
        let (tx, rx) = async_channel::bounded(2);
        tx.try_send(slot.clone()).unwrap();
        tx.try_send(slot.clone()).unwrap();
        assert_eq!(std::sync::Arc::strong_count(&slot), 3);
        drop_queued(&rx);
        assert_eq!(
            std::sync::Arc::strong_count(&slot),
            1,
            "both frames dropped"
        );
        let late = tx.force_send(slot.clone());
        assert!(matches!(late, Err(async_channel::SendError(_))));
        drop(late);
        assert_eq!(
            std::sync::Arc::strong_count(&slot),
            1,
            "the late frame is back"
        );
    }

    /// A send into a queue the loop found empty wakes the loop from the sender's thread. The
    /// newest two frames wait, and a drained queue arms again for the next send.
    #[test]
    fn a_send_wakes_the_loop_and_the_newest_two_wait() {
        use std::sync::atomic::AtomicU32;
        struct Count(AtomicU32);
        impl std::task::Wake for Count {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let count = Arc::new(Count(AtomicU32::new(0)));
        let wakes = || count.0.load(Ordering::Relaxed);
        let (tx, rx) = async_channel::bounded(2);
        let mut q = FrameQueue::new(rx, std::task::Waker::from(count.clone()));
        assert_eq!(q.try_recv(), None);
        tx.force_send(1).unwrap();
        assert_eq!(wakes(), 1, "the send woke the loop");
        tx.force_send(2).unwrap();
        tx.force_send(3).unwrap();
        assert_eq!(q.try_recv(), Some(2), "newest wins: 1 was displaced");
        assert_eq!(q.try_recv(), Some(3));
        assert_eq!(q.try_recv(), None);
        let before = wakes();
        tx.force_send(4).unwrap();
        assert_eq!(wakes(), before + 1, "a drained queue is armed again");
        drop(tx);
        assert_eq!(q.try_recv(), Some(4));
        assert_eq!(q.try_recv(), None, "closed and empty");
    }

    /// The params a launch with these window settings resolves, as the console's launch builds
    /// them.
    fn launched(match_window: bool, render_scale: f64) -> SessionParams {
        let settings = pf_client_core::trust::Settings {
            match_window,
            render_scale,
            ..Default::default()
        };
        let spec =
            pf_client_core::orchestrate::ResolvedSpec::new(settings, false, None, None, None);
        let dial = pf_client_core::session::Dial {
            host: "192.168.1.50".into(),
            port: 9777,
            pin: [7; 32],
            advert_pq: None,
            launch: None,
            profile: None,
            connect_timeout: Duration::from_secs(5),
        };
        let mode = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        spec.session_params(
            dial,
            pf_client_core::session::Probes {
                mode,
                vulkan: None,
                display_hdr: None,
                hdr_enabled: false,
                identity: ("client".into(), "desk".into()),
                gamepad: punktfunk_core::config::GamepadPref::Auto,
                force_software: Arc::default(),
                stats_verbosity: StatsVerbosity::Off,
                hevc_444_hardware: false,
            },
        )
    }

    /// Two sides launched with different window settings: each stream asks at its own launch's
    /// Match-window and render scale, whichever side launched last.
    #[test]
    fn each_side_asks_at_its_own_launchs_scale() {
        let (a, b) = (launched(true, 1.0), launched(false, 2.0));
        let (part, lone) = ((1280, 720), (1920, 1080));
        let own = |p: &SessionParams, part: (u32, u32)| {
            window_mode(part.0, part.1, p.render_scale, p.render_scale_max_dim)
        };
        assert_eq!(
            stream_ask(&a, false, false, part, lone),
            Some(own(&a, part))
        );
        assert_eq!(own(&a, part), ((1280, 720), None), "A at 1x");
        assert_eq!(
            stream_ask(&b, false, false, part, lone),
            None,
            "B keeps its size"
        );
        let half = (960, 1080);
        assert_eq!(stream_ask(&a, true, false, half, lone), Some(own(&a, half)));
        assert_eq!(stream_ask(&b, true, false, half, lone), Some(own(&b, half)));
        assert_ne!(own(&a, half), own(&b, half), "B supersamples, A does not");
    }
}
