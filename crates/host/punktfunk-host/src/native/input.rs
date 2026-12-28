//! Client→host input thread, and what a native client says about its pads.
//!
//! `serve_session` spawns [`input_thread`] and feeds it [`ClientInput`]. Pointer and
//! keyboard go through [`InputRoute`]; gamepad frames go through [`Pads`] to the router both
//! planes share ([`PadRouter`]). Rumble and HID-output pump on the same thread.
//!
//! Pin `PUNKTFUNK_RUMBLE_TTL_MS`, `PUNKTFUNK_XBOX_BACKEND=xusb`.
//! Evidence: `design/gamescope-multiuser.md`, `design/rumble-envelope-plan.md`,
//! `design/trigger-rumble-plane.md`, `design/pen-tablet-input.md`.

use super::*;

/// Pointer/keyboard injector target, re-pointable without restarting [`input_thread`].
/// Isolated gamescope sessions pin their own [`crate::inject::InjectorService`]; everyone
/// else shares the host-lifetime one (`design/gamescope-multiuser.md`). A `Mutex` per event,
/// not a second channel: input is a few kHz and the clone is cheap. Each event carries its
/// session's end flag ([`crate::inject::Queued`]).
#[derive(Clone)]
pub(crate) struct InputRoute(std::sync::Arc<std::sync::Mutex<RouteTargets>>);

/// The injector input goes to, and the one a switch moved it off until the input thread has
/// let go of what was pressed there.
struct RouteTargets {
    live: crate::inject::InputSender,
    retired: Option<crate::inject::InputSender>,
}

impl InputRoute {
    pub(crate) fn new(tx: crate::inject::InputSender) -> InputRoute {
        InputRoute(std::sync::Arc::new(std::sync::Mutex::new(RouteTargets {
            live: tx,
            retired: None,
        })))
    }

    /// Send error means the injector is gone. Input is lossy — drop it.
    pub(crate) fn send(
        &self,
        queued: crate::inject::Queued,
    ) -> Result<(), std::sync::mpsc::SendError<crate::inject::Queued>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .live
            .send(queued)
    }

    /// Mid-stream compositor switch. Does not restart [`input_thread`]; the old target is kept
    /// for [`Self::take_retired`], so what is held there is released there.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn set(&self, tx: crate::inject::InputSender) {
        let mut t = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut t.live, tx);
        t.retired = Some(old);
    }

    /// The target a switch moved input off, once.
    fn take_retired(&self) -> Option<crate::inject::InputSender> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retired
            .take()
    }
}

/// What this session holds down on the injector, the route its ups go out on, and the session's
/// end flag every event it sends carries. Dropping it sends the ups, so a thread that unwinds
/// leaves no key or button down on the host.
struct Held {
    held: crate::inject::held::HeldInput,
    route: InputRoute,
    /// The session's `stop` (`Lifecycle::stop_flag`). Once it is set, the injector drops what
    /// this session queued and has not injected yet, all but its releases.
    ended: Arc<AtomicBool>,
}

impl Held {
    /// `ev` on the live route under this session's end flag. A send error means the injector
    /// is gone, and input is lossy.
    fn send(&self, ev: InputEvent) {
        let _ = self
            .route
            .send(crate::inject::Queued::of_session(ev, &self.ended));
    }

    /// A compositor switch moved the route: let go, on the old target, of what was pressed
    /// there. Its matching ups would otherwise reach the new one and leave the old one latched.
    fn follow_route(&mut self) {
        if let Some(old) = self.route.take_retired() {
            for ev in self.held.release() {
                let _ = old.send(crate::inject::Queued::of_session(ev, &self.ended));
            }
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for ev in self.held.release() {
            self.send(ev);
        }
    }
}

/// Highest wire pad index (`flags` / snapshot `pad`). The uinput manager caps creation separately.
const MAX_WIRE_PADS: usize = punktfunk_core::input::MAX_PADS;

use crate::inject::pad_router::{subject, PadRouter};

/// How long a declared Steam Controller waits for its identity ([`Pads::waits_for_identity`]).
const IDENTITY_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How long an undeclared pad waits for its kind ([`Pads::waits_for_arrival`]). A client
/// re-sends a lost arrival twice, 100 ms apart.
const ARRIVAL_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// When a pad's identity wait started, once it declared `resolved` over `previous`. The first
/// declaration of an identity kind starts it, even when the session default already is one; a
/// re-declare keeps the clock it started; any other kind has no wait.
fn identity_wait_after(
    previous: GamepadPref,
    resolved: GamepadPref,
    first_declaration: bool,
    since: Option<std::time::Instant>,
    now: std::time::Instant,
) -> Option<std::time::Instant> {
    match (takes_identity(previous), takes_identity(resolved)) {
        (false, true) => Some(now),
        (true, true) if first_declaration => Some(now),
        (true, true) => since,
        (_, false) => None,
    }
}

/// The kinds whose virtual pad answers as the physical one a client captured: both Steam
/// Controllers.
fn takes_identity(kind: GamepadPref) -> bool {
    matches!(
        kind,
        GamepadPref::SteamController
            | GamepadPref::SteamController2
            | GamepadPref::SteamController2Puck
    )
}

/// What a native client says about its pads, on top of the [`PadRouter`] that seats and drives
/// them: the kind each declared in [`InputKind::GamepadArrival`], its Steam identity, and what a
/// pad waits for before it is built. Undeclared pads keep the Hello session default.
struct Pads {
    router: PadRouter,
    /// Slot mask as last reported ([`Pads::take_slot_change`]). The OS slot is the
    /// player number, so the console and the client are told when it moves — once
    /// per change, not once per frame.
    published: u16,
    /// One warn per session when OS slots are exhausted — not one per frame.
    slots_exhausted_warned: bool,
    /// What the client asked for, before [`PadRouter::set_kind`] folded it. `None` until
    /// this pad declares. Reported by the Controllers feed, never used for routing.
    declared: [Option<GamepadPref>; MAX_WIRE_PADS],
    /// What a captured Steam Controller told us it is, by wire pad. Kept across a re-plug: a
    /// new pad on the index sends its own before it arrives.
    identities: [Option<std::sync::Arc<crate::inject::triton_proto::Sc2Identity>>; MAX_WIRE_PADS],
    /// Each pad's last [`RichInput::PadStatus`](punktfunk_core::quic::RichInput), for the device
    /// built next ([`Pads::apply_rich`]).
    status: [Option<punktfunk_core::quic::RichInput>; MAX_WIRE_PADS],
    /// When each pad declared a kind that [`takes_identity`] ([`Pads::waits_for_identity`]).
    identity_since: [Option<std::time::Instant>; MAX_WIRE_PADS],
    /// When each pad's first frame came with no kind declared ([`Pads::waits_for_arrival`]).
    undeclared_since: [Option<std::time::Instant>; MAX_WIRE_PADS],
    /// Pads whose arrival carried the placed mark ([`Pads::fill_below`]).
    placed: [bool; MAX_WIRE_PADS],
    /// Pads whose raw reports may build them ([`Pads::raw_builds`]): set by a declaration,
    /// cleared by a removal, so a report that lands after the remove builds nothing.
    raw_armed: [bool; MAX_WIRE_PADS],
    /// The session's `PUNKTFUNK_STEAM_FORCE`, for every kind a pad declares.
    steam_force: bool,
}

impl Pads {
    /// Every pad starts on the session kind ([`resolve_gamepad`]) until it declares otherwise.
    /// `id` names the device and the player slot it asked for, so its pads land on the
    /// same OS slots they had last connect ([`crate::inject::pad_pool::PadIdentity`]).
    /// `steam_force` is the session's `PUNKTFUNK_STEAM_FORCE`.
    fn new(
        default: GamepadPref,
        id: crate::inject::pad_pool::PadIdentity,
        steam_force: bool,
    ) -> Pads {
        let default = resolve_pad_kind(default, steam_force);
        tracing::info!(
            default = default.as_str(),
            preferred_slot = ?id.preferred,
            "gamepad backends: per-pad router (session default)"
        );
        Pads {
            router: PadRouter::new(crate::inject::pad_pool::PadSlotMap::new(id), default),
            published: 0,
            slots_exhausted_warned: false,
            declared: [None; MAX_WIRE_PADS],
            identities: Default::default(),
            status: [None; MAX_WIRE_PADS],
            identity_since: [None; MAX_WIRE_PADS],
            undeclared_since: [None; MAX_WIRE_PADS],
            placed: [false; MAX_WIRE_PADS],
            raw_armed: [false; MAX_WIRE_PADS],
            steam_force,
        }
    }

    /// Record a declared kind, in effect from the pad's next device on
    /// ([`PadRouter::set_kind`]). The unresolved kind is kept beside it: the Controllers page
    /// names both.
    fn set_kind(&mut self, idx: usize, kind: GamepadPref) {
        if idx >= MAX_WIRE_PADS {
            return;
        }
        let previous = self.router.kinds[idx];
        self.router.set_kind(idx, kind, self.steam_force);
        self.identity_since[idx] = identity_wait_after(
            previous,
            self.router.kinds[idx],
            self.declared[idx].is_none(),
            self.identity_since[idx],
            std::time::Instant::now(),
        );
        self.declared[idx] = Some(kind);
        self.raw_armed[idx] = true;
    }

    /// Who the Steam Controller on wire pad `id.pad` is, for the virtual pad built next.
    fn set_identity(&mut self, id: &punktfunk_core::quic::PadIdentity) {
        let idx = usize::from(id.pad);
        if idx >= MAX_WIRE_PADS {
            return;
        }
        let identity = crate::inject::triton_proto::Sc2Identity::from_wire(id);
        tracing::info!(
            pad = idx,
            has_serial = identity.as_ref().is_some_and(|i| i.serial.is_some()),
            replies = identity.as_ref().map_or(0, |i| i.replies.len()),
            "pad identity received"
        );
        self.identities[idx] = identity.map(std::sync::Arc::new);
    }

    /// A client sends a pad's identity on the control stream and its arrival as a datagram, so
    /// the arrival can land first. A Steam Controller waits up to [`IDENTITY_WAIT`] for it: the
    /// virtual pad is built once, as itself. A client that sends none gets the canned identity.
    fn waits_for_identity(&self, idx: usize) -> bool {
        cfg!(any(target_os = "linux", windows))
            && self.router.owner[idx].is_none()
            && takes_identity(self.router.kinds[idx])
            && self.identities[idx].is_none()
            && self.identity_since[idx].is_some_and(|t| t.elapsed() < IDENTITY_WAIT)
    }

    /// Whether a raw report from wire pad `idx` stands for its first frame: a Steam Controller
    /// declared since its last removal, with no device or with one kept for its buddies. Its raw
    /// reports are its state, and a pad at rest, or driven only by trackpads and gyro, sends no
    /// typed frame to build it.
    fn raw_builds(&self, idx: usize) -> bool {
        idx < MAX_WIRE_PADS
            && (self.router.owner[idx].is_none() || self.router.is_kept(idx))
            && self.raw_armed[idx]
            && takes_identity(self.router.kinds[idx])
    }

    /// A built pad never changes kind, so a frame that beats a lost arrival would pin the
    /// session default for good. An undeclared pad waits up to [`ARRIVAL_WAIT`] from its first
    /// frame for the re-sent arrival; a client that declares nothing gets the default after.
    fn waits_for_arrival(&mut self, idx: usize) -> bool {
        if self.router.owner[idx].is_some() || self.declared[idx].is_some() {
            return false;
        }
        let since = *self.undeclared_since[idx].get_or_insert_with(std::time::Instant::now);
        since.elapsed() < ARRIVAL_WAIT
    }

    /// Before pad `k` gets its first device, each placed pad below it with no device is attached
    /// at rest and handed to `build`, lowest first, so a game sees the pads in player order. A
    /// pad whose build failed has an owner and counts as built. `false` while one of them waits
    /// for its Steam identity: `k` waits too, and its next frame asks again. A frame that removes
    /// `k`, or one for a pad already built, fills nothing.
    fn fill_below(
        &mut self,
        wire: &mut WirePads,
        k: usize,
        mut build: impl FnMut(&mut Pads, &WirePads, usize),
    ) -> bool {
        if k >= MAX_WIRE_PADS || self.router.owner[k].is_some() || wire.mask & (1 << k) == 0 {
            return true;
        }
        for j in 0..k {
            if !self.placed[j] || self.router.owner[j].is_some() {
                continue;
            }
            if self.waits_for_identity(j) {
                return false;
            }
            wire.attach_at_rest(j);
            build(self, wire, j);
            if self.router.owner[j].is_some() {
                tracing::info!(
                    pad = j,
                    first_frame = k,
                    "placed pad built ahead of a higher pad"
                );
            }
        }
        true
    }

    /// A removal ends what wire pad `idx` said: its kind, its placed mark, its battery and plugs,
    /// both waits, and its raw reports' right to build it. Its Steam identity stays: a re-plugged
    /// pad sends its own before it arrives.
    fn forget_declaration(&mut self, idx: usize) {
        if idx < MAX_WIRE_PADS {
            self.declared[idx] = None;
            self.placed[idx] = false;
            self.status[idx] = None;
            self.identity_since[idx] = None;
            self.undeclared_since[idx] = None;
            self.raw_armed[idx] = false;
        }
    }

    /// This pad as the Controllers feed reports it: the device the host built, the
    /// kind the client asked for, and the state this thread just applied.
    fn feed_frame(&self, idx: usize, wire: &WirePads) -> crate::pad_feed::PadFrame {
        let (state, mask) = (&wire.state[idx], wire.mask);
        crate::pad_feed::PadFrame {
            pad: idx as u8,
            ts_ms: crate::clock::unix_ms(),
            device: self
                .router
                .device_kind(idx)
                .unwrap_or(GamepadPref::Xbox360)
                .as_str()
                .to_string(),
            declared: self.declared[idx].map(|k| k.as_str().to_string()),
            slot: self.router.slots.slot_of(idx),
            present: mask & (1 << idx) != 0,
            buttons: state.buttons,
            left_trigger: state.left_trigger,
            right_trigger: state.right_trigger,
            ls_x: state.ls_x,
            ls_y: state.ls_y,
            rs_x: state.rs_x,
            rs_y: state.rs_y,
        }
    }

    /// Apply wire pad `idx`'s frame, and show it on the Controllers feed and its roster.
    fn apply_wire(&mut self, wire: &WirePads, idx: usize, feed: &crate::pad_feed::PadFeed) {
        self.handle(&punktfunk_core::input::GamepadEvent::State(wire.frame(idx)));
        feed.publish(|| self.feed_frame(idx, wire));
        let present = wire.mask & (1 << idx) != 0;
        self.note(idx, present, feed);
    }

    /// Pad `idx` on the feed's roster: its device and slot while `present`, else gone.
    fn note(&self, idx: usize, present: bool, feed: &crate::pad_feed::PadFeed) {
        let entry = present
            .then(|| self.router.device_kind(idx))
            .flatten()
            .map(|kind| (kind, self.router.slots.slot_of(idx)));
        feed.note_pad(idx, entry);
    }

    /// One event onto its device ([`PadRouter::place`]), once a present pad has what it waits
    /// for. A Steam Controller's first device is built as the pad its client named, and any
    /// first device hears the status that came before it.
    fn handle(&mut self, ev: &punktfunk_core::input::GamepadEvent) {
        let Some((idx, present)) = subject(ev) else {
            return;
        };
        if present && (self.waits_for_arrival(idx) || self.waits_for_identity(idx)) {
            return;
        }
        let had_device = self.router.owner[idx].is_some();
        let Some(placed) = self.router.place(ev, std::time::Instant::now()) else {
            if present && !self.slots_exhausted_warned {
                self.slots_exhausted_warned = true;
                tracing::warn!(
                    pad = idx,
                    max = MAX_WIRE_PADS,
                    "no host pad slot left — every OS slot is held by a live session, so this pad \
                     gets no device. It appears when a slot frees (another session ending, or one \
                     of its pads unplugging)."
                );
            }
            return;
        };
        let first = present && !had_device;
        if first && takes_identity(placed.kind) {
            let identity = self.identities[idx].clone();
            crate::inject::triton_proto::stage_identity(placed.slot, identity);
        }
        self.router.deliver(&placed);
        if let Some(status) = self.status[idx].filter(|_| first) {
            self.router.apply_rich(status);
        }
        // A pad with no device has nothing to wait for.
        if !present && !had_device {
            self.router.slots.release(idx);
        }
    }

    /// Rich input for its pad's device ([`PadRouter::apply_rich`]). A status is kept as well: a
    /// client sends one with the pad's first report, before the frame that builds the device.
    fn apply_rich(&mut self, rich: punktfunk_core::quic::RichInput) {
        if matches!(rich, punktfunk_core::quic::RichInput::PadStatus { .. }) {
            if let Some(last) = self.status.get_mut(usize::from(rich.pad())) {
                *last = Some(rich);
            }
        }
        self.router.apply_rich(rich);
    }

    /// Unplug every device and slot this session holds: its pads now play another's slot.
    fn unplug_all(&mut self, wire: &WirePads) {
        let mut mask = wire.mask;
        for idx in 0..MAX_WIRE_PADS {
            if self.router.owner[idx].is_some() {
                mask &= !(1 << idx);
                let gone = wire.state[idx].to_frame(idx as u8, mask);
                self.handle(&punktfunk_core::input::GamepadEvent::State(gone));
            } else {
                self.release_unbuilt(idx);
            }
        }
    }

    /// A wire pad that declared itself, and so reserved a slot, but never sent a frame has no
    /// device to linger: its removal releases the slot at once. A pad in its unplug grace is
    /// not that pad: its device still lingers, and a re-sent removal must not free the slot.
    fn release_unbuilt(&mut self, idx: usize) {
        if idx < MAX_WIRE_PADS
            && self.router.owner[idx].is_none()
            && self.router.slots.in_grace() & (1 << idx) == 0
        {
            self.router.slots.release(idx);
        }
    }

    /// Reserve this wire pad's OS slot without building a device — the identity every
    /// per-pad host resource is named by ([`crate::inject::pad_pool`]), which a pad-audio
    /// streamer needs before the pad's first frame. The placed pads below it claim theirs first,
    /// so the slots keep player order. Idempotent: the frame that follows claims the same slot.
    /// `None` once every slot on the host is held.
    fn claim_os_slot(&mut self, wire: usize) -> Option<u8> {
        for j in (0..wire.min(MAX_WIRE_PADS)).filter(|&j| self.placed[j]) {
            self.router.slots.claim_for(j);
        }
        self.router.slots.claim_for(wire)
    }

    /// The OS slots this session holds or `shared` names, when they have moved since the last
    /// call. Bit `n` = slot `n` = player `n + 1`.
    fn take_slot_change(&mut self, shared: u16) -> Option<u16> {
        let now = self.router.slots.held_mask() | shared;
        (now != self.published).then(|| {
            self.published = now;
            now
        })
    }

    /// How long the input thread may wait for the next event. A built Steam Controller polls
    /// at 1 ms: Steam plays its trackpad haptics as single pulses, up to 1 kHz on a Triton, and
    /// they must not sit 4 ms then burst. Any other device, or one in its unplug grace, pumps
    /// feedback every 4 ms. With none, nothing is owed between events: 25 ms bounds how late
    /// `stop` and a withdrawn grant are seen.
    fn feedback_poll_interval(&self) -> std::time::Duration {
        if self
            .router
            .owner
            .iter()
            .flatten()
            .any(|k| takes_identity(*k))
        {
            return std::time::Duration::from_millis(1);
        }
        if self.router.owner.iter().any(Option::is_some) || self.router.slots.in_grace() != 0 {
            return std::time::Duration::from_millis(4);
        }
        std::time::Duration::from_millis(25)
    }
}

/// Per-pad 0xD1 streamers (`super::pad_audio`). `spawn` refuses an OS slot past
/// `PUNKTFUNK_PAD_AUDIO_SLOTS`.
/// Opened when a DualSense-family arrival declares renderer bits; reaped on
/// remove / re-declare / teardown.
struct PadAudioSlots {
    /// `(kinds, handle)` per running pad. `kinds` makes an identical re-arrival
    /// (resent against datagram loss) a no-op.
    slots: [Option<(u8, pad_audio::PadAudioHandle)>; MAX_WIRE_PADS],
    /// Streamer starts inside the current window, first one included. Arrivals are client-
    /// triggered; without a ceiling the client decides how many WASAPI captures open.
    starts: [u8; MAX_WIRE_PADS],
    /// When the window's first start happened; `None` before any.
    window_start: [Option<std::time::Instant>; MAX_WIRE_PADS],
}

/// Captures one pad may open inside [`START_WINDOW`]. A real pad declares once and identical
/// re-arrivals no-op; a flaky link re-plugs a few times an hour, a client cycling kinds or
/// declare/stop would open WASAPI captures forever.
const MAX_PAD_AUDIO_STARTS: u8 = 8;
const START_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

impl PadAudioSlots {
    fn new() -> PadAudioSlots {
        PadAudioSlots {
            slots: std::array::from_fn(|_| None),
            starts: [0; MAX_WIRE_PADS],
            window_start: [None; MAX_WIRE_PADS],
        }
    }

    /// Same kinds → keep; changed → restart; idle → spawn. A slot with no endpoint
    /// stays empty (arrivals retry a few times). Only an actual open spends
    /// [`MAX_PAD_AUDIO_STARTS`]. `edge` selects DualSense Edge on Linux; Windows
    /// endpoints are pre-stamped so it is ignored there.
    ///
    /// Two index spaces: this table and the client's datagrams use `pad`, while the
    /// endpoint / card / sink a streamer captures is named by the pad's OS `slot`.
    fn ensure(
        &mut self,
        conn: &super::link::SessionLink,
        pad: u8,
        slot: u8,
        kinds: u8,
        edge: bool,
    ) {
        let idx = pad as usize;
        if idx >= MAX_WIRE_PADS {
            return;
        }
        let running = self.slots[idx].as_ref().map(|(have, _)| *have);
        if running == Some(kinds) {
            return;
        }
        // Client-driven: cycling kinds or declare/stop would spawn WASAPI captures
        // forever. Gate before `stop` so a pad at the ceiling keeps the streamer
        // it has instead of losing it to the last request.
        if self.window_start[idx].is_some_and(|t| t.elapsed() >= START_WINDOW) {
            self.starts[idx] = 0;
            self.window_start[idx] = None;
        }
        if self.starts[idx] >= MAX_PAD_AUDIO_STARTS {
            tracing::warn!(
                pad = idx,
                "pad-audio streamer already started {MAX_PAD_AUDIO_STARTS} times — ignoring; the \
                 pad keeps whatever streamer it has for this session"
            );
            return;
        }
        if running.is_some() {
            tracing::info!(
                pad = idx,
                starts = self.starts[idx],
                "pad-audio kinds changed — restarting the streamer"
            );
            self.stop(idx);
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(h) = pad_audio::spawn(conn.clone(), pad, slot, kinds, edge, stop) {
            // Charge only an open that happened. A slot with no endpoint must not
            // spend the ceiling on arrival re-sends.
            self.starts[idx] += 1;
            self.window_start[idx].get_or_insert_with(std::time::Instant::now);
            self.slots[idx] = Some((kinds, h));
        }
    }

    /// Signal and reap on a detached thread. A quiet capturer can sit ~5 s in recv;
    /// this thread must keep ≤4 ms (games block on GET_REPORT). Failed spawn
    /// falls back to the handle's drop (signal + join).
    fn stop(&mut self, idx: usize) {
        if let Some((_, h)) = self.slots.get_mut(idx).and_then(|s| s.take()) {
            h.signal();
            let _ = std::thread::Builder::new()
                .name("punktfunk1-padreap".into())
                .spawn(move || h.stop());
        }
    }

    /// Stop every streamer, each reaped on its own detached thread, for a live session.
    fn stop_each(&mut self) {
        for idx in 0..self.slots.len() {
            self.stop(idx);
        }
    }

    /// Session end only: signal every streamer first so they wind down concurrently, then
    /// join. Worst case is one ~5 s quiet-endpoint timeout, inside the session's 10 s
    /// side-thread grace — not one timeout per pad.
    fn stop_all(&mut self) {
        for s in self.slots.iter().flatten() {
            s.1.signal();
        }
        for s in &mut self.slots {
            if let Some((_, h)) = s.take() {
                h.stop();
            }
        }
    }
}

/// Both input planes on one channel so the thread wakes on either. A second
/// rich channel drained after the 4 ms recv timeout would quantize every gyro sample.
pub(super) enum ClientInput {
    /// 0xC8: pointer / keyboard / gamepad button+axis.
    Event(InputEvent),
    /// 0xCC: touchpad contacts + motion samples.
    Rich(punktfunk_core::quic::RichInput),
    /// 0xCC/0x05 stylus batches, diffed into a per-session virtual tablet
    /// (`design/pen-tablet-input.md`).
    Pen(punktfunk_core::quic::PenBatch),
    /// 0xCC/0x06 touchpad frames, presented on a per-session virtual touchpad.
    Touchpad(punktfunk_core::quic::TouchpadFrame),
    /// A captured Steam Controller's serial and feature replies, off the control stream.
    PadIdentity(punktfunk_core::quic::PadIdentity),
    /// A pad has a request waiting: pump feedback now ([`PadWakeup`]).
    #[cfg(target_os = "linux")]
    Wake,
    /// A sender of this queue, its first item ([`queue`]): the pads wake the thread through it.
    #[cfg(target_os = "linux")]
    WakeVia(std::sync::mpsc::SyncSender<ClientInput>),
}

/// The session's input queue. On Linux its first item is a sender of the queue itself, which
/// the input thread gives its pads' waker.
pub(super) fn queue(
    depth: usize,
) -> (
    std::sync::mpsc::SyncSender<ClientInput>,
    std::sync::mpsc::Receiver<ClientInput>,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel(depth);
    #[cfg(target_os = "linux")]
    let _ = tx.try_send(ClientInput::WakeVia(tx.clone()));
    (tx, rx)
}

/// Wakes the input thread when one of its pads has a request waiting, so a game's `EVIOCSFF`
/// or GET_REPORT is answered at once instead of at the next poll. At most one
/// [`ClientInput::Wake`] waits in the queue, so a busy pad cannot fill it.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct PadWakeup {
    queued: Arc<AtomicBool>,
    watch: Option<crate::inject::pad_wake::PadWake>,
}

#[cfg(target_os = "linux")]
impl PadWakeup {
    /// Watch the pads this thread builds from now on. Without it they answer on the poll.
    fn start(&mut self, tx: std::sync::mpsc::SyncSender<ClientInput>) {
        let queued = self.queued.clone();
        let wake = move || {
            if !queued.swap(true, Ordering::AcqRel) && tx.try_send(ClientInput::Wake).is_err() {
                queued.store(false, Ordering::Release);
            }
        };
        match crate::inject::pad_wake::PadWake::install(wake) {
            Ok(watch) => self.watch = Some(watch),
            Err(e) => {
                tracing::warn!(error = %e, "pad wake-up unavailable; pads answer on the poll")
            }
        }
    }

    /// The loop took the queued wake; the next readable pad queues another.
    fn taken(&self) {
        self.queued.store(false, Ordering::Release);
    }

    /// Whether this thread's pads wake it when they have a request or an output.
    fn active(&self) -> bool {
        self.watch.is_some()
    }
}

/// Whether `input` is a person acting. A pad's 10 Hz snapshot beacon, its gyro and its raw HID
/// reports stream while nobody touches anything, so they never hold off the suspend veto; a
/// snapshot counts where it changes the pad ([`WirePads::changes`]).
fn is_activity(input: &ClientInput) -> bool {
    use punktfunk_core::quic::RichInput;
    match input {
        ClientInput::Event(ev) => ev.kind != InputKind::GamepadState,
        ClientInput::Rich(RichInput::Touchpad { .. } | RichInput::TouchpadEx { .. }) => true,
        ClientInput::Rich(_) | ClientInput::PadIdentity(_) => false,
        ClientInput::Pen(_) | ClientInput::Touchpad(_) => true,
        #[cfg(target_os = "linux")]
        ClientInput::Wake | ClientInput::WakeVia(_) => false,
    }
}

/// Per-session stylus ([`crate::pen_sink::PenSink`]) plus the stroke timeout this
/// lossy datagram plane needs.
struct PenSession {
    sink: crate::pen_sink::PenSink,
    last_rx: std::time::Instant,
}

impl PenSession {
    /// While the pen is not `offered`, batches build no tablet.
    fn new(offered: bool) -> PenSession {
        PenSession {
            sink: crate::pen_sink::PenSink::new(offered),
            last_rx: std::time::Instant::now(),
        }
    }

    fn apply(&mut self, batch: &punktfunk_core::quic::PenBatch) {
        self.last_rx = std::time::Instant::now();
        self.sink.apply(batch);
    }

    /// Dead-client failsafe ([`PEN_TOUCH_TIMEOUT_MS`](punktfunk_core::quic::PEN_TOUCH_TIMEOUT_MS)).
    /// Clients repeat the last sample (≤100 ms) while in range, including a
    /// stationary touch, so silence means gone — do not leave the stroke down.
    /// The input loop caps recv at 100 ms while the pen is active so this runs.
    fn check_timeout(&mut self) {
        if self.sink.active()
            && self.last_rx.elapsed().as_millis()
                >= punktfunk_core::quic::PEN_TOUCH_TIMEOUT_MS as u128
        {
            tracing::debug!("pen: sample stream went silent — force-releasing the stroke");
            self.sink.force_release();
        }
    }

    fn active(&self) -> bool {
        self.sink.active()
    }
}

/// Default 0xCA envelope TTL: the client silences unless renewed. Covers 2–3
/// lost renewals and caps an abandoned rumble on every client. Override with
/// `PUNKTFUNK_RUMBLE_TTL_MS`, floored at [`RUMBLE_TTL_FLOOR_MS`].
const RUMBLE_TTL_MS: u16 = 400;
/// `PUNKTFUNK_RUMBLE_TTL_MS` floor. Below this, ~50 ms client ticks make expiry audible
/// (`design/rumble-envelope-plan.md`).
const RUMBLE_TTL_FLOOR_MS: u16 = 150;
/// `PUNKTFUNK_RUMBLE_TTL_MS` ceiling. A multi-second lease is no longer prompt,
/// and staying well under `u16::MAX` avoids a client treating TTL as a sentinel.
const RUMBLE_TTL_CEIL_MS: u16 = 5_000;
/// Floor for renew = ttl × 3/10, so an aggressive TTL hatch cannot spin faster.
const RUMBLE_RENEW_FLOOR_MS: u64 = 60;
/// Stop re-sends on later renewal ticks after the immediate zero datagram.
/// Covers stop loss for legacy clients; a v2 client also self-silences at TTL.
/// Immediate send + this many = 3 zeros total.
const RUMBLE_STOP_BURST: u8 = 2;

/// What the stream tells the input thread of its picture. Default maps nothing.
#[derive(Default)]
pub(super) struct PictureMap {
    framing: std::sync::Mutex<punktfunk_core::video_fit::Reframe>,
    /// An app on the host hides the pointer that this session's client draws.
    pub(super) pointer_hidden: AtomicBool,
}

pub(super) type FrameMap = Arc<PictureMap>;

impl PictureMap {
    /// The session encoder's framing of the captured picture.
    pub(super) fn framing(&self) -> std::sync::MutexGuard<'_, punktfunk_core::video_fit::Reframe> {
        self.framing.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// How long the pointer may stay hidden after the last button went up and still belong to that
/// press: the app shows it again a few frames later.
const HELD_LOOK_TAIL: std::time::Duration = std::time::Duration::from_millis(250);

/// A game that turns its camera while a button is held hides the pointer and puts it back to one
/// spot every frame, reading the way it went. A client that sends positions, which it does at
/// least until it hears of the hide a round trip later, is then read as going the whole way from
/// that spot again each frame. So its positions go in as the motion between them until the
/// pointer shows. An app that hid the pointer before the press, for a brush or a cursor of its
/// own, reads positions and keeps getting them.
#[derive(Default)]
struct HeldLook {
    on: bool,
    /// The pointer was hidden at the event before.
    hidden: bool,
    /// The last event with a button down.
    pressed: Option<std::time::Instant>,
    /// The client's last position, in pixels of the captured picture. `None` after relative
    /// motion, which moved on from it.
    at: Option<(i32, i32)>,
}

impl HeldLook {
    /// `ev` as it goes to the injector: a position in the captured picture, or motion while a
    /// look is on. `None` for a position that moved nothing. `pressing` is whether a button was
    /// down before `ev`.
    fn place(
        &mut self,
        mut ev: InputEvent,
        map: &PictureMap,
        pressing: bool,
        now: std::time::Instant,
    ) -> Option<InputEvent> {
        let hidden = map.pointer_hidden.load(Ordering::Relaxed);
        if pressing {
            self.pressed = Some(now);
        }
        let of_a_press = (self.pressed).is_some_and(|t| now.duration_since(t) < HELD_LOOK_TAIL);
        self.on = hidden && of_a_press && (self.on || pressing && !self.hidden);
        self.hidden = hidden;
        let framing = map.framing();
        match ev.kind {
            InputKind::MouseMove => self.at = None,
            InputKind::MouseMoveAbs if ev.screen() != 0 => self.at = None,
            InputKind::MouseMoveAbs => {
                let extent = (f64::from(ev.flags >> 16), f64::from(ev.flags & 0xffff));
                let (x, y) = framing.to_source(f64::from(ev.x), f64::from(ev.y), extent);
                let at = (x.round() as i32, y.round() as i32);
                let from = self.at.replace(at);
                if self.on {
                    let (dx, dy) = from.map_or((0, 0), |f| (at.0 - f.0, at.1 - f.1));
                    let motion = InputEvent {
                        kind: InputKind::MouseMove,
                        x: dx,
                        y: dy,
                        flags: 0,
                        ..ev
                    };
                    return ((dx, dy) != (0, 0)).then_some(motion);
                }
            }
            _ => {}
        }
        // The framing is the first screen's encoder's; the others are not cropped.
        if ev.screen() == 0 {
            reframe_input(&mut ev, &framing);
        }
        Some(ev)
    }
}

/// Moves absolute pointer and touch input from a cropped picture back to the source. A scale
/// alone needs nothing: injectors already normalise by the event's own extent.
fn reframe_input(ev: &mut InputEvent, map: &punktfunk_core::video_fit::Reframe) {
    let absolute = matches!(
        ev.kind,
        InputKind::MouseMoveAbs | InputKind::TouchDown | InputKind::TouchMove
    );
    let extent = (f64::from(ev.flags >> 16), f64::from(ev.flags & 0xffff));
    if !absolute || !map.is_cropped() || extent.0 == 0.0 || extent.1 == 0.0 {
        return;
    }
    let (x, y) = map.to_source(f64::from(ev.x), f64::from(ev.y), extent);
    ev.x = x.round() as i32;
    ev.y = y.round() as i32;
    ev.flags = (map.source.0.min(0xffff) << 16) | map.source.1.min(0xffff);
}

/// [`reframe_input`] for a stylus batch, whose samples are `0..=1` of the picture.
fn reframe_pen(
    batch: &punktfunk_core::quic::PenBatch,
    map: &punktfunk_core::video_fit::Reframe,
) -> punktfunk_core::quic::PenBatch {
    if !map.is_cropped() {
        return *batch;
    }
    let (sw, sh) = (f64::from(map.source.0), f64::from(map.source.1));
    let mut samples = batch.samples().to_vec();
    for s in &mut samples {
        let (x, y) = map.to_source(f64::from(s.x), f64::from(s.y), (1.0, 1.0));
        (s.x, s.y) = ((x / sw) as f32, (y / sh) as f32);
    }
    punktfunk_core::quic::PenBatch::new(batch.seq, &samples)
}

/// `(low, high, left_trigger, right_trigger)`, `0..=0xFFFF`, 0xCA order. One
/// value because they share one `seq` and one TTL on the wire.
type RumbleLevels = (u16, u16, u16, u16);

/// All four motors zero. A `(low, high)`-only test stamps trigger-only rumble
/// (racing titles drive triggers with silent handles) as `ttl = 0`; the client
/// silences on arrival with no error ([`tests::a_trigger_only_rumble_gets_a_live_ttl`]).
fn rumble_silent(lv: RumbleLevels) -> bool {
    lv == (0, 0, 0, 0)
}

/// One 0xCA rumble datagram, always v3. Best-effort, like every side-plane datagram.
///
/// v3 is unconditional — not "only if a trigger is non-zero". A history-dependent wire
/// form is a sequence bug; pre-v3 clients read the 10-byte prefix and ignore the tail.
fn rumble_datagram(pad: u16, lv: RumbleLevels, seq: u8, ttl_ms: u16) -> Vec<u8> {
    let (low, high, lt, rt) = lv;
    punktfunk_core::quic::encode_rumble_datagram_v3(pad, low, high, seq, ttl_ms, lt, rt).to_vec()
}

/// Rumble on wire pad `pad`: into both hands when that pad is the VR controllers' (`vr`), else to
/// the client.
fn send_rumble(
    conn: &super::link::SessionLink,
    rumble: &mut RumbleLeases,
    vr: Option<&super::stream::vr::VrPadFeel>,
    pad: u16,
    lv: RumbleLevels,
) {
    if !vr.is_some_and(|vr| vr.rumble(pad, lv.0, lv.1)) {
        conn.send_datagram(rumble.on_level(pad, lv));
    }
}

/// What a game wrote to a pad beside rumble. It goes where [`send_rumble`] sends the pad's rumble.
fn send_output(
    conn: &super::link::SessionLink,
    vr: Option<&super::stream::vr::VrPadFeel>,
    h: punktfunk_core::quic::HidOutput,
) {
    if !vr.is_some_and(|vr| vr.output(&h)) {
        conn.send_datagram(h.encode());
    }
}

/// Per-pad 0xCA rumble leases. Rumble is v3 (`[level][seq][ttl_ms][trigger levels]`):
/// an active level renews every `ttl × 3/10` and an abandoned one expires client-side
/// (`design/rumble-envelope-plan.md`, `design/trigger-rumble-plane.md`). Four motors
/// share one `seq` and one TTL.
struct RumbleLeases {
    lv: [RumbleLevels; MAX_WIRE_PADS],
    seen: [bool; MAX_WIRE_PADS],
    /// Wraps per pad and is bumped on every change and renewal. Never reset, not even
    /// by [`Self::clear`]: the client's gate has no reset (`client/pump/datagram_task.rs`).
    seq: [u8; MAX_WIRE_PADS],
    stop_burst: [u8; MAX_WIRE_PADS],
    ttl_ms: u16,
    every: std::time::Duration,
    last: std::time::Instant,
}

impl RumbleLeases {
    /// The session's `PUNKTFUNK_RUMBLE_TTL_MS`, held inside the floor and ceiling; unset is
    /// [`RUMBLE_TTL_MS`].
    fn with_ttl(ttl_ms: Option<u16>) -> RumbleLeases {
        let ttl_ms = ttl_ms
            .map(|v| v.clamp(RUMBLE_TTL_FLOOR_MS, RUMBLE_TTL_CEIL_MS))
            .unwrap_or(RUMBLE_TTL_MS);
        RumbleLeases::new(ttl_ms, std::time::Instant::now())
    }

    /// Renew at 30 % of TTL (≈120 ms at 400) so 2–3 renewals cover the lease.
    fn new(ttl_ms: u16, now: std::time::Instant) -> RumbleLeases {
        let every =
            std::time::Duration::from_millis((ttl_ms as u64 * 3 / 10).max(RUMBLE_RENEW_FLOOR_MS));
        RumbleLeases {
            lv: [(0, 0, 0, 0); MAX_WIRE_PADS],
            seen: [false; MAX_WIRE_PADS],
            seq: [0; MAX_WIRE_PADS],
            stop_burst: [0; MAX_WIRE_PADS],
            ttl_ms,
            every,
            last: now,
        }
    }

    /// A backend's new level for `pad`, as the datagram to send. Every change bumps
    /// `seq`; a fall to zero arms the stop burst, and a re-assert clears it.
    fn on_level(&mut self, pad: u16, lv: RumbleLevels) -> Vec<u8> {
        let idx = pad as usize;
        if idx >= MAX_WIRE_PADS {
            // Out of range (backends never emit this): forwarded ungated.
            return rumble_datagram(pad, lv, 0, self.ttl_ms);
        }
        let (silent, prev) = (rumble_silent(lv), self.lv[idx]);
        // Silent→active once per buzz, with the triggers, so "host never saw trigger
        // rumble" is separable from "client never rendered it".
        if rumble_silent(prev) && !silent {
            let (low, high, lt, rt) = lv;
            tracing::debug!(
                pad,
                low,
                high,
                lt,
                rt,
                "rumble: forwarding to client (0xCA)"
            );
        }
        self.lv[idx] = lv;
        self.seen[idx] = true;
        self.seq[idx] = self.seq[idx].wrapping_add(1);
        self.stop_burst[idx] = if silent && !rumble_silent(prev) {
            RUMBLE_STOP_BURST
        } else {
            0
        };
        // Any of the four motors → live TTL. See `rumble_silent`.
        let ttl = if silent { 0 } else { self.ttl_ms };
        rumble_datagram(pad, lv, self.seq[idx], ttl)
    }

    /// Once per interval: renew each active lease (bump `seq`, fresh TTL), drain a stop
    /// burst, then go quiet.
    fn tick(&mut self, now: std::time::Instant, mut send: impl FnMut(Vec<u8>)) {
        if now.saturating_duration_since(self.last) < self.every {
            return;
        }
        self.last = now;
        for i in (0..MAX_WIRE_PADS).filter(|&i| self.seen[i]) {
            let lv = self.lv[i];
            let silent = rumble_silent(lv);
            if silent {
                if self.stop_burst[i] == 0 {
                    continue;
                }
                self.stop_burst[i] -= 1;
            }
            self.seq[i] = self.seq[i].wrapping_add(1);
            let ttl = if silent { 0 } else { self.ttl_ms };
            send(rumble_datagram(i as u16, lv, self.seq[i], ttl));
        }
    }

    /// Drop a removed pad's lease so a re-plug on the same index can't buzz the new
    /// device. `seq` stays ([`tests::rumble_seq_survives_a_removal_so_the_client_gate_accepts`]).
    fn clear(&mut self, idx: usize) {
        self.lv[idx] = (0, 0, 0, 0);
        self.seen[idx] = false;
        self.stop_burst[idx] = 0;
    }
}

/// What a snapshot did to its wire pad ([`WirePads::snapshot`]).
#[derive(Debug, PartialEq, Eq)]
enum Snapshot {
    /// Older than the seq gate, or a bad pad index.
    Stale,
    /// Newer, and the pad already holds this state.
    Unchanged(usize),
    /// Newer and different, or the pad has no device yet: its [`WirePads::frame`] must reach
    /// the backends.
    Moved(usize),
}

/// The session's wire pads: each one's state, the attached mask and the seq gate that
/// snapshots and removals share. An accepted event returns the pad whose
/// [`Self::frame`] must reach the backends.
#[derive(Default)]
struct WirePads {
    /// Incremental events fold in; a snapshot replaces one. `pad`/`seq` stay zero so an
    /// unchanged snapshot refresh compares equal.
    state: [punktfunk_core::input::GamepadSnapshot; MAX_WIRE_PADS],
    mask: u16,
    /// Last applied snapshot or removal seq, `None` until the first. An older one must
    /// not roll held state back.
    seq: [Option<u8>; MAX_WIRE_PADS],
}

impl WirePads {
    fn frame(&self, idx: usize) -> punktfunk_core::input::GamepadFrame {
        self.state[idx].to_frame(idx as u8, self.mask)
    }

    fn attached(&self) -> impl Iterator<Item = usize> + '_ {
        (0..MAX_WIRE_PADS).filter(|i| self.mask & (1 << i) != 0)
    }

    /// Attach pad `idx` at rest, leaving the seq gate alone: a pad whose first state is a raw
    /// report. Its removal then clears it like any attached pad.
    fn attach_at_rest(&mut self, idx: usize) {
        if idx < MAX_WIRE_PADS && self.mask & (1 << idx) == 0 {
            self.mask |= 1 << idx;
            self.state[idx] = Default::default();
        }
    }

    /// One button or axis event. `None` = bad index or unknown axis.
    fn fold(&mut self, ev: &InputEvent) -> Option<usize> {
        let idx = ev.flags as usize;
        if idx >= MAX_WIRE_PADS || !self.state[idx].fold(ev) {
            return None;
        }
        self.mask |= 1 << idx;
        Some(idx)
    }

    /// Open every pad's seq gate. A client stamps a seq on each refresh even while its sends
    /// are filtered, so after a gamepad grant comes back its seq can sit anywhere ahead.
    fn forget_seqs(&mut self) {
        self.seq = [None; MAX_WIRE_PADS];
    }

    /// Whether `snap` moves the pad: newer than the gate, and [`crate::inject::pad_moves`].
    fn changes(&self, snap: &punktfunk_core::input::GamepadSnapshot) -> bool {
        let idx = snap.pad as usize;
        if idx >= MAX_WIRE_PADS
            || !punktfunk_core::input::GamepadSnapshot::seq_newer(snap.seq, self.seq[idx])
        {
            return false;
        }
        let last = (self.mask & (1 << idx) != 0).then(|| self.frame(idx));
        crate::inject::pad_moves(last, snap.to_frame(snap.pad, self.mask))
    }

    /// A newer snapshot replaces the pad. An unchanged refresh (~100 ms) of a `built` pad
    /// advances the gate and is [`Snapshot::Unchanged`]: re-emitting it churns the XInput packet
    /// number, but the caller still owes the pad's state the proof of life. A pad with no device
    /// yet (its arrival, identity or slot still owed) gets every refresh as [`Snapshot::Moved`],
    /// so its build is retried without waiting for the player to move it.
    fn snapshot(&mut self, snap: punktfunk_core::input::GamepadSnapshot, built: bool) -> Snapshot {
        let idx = snap.pad as usize;
        if idx >= MAX_WIRE_PADS
            || !punktfunk_core::input::GamepadSnapshot::seq_newer(snap.seq, self.seq[idx])
        {
            return Snapshot::Stale;
        }
        self.seq[idx] = Some(snap.seq);
        let state = punktfunk_core::input::GamepadSnapshot {
            pad: 0,
            seq: 0,
            ..snap
        };
        if built && self.mask & (1 << idx) != 0 && self.state[idx] == state {
            return Snapshot::Unchanged(idx);
        }
        self.state[idx] = state;
        self.mask |= 1 << idx;
        Snapshot::Moved(idx)
    }

    /// Every attached pad back to rest, still attached: the client's own releases no longer reach
    /// it. The pads whose state changed.
    fn rest_all(&mut self) -> Vec<usize> {
        let moved: Vec<usize> = self
            .attached()
            .filter(|&i| self.state[i] != Default::default())
            .collect();
        for &i in &moved {
            self.state[i] = Default::default();
        }
        moved
    }

    /// A hot-unplug. `None` = stale or out of range; `Some(true)` = the pad was attached
    /// and its cleared [`Self::frame`] fires each backend's unplug sweep.
    fn remove(&mut self, pad: u8, seq: u8) -> Option<bool> {
        let idx = pad as usize;
        if idx >= MAX_WIRE_PADS
            || !punktfunk_core::input::GamepadSnapshot::seq_newer(seq, self.seq[idx])
        {
            return None;
        }
        self.seq[idx] = Some(seq);
        Some(self.detach(idx))
    }

    /// Pad `idx` leaves the mask, its state cleared. Whether it was attached.
    fn detach(&mut self, idx: usize) -> bool {
        let attached = self.mask & (1 << idx) != 0;
        if attached {
            self.mask &= !(1 << idx);
            self.state[idx] = Default::default();
        }
        attached
    }
}

/// A `GamepadArrival`: `code` is the [`GamepadPref`] (`Auto` when it does not fit a byte), the
/// low byte of `flags` the pad, bits 8/9 its audio-render caps (always
/// [`decode_gamepad_arrival`], never the whole word) and bit 10 its placed mark. Starts or stops
/// the pad's 0xD1 streamer when pad audio was negotiated.
///
/// [`decode_gamepad_arrival`]: punktfunk_core::input::decode_gamepad_arrival
fn declare_pad(
    pads: &mut Pads,
    streams: &mut PadAudioSlots,
    conn: &super::link::SessionLink,
    ev: &InputEvent,
    pad_audio_on: bool,
) {
    let (pad, audio_caps) = punktfunk_core::input::decode_gamepad_arrival(ev.flags);
    let idx = pad as usize;
    let kind = u8::try_from(ev.code)
        .map(GamepadPref::from_u8)
        .unwrap_or_default();
    if audio_caps != 0 {
        tracing::debug!(
            pad = idx,
            haptics = audio_caps & 0x01 != 0,
            speaker = audio_caps & 0x02 != 0,
            "pad-audio render caps declared (arrival flags bits 8/9)"
        );
    }
    pads.set_kind(idx, kind);
    if let Some(placed) = pads.placed.get_mut(idx) {
        *placed = ev.flags & punktfunk_core::input::ARRIVAL_FLAG_PLACED != 0;
    }
    if !pad_audio_on {
        return;
    }
    // A DualSense-family device with renderer bits. A re-declare without bits, or a device
    // with no pad audio, stops the streamer.
    let device = pads.router.device_kind(idx);
    let dualsense = matches!(
        device,
        Some(GamepadPref::DualSense | GamepadPref::DualSenseEdge)
    );
    let want = if dualsense { audio_caps } else { 0 };
    // The streamer captures what the pad's OS slot names, and the first frame that would
    // claim the slot may be seconds away, so the declaration reserves it. No slot = no device.
    let slot = if want != 0 {
        pads.claim_os_slot(idx)
    } else {
        None
    };
    match slot {
        Some(slot) => streams.ensure(
            conn,
            pad,
            slot,
            want,
            device == Some(GamepadPref::DualSenseEdge),
        ),
        None => streams.stop(idx),
    }
}

/// The session's one `read_datagram` loop (two would race): 0xCB mic, 0xCC rich, pen and
/// touchpad, 0xC8 input, magics disjoint. Each is tested against the live grant mask before it
/// is offered, a pad's arrival and removal excepted ([`punktfunk_core::quic::input_passes`]), and
/// a full queue drops rather than block the mic and this reader. The client's feedback goes to
/// the control task, and its frame report to `record`. A VR session's state goes into the pose
/// plane here, its hands and controllers only under the gamepad grant, and what the controllers
/// do as a gamepad goes into the input queue; any other session drops it. A 0xCC datagram no
/// decoder takes warns once with its bytes and is counted at the end. Ends with the connection.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_datagram_reader(
    conn: super::link::SessionLink,
    grants: Arc<AtomicU32>,
    counters: Arc<crate::session_status::SessionCounters>,
    mic_tx: std::sync::mpsc::SyncSender<crate::audio::MicFrame>,
    input_tx: std::sync::mpsc::SyncSender<ClientInput>,
    feedback_tx: tokio::sync::mpsc::Sender<punktfunk_core::quic::v2::dgram::Feedback>,
    record: Option<super::abr::Recorder>,
    mut poses: Option<super::stream::vr::VrPoses>,
) {
    tokio::spawn(async move {
        // Shared, not local: this task ends with the connection, which closes after the session
        // summary is built, so a local total would never reach it.
        let n = &*counters;
        let mut denied = crate::session_status::GrantDrops::new(conn.plane());
        let mic_source = crate::audio::mic_source_id();
        let (mut undecoded, mut bad_reports) = (0u64, 0u64);
        // Full queue: drop, never block (would stall mic + this reader). Disconnected ends the loop.
        let offer = |tx: &std::sync::mpsc::SyncSender<ClientInput>, item: ClientInput| match tx
            .try_send(item)
        {
            Ok(()) => true,
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                n.input_dropped.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
        };
        while let Ok(incoming) = conn.read_datagram().await {
            let d = match incoming {
                super::link::Incoming::Plain(d) => d,
                super::link::Incoming::Feedback(fb) => {
                    let _ = feedback_tx.try_send(fb);
                    continue;
                }
                super::link::Incoming::FrameReport(report) => {
                    match (report, &record) {
                        (Some(entries), Some(record)) => record.report(entries),
                        (Some(_), None) => {}
                        (None, _) => bad_reports += 1,
                    }
                    continue;
                }
                super::link::Incoming::VrState(seq, state) => {
                    if let Some(poses) = poses.as_mut() {
                        let hands = state.has_hands()
                            && denied
                                .permitted(grants.load(Ordering::Relaxed), GrantClass::Gamepad);
                        let pad =
                            poses.take(seq, if hands { *state } else { state.without_hands() });
                        let mut pad = pad.into_iter().map(ClientInput::Event);
                        if !pad.all(|ev| offer(&input_tx, ev)) {
                            break;
                        }
                    }
                    continue;
                }
            };
            // One relaxed load per datagram; test before offering. Mic/rich/pen/touchpad by tag;
            // 0xC8 through `classify`.
            let mask = grants.load(Ordering::Relaxed);
            if let Some((seq, pts, opus)) = punktfunk_core::quic::decode_mic_datagram(&d) {
                // Dropping here is the setup gate: forwarding is the only attach this plane has.
                if !denied.permitted(mask, GrantClass::Mic) {
                    continue;
                }
                n.input_mic.fetch_add(1, Ordering::Relaxed);
                // Bounded `try_send`: never block this loop. seq + pts ride for de-jitter.
                let _ = mic_tx.try_send(crate::audio::MicFrame {
                    source: mic_source,
                    seq,
                    pts_ns: pts,
                    opus: opus.to_vec(),
                });
            } else if let Some(rich) = punktfunk_core::quic::RichInput::decode(&d) {
                if !denied.permitted(mask, GrantClass::Gamepad) {
                    continue;
                }
                n.input_rich.fetch_add(1, Ordering::Relaxed);
                if !offer(&input_tx, ClientInput::Rich(rich)) {
                    break;
                }
            } else if let Some(pen) = punktfunk_core::quic::PenBatch::decode(&d) {
                // 0xCC kind 0x05 stylus (`RichInput::decode` returns None). Same input thread.
                if !denied.permitted(mask, GrantClass::Pointer) {
                    continue;
                }
                n.input_rich.fetch_add(1, Ordering::Relaxed);
                if !offer(&input_tx, ClientInput::Pen(pen)) {
                    break;
                }
            } else if let Some(frame) = punktfunk_core::quic::TouchpadFrame::decode(&d) {
                if !denied.permitted(mask, GrantClass::Pointer) {
                    continue;
                }
                n.input_rich.fetch_add(1, Ordering::Relaxed);
                if !offer(&input_tx, ClientInput::Touchpad(frame)) {
                    break;
                }
            } else if let Some(mut ev) = InputEvent::decode(&d) {
                if !punktfunk_core::quic::input_passes(mask, ev.kind) {
                    denied.note(classify(ev.kind));
                    continue;
                }
                n.input_events.fetch_add(1, Ordering::Relaxed);
                if let Some(poses) = poses
                    .as_mut()
                    .filter(|_| classify(ev.kind) == GrantClass::Gamepad)
                {
                    poses.heard(&ev);
                }
                if matches!(ev.kind, InputKind::MouseMove | InputKind::MouseMoveAbs) {
                    n.pointer_moves.fetch_add(1, Ordering::Relaxed);
                }
                // KEY_FLAG_SEMANTIC_VK is in-process (GameStream ingest). Strip it from the wire.
                if matches!(
                    ev.kind,
                    punktfunk_core::input::InputKind::KeyDown
                        | punktfunk_core::input::InputKind::KeyUp
                ) {
                    ev.flags &= !crate::inject::KEY_FLAG_SEMANTIC_VK;
                }
                if !offer(&input_tx, ClientInput::Event(ev)) {
                    break;
                }
            } else if d.first() == Some(&punktfunk_core::quic::RICH_INPUT_MAGIC) {
                // No decoder took it: a pen batch with a coordinate that is not finite, a torn
                // frame, or a kind this build does not know.
                if undecoded == 0 {
                    tracing::warn!(
                        kind = ?d.get(1),
                        len = d.len(),
                        bytes = %hex::encode(&d),
                        "rich input did not decode"
                    );
                }
                undecoded += 1;
            }
        }
        tracing::info!(
            input = n.input_events.load(Ordering::Relaxed),
            mic = n.input_mic.load(Ordering::Relaxed),
            rich = n.input_rich.load(Ordering::Relaxed),
            undecoded,
            bad_reports,
            dropped = n.input_dropped.load(Ordering::Relaxed),
            denied = denied.summary().as_deref().unwrap_or("none"),
            "client datagram stream ended"
        );
    });
}

/// Input thread → control task: what the client hears about its pads on the reliable stream.
pub(super) enum PadToClient {
    Slots(punktfunk_core::quic::PadSlots),
    /// A feature report for the physical pad. Only toward a client with `FEATURE_PAD_WRITES`.
    Feature(punktfunk_core::quic::PadFeature),
}

/// What [`input_thread`] holds between wakes, with one method per concern.
struct InputLoop {
    conn: super::link::SessionLink,
    pad_audio_on: bool,
    pad_slots: Arc<std::sync::atomic::AtomicU16>,
    pad_tx: Option<tokio::sync::mpsc::UnboundedSender<PadToClient>>,
    pad_writes: bool,
    grants: Arc<AtomicU32>,
    /// The grant mask as of the last [`Self::on_grants`].
    granted: u32,
    frame_map: FrameMap,
    pad_feed: Arc<crate::pad_feed::PadFeed>,
    counters: Arc<crate::session_status::SessionCounters>,
    pads: Pads,
    /// 0xD1 streamers; `pad_audio_on` is the negotiated Welcome cap.
    pad_streams: PadAudioSlots,
    /// Per-pad motion cadence, always on. Summarized at `info` on session end.
    motion_cadence: super::motion_cadence::MotionCadence,
    pad_uplink: super::pad_uplink::PadUplink,
    wire: WirePads,
    /// Each pad's last arrival, until its removal: a client declares a pad once, and a gamepad
    /// grant that comes back declares it from this ([`Self::on_arrival`]).
    arrivals: [Option<InputEvent>; MAX_WIRE_PADS],
    rumble: RumbleLeases,
    /// Its route is the injector every pointer and key goes to.
    held: Held,
    look: HeldLook,
    pen: PenSession,
    touchpad: crate::touchpad_sink::TouchpadSink,
    /// Whether the client may drive the two above, live.
    sinks: super::caps::SinkOffers,
    /// The operator's share pick ([`crate::session_status::SessionControls::shared`]).
    shared: Arc<std::sync::atomic::AtomicU8>,
    /// The slot this session's pads post into instead of building devices.
    joined: Option<u8>,
    /// Lead side: the buddy-post stamp last written, by OS slot.
    posts_seen: [u32; MAX_WIRE_PADS],
    /// Buddy side: the lead rumble stamp last played.
    rumble_seen: Option<u32>,
    /// Buddy side: the lead output stamp last sent.
    out_seen: Option<u32>,
    /// Whether the pads play: false on macOS while another login session holds the console.
    desk: bool,
    /// Both hands of a VR session, for the gamepad its controllers are. `None` outside VR.
    vr_feel: Option<super::stream::vr::VrPadFeel>,
    #[cfg(target_os = "linux")]
    pad_wake: PadWakeup,
}

impl InputLoop {
    /// Follows whether the pads play ([`crate::inject::pads_play`]). Off the console
    /// the pads rest in place and stay: client moves drop, nothing a game writes goes back, the
    /// client's rumble stops and its trigger effects release. Back on the console the seq gates
    /// open and the output memory clears. An arm that builds or moves a pad checks `desk`.
    fn on_desk(&mut self) {
        let desk = crate::inject::pads_play();
        if desk == self.desk {
            return;
        }
        self.desk = desk;
        let attached: Vec<usize> = self.wire.attached().collect();
        if desk {
            tracing::info!("gamepad: pads play, this login session holds the console again");
            self.wire.forget_seqs();
            for &idx in &attached {
                self.pads.router.rest(idx);
            }
            return;
        }
        tracing::info!("gamepad: pads at rest while another login session holds the console");
        self.rest_pads();
        attached.iter().for_each(|&idx| self.let_go(idx));
    }

    /// Stops wire pad `idx`'s rumble and releases its trigger effects.
    fn let_go(&mut self, idx: usize) {
        let (vr, pad) = (self.vr_feel.as_ref(), idx as u16);
        send_rumble(&self.conn, &mut self.rumble, vr, pad, (0, 0, 0, 0));
        for h in crate::inject::pad_buddy::BuddyHub::release_triggers() {
            send_output(&self.conn, vr, h.with_pad(pad));
        }
    }

    /// Every attached pad back to rest, still attached: buttons and sticks, then touch, motion
    /// and the output memory, which a pad at neutral buttons can still hold.
    fn rest_pads(&mut self) {
        for idx in self.wire.rest_all() {
            self.apply(idx);
        }
        for idx in self.wire.attached().collect::<Vec<_>>() {
            self.pads.router.rest(idx);
        }
    }

    /// Wire pad `idx` is gone: its device or buddy post, its slot, its roster entry and its
    /// streamer go. `attached` is what [`WirePads::detach`] said.
    fn unplug(&mut self, idx: usize, attached: bool) {
        self.pad_uplink.forget(idx);
        if attached {
            self.apply(idx);
            tracing::info!(pad = idx, "gamepad unplugged (native detach)");
        } else {
            self.pads.release_unbuilt(idx);
        }
        self.pads.note(idx, false, &self.pad_feed);
        self.pad_streams.stop(idx);
    }

    /// The gamepad grant is gone. Each pad comes to rest first, since its device lingers for the
    /// unplug grace, then stops playing on the client and unplugs. One that buddies play stays
    /// attached, at rest, for them ([`PadRouter::keep`]). What a pad declared stays: the client
    /// still has it plugged in, and its next frame under a new grant builds it again.
    fn withdraw_pads(&mut self) {
        self.rest_pads();
        for idx in 0..MAX_WIRE_PADS {
            if self.wire.mask & (1 << idx) != 0 {
                self.let_go(idx);
            }
            if self.pads.router.keep(idx) {
                tracing::info!(
                    pad = idx,
                    "gamepad stays for the sessions that share its player"
                );
                self.pad_uplink.forget(idx);
                self.pad_streams.stop(idx);
                continue;
            }
            let attached = self.wire.detach(idx);
            self.unplug(idx, attached);
        }
    }

    /// Follow the share pick. Pads post into a slot another session holds; with no one
    /// there they build their own device on it, so the next buddy has a lead. Leaving a
    /// share stops the pads' rumble and releases their trigger effects. While the pads rest
    /// off the console the pick waits: leaving would build this session's own devices. It also
    /// waits while a pad is kept for its buddies, who would lose the device.
    fn on_shared(&mut self) {
        if !self.desk || self.pads.router.keeps_any() {
            return;
        }
        let target = match self.shared.load(Ordering::Relaxed) {
            crate::session_status::NO_PAD_SLOT => None,
            slot => Some(slot),
        };
        let want = target.filter(|&s| self.pads.router.slots.held_elsewhere(s));
        if want == self.joined {
            return;
        }
        let attached: Vec<usize> = self.wire.attached().collect();
        if self.joined.take().is_some() {
            self.pads
                .router
                .buddy
                .hub()
                .withdraw(self.pads.router.buddy.id, None);
            attached.iter().for_each(|&idx| self.let_go(idx));
            self.rumble_seen = None;
            self.out_seen = None;
        }
        match want {
            Some(slot) => {
                tracing::info!(slot, "gamepad: this session's pads share a player");
                self.pads.unplug_all(&self.wire);
                self.pad_streams.stop_each();
                self.joined = Some(slot);
            }
            None => {
                if let Some(slot) = target {
                    self.pads.router.slots.reserve(slot);
                }
            }
        }
        for idx in attached {
            self.apply(idx);
        }
    }

    /// Wire pad `idx`'s state to the device it plays: its own, or the shared slot's. Its own
    /// device's first build comes after the placed pads below it ([`Pads::fill_below`]); a
    /// shared slot builds nothing, so it fills nothing. A pad kept for its buddies is its
    /// client's again from here ([`PadRouter::resume`]).
    fn apply(&mut self, idx: usize) {
        self.pads.router.resume(idx);
        let Some(slot) = self.joined else {
            let feed = &self.pad_feed;
            let fill = |pads: &mut Pads, wire: &WirePads, j| pads.apply_wire(wire, j, feed);
            if self.pads.fill_below(&mut self.wire, idx, fill) {
                self.pads.apply_wire(&self.wire, idx, feed);
            }
            return;
        };
        let (hub, id) = (self.pads.router.buddy.hub(), self.pads.router.buddy.id);
        if self.wire.mask & (1 << idx) != 0 {
            hub.post(
                slot,
                id,
                idx as u8,
                shared_frame(self.wire.frame(idx), self.granted),
            );
        } else {
            hub.withdraw(id, Some(idx as u8));
        }
        self.pad_feed.publish(|| crate::pad_feed::PadFrame {
            slot: Some(slot),
            ..self.pads.feed_frame(idx, &self.wire)
        });
    }

    /// Lead side: a buddy moved a slot one of this session's devices is on. Write it again. A
    /// pad kept for its buddies unplugs with the last of them.
    fn follow_buddies(&mut self) {
        let hub = self.pads.router.buddy.hub();
        for idx in self.wire.attached() {
            let Some(slot) = self.pads.router.slots.slot_of(idx) else {
                continue;
            };
            let stamp = hub.posts_gen(slot);
            if self.pads.router.owner[idx].is_some() && stamp != self.posts_seen[usize::from(slot)]
            {
                self.posts_seen[usize::from(slot)] = stamp;
                self.pads.apply_wire(&self.wire, idx, &self.pad_feed);
            }
        }
        for idx in 0..MAX_WIRE_PADS {
            if self.pads.router.buddies_left(idx) {
                self.wire.detach(idx);
                self.unplug(idx, true);
            }
        }
    }

    /// Buddy side: the shared slot's rumble plays on every pad of this session, unless the pads
    /// rest off the console. With no pad attached the stamp is forgotten, so the next pad hears
    /// the level a game still holds.
    fn play_shared_rumble(&mut self) {
        let Some(slot) = self.joined.filter(|_| self.desk) else {
            return;
        };
        if self.wire.mask == 0 {
            self.rumble_seen = None;
            return;
        }
        let hub = self.pads.router.buddy.hub();
        let Some(lv) = hub.rumble_since(slot, &mut self.rumble_seen) else {
            return;
        };
        for idx in self.wire.attached() {
            let vr = self.vr_feel.as_ref();
            send_rumble(&self.conn, &mut self.rumble, vr, idx as u16, lv);
        }
    }

    /// Buddy side: the lead's light bar, player LEDs and trigger effects show on every pad
    /// of this session, unless the pads rest off the console. With no pad attached the stamp is
    /// forgotten, so the next pad gets them all. A client drops what its pad can't render.
    fn play_shared_output(&mut self) {
        let Some(slot) = self.joined.filter(|_| self.desk) else {
            return;
        };
        if self.wire.mask == 0 {
            self.out_seen = None;
            return;
        }
        let hub = self.pads.router.buddy.hub();
        let Some(out) = hub.outputs_since(slot, &mut self.out_seen) else {
            return;
        };
        for idx in self.wire.attached() {
            for h in &out {
                let h = h.clone().with_pad(idx as u16);
                send_output(&self.conn, self.vr_feel.as_ref(), h);
            }
        }
    }

    /// A grant withdrawn mid-session filters that class's releases from here on: let go of
    /// what it holds now, or a key or button stays down for the session. Without the gamepad
    /// grant the pads unplug ([`Self::withdraw_pads`]). A regained gamepad or pointer grant opens
    /// that class's seq gates: a client may stamp seqs while its sends are filtered. Each pad's
    /// arrival is then heard again ([`Self::on_arrival`]). The held set first follows a moved
    /// route. Pads are marked gamepad-only without the pointer grant or while another user's
    /// session holds the desk ([`PadRouter::follow_pointer`]). Runs before the first input and on
    /// every wake, so a session builds marked pads from the start and rebuilds them when the desk
    /// changes hands.
    fn on_grants(&mut self) {
        use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_KEYBOARD, GRANT_POINTER};
        let now_granted = self.grants.load(Ordering::Relaxed);
        let lost = self.granted & !now_granted;
        let gained = now_granted & !self.granted;
        self.granted = now_granted;
        if gained & GRANT_GAMEPAD != 0 {
            self.wire.forget_seqs();
            for arrival in self.arrivals.into_iter().flatten() {
                self.on_arrival(&arrival);
            }
        }
        if gained & GRANT_POINTER != 0 {
            self.pen.sink.restart();
            self.touchpad.restart();
        }
        self.held.follow_route();
        if lost != 0 {
            let ups = self
                .held
                .held
                .release_classes(lost & GRANT_KEYBOARD != 0, lost & GRANT_POINTER != 0);
            for ev in ups {
                self.held.send(ev);
            }
            if lost & GRANT_GAMEPAD != 0 {
                self.withdraw_pads();
            } else if lost & GRANT_POINTER != 0 && self.joined.is_some() {
                for idx in self.wire.attached().collect::<Vec<_>>() {
                    self.apply(idx);
                }
            }
        }
        // After the rest above: a pad that rest reaches is not rebuilt only to be rested.
        self.pads.router.follow_pointer(now_granted);
    }

    /// Follows which of the pen and the touchpad the client may drive. The control task moves
    /// them as the stream changes compositor.
    fn on_sinks(&mut self) {
        let on = self.sinks.load(Ordering::Relaxed);
        self.pen.sink.set_offered(on & super::caps::SINK_PEN != 0);
        self.touchpad
            .set_offered(on & super::caps::SINK_TOUCHPAD != 0);
    }

    /// A console just opened the Controllers page. A held button sends no further frames, so
    /// every live pad is re-published, or the page draws nothing until the next press. One
    /// relaxed load per wake when the page is closed.
    fn resync_feed(&self) {
        if self.pad_feed.take_resync() {
            for idx in self.wire.attached() {
                self.pad_feed
                    .publish(|| self.pads.feed_frame(idx, &self.wire));
            }
        }
    }

    /// [`Pads::feedback_poll_interval`], at most 100 ms while the pen is in range or a touchpad
    /// contact is down, so their timeouts meet the 200 ms deadline. A buddy plays its lead's
    /// rumble at the 4 ms a device would.
    fn poll_interval(&self) -> std::time::Duration {
        let mut poll = self.pads.feedback_poll_interval();
        if self.joined.is_some() {
            poll = poll.min(std::time::Duration::from_millis(4));
        }
        if self.pen.active() || self.touchpad.active() {
            poll.min(std::time::Duration::from_millis(100))
        } else {
            poll
        }
    }

    /// The uplink's window line, every wake and before the wake's input is counted.
    fn log_uplink_window(&mut self) {
        for w in self.pad_uplink.take_window(std::time::Instant::now()) {
            w.log();
        }
    }

    /// One item off the datagram reader. A person acting drops a standing suspend veto before
    /// the grant tests: a denied event still means someone is here. The guards repeat
    /// dispatch's grant test: an arm that creates a virtual pad, tablet, touchpad or pad-audio
    /// streamer stays unreachable if an upstream filter regresses. An arrival or a removal passes
    /// without the grant ([`punktfunk_core::quic::input_passes`]) and only moves what the client
    /// declared ([`Self::on_arrival`]). Any other missed grant drops the item, and so does a pad's
    /// rich input while the pads rest off the console ([`Self::on_desk`]).
    fn on_input(&mut self, input: ClientInput) {
        use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_POINTER};
        if is_activity(&input) {
            crate::sleep_inhibit::note_input();
        }
        let mask = self.grants.load(Ordering::Relaxed);
        match input {
            ClientInput::Rich(rich) if mask & GRANT_GAMEPAD != 0 && self.desk => self.on_rich(rich),
            ClientInput::PadIdentity(id) if mask & GRANT_GAMEPAD != 0 => {
                self.pads.set_identity(&id)
            }
            ClientInput::Pen(batch) if mask & GRANT_POINTER != 0 => self
                .pen
                .apply(&reframe_pen(&batch, &self.frame_map.framing())),
            ClientInput::Touchpad(frame) if mask & GRANT_POINTER != 0 => {
                self.touchpad.apply(&frame)
            }
            ClientInput::Event(ev) if punktfunk_core::quic::input_passes(mask, ev.kind) => {
                self.on_event(ev)
            }
            _ => {}
        }
    }

    /// A raw report builds its Steam Controller ([`Pads::raw_builds`]) through [`Self::apply`]
    /// before it lands; any other rich input only reaches a device that exists, a pad's status
    /// also the one built next. A buddy's goes nowhere.
    fn on_rich(&mut self, rich: punktfunk_core::quic::RichInput) {
        use punktfunk_core::quic::RichInput;
        match rich {
            RichInput::Motion { pad, .. } => {
                let now = std::time::Instant::now();
                self.counters
                    .note_motion(self.motion_cadence.record(pad, now));
            }
            _ if self.joined.is_some() => return,
            RichInput::HidReport { pad, .. } if self.pads.raw_builds(usize::from(pad)) => {
                let idx = usize::from(pad);
                self.wire.attach_at_rest(idx);
                self.apply(idx);
            }
            _ => {}
        }
        self.pads.apply_rich(rich);
    }

    /// A button or axis move drops while the pads rest off the console. Arrivals and removals
    /// pass then too: they move nothing.
    fn on_event(&mut self, ev: InputEvent) {
        match ev.kind {
            InputKind::GamepadButton | InputKind::GamepadAxis if !self.desk => {}
            InputKind::GamepadButton | InputKind::GamepadAxis => {
                // Bad index / unknown axis: nothing to apply, and the tick still runs: the
                // DualSense GET_REPORT handshake is answered there.
                if let Some(idx) = self.wire.fold(&ev) {
                    self.apply(idx);
                }
            }
            InputKind::GamepadState => self.on_snapshot(&ev),
            InputKind::GamepadRemove => self.on_remove(&ev),
            InputKind::GamepadArrival => self.on_arrival(&ev),
            _ => self.inject(ev),
        }
    }

    /// A pad says what it is ([`declare_pad`]). Without the gamepad grant that is only recorded:
    /// no slot, no streamer and no roster entry until [`Self::on_grants`] hears the grant and
    /// brings it here again. A buddy's pad has no device of its own to stream audio to.
    fn on_arrival(&mut self, ev: &InputEvent) {
        let (pad, _) = punktfunk_core::input::decode_gamepad_arrival(ev.flags);
        if let Some(last) = self.arrivals.get_mut(usize::from(pad)) {
            *last = Some(*ev);
        }
        let granted = self.grants.load(Ordering::Relaxed) & self.granted;
        if granted & punktfunk_core::quic::GRANT_GAMEPAD == 0 {
            return;
        }
        declare_pad(
            &mut self.pads,
            &mut self.pad_streams,
            &self.conn,
            ev,
            self.pad_audio_on && self.joined.is_none(),
        );
        self.pads.note(usize::from(pad), true, &self.pad_feed);
    }

    /// A pad's whole state. The uplink counts it as it arrived; it holds off the suspend veto
    /// only when it moves the pad ([`WirePads::changes`]). While the pads rest off the console
    /// it is counted and dropped. A pad kept for its buddies counts as not built, so a refresh
    /// that changes nothing gives it back to its client.
    fn on_snapshot(&mut self, ev: &InputEvent) {
        let Some(snap) = punktfunk_core::input::GamepadSnapshot::from_event(ev) else {
            return;
        };
        let now = std::time::Instant::now();
        if let Some(g) = self.pad_uplink.note(snap.pad as usize, snap.seq, now) {
            tracing::warn!(
                pad = g.pad,
                silence_ms = g.silence_ms,
                lost = g.lost,
                "controller updates stopped reaching the host — lost: updates the client sent \
                 that never arrived. lost near silence_ms / 100 = the path dropped them; 0 = the \
                 client sent none"
            );
        }
        if !self.desk {
            return;
        }
        if self.wire.changes(&snap) {
            crate::sleep_inhibit::note_input();
        }
        let built = self
            .pads
            .router
            .owner
            .get(snap.pad as usize)
            .is_some_and(Option::is_some)
            && !self.pads.router.is_kept(snap.pad as usize);
        match self.wire.snapshot(snap, built) {
            Snapshot::Moved(idx) => {
                self.pad_uplink.note_change(idx);
                self.apply(idx);
            }
            Snapshot::Unchanged(idx) => self.pads.router.heard(idx),
            Snapshot::Stale => {}
        }
    }

    /// A hot-unplug. Its device or buddy post, rumble lease, streamer and declaration go with
    /// it, on every re-sent removal too; the seq gate keeps a stale removal off a re-plugged pad.
    /// A pad kept for its buddies ([`PadRouter::keep`]) loses only what it declared.
    fn on_remove(&mut self, ev: &InputEvent) {
        let (pad, seq) = punktfunk_core::input::decode_gamepad_remove(ev.flags);
        let idx = pad as usize;
        let Some(attached) = self.wire.remove(pad, seq) else {
            return;
        };
        if self.pads.router.is_kept(idx) {
            self.wire.attach_at_rest(idx);
        } else {
            self.unplug(idx, attached);
        }
        self.rumble.clear(idx);
        self.pads.forget_declaration(idx);
        self.arrivals[idx] = None;
    }

    /// Pointer and keyboard, noted in the held set first so a mid-press disconnect is undone,
    /// and sent under the session's end flag ([`Held::send`]), placed by [`HeldLook::place`].
    fn inject(&mut self, ev: InputEvent) {
        let pressing = self.held.held.pressing();
        self.held.held.note(&ev);
        let now = std::time::Instant::now();
        if let Some(ev) = self.look.place(ev, &self.frame_map, pressing, now) {
            self.held.send(ev);
        }
    }

    /// Every wake, after its input: the pen's and touchpad's timeouts and the lead side of
    /// buddy pads.
    fn on_item(&mut self) {
        self.pen.check_timeout();
        self.touchpad.check_timeout();
        self.follow_buddies();
    }

    /// Once per [`Self::poll_interval`], at once when a pad wakes the thread, and after every
    /// item where pads cannot wake it ([`Self::pads_wake`]): the buddy side's rumble and output,
    /// the feedback pump, the slot report and the rumble leases.
    fn on_tick(&mut self) {
        self.play_shared_rumble();
        self.play_shared_output();
        self.pump_feedback();
        self.report_slots();
        let conn = &self.conn;
        self.rumble.tick(std::time::Instant::now(), |d| {
            conn.send_datagram(d);
        });
    }

    /// Every tick (≤1 ms Steam Controller, ≤4 ms else, at once on a pad's wake, after every item
    /// off Linux): games block on EVIOCSFF and HID GET_REPORT. Rumble is 0xCA; rich HID-out is 0xCD, and a feature
    /// report goes to the control task for a client that reads them there. Both hands play what is
    /// for the VR controllers' pad ([`send_rumble`]).
    /// While the pads rest off the console the backends pump and nothing goes out.
    fn pump_feedback(&mut self) {
        let (conn, rumble, vr) = (&self.conn, &mut self.rumble, self.vr_feel.as_ref());
        let (pad_tx, pad_writes) = (&self.pad_tx, self.pad_writes);
        self.pads.router.pump(
            self.desk,
            |pad, low, high, lt, rt| send_rumble(conn, rumble, vr, pad, (low, high, lt, rt)),
            |h| {
                if vr.is_some_and(|vr| vr.output(&h)) {
                    return;
                }
                match (h, pad_tx) {
                    (punktfunk_core::quic::HidOutput::HidRaw { pad, kind, data }, Some(tx))
                        if pad_writes && kind == punktfunk_core::quic::HID_RAW_FEATURE =>
                    {
                        let _ = tx.send(PadToClient::Feature(punktfunk_core::quic::PadFeature {
                            pad,
                            data,
                        }));
                    }
                    (h, _) => {
                        conn.send_datagram(h.encode());
                    }
                }
            },
        );
    }

    /// Whether every pad of this thread wakes it when it has a request or an output, so the
    /// tick may wait for its interval. Off Linux, and on Linux without a waker, it may not.
    fn pads_wake(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.pad_wake.active()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    /// After the pump reaped the unplug grace, so a re-plug inside it is not reported as a pad
    /// leaving and coming back. Silent while the slots stand. A buddy reports the shared slot.
    fn report_slots(&mut self) {
        let shared = match self.joined {
            Some(slot) if self.wire.mask != 0 => 1 << slot,
            _ => 0,
        };
        if let Some(mask) = self.pads.take_slot_change(shared) {
            self.pad_slots.store(mask, Ordering::Relaxed);
            if let Some(tx) = &self.pad_tx {
                let slots = punktfunk_core::quic::PadSlots { slots: mask };
                let _ = tx.send(PadToClient::Slots(slots));
            }
        }
    }

    /// Session end. The pen lifts and its tablet goes, touchpad contacts lift, and the held set
    /// lets go on the injector, which outlives the session: a client that vanishes mid-press is
    /// undone here.
    /// The tablet, the pads and their OS slots go before the streamer join, which can sit ~5 s
    /// on a quiet endpoint: the next session's tablet never overlaps this one, and a session
    /// that preempted this one claims the slots inside its 1.5 s grace.
    fn finish(self) {
        let InputLoop {
            pen,
            mut touchpad,
            mut held,
            pads,
            mut pad_streams,
            motion_cadence,
            mut pad_uplink,
            ..
        } = self;
        drop(pen); // the pen lifts and its tablet goes before the streamer join
        touchpad.force_release();
        let ups = held.held.release();
        if !ups.is_empty() {
            tracing::debug!(
                count = ups.len(),
                "input: releasing held buttons/keys/contacts at session end"
            );
        }
        for ev in ups {
            held.send(ev);
        }
        drop(pads);
        pad_streams.stop_all();
        // One line per motion pad, at `info`: the question is asked from a log after the fact.
        motion_cadence.log_summary();
        // A player stops a session soon after the pad dies: its last partial window is the
        // evidence.
        for w in pad_uplink.drain(std::time::Instant::now()) {
            w.log();
        }
    }
}

/// Per-session input thread. Pointer/keyboard go through [`InputRoute`]; gamepad through
/// [`Pads`] (Hello kind is the per-pad default), and every pad state that reaches `Pads` also
/// reaches `pad_feed`, which the console's Controllers page draws. Rich input applies on
/// arrival; rumble and HID-output pump once per poll interval and whenever a pad wakes the
/// thread ([`PadWakeup`]), or after every item where pads cannot wake it. The heartbeat runs on
/// every pass. Gamepads die with the session; the pointer/keyboard injector (and its portal
/// grant) outlives it, and drops what this session queued once `stop` is set ([`Held`]).
///
/// Ends on `stop` ([`InputLoop::finish`]), or when `rx` disconnects, which a [`queue`] does not
/// while the pads' waker holds its sender. `pad_id` names the device its pads belong to and the
/// player slot the operator picked for it; `pad_slots` and `pad_tx` publish the slots it ends up
/// with, to `/status` and to the client's overlay. Frames for a device `sinks` leaves out build
/// nothing.
#[allow(clippy::too_many_arguments)]
pub(super) fn input_thread(
    rx: std::sync::mpsc::Receiver<ClientInput>,
    conn: super::link::SessionLink,
    inj_tx: InputRoute,
    gamepad: GamepadPref,
    pad_audio_on: bool,
    pad_id: crate::inject::pad_pool::PadIdentity,
    pad_slots: Arc<std::sync::atomic::AtomicU16>,
    // The slot the operator shares this session's pads into, live.
    shared: Arc<std::sync::atomic::AtomicU8>,
    pad_tx: Option<tokio::sync::mpsc::UnboundedSender<PadToClient>>,
    // The client reads feature reports off the control stream (`FEATURE_PAD_WRITES`).
    pad_writes: bool,
    // The pen and touchpad the client may drive, live.
    sinks: super::caps::SinkOffers,
    // Live grant mask. Dispatch already drops non-granted traffic; `InputLoop::on_input`
    // tests it again, deny-at-setup: without `GRANT_GAMEPAD` no arm that could create a
    // virtual pad or pad-audio streamer runs. One relaxed load per item.
    grants: Arc<AtomicU32>,
    frame_map: FrameMap,
    // This session's Controllers-page tap. Every accepted pad state goes here as well
    // as to the backends, so the page shows what was injected. Idle with nobody watching.
    pad_feed: Arc<crate::pad_feed::PadFeed>,
    stop: Arc<AtomicBool>,
    // Session gyro totals. This thread is joined after the summary is built, so the
    // per-pad `MotionCadence` histogram cannot be what the summary reads.
    counters: Arc<crate::session_status::SessionCounters>,
    knobs: super::SessionKnobs,
    // Both hands of a VR session, for the pad its controllers are.
    vr_feel: Option<super::stream::vr::VrPadFeel>,
) {
    crate::inject::raise_input_thread();
    let mut lp = InputLoop {
        pads: Pads::new(gamepad, pad_id, knobs.steam_force),
        pad_streams: PadAudioSlots::new(),
        motion_cadence: super::motion_cadence::MotionCadence::new(),
        pad_uplink: super::pad_uplink::PadUplink::new(std::time::Instant::now()),
        wire: WirePads::default(),
        arrivals: [None; MAX_WIRE_PADS],
        rumble: RumbleLeases::with_ttl(knobs.rumble_ttl_ms),
        held: Held {
            held: crate::inject::held::HeldInput::default(),
            route: inj_tx,
            ended: stop.clone(),
        },
        look: HeldLook::default(),
        // `on_sinks` offers them before the first input.
        pen: PenSession::new(false),
        touchpad: crate::touchpad_sink::TouchpadSink::new(false),
        sinks,
        granted: grants.load(Ordering::Relaxed),
        conn,
        pad_audio_on,
        pad_slots,
        pad_tx,
        pad_writes,
        grants,
        frame_map,
        pad_feed,
        counters,
        shared,
        joined: None,
        posts_seen: [0; MAX_WIRE_PADS],
        rumble_seen: None,
        out_seen: None,
        desk: true,
        vr_feel,
        #[cfg(target_os = "linux")]
        pad_wake: PadWakeup::default(),
    };
    // A reconnect or steal sets `stop` while this connection is still open and
    // claims this session's OS slots 1.5 s later; the channel outlives that.
    // Where pads wake the thread, a burst of input runs one tick per interval, not one per item.
    let mut ticked = std::time::Instant::now();
    while !stop.load(Ordering::SeqCst) {
        lp.on_desk();
        lp.on_grants();
        lp.on_sinks();
        lp.on_shared();
        lp.resync_feed();
        let due = ticked + lp.poll_interval();
        let arrived = rx.recv_timeout(due.saturating_duration_since(std::time::Instant::now()));
        lp.log_uplink_window();
        let woken = match arrived {
            #[cfg(target_os = "linux")]
            Ok(ClientInput::Wake) => {
                lp.pad_wake.taken();
                true
            }
            #[cfg(target_os = "linux")]
            Ok(ClientInput::WakeVia(tx)) => {
                lp.pad_wake.start(tx);
                false
            }
            Ok(input) => {
                lp.on_input(input);
                false
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        lp.on_item();
        // The interval again: the item may have built a pad that wants a shorter one.
        let now = std::time::Instant::now();
        if woken || !lp.pads_wake() || now >= ticked + lp.poll_interval() {
            lp.on_tick();
            ticked = now;
        }
        lp.pads.router.heartbeat();
    }
    lp.finish();
}

/// What a pad that shares a player posts. On Linux the lead's touchpad clicks the desktop, so
/// a session without the pointer grant shares no touchpad click.
fn shared_frame(
    mut f: punktfunk_core::input::GamepadFrame,
    granted: u32,
) -> punktfunk_core::input::GamepadFrame {
    if cfg!(target_os = "linux") && granted & punktfunk_core::quic::GRANT_POINTER == 0 {
        f.buttons &= !punktfunk_core::input::gamepad::BTN_TOUCHPAD;
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inject::pad_pool::PadIdentity;
    use crate::inject::Queued;
    use punktfunk_core::input::{InputEvent, InputKind};

    #[test]
    fn a_shared_pad_without_the_pointer_clicks_no_touchpad() {
        use punktfunk_core::input::gamepad::{BTN_A, BTN_TOUCHPAD};
        use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_POINTER};
        let f = punktfunk_core::input::GamepadFrame {
            buttons: BTN_A | BTN_TOUCHPAD,
            ..Default::default()
        };
        let pointed = shared_frame(f, GRANT_GAMEPAD | GRANT_POINTER).buttons;
        assert_eq!(pointed, BTN_A | BTN_TOUCHPAD);
        let pad_only = shared_frame(f, GRANT_GAMEPAD).buttons;
        let want = if cfg!(target_os = "linux") {
            BTN_A
        } else {
            BTN_A | BTN_TOUCHPAD
        };
        assert_eq!(pad_only, want);
    }

    /// A mirror the stream scales to the picture maps a pointer as the encoder-scaled one did:
    /// neither crops, so the event keeps its fraction of the picture for the injector.
    #[test]
    fn a_scaled_mirror_points_where_it_did() {
        use punktfunk_core::video_fit::{Reframe, VideoFit};
        for view in [(1280, 720), (960, 540), (1440, 1080)] {
            let encoder_scaled = Reframe::plan(VideoFit::Fit, (1920, 1080), view);
            let stream_scaled = Reframe::full(encoder_scaled.out);
            assert_eq!(stream_scaled.out, encoder_scaled.out, "{view:?}");
            let (w, h) = encoder_scaled.out;
            let ev = InputEvent {
                kind: InputKind::MouseMoveAbs,
                _pad: [0; 3],
                code: 0,
                x: (w / 3) as i32,
                y: (h / 4) as i32,
                flags: (w << 16) | h,
            };
            let (mut before, mut after) = (ev, ev);
            reframe_input(&mut before, &encoder_scaled);
            reframe_input(&mut after, &stream_scaled);
            assert_eq!((before, after), (ev, ev), "{view:?}");
        }
    }

    #[test]
    fn a_cropped_joiner_points_into_the_owner_picture() {
        use punktfunk_core::video_fit::{Reframe, VideoFit};
        let map = Reframe::plan(VideoFit::Crop, (3840, 2160), (2400, 1080));
        let mut ev = InputEvent {
            kind: InputKind::TouchDown,
            _pad: [0; 3],
            code: 1,
            x: 2400,
            y: 1080,
            flags: (2400 << 16) | 1080,
        };
        reframe_input(&mut ev, &map);
        assert_eq!((ev.x, ev.y, ev.flags), (3840, 1944, (3840 << 16) | 2160));
        // Keys and an unframed session pass through.
        let key = InputEvent {
            kind: InputKind::KeyDown,
            ..ev
        };
        let mut k = key;
        reframe_input(&mut k, &map);
        assert_eq!(k, key);
        let mut e = ev;
        reframe_input(&mut e, &Reframe::default());
        assert_eq!(e, ev);

        let pen = punktfunk_core::quic::PenSample {
            x: 0.5,
            y: 0.0,
            ..Default::default()
        };
        let out = reframe_pen(&punktfunk_core::quic::PenBatch::new(7, &[pen]), &map);
        assert_eq!(
            (out.seq, out.samples()[0].x, out.samples()[0].y),
            (7, 0.5, 0.1)
        );
    }

    /// A game turns its camera under a held button: at 60 Hz it reads how far the pointer is from
    /// one spot and puts it back there. The client sends a position every 4 ms for the whole drag.
    #[test]
    fn a_drag_that_turns_a_camera_turns_it_once() {
        let (map, t0) = (PictureMap::default(), std::time::Instant::now());
        let mut look = HeldLook::default();
        let spot = 500;
        let (mut pointer, mut turned) = (spot, 0);
        let mut place = |ms: u64, kind, x, pressing| {
            let ev = InputEvent {
                kind,
                _pad: [0; 3],
                code: 3,
                x,
                y: 300,
                flags: (1920 << 16) | 1080,
            };
            let now = t0 + std::time::Duration::from_millis(ms);
            look.place(ev, &map, pressing, now)
        };
        place(0, InputKind::MouseMoveAbs, spot, false);
        place(1, InputKind::MouseButtonDown, 0, false);
        for n in 1..=100 {
            match place(n * 4, InputKind::MouseMoveAbs, spot + n as i32 * 3, true) {
                Some(ev) if ev.kind == InputKind::MouseMove => pointer += ev.x,
                Some(ev) => pointer = ev.x,
                None => {}
            }
            if n % 4 == 0 {
                turned += pointer - spot;
                pointer = spot;
                map.pointer_hidden.store(true, Ordering::Relaxed);
            }
        }
        assert_eq!(turned, 300);

        // The button is up, and the app has not shown the pointer yet.
        place(401, InputKind::MouseButtonUp, 0, true);
        let late = place(420, InputKind::MouseMoveAbs, spot + 304, false).unwrap();
        assert_eq!((late.kind, late.x, late.y), (InputKind::MouseMove, 4, 0));
        map.pointer_hidden.store(false, Ordering::Relaxed);
        let back = place(440, InputKind::MouseMoveAbs, spot + 310, false).unwrap();
        assert_eq!((back.kind, back.x), (InputKind::MouseMoveAbs, spot + 310));
    }

    /// Hidden before the press, or long after it, the pointer is one an app draws itself.
    #[test]
    fn an_app_that_draws_its_own_pointer_gets_positions() {
        let (map, t0) = (PictureMap::default(), std::time::Instant::now());
        let ev = |kind, x| InputEvent {
            kind,
            _pad: [0; 3],
            code: 1,
            x,
            y: 40,
            flags: (1920 << 16) | 1080,
        };
        let at = |ms| t0 + std::time::Duration::from_millis(ms);
        let (go, down) = (InputKind::MouseMoveAbs, InputKind::MouseButtonDown);
        let mut look = HeldLook::default();
        map.pointer_hidden.store(true, Ordering::Relaxed);
        look.place(ev(down, 0), &map, false, at(0));
        let drag = look.place(ev(go, 70), &map, true, at(10)).unwrap();
        assert_eq!(drag, ev(go, 70), "a brush stroke");

        let mut look = HeldLook::default();
        map.pointer_hidden.store(false, Ordering::Relaxed);
        look.place(ev(down, 0), &map, false, at(0));
        map.pointer_hidden.store(true, Ordering::Relaxed);
        look.place(ev(InputKind::MouseButtonUp, 0), &map, true, at(50));
        let later = look.place(ev(go, 90), &map, false, at(1_000)).unwrap();
        assert_eq!(later, ev(go, 90), "a click that opened a game");
    }

    /// A key held across a compositor switch is let go on the injector it went down on, and a
    /// thread that leaves, however it leaves, lets go of the rest.
    #[test]
    fn held_input_is_released_where_it_was_pressed() {
        let key = |kind| InputEvent {
            kind,
            _pad: [0; 3],
            code: 30,
            x: 0,
            y: 0,
            flags: 0,
        };
        let (old_tx, old_rx) = std::sync::mpsc::channel::<Queued>();
        let (new_tx, new_rx) = std::sync::mpsc::channel::<Queued>();
        let route = InputRoute::new(old_tx);
        let mut held = Held {
            held: crate::inject::held::HeldInput::default(),
            route: route.clone(),
            ended: Arc::new(AtomicBool::new(false)),
        };
        held.held.note(&key(InputKind::KeyDown));
        route.set(new_tx);
        held.follow_route();
        assert_eq!(old_rx.try_recv().map(|q| q.ev.kind), Ok(InputKind::KeyUp));
        held.held.note(&key(InputKind::KeyDown));
        drop(held);
        assert_eq!(
            new_rx.try_recv().map(|q| q.ev.kind),
            Ok(InputKind::KeyUp),
            "released on drop"
        );
    }

    /// A client that closes its connection ends its session: a press it queued and the injector
    /// has not reached yet stays untyped, and the release the input thread sends still lands.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_client_close_drops_what_its_session_queued() {
        use punktfunk_core::quic::endpoint;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let client = endpoint::client_insecure().unwrap();
        let (host_conn, client_conn) = tokio::join!(
            async { server.accept().await.expect("incoming").await },
            async { client.connect(addr, "punktfunk").unwrap().await },
        );
        let (host_conn, client_conn) = (host_conn.unwrap(), client_conn.unwrap());
        let link = super::super::link::SessionLink::QuicV2(
            host_conn.clone(),
            Arc::new(super::super::link::V2Link::new(
                host_conn,
                Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap()),
            )),
        );
        let life = crate::lifecycle::Lifecycle::new();
        let scope = super::super::SessionScope::new(life.clone(), link);
        super::super::spawn_end_watch(&scope);

        let key = |kind| InputEvent {
            kind,
            _pad: [0; 3],
            code: 30,
            x: 0,
            y: 0,
            flags: 0,
        };
        let (tx, rx) = std::sync::mpsc::channel::<Queued>();
        let mut held = Held {
            held: crate::inject::held::HeldInput::default(),
            route: InputRoute::new(tx),
            ended: life.stop_flag().clone(),
        };
        held.held.note(&key(InputKind::KeyDown));
        held.send(key(InputKind::KeyDown));
        let press = rx.try_recv().expect("the press is queued");
        assert!(press.admitted(), "a live session's press injects");

        client_conn.close(0u32.into(), b"bye");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !life.stopping() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(life.stopping(), "the client's close ends the session");
        assert!(!press.admitted(), "its queued press no longer injects");
        drop(held);
        let release = rx.try_recv().expect("the release is queued");
        assert_eq!(release.ev.kind, InputKind::KeyUp);
        assert!(release.admitted(), "its release still lands");
        drop(scope);
    }

    /// Mid-stream compositor switch: later events land on the new target.
    #[test]
    fn input_route_swaps_targets_mid_flight() {
        let ev = Queued::without_session(InputEvent {
            kind: InputKind::MouseMove,
            _pad: [0; 3],
            code: 0,
            x: 1,
            y: 2,
            flags: 0,
        });
        let (shared_tx, shared_rx) = std::sync::mpsc::channel::<Queued>();
        let (pinned_tx, pinned_rx) = std::sync::mpsc::channel::<Queued>();
        let route = InputRoute::new(shared_tx);
        route.send(ev.clone()).unwrap();
        assert_eq!(shared_rx.try_recv().unwrap().ev.x, 1);
        route.set(pinned_tx);
        route.send(ev).unwrap();
        assert!(shared_rx.try_recv().is_err(), "old target no longer fed");
        assert_eq!(pinned_rx.try_recv().unwrap().ev.y, 2);
    }

    /// Two pads whose OS slots were claimed out of wire order — the pad that moves
    /// first takes the lower slot whatever the client numbered it. Untranslated, one
    /// pad's raw reports drive the other's device and Steam answers the touch with
    /// rumble on the wrong controller.
    #[test]
    fn rich_input_is_re_addressed_into_slot_space() {
        use punktfunk_core::quic::{RichInput, HID_REPORT_MAX};
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let slot1 = pads.router.slots.claim_for(1).expect("a free OS slot");
        let slot0 = pads.router.slots.claim_for(0).expect("a free OS slot");
        assert_ne!(slot0, slot1, "two wire pads share an OS slot");

        let report = |pad| RichInput::HidReport {
            pad,
            len: 1,
            data: [0x42; HID_REPORT_MAX],
        };
        assert_eq!(
            pads.router.rich_in_slot_space(report(1)).map(|r| r.pad()),
            Some(slot1)
        );
        assert_eq!(
            pads.router.rich_in_slot_space(report(0)).map(|r| r.pad()),
            Some(slot0)
        );
        // No slot = no device. Dropped, never folded onto slot 0.
        assert!(pads.router.rich_in_slot_space(report(2)).is_none());
    }

    /// A Steam Controller of either generation is built once, as itself: it waits for the
    /// identity its client sends, and nothing else waits.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_steam_controller_waits_for_its_identity() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        // Set the resolved kind directly: a box without `/dev/uhid` folds an SC2 to Xbox 360.
        pads.router.kinds[1] = GamepadPref::SteamController2;
        pads.router.kinds[4] = GamepadPref::SteamController;
        for idx in [1, 2, 4] {
            pads.identity_since[idx] = Some(std::time::Instant::now());
        }
        assert!(pads.waits_for_identity(1));
        assert!(pads.waits_for_identity(4));
        assert!(!pads.waits_for_identity(2), "an Xbox pad never waits");
        pads.set_identity(&punktfunk_core::quic::PadIdentity {
            pad: 1,
            serial: "FXA0000000001".into(),
            replies: Vec::new(),
            slot: 0,
        });
        assert!(!pads.waits_for_identity(1));
        pads.router.kinds[3] = GamepadPref::SteamController2;
        pads.identity_since[3] = Some(std::time::Instant::now() - IDENTITY_WAIT);
        assert!(!pads.waits_for_identity(3), "the wait ends");
    }

    /// A declared Steam Controller with no device is built by its raw reports, and a pad
    /// attached that way unplugs like any other. Nothing else is built from rich input.
    #[test]
    fn a_raw_report_builds_a_resting_steam_controller() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        // Set the resolved kinds directly: a box without the backend folds them to Xbox 360.
        pads.router.kinds = [GamepadPref::SteamController2; MAX_WIRE_PADS];
        pads.raw_armed[0] = true;
        pads.router.kinds[2] = GamepadPref::DualSense;
        pads.raw_armed[2] = true;
        pads.router.kinds[3] = GamepadPref::SteamController;
        pads.raw_armed[3] = true;
        pads.router.owner[3] = Some(GamepadPref::SteamController);
        pads.set_kind(4, GamepadPref::Xbox360);
        assert!(pads.raw_armed[4], "a declaration arms the pad");
        assert!(pads.raw_builds(0));
        assert!(!pads.raw_builds(1), "undeclared, or removed since");
        assert!(!pads.raw_builds(2), "not a raw pad");
        assert!(!pads.raw_builds(3), "already built");
        assert!(!pads.raw_builds(MAX_WIRE_PADS));

        let mut wire = WirePads::default();
        wire.attach_at_rest(0);
        assert!(wire.frame(0).active_mask & 1 != 0);
        assert_eq!(wire.remove(0, 1), Some(true), "its removal unplugs it");
        assert!(wire.frame(0).active_mask & 1 == 0);
    }

    /// Pad audio and the Controllers page follow the device: a pad already built as Xbox 360
    /// that later declares a DualSense stays an Xbox 360 pad, with no speaker to stream to.
    #[test]
    fn a_pad_is_the_device_it_was_built_as() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        pads.router.owner[0] = Some(GamepadPref::Xbox360);
        pads.set_kind(0, GamepadPref::DualSense);
        assert_eq!(pads.router.device_kind(0), Some(GamepadPref::Xbox360));
        pads.set_kind(1, GamepadPref::Xbox360);
        assert_eq!(
            pads.router.device_kind(1),
            Some(GamepadPref::Xbox360),
            "unbuilt: as resolved"
        );
        assert_eq!(pads.router.device_kind(MAX_WIRE_PADS), None);
    }

    /// The thread polls as fast as its live devices need, not as its managers ever did: a
    /// Steam Controller that left takes its 1 kHz with it, and no device means no feedback.
    #[test]
    fn the_input_thread_polls_for_the_pads_it_has() {
        use std::time::Duration;
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        assert_eq!(pads.feedback_poll_interval(), Duration::from_millis(25));
        pads.router.owner[0] = Some(GamepadPref::SteamController2);
        assert_eq!(pads.feedback_poll_interval(), Duration::from_millis(1));
        pads.router.owner[0] = None;
        pads.router.slots.claim_for(0);
        pads.router.slots.seat(0, false, std::time::Instant::now());
        assert_eq!(
            pads.feedback_poll_interval(),
            Duration::from_millis(4),
            "the grace"
        );
        pads.router.slots.release(0);
        pads.router.owner[1] = Some(GamepadPref::Xbox360);
        assert_eq!(pads.feedback_poll_interval(), Duration::from_millis(4));
    }

    /// A session whose default is a Steam Controller still waits for each pad's identity:
    /// the first declaration starts the clock, a re-declare keeps it.
    #[test]
    fn a_steam_controller_default_still_waits_for_its_identity() {
        use GamepadPref::{SteamController2 as Sc2, Xbox360};
        let (t0, t1) = (std::time::Instant::now(), std::time::Instant::now());
        assert_eq!(identity_wait_after(Sc2, Sc2, true, None, t1), Some(t1));
        assert_eq!(
            identity_wait_after(Sc2, Sc2, false, Some(t0), t1),
            Some(t0),
            "re-declare"
        );
        assert_eq!(identity_wait_after(Xbox360, Sc2, false, None, t1), Some(t1));
        assert_eq!(identity_wait_after(Sc2, Xbox360, true, Some(t0), t1), None);
    }

    /// A frame that beats its pad's arrival does not build the session default: the pad waits
    /// for its kind, and one that never declares is built once the wait ends.
    #[test]
    fn an_undeclared_pad_waits_for_its_arrival() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        assert!(pads.waits_for_arrival(0));
        pads.set_kind(0, GamepadPref::SteamController2Puck);
        assert!(!pads.waits_for_arrival(0), "the kind landed");
        pads.undeclared_since[1] = Some(std::time::Instant::now() - ARRIVAL_WAIT);
        assert!(!pads.waits_for_arrival(1), "the wait ends");
        pads.router.owner[2] = Some(GamepadPref::Xbox360);
        assert!(!pads.waits_for_arrival(2), "a built pad never waits");
    }

    /// A pad declared as the client's arrival declares it, placed or not.
    fn declared(pads: &mut Pads, idx: usize, placed: bool) {
        pads.set_kind(idx, GamepadPref::Xbox360);
        pads.placed[idx] = placed;
    }

    /// Pad `k` moves: [`Pads::fill_below`] with a build that records the order and owns the pad,
    /// as a real build does even when its create fails.
    fn first_frame(pads: &mut Pads, wire: &mut WirePads, k: u32) -> (bool, Vec<usize>) {
        use punktfunk_core::input::gamepad::BTN_A;
        let press = InputEvent {
            kind: InputKind::GamepadButton,
            _pad: [0; 3],
            code: BTN_A,
            x: 1,
            y: 0,
            flags: k,
        };
        let k = wire.fold(&press).expect("a press");
        let mut built = Vec::new();
        let go = pads.fill_below(wire, k, |pads, _, j| {
            pads.router.owner[j] = Some(GamepadPref::Xbox360);
            built.push(j);
        });
        (go, built)
    }

    /// Placed pads below the first to move are built before it, lowest first, and only once.
    #[test]
    fn a_placed_lower_pad_is_built_first() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let mut wire = WirePads::default();
        for idx in 0..3 {
            declared(&mut pads, idx, true);
        }
        assert_eq!(first_frame(&mut pads, &mut wire, 2), (true, vec![0, 1]));
        assert_eq!(
            first_frame(&mut pads, &mut wire, 2),
            (true, vec![]),
            "built once"
        );
        assert_eq!(
            first_frame(&mut pads, &mut wire, 0),
            (true, vec![]),
            "none below 0"
        );
    }

    /// A pad nobody placed keeps today's order: it is built when it first moves.
    #[test]
    fn an_unplaced_lower_pad_is_left_alone() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let mut wire = WirePads::default();
        declared(&mut pads, 0, false);
        declared(&mut pads, 1, true);
        declared(&mut pads, 2, true);
        assert_eq!(first_frame(&mut pads, &mut wire, 3), (true, vec![1, 2]));
        assert_eq!(wire.mask & 1, 0, "pad 0 stays unattached");
    }

    /// A filled pad is attached on the wire, so every frame the next pad sends names it in its
    /// `active_mask` and the unplug sweep keeps its device.
    #[test]
    fn a_filled_pad_survives_the_sweep() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let mut wire = WirePads::default();
        declared(&mut pads, 0, true);
        assert_eq!(first_frame(&mut pads, &mut wire, 1), (true, vec![0]));
        assert_eq!(wire.frame(1).active_mask, 0b11);
        assert_eq!(wire.state[0], Default::default(), "built at rest");
    }

    /// A placed Steam Controller below waits for its identity, and the pad above it waits with
    /// it, until the identity wait ends.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn a_pad_waits_for_a_lower_identity_at_most_a_second() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let mut wire = WirePads::default();
        declared(&mut pads, 0, true);
        // Set the resolved kind directly: a box without the backend folds an SC2 to Xbox 360.
        pads.router.kinds[0] = GamepadPref::SteamController2;
        pads.identity_since[0] = Some(std::time::Instant::now());
        assert_eq!(first_frame(&mut pads, &mut wire, 1), (false, vec![]));
        assert_eq!(wire.mask, 0b10, "the waiting pad is not attached");
        pads.identity_since[0] = Some(std::time::Instant::now() - IDENTITY_WAIT);
        assert_eq!(first_frame(&mut pads, &mut wire, 1), (true, vec![0]));
    }

    /// A removal clears what the pad declared, so a gone pad is never built in front of another.
    /// What its Steam Controller said it is stays for a re-plug.
    #[test]
    fn a_removed_pad_is_not_filled() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let mut wire = WirePads::default();
        declared(&mut pads, 0, true);
        pads.identity_since[0] = Some(std::time::Instant::now());
        pads.undeclared_since[0] = Some(std::time::Instant::now());
        pads.set_identity(&punktfunk_core::quic::PadIdentity {
            pad: 0,
            serial: "FXA0000000001".into(),
            replies: Vec::new(),
            slot: 0,
        });
        pads.forget_declaration(0);
        assert_eq!(first_frame(&mut pads, &mut wire, 1), (true, vec![]));
        assert_eq!(
            (pads.declared[0], pads.placed[0], pads.raw_armed[0]),
            (None, false, false)
        );
        assert_eq!(
            (pads.identity_since[0], pads.undeclared_since[0]),
            (None, None)
        );
        assert!(pads.identities[0].is_some(), "the identity is kept");
    }

    /// An arrival's placed mark lands on its own pad, beside the index. An arrival without it,
    /// as every client before the mark sends, fills nothing: the first pad to move is built first.
    #[tokio::test]
    async fn an_old_client_builds_as_before() {
        use punktfunk_core::input::ARRIVAL_FLAG_PLACED;
        use punktfunk_core::quic::endpoint;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let client = endpoint::client_insecure().unwrap();
        let (host_conn, _client_conn) = tokio::join!(
            async { server.accept().await.expect("incoming").await.unwrap() },
            async { client.connect(addr, "punktfunk").unwrap().await.unwrap() },
        );
        let link = super::super::link::SessionLink::QuicV2(
            host_conn.clone(),
            Arc::new(super::super::link::V2Link::new(
                host_conn,
                Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap()),
            )),
        );
        let mut streams = PadAudioSlots::new();
        let arrival = |flags| InputEvent {
            kind: InputKind::GamepadArrival,
            _pad: [0; 3],
            code: GamepadPref::Xbox360.to_u8().into(),
            x: 0,
            y: 0,
            flags,
        };
        let mut old = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let mut wire = WirePads::default();
        for pad in 0..2 {
            declare_pad(&mut old, &mut streams, &link, &arrival(pad), false);
        }
        assert_eq!(old.placed, [false; MAX_WIRE_PADS]);
        assert_eq!(first_frame(&mut old, &mut wire, 1), (true, vec![]));

        let mut new = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        declare_pad(
            &mut new,
            &mut streams,
            &link,
            &arrival(1 | ARRIVAL_FLAG_PLACED),
            false,
        );
        assert!(new.placed[1] && new.declared[1].is_some());
        assert_eq!(new.placed.iter().filter(|p| **p).count(), 1);
    }

    /// A pad-audio arrival claims its slot before any frame. The placed pads below it claim
    /// theirs first, so the slots keep player order.
    #[test]
    fn an_early_slot_claim_keeps_player_order() {
        // A pool of its own: the host-wide one hands out slots to every test at once.
        static POOL: crate::inject::pad_pool::PadSlotPool =
            crate::inject::pad_pool::PadSlotPool::new();
        let mut pads = Pads::new(GamepadPref::DualSense, PadIdentity::anonymous(), false);
        pads.router.slots = crate::inject::pad_pool::PadSlotMap::with_pool(&POOL);
        declared(&mut pads, 0, true);
        assert_eq!(pads.claim_os_slot(1), Some(1));
        assert_eq!(
            pads.router.slots.slot_of(0),
            Some(0),
            "the placed pad claimed first"
        );
    }

    /// The console and the client are told which players this session is, once per
    /// change. Resent every frame it would be a control message per pad packet.
    #[test]
    fn the_slot_map_is_reported_only_when_it_moves() {
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        assert_eq!(pads.take_slot_change(0), None, "no pad, nothing to say");
        let slot = pads.claim_os_slot(0).expect("a free OS slot");
        assert_eq!(pads.take_slot_change(0), Some(1 << slot));
        assert_eq!(pads.take_slot_change(0), None, "the same slots, again");
        pads.router.slots.release(0);
        assert_eq!(pads.take_slot_change(0), Some(0), "the pad left");
    }

    /// An arrival's kind is a `u32` on the wire. A value past a byte names no kind, so the pad is
    /// declared automatic, never the kind its low byte happens to be.
    #[tokio::test]
    async fn an_out_of_range_arrival_kind_declares_automatic() {
        use punktfunk_core::quic::endpoint;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let client = endpoint::client_insecure().unwrap();
        let (host_conn, _client_conn) = tokio::join!(
            async { server.accept().await.expect("incoming").await.unwrap() },
            async { client.connect(addr, "punktfunk").unwrap().await.unwrap() },
        );
        let link = super::super::link::SessionLink::QuicV2(
            host_conn.clone(),
            Arc::new(super::super::link::V2Link::new(
                host_conn,
                Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap()),
            )),
        );
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let mut streams = PadAudioSlots::new();
        let arrival = |code| InputEvent {
            kind: InputKind::GamepadArrival,
            _pad: [0; 3],
            code,
            x: 0,
            y: 0,
            flags: 0,
        };
        // 0x102's low byte is DualSense's.
        declare_pad(&mut pads, &mut streams, &link, &arrival(0x102), false);
        assert_eq!(pads.declared[0], Some(GamepadPref::Auto));
        declare_pad(&mut pads, &mut streams, &link, &arrival(2), false);
        assert_eq!(pads.declared[0], Some(GamepadPref::DualSense));
    }

    /// A pad-audio streamer starts at the arrival and captures the endpoint / card / sink
    /// named by the pad's OS slot, so the arrival must reserve the same slot the pad's
    /// first frame would have taken — never a second name for one pad.
    #[test]
    fn an_arrival_reserves_the_slot_the_first_frame_would_claim() {
        let mut pads = Pads::new(GamepadPref::DualSense, PadIdentity::anonymous(), false);
        let slot = pads.claim_os_slot(1).expect("a free OS slot");
        assert_eq!(
            pads.router.slots.claim_for(1),
            Some(slot),
            "first frame re-mints"
        );
        assert_eq!(pads.claim_os_slot(1), Some(slot), "re-declare re-mints");
    }

    /// A reconnect preempts its zombie by setting `stop` and claims the same OS slots
    /// 1.5 s later, while the zombie's connection (and so its input channel) is still
    /// open. The thread must end on the flag alone; `PadSlotMap`'s drop frees the slots.
    #[tokio::test]
    async fn a_stopped_session_ends_its_input_thread_while_its_link_is_open() {
        use punktfunk_core::quic::endpoint;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let accept = tokio::spawn(async move {
            let conn = server
                .accept()
                .await
                .expect("incoming")
                .await
                .expect("host side connects");
            (server, conn)
        });
        let client = endpoint::client_insecure().unwrap();
        let client_conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
        let (_server, host_conn) = accept.await.unwrap();

        // Held open for the whole test: `Disconnected` must not be what ends the thread.
        let (input_tx, input_rx) = std::sync::mpsc::sync_channel::<ClientInput>(8);
        let (inj_tx, _inj_rx) = std::sync::mpsc::channel::<Queued>();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                input_thread(
                    input_rx,
                    super::super::link::SessionLink::QuicV2(
                        host_conn.clone(),
                        Arc::new(super::super::link::V2Link::new(
                            host_conn,
                            Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap()),
                        )),
                    ),
                    InputRoute::new(inj_tx),
                    GamepadPref::Xbox360,
                    false,
                    PadIdentity::anonymous(),
                    Arc::new(std::sync::atomic::AtomicU16::new(0)),
                    Arc::new(std::sync::atomic::AtomicU8::new(
                        crate::session_status::NO_PAD_SLOT,
                    )),
                    None,
                    false,
                    Arc::default(),
                    Arc::new(AtomicU32::new(0)),
                    FrameMap::default(),
                    Arc::new(crate::pad_feed::PadFeed::new()),
                    stop,
                    Arc::new(crate::session_status::SessionCounters::default()),
                    crate::native::SessionKnobs::read(),
                    None,
                )
            })
        };
        stop.store(true, Ordering::SeqCst);
        let joined = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tokio::task::spawn_blocking(move || thread.join()),
        )
        .await;
        assert!(
            joined.is_ok(),
            "input thread still running 2 s after stop with its channel open"
        );
        drop(input_tx);
        drop(client_conn);
    }

    /// The device lingers 300 ms after its removal frame; the pool slot lingers with it, so a
    /// re-plug inside the grace lands on the same slot and no other claimant takes it.
    #[test]
    fn a_removed_pad_keeps_its_slot_through_the_unplug_grace() {
        use crate::inject::pad_pool::RELEASE_GRACE;
        use std::time::{Duration, Instant};
        let t = Instant::now();
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let slot = pads.router.slots.claim_for(0).expect("a free OS slot");
        pads.router.owner[0] = Some(GamepadPref::Xbox360);
        pads.router.slots.seat(0, false, t);
        pads.router
            .slots
            .release_due(t + RELEASE_GRACE - Duration::from_millis(1));
        assert_eq!(
            pads.router.slots.slot_of(0),
            Some(slot),
            "released inside the grace"
        );
        // A re-plug inside the grace: the frame re-mints the memoized slot and clears the clock.
        assert_eq!(pads.router.slots.seat(0, true, t), Some(slot));
        pads.router.slots.release_due(t + Duration::from_secs(5));
        assert_eq!(
            pads.router.slots.slot_of(0),
            Some(slot),
            "a re-plugged pad lost its slot"
        );
        // No re-plug: the slot follows the device out once the grace has run.
        pads.router.slots.seat(0, false, t);
        pads.router.slots.release_due(t + RELEASE_GRACE);
        assert_eq!(pads.router.slots.slot_of(0), None, "held past the grace");
        // A pad that never built a device has nothing to wait for.
        pads.router.slots.claim_for(1).expect("a free OS slot");
        pads.release_unbuilt(1);
        assert_eq!(pads.router.slots.slot_of(1), None);
        // The client re-sends a removal: the second one finds no device attached, but the
        // first one's device still lingers in its grace.
        let slot = pads.router.slots.claim_for(2).expect("a free OS slot");
        pads.router.owner[2] = None;
        pads.router.slots.seat(2, false, t);
        pads.release_unbuilt(2);
        assert_eq!(
            pads.router.slots.slot_of(2),
            Some(slot),
            "a re-sent removal freed the grace"
        );
    }

    /// A removal sent again finds the pad gone, as `on_remove` and `unplug_all` route it: the
    /// grace the first removal began runs on, and the slot goes back when it ends.
    #[test]
    fn a_removal_sent_twice_keeps_the_first_ones_grace() {
        use punktfunk_core::input::{GamepadEvent, GamepadFrame};
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        let slot = pads.router.slots.claim_for(0).expect("a free OS slot");
        pads.router.owner[0] = Some(GamepadPref::Xbox360);
        pads.handle(&GamepadEvent::State(GamepadFrame {
            index: 0,
            active_mask: 0,
            ..Default::default()
        }));
        let first = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(2));
        pads.release_unbuilt(0);
        pads.unplug_all(&WirePads::default());
        assert_eq!(
            pads.router.slots.slot_of(0),
            Some(slot),
            "held through the grace"
        );
        pads.router
            .slots
            .release_due(first + crate::inject::pad_pool::RELEASE_GRACE);
        assert_eq!(
            pads.router.slots.slot_of(0),
            None,
            "the first removal's grace counts"
        );
    }

    /// A removal gives back the slot of a pad that never got a device at once, with no grace to
    /// wait out. A pad with a device keeps its slot through the grace.
    #[test]
    fn a_removal_frees_the_slot_of_a_pad_with_no_device() {
        use punktfunk_core::input::{GamepadEvent, GamepadFrame};
        // A pool of its own: the host-wide one hands out slots to every test at once.
        static POOL: crate::inject::pad_pool::PadSlotPool =
            crate::inject::pad_pool::PadSlotPool::new();
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        pads.router.slots = crate::inject::pad_pool::PadSlotMap::with_pool(&POOL);
        for wire in 0..2 {
            pads.router.slots.claim_for(wire).expect("a free OS slot");
        }
        pads.router.owner[1] = Some(GamepadPref::Xbox360);
        let remove = |index| {
            GamepadEvent::State(GamepadFrame {
                index,
                active_mask: 0,
                ..Default::default()
            })
        };
        pads.handle(&remove(0));
        pads.handle(&remove(1));
        assert_eq!(
            pads.router.slots.slot_of(0),
            None,
            "a pad with no device waited"
        );
        assert!(
            pads.router.slots.slot_of(1).is_some(),
            "a device lost its grace"
        );
    }

    /// Every client numbers its first pad 0. With another session on the host, wire pad 0 plays
    /// a higher OS slot, and its device gets that slot's index and a slot-space mask.
    #[test]
    fn a_frame_reaches_its_device_in_slot_space() {
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        use punktfunk_core::input::{GamepadEvent, GamepadFrame};
        static POOL: PadSlotPool = PadSlotPool::new();
        let mut other_session = PadSlotMap::with_pool(&POOL);
        let taken = other_session.claim_for(0).expect("a free OS slot");
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        pads.router.slots = PadSlotMap::with_pool(&POOL);
        let frame = GamepadEvent::State(GamepadFrame {
            index: 0,
            active_mask: 0b1,
            ..Default::default()
        });
        let now = std::time::Instant::now();
        let placed = pads.router.place(&frame, now).expect("a free OS slot");
        let slot = placed.slot;
        assert_ne!(slot, taken, "two sessions share an OS slot");
        let GamepadEvent::State(f) = placed.ev else {
            panic!("a frame came out as {:?}", placed.ev);
        };
        assert_eq!(
            (f.index, f.active_mask),
            (i16::from(slot), 1 << slot),
            "the device got the wire index"
        );
    }

    /// Wire pad `index` alone and attached, at rest.
    fn attached(index: i16) -> punktfunk_core::input::GamepadEvent {
        punktfunk_core::input::GamepadEvent::State(punktfunk_core::input::GamepadFrame {
            index,
            active_mask: 1 << index,
            ..Default::default()
        })
    }

    /// Each kind a client declares is built as the kind this host resolves it to. A pad that
    /// declares none is built as the session's.
    #[test]
    fn a_pad_is_built_as_the_kind_it_declared() {
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        for declared in (0..=u8::MAX).filter(|&b| GamepadPref::from_u8(b).to_u8() == b) {
            let declared = GamepadPref::from_u8(declared);
            let pool: &'static PadSlotPool = Box::leak(Box::new(PadSlotPool::new()));
            let mut pads = Pads::new(GamepadPref::XboxOne, PadIdentity::anonymous(), false);
            pads.router.slots = PadSlotMap::with_pool(pool);
            pads.set_kind(0, declared);
            for (idx, want) in [(0, declared), (1, GamepadPref::XboxOne)] {
                let frame = attached(idx as i16);
                let now = std::time::Instant::now();
                let kind = pads.router.place(&frame, now).expect("a free OS slot").kind;
                assert_eq!(kind, resolve_pad_kind(want, false), "{want:?}");
                assert_eq!(pads.router.device_kind(idx), Some(kind), "{want:?}");
            }
        }
    }

    /// What a game writes to a device goes out once, on the wire pad its OS slot belongs to:
    /// the rumble as one 0xCA datagram, the light bar beside it. A session whose pads rest
    /// sends neither, and neither does a device that lingers after its pad unplugged.
    #[test]
    fn what_a_game_writes_goes_out_on_the_wire_pad() {
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        use punktfunk_core::quic::HidOutput;
        let buzzing = || {
            let pool: &'static PadSlotPool = Box::leak(Box::new(PadSlotPool::new()));
            let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
            pads.router.slots = PadSlotMap::with_pool(pool);
            pads.router.kinds[3] = GamepadPref::DualSense;
            pads.declared[3] = Some(GamepadPref::DualSense);
            let fake = crate::inject::fake_pads::Buzzing::default();
            pads.router.backends.fake(GamepadPref::DualSense, fake);
            pads.handle(&attached(3));
            assert_eq!(
                pads.router.slots.slot_of(3),
                Some(0),
                "wire pad 3 plays on slot 0"
            );
            pads
        };
        let mut leases = RumbleLeases::new(400, std::time::Instant::now());
        let mut sent = |pads: &mut Pads, forward| {
            let (mut rumble, mut out) = (Vec::new(), Vec::new());
            pads.router.pump(
                forward,
                |pad, low, high, lt, rt| rumble.push(leases.on_level(pad, (low, high, lt, rt))),
                |h| out.push(h),
            );
            (rumble, out)
        };
        #[rustfmt::skip]
        let rumble = vec![
            0xca, 3, 0, 0x00, 0x80, 0x00, 0x40, // pad, low, high
            1, 0x90, 0x01, 0, 0, 0, 0, // seq, 400 ms, triggers
        ];
        let led = HidOutput::Led {
            pad: 3,
            r: 1,
            g: 2,
            b: 3,
        };
        let mut pads = buzzing();
        assert_eq!(sent(&mut pads, true), (vec![rumble], vec![led]));
        assert_eq!(sent(&mut pads, true), (vec![], vec![]), "held, sent once");
        assert_eq!(sent(&mut buzzing(), false), (vec![], vec![]), "at rest");
        let mut pads = buzzing();
        pads.unplug_all(&WirePads::default());
        assert_eq!(sent(&mut pads, true), (vec![], vec![]), "unplugged");
    }

    /// A pad's battery and plugs reach the device built after them, and end with the pad.
    #[test]
    fn a_status_waits_for_its_pads_device() {
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        use punktfunk_core::quic::{PadStatus, RichInput};
        static POOL: PadSlotPool = PadSlotPool::new();
        let mut pads = Pads::new(GamepadPref::Xbox360, PadIdentity::anonymous(), false);
        pads.router.slots = PadSlotMap::with_pool(&POOL);
        pads.router.kinds[3] = GamepadPref::DualSense;
        pads.declared[3] = Some(GamepadPref::DualSense);
        let written = crate::inject::fake_pads::Recording::default();
        pads.router
            .backends
            .fake(GamepadPref::DualSense, written.clone());

        let status = PadStatus {
            battery: 40,
            flags: PadStatus::WIRED | PadStatus::CHARGING,
        };
        pads.apply_rich(RichInput::PadStatus { pad: 3, status });
        assert!(written.take().is_empty(), "no device yet");
        pads.handle(&attached(3));
        assert_eq!(written.take().last().map(|st| st.status), Some(status));
        pads.handle(&attached(3));
        assert_eq!(written.take().len(), 1, "handed over once");

        pads.forget_declaration(3);
        assert_eq!(pads.status[3], None);
        // An index past the last pad is dropped.
        pads.apply_rich(RichInput::PadStatus { pad: 255, status });
    }

    /// Incremental events fold in, a newer snapshot replaces the pad, and a removal
    /// shares the snapshot seq gate so a reordered packet can't roll state back.
    #[test]
    fn wire_pads_fold_replace_and_seq_gate() {
        use punktfunk_core::input::{gamepad, GamepadSnapshot};
        let mut wire = WirePads::default();
        let axis = InputEvent {
            kind: InputKind::GamepadAxis,
            _pad: [0; 3],
            code: gamepad::AXIS_LT,
            x: 200,
            y: 0,
            flags: 1,
        };
        assert_eq!(wire.fold(&axis), Some(1));
        assert_eq!((wire.frame(1).left_trigger, wire.mask), (200, 0b10));
        let unknown = InputEvent { code: 42, ..axis };
        assert_eq!(wire.fold(&unknown), None, "unknown axis");
        assert_eq!(
            wire.fold(&InputEvent { flags: 16, ..axis }),
            None,
            "bad index"
        );

        let snap = GamepadSnapshot {
            pad: 1,
            seq: 1,
            buttons: gamepad::BTN_A,
            left_trigger: 255,
            ls_x: 100,
            ls_y: -100,
            ..Default::default()
        };
        assert_eq!(wire.snapshot(snap, true), Snapshot::Moved(1));
        let f = wire.frame(1);
        assert_eq!(
            (f.index, f.buttons, f.left_trigger),
            (1, gamepad::BTN_A, 255)
        );
        assert_eq!((f.ls_x, f.ls_y), (100, -100));

        let stale = GamepadSnapshot {
            seq: 0,
            left_trigger: 10,
            ..snap
        };
        assert_eq!(
            wire.snapshot(stale, true),
            Snapshot::Stale,
            "a reorder rolled state back"
        );
        assert_eq!(wire.frame(1).left_trigger, 255);
        // An unchanged refresh advances the gate and emits nothing, but is not a stale one.
        assert_eq!(
            wire.snapshot(GamepadSnapshot { seq: 2, ..snap }, true),
            Snapshot::Unchanged(1)
        );
        assert_eq!(
            wire.snapshot(GamepadSnapshot { seq: 2, ..stale }, true),
            Snapshot::Stale,
            "the gate moved on"
        );
        assert_eq!(
            wire.snapshot(GamepadSnapshot { pad: 16, ..snap }, true),
            Snapshot::Stale
        );

        assert_eq!(wire.remove(1, 2), None, "a removal older than the gate");
        assert_eq!(wire.remove(1, 3), Some(true));
        assert_eq!((wire.mask, wire.frame(1).buttons), (0, 0));
        assert_eq!(wire.remove(1, 4), Some(false), "nothing attached");
        // The first snapshot after a re-plug emits even when it matches the cleared state.
        let replug = GamepadSnapshot {
            pad: 1,
            seq: 5,
            ..Default::default()
        };
        assert_eq!(wire.snapshot(replug, true), Snapshot::Moved(1));
        assert_eq!(wire.attached().collect::<Vec<_>>(), [1]);
    }

    /// The client's seq moved on while the gamepad grant was off; once it is back, the
    /// next snapshot lands wherever that seq now is.
    #[test]
    fn a_regained_grant_opens_the_seq_gate() {
        use punktfunk_core::input::GamepadSnapshot;
        let mut wire = WirePads::default();
        let beacon = |seq| GamepadSnapshot {
            pad: 0,
            seq,
            ..Default::default()
        };
        assert_eq!(wire.snapshot(beacon(1), true), Snapshot::Moved(0));
        // 20 s of 10 Hz refreshes the host never saw.
        let later = GamepadSnapshot {
            buttons: 1,
            ..beacon(1u8.wrapping_add(200))
        };
        assert_eq!(
            wire.snapshot(later, true),
            Snapshot::Stale,
            "read as older than the gate"
        );
        wire.forget_seqs();
        assert_eq!(wire.snapshot(later, true), Snapshot::Moved(0));
    }

    /// A parked controller's beacon and gyro are not a person: only input that moves
    /// something holds off the suspend veto.
    #[test]
    fn only_a_person_acting_holds_off_the_suspend_veto() {
        use punktfunk_core::input::GamepadSnapshot;
        let ev = |kind| {
            ClientInput::Event(InputEvent {
                kind,
                _pad: [0; 3],
                code: 0,
                x: 0,
                y: 0,
                flags: 0,
            })
        };
        assert!(is_activity(&ev(InputKind::KeyDown)));
        assert!(is_activity(&ev(InputKind::MouseMove)));
        assert!(!is_activity(&ev(InputKind::GamepadState)), "the beacon");
        let motion = punktfunk_core::quic::RichInput::Motion {
            pad: 0,
            gyro: [0; 3],
            accel: [0; 3],
        };
        assert!(!is_activity(&ClientInput::Rich(motion)), "gyro on a table");

        let mut wire = WirePads::default();
        let beacon = |seq| GamepadSnapshot {
            pad: 0,
            seq,
            ..Default::default()
        };
        assert!(wire.changes(&beacon(1)), "a pad's first state");
        wire.snapshot(beacon(1), true);
        assert!(!wire.changes(&beacon(2)), "the same state again");
        let pressed = GamepadSnapshot {
            buttons: 1,
            ..beacon(3)
        };
        assert!(wire.changes(&pressed));
    }

    /// A pad whose build was deferred (its arrival or identity late, no slot free) is handed
    /// to the backends again on the next unchanged beacon; a built one is not.
    #[test]
    fn an_unbuilt_pad_is_retried_on_an_unchanged_beacon() {
        use punktfunk_core::input::GamepadSnapshot;
        let mut wire = WirePads::default();
        let beacon = |seq| GamepadSnapshot {
            pad: 0,
            seq,
            ..Default::default()
        };
        assert_eq!(wire.snapshot(beacon(1), false), Snapshot::Moved(0));
        assert_eq!(
            wire.snapshot(beacon(2), false),
            Snapshot::Moved(0),
            "the deferred pad is retried"
        );
        assert_eq!(
            wire.snapshot(beacon(3), true),
            Snapshot::Unchanged(0),
            "a built pad's refresh churns nothing"
        );
    }

    /// A mirrored Steam Controller 2 reads neutral once its client is not heard for
    /// [`RAW_STALE`](crate::inject::steam_proto::RAW_STALE). The client's unchanged ~100 ms
    /// refresh is swallowed ([`Snapshot::Unchanged`]) and must still count as heard, so a button
    /// held on a pad that sends no report at rest stays held until the refreshes stop.
    #[test]
    fn unchanged_refreshes_keep_a_held_mirrored_pad_held() {
        use crate::inject::steam_proto::RAW_STALE;
        use crate::inject::triton_proto::{TritonState, TRITON_STATE_LEN};
        use punktfunk_core::input::{gamepad, GamepadSnapshot};
        use std::time::Duration;

        let held = GamepadSnapshot {
            pad: 0,
            buttons: gamepad::BTN_A,
            ..Default::default()
        };
        let refresh = |seq| GamepadSnapshot { seq, ..held };
        let (t0, beat) = (std::time::Instant::now(), Duration::from_millis(8));

        let mut report = [0u8; 12];
        report[0] = 0x42; // the pad's own state report, A held
        report[2] = 0x01;
        let mut data = [0u8; 64];
        data[..report.len()].copy_from_slice(&report);
        let mut st = TritonState::neutral();
        st.apply_rich(
            punktfunk_core::quic::RichInput::HidReport {
                pad: 0,
                len: report.len() as u8,
                data,
            },
            t0,
        );

        let mut wire = WirePads::default();
        let mut seq = 0u8;
        let mut at = t0;
        // The pad is built and the first snapshot moved it; from then on only refreshes arrive.
        assert_eq!(wire.snapshot(refresh(1), false), Snapshot::Moved(0));
        for n in 2..=40u8 {
            at += Duration::from_millis(100);
            match wire.snapshot(refresh(n), true) {
                Snapshot::Unchanged(_) => st.hear(at),
                other => panic!("the refresh of a held pad moved it: {other:?}"),
            }
            let (r, len) = st.report(&mut seq, at + beat);
            assert_eq!(
                (len, &r[..12]),
                (12, &report[..]),
                "the held button was released under the player's finger at {n} refreshes"
            );
        }

        // The refreshes stop: the heartbeat alone reads neutral once the window has run out.
        let (r, len) = st.report(&mut seq, at + RAW_STALE);
        assert_eq!(len, TRITON_STATE_LEN);
        assert_eq!((r[0], r[2]), (0x42, 0), "no button once the client is gone");
    }

    /// The client's gate: accepts a seq newer than the last it applied.
    fn deliver(d: &[u8], gate: &mut Option<u8>) -> bool {
        let env = punktfunk_core::quic::decode_rumble_envelope(d)
            .expect("rumble decodes")
            .envelope
            .expect("envelope tail present");
        let fresh = punktfunk_core::input::GamepadSnapshot::seq_newer(env.seq, *gate);
        if fresh {
            *gate = Some(env.seq);
        }
        fresh
    }

    /// A pad re-plug must not reset the rumble `seq`.
    ///
    /// The client's `rumble_last_seq` lives for the whole QUIC connection and has
    /// no reset (`client/pump/datagram_task.rs`). Resetting the host counter on
    /// `GamepadRemove` strands every later envelope until it climbs past the
    /// stored value (up to 128 sends).
    #[test]
    fn rumble_seq_survives_a_removal_so_the_client_gate_accepts() {
        let mut leases = RumbleLeases::new(RUMBLE_TTL_MS, std::time::Instant::now());
        let mut gate: Option<u8> = None;
        for i in 0..100u16 {
            assert!(deliver(
                &leases.on_level(0, (0x4000 + i, 0x8000, 0, 0)),
                &mut gate
            ));
        }
        assert_eq!(gate, Some(100));

        // Unplug mid-buzz: the lease is cleared, the counter is not.
        leases.clear(0);
        assert_eq!(
            (leases.lv[0], leases.seen[0], leases.stop_burst[0]),
            ((0, 0, 0, 0), false, 0)
        );
        assert!(
            deliver(&leases.on_level(0, (0x1234, 0, 0, 0)), &mut gate),
            "first envelope after a re-plug was dropped by the client's reorder gate"
        );

        // Non-vacuity: a counter restarted at 0 is rejected for the whole forward window.
        let mut restarted = RumbleLeases::new(RUMBLE_TTL_MS, std::time::Instant::now());
        let mut stranded = Some(100u8);
        assert!(
            (0..100u16).all(|i| !deliver(&restarted.on_level(0, (i + 1, 0, 0, 0)), &mut stranded)),
            "test is vacuous — a restarted counter should have been gated out"
        );
    }

    /// An active lease renews once per interval with a fresh TTL. A fall to zero sends
    /// its zero at once, then [`RUMBLE_STOP_BURST`] more on the next ticks, then goes quiet.
    #[test]
    fn a_stopped_rumble_sends_its_burst_then_goes_quiet() {
        use punktfunk_core::quic::decode_rumble_envelope;
        use std::time::Duration;
        let t0 = std::time::Instant::now();
        let mut leases = RumbleLeases::new(400, t0);
        assert_eq!(leases.every, Duration::from_millis(120));
        let tick = |leases: &mut RumbleLeases, at: Duration| {
            let mut out = Vec::new();
            leases.tick(t0 + at, |d| out.push(decode_rumble_envelope(&d).unwrap()));
            out
        };
        leases.on_level(3, (0x4000, 0, 0, 0));
        assert!(
            tick(&mut leases, Duration::from_millis(119)).is_empty(),
            "renewed early"
        );
        let renew = tick(&mut leases, Duration::from_millis(120));
        assert_eq!(renew.len(), 1);
        let env = renew[0].envelope.unwrap();
        assert_eq!(
            (renew[0].pad, renew[0].low, env.seq, env.ttl_ms),
            (3, 0x4000, 2, 400)
        );

        let stop = decode_rumble_envelope(&leases.on_level(3, (0, 0, 0, 0))).unwrap();
        assert_eq!(stop.envelope.unwrap().ttl_ms, 0);
        let mut zeros = 0;
        for n in 2..10u64 {
            for u in tick(&mut leases, Duration::from_millis(120 * n)) {
                assert_eq!((u.low, u.envelope.unwrap().ttl_ms), (0, 0));
                zeros += 1;
            }
        }
        assert_eq!(zeros, RUMBLE_STOP_BURST, "stop burst");
    }

    /// A rumble that drives only the impulse triggers must still get a live TTL
    /// (`design/trigger-rumble-plane.md`).
    ///
    /// `(low, high) == (0, 0)` as silence stamps trigger-only rumble `ttl = 0`;
    /// the client silences on arrival with no error.
    #[test]
    fn a_trigger_only_rumble_gets_a_live_ttl() {
        let mut leases = RumbleLeases::new(RUMBLE_TTL_MS, std::time::Instant::now());
        let d = leases.on_level(0, (0, 0, 0x8000, 0));
        let u = punktfunk_core::quic::decode_rumble_envelope(&d).expect("v3 envelope decodes");
        assert_eq!(
            u.envelope.expect("v3 carries the v2 tail").ttl_ms,
            RUMBLE_TTL_MS,
            "trigger-only rumble was stamped with a dead lease"
        );
        assert_eq!((u.left_trigger, u.right_trigger), (0x8000, 0));
        assert_eq!((u.low, u.high), (0, 0), "handles stay at rest");

        // All-zero is the only stop, and the only thing that gets ttl = 0.
        assert!(rumble_silent((0, 0, 0, 0)));
        for lv in [
            (1, 0, 0, 0),
            (0, 1, 0, 0),
            (0, 0, 1, 0),
            (0, 0, 0, 1),
            (0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF),
        ] {
            assert!(!rumble_silent(lv), "{lv:?} must not read as a stop");
        }
    }
}
