//! GameStream control: an ENet host on UDP 47999. Moonlight connects it before video
//! (`STAGE_CONTROL_STREAM_START` precedes `STAGE_VIDEO_STREAM_START`); if it is down the
//! whole connection aborts. It carries input, keepalives, and QoS feedback.
//!
//! Sunshine-mode hosts encrypt this stream with AES-128-GCM under the `/launch` `rikey`.
//! Wire (little-endian): `u16 encType=0x0001 | u16 length | u32 seq | [16-byte tag] | ct`,
//! with `length = sizeof(seq) + 16 + plaintext`.
//!
//! Nonce is what Moonlight negotiated (`encryptControlMessage` in moonlight-common-c).
//! `SS_ENC_CONTROL_V2` (stock default): 12-byte nonce, `seq` LE in [0..4], `b"CC"` at
//! [10..12]. Legacy: 16-byte nonce, `iv[0] = seq & 0xff`, rest zero. Tag first, no AAD,
//! key is forward `hex::decode(rikey)`. [`decrypt_control`] locks the scheme on the first
//! authenticating packet.
//!
//! Own native thread, only while a pairing exists. ENet reassembly runs before GCM, so
//! [`sync`] keeps 47999 closed until the first pairing and tears it down when the last
//! one is removed. Pairing itself is HTTPS on nvhttp, never this port.

use super::control_wire::{decrypt_control, encrypt_control, ControlMsg, Scheme};
use super::gamepad::{self, Declared, MotionSensor, PadMotion, PadTouch, TouchPhase};
use super::GsState;
use super::{LaunchSession, SessionKind, CONTROL_PORT};
use crate::events::Plane;
use crate::inject::pad_buddy::BuddyHub;
use crate::inject::pad_kind::steam_forced;
use crate::inject::pad_pool::{PadIdentity, PadSlotMap};
use crate::inject::pad_router::{subject, PadRouter, Placed};
use crate::inject::{InputSender, Queued};
use crate::session_status::GrantDrops;
use anyhow::{anyhow, Context, Result};
use pf_frame::HdrMeta;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::gamepad::MOTION_NEUTRAL_ACCEL;
use punktfunk_core::input::{GamepadEvent, GamepadFrame, MAX_PADS};
use punktfunk_core::quic::{
    classify, GrantClass, RichInput, GRANT_ALL, GRANT_GAMEPAD, GRANT_KEYBOARD, GRANT_POINTER,
};
use rusty_enet::{Event, Host, HostSettings, Packet, PeerID};
use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Binds 47999 only while the paired-client list is non-empty. A never-paired host
/// exposes no ENet at all.
pub(crate) struct Gate {
    /// Armed by `serve` when `--gamestream` is on. Unpair also runs on native-only hosts,
    /// so [`sync`] is a no-op until this is set.
    enabled: AtomicBool,
    /// Live listener; `None` = closed. Held across the bind/teardown decision so a pair
    /// racing an unpair cannot double-bind or leave the port in the wrong state.
    running: Mutex<Option<Running>>,
}

impl Gate {
    pub(crate) fn new() -> Gate {
        Gate {
            enabled: AtomicBool::new(false),
            running: Mutex::new(None),
        }
    }

    /// Arm the gate. [`sync`] is a no-op until this runs from `serve`'s GameStream branch.
    pub(crate) fn enable(&self) {
        self.enabled.store(true, Ordering::SeqCst);
    }
}

struct Running {
    /// Observed by the service thread: farewell-flush a connected peer, then exit (the
    /// socket closes with the host).
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

/// Session owner's grants from [`GsState::access`]. Resolve at session start, take console
/// edits via the watch (within one 2 ms tick), one mask test per event; the wall-clock
/// deadline cuts the session. Once the stream registers its session row, the mask the filter
/// reads is that row's `controls.grants`, as on the native plane.
struct SessionAccess {
    /// Launch-owner fingerprint (lowercase hex). A different owner re-resolves from scratch.
    fp_hex: String,
    /// Console edits (`NativePairing::subscribe`), polled per tick. `None` in tests: the
    /// mask stays ungoverned-full.
    rx: Option<tokio::sync::watch::Receiver<crate::native_pairing::AccessState>>,
    /// The owner's record as last read: its mask, its deadline, and whether it is gone.
    state: crate::native_pairing::AccessState,
    /// The mask the input filter reads per event: this session's own until the stream
    /// registers, then the row's `controls.grants`.
    grants: Arc<AtomicU32>,
    /// The stream's session row, once registered. A stream that ends lets go of it.
    row: Option<crate::session_status::SessionControls>,
    /// When the owner's lock was last asked about this device ([`LOCK_EVERY`]).
    lock_asked: Option<std::time::Instant>,
    /// The owner's profile no longer opens for this device. Terminal, like expiry.
    locked_out: bool,
}

/// How often a live session asks whether the owner's profile still opens for its device.
const LOCK_EVERY: Duration = Duration::from_secs(1);

impl SessionAccess {
    /// Subscribe first, then fold the channel's current value, so a console edit racing
    /// this resolution lands in the borrow or as the first change — never in the gap.
    fn resolve(
        registry: Option<&Arc<crate::native_pairing::NativePairing>>,
        fp_hex: String,
    ) -> SessionAccess {
        let mut access = SessionAccess {
            fp_hex,
            rx: None,
            state: crate::native_pairing::AccessState {
                grants: GRANT_ALL,
                deadline_unix: None,
                revoked: false,
            },
            grants: Arc::new(AtomicU32::new(GRANT_ALL)),
            row: None,
            lock_asked: None,
            locked_out: false,
        };
        if let Some(np) = registry {
            let rx = np.subscribe(&access.fp_hex);
            let st = *rx.borrow();
            access.rx = Some(rx);
            // No record at session start is ungoverned (full control): pairing authority
            // is the GameStream cert list. Only a record that exists governs.
            if !st.revoked {
                access.state = st;
            }
        }
        access.publish();
        access
    }

    /// Take a pending watch edit. Non-blocking: the control thread is not async. Returns the
    /// grant bits the edit withdrew, so the peer lets go of what they covered. A record deleted
    /// under a live session reads as no grants and ends it, as on the native plane.
    fn poll(&mut self) -> u32 {
        let before = self.state.grants;
        if let Some(rx) = self.rx.as_mut() {
            if rx.has_changed().unwrap_or(false) {
                self.state = *rx.borrow_and_update();
                self.publish();
            }
        }
        before & !self.state.grants
    }

    /// Store the record as last read where the filter and the row read it. Its mask is the
    /// row's ceiling too, so a record edit wins over a per-session re-point, as on native.
    fn publish(&self) {
        self.grants.store(self.state.grants, Ordering::Relaxed);
        if let Some(row) = &self.row {
            row.ceiling.store(self.state.grants, Ordering::Relaxed);
            let deadline = self.state.deadline_unix.unwrap_or(0);
            row.deadline_unix.store(deadline, Ordering::Relaxed);
        }
    }

    /// Adopt the stream's session row once it registers: from then on the filter reads the
    /// row's own mask. A stream that ends lets go of it, so the next PLAY's row is adopted.
    fn follow_row(&mut self, streaming: bool) {
        if !streaming {
            self.row = None;
        } else if self.row.is_none() {
            self.row = moonlight_row(&self.fp_hex);
            if let Some(row) = &self.row {
                self.grants = row.grants.clone();
                self.publish();
            }
        }
    }

    /// Asks the owner's lock about this device once per [`LOCK_EVERY`]: a lock or a sign-out
    /// that leaves it off the owner's list ends the session.
    fn ask_lock(&mut self, state: &GsState) {
        let now = std::time::Instant::now();
        if self
            .lock_asked
            .is_some_and(|at| now.duration_since(at) < LOCK_EVERY)
        {
            return;
        }
        self.lock_asked = Some(now);
        self.locked_out |= !super::nvhttp::owner_opens(state, Some(&self.fp_hex));
    }
}

/// How often a client is asked to report a motion sensor, in Hz: as often as a DualSense on USB
/// reports its own.
const MOTION_HZ: u16 = 250;

/// Gyro, then accelerometer, of a controller lying still.
const LYING_STILL: ([i16; 3], [i16; 3]) = ([0; 3], MOTION_NEUTRAL_ACCEL);

/// This session's pads, each the kind its client's controller is, on the router both planes
/// share ([`PadRouter`]). A native session beside this one holds OS slots too, so the wire index
/// is never the device's.
struct SessionPads {
    router: PadRouter,
    /// What a pad is whose client hasn't said, or can't, and whether every pad is that.
    session: SessionKind,
    /// Each wire pad's controller, as its client's last arrival describes it. One not described
    /// is sent nothing but rumble.
    declared: [Declared; MAX_PADS],
    /// The trigger levels each client controller plays. They outlive its device, for
    /// [`Self::still`].
    trigger_levels: [(u16, u16); MAX_PADS],
    /// The fingers on each wire pad's touchpads: by touchpad and contact, the client's number.
    fingers: [[[Option<u32>; 2]; 2]; MAX_PADS],
    /// What each wire pad's gyro and accelerometer read last. A client sends them apart, and a
    /// device takes both at once.
    motion: [([i16; 3], [i16; 3]); MAX_PADS],
    /// The sensors each client controller reports at this host's asking, by capability bit.
    asked: [u16; MAX_PADS],
    /// Each present wire pad's last frame, written again when a buddy moves and when a pad's
    /// device is made anew ([`Self::rewrite`]).
    last: [Option<GamepadFrame>; MAX_PADS],
    /// The buddy-post stamp last written, by OS slot. Native sessions sharing one of these slots
    /// post into it ([`crate::inject::pad_buddy`]).
    posts_seen: [u32; MAX_PADS],
    /// The pads of the stream's session row, once it is registered: an emulator's players are
    /// read there.
    feed: Option<Arc<crate::pad_feed::PadFeed>>,
}

impl SessionPads {
    fn new() -> SessionPads {
        SessionPads::with_slots(PadSlotMap::default())
    }

    fn with_slots(slots: PadSlotMap<'static>) -> SessionPads {
        SessionPads {
            router: PadRouter::new(slots, GamepadPref::Xbox360),
            session: SessionKind {
                kind: GamepadPref::Xbox360,
                pinned: false,
            },
            declared: [Declared::default(); MAX_PADS],
            trigger_levels: [(0, 0); MAX_PADS],
            fingers: Default::default(),
            motion: [LYING_STILL; MAX_PADS],
            asked: [0; MAX_PADS],
            last: [None; MAX_PADS],
            posts_seen: [0; MAX_PADS],
            feed: None,
        }
    }

    /// Follows the stream's session row to its `feed`. A new one gets every pad, one absent here
    /// included: a peer that reconnects leaves the pads of its last connection on it.
    fn follow_feed(&mut self, feed: Option<&Arc<crate::pad_feed::PadFeed>>) {
        if self.feed.as_ref().map(Arc::as_ptr) == feed.map(Arc::as_ptr) {
            return;
        }
        self.feed = feed.cloned();
        (0..MAX_PADS).for_each(|wire| self.note(wire));
    }

    /// Wire pad `wire` on the row's roster: the device it has and its slot, or gone.
    fn note(&self, wire: usize) {
        if let Some(feed) = &self.feed {
            let kind = self.router.owner[wire];
            feed.note_pad(wire, kind.map(|k| (k, self.router.slots.slot_of(wire))));
        }
    }

    /// A session starts: its pads take `slots`, each what `session` says.
    fn begin(&mut self, slots: PadSlotMap<'static>, session: SessionKind) {
        self.router.slots = slots;
        self.router.kinds = [session.kind; MAX_PADS];
        self.session = session;
    }

    /// A client says what its controller is. What it can do counts at once. Its kind, `Auto`
    /// where the client can't say, counts from the pad's next device on, so an arrival after the
    /// pad's first state changes nothing there until it unplugs. The kind never counts where the
    /// game names the controller: Moonlight has no setting for one pad of one game, so the host
    /// is the only place that choice can hold.
    fn declare(&mut self, declared: Declared) {
        let Some(last) = self.declared.get_mut(declared.pad) else {
            return;
        };
        *last = declared;
        if self.session.pinned {
            return;
        }
        let kind = if declared.kind == GamepadPref::Auto {
            self.session.kind
        } else {
            declared.kind
        };
        self.router.set_kind(declared.pad, kind, steam_forced());
    }

    /// Follows whether the pads may move the pointer under `grants`
    /// ([`PadRouter::follow_pointer`]), before the first of them and as it changes. A change takes
    /// the pads with a touchpad down on Linux, and a client may send a resting pad's state only
    /// once, so each pad's last frame is written again.
    fn follow_pointer(&mut self, grants: u32) {
        if self.router.follow_pointer(grants) {
            (0..MAX_PADS).for_each(|wire| self.rewrite(wire));
        }
    }

    /// The wire pads that are present, one bit each.
    fn present(&self) -> u16 {
        let here = (0..MAX_PADS).filter(|&wire| self.last[wire].is_some());
        here.fold(0, |mask, wire| mask | 1 << wire)
    }

    /// Writes wire pad `wire`'s last frame again, if it is present. The mask is the pads present
    /// now: the frame's own may name one removed since, whose device would stay.
    fn rewrite(&mut self, wire: usize) {
        if let Some(f) = self.last[wire] {
            self.handle(&GamepadEvent::State(GamepadFrame {
                active_mask: self.present(),
                ..f
            }));
        }
    }

    /// Unplugs wire pad `wire` and no other.
    fn unplug(&mut self, wire: usize) {
        self.handle(&GamepadEvent::State(GamepadFrame {
            index: wire as i16,
            active_mask: self.present() & !(1 << wire),
            ..Default::default()
        }));
    }

    /// Whether `f`, not yet handled, is a person acting: it moves its pad
    /// ([`crate::inject::pad_moves`]) or unplugs it.
    fn moves(&self, f: &GamepadFrame) -> bool {
        let Some(wire) = usize::try_from(f.index).ok().filter(|&w| w < MAX_PADS) else {
            return false;
        };
        let last = self.last[wire];
        if f.active_mask & (1 << wire) == 0 {
            return last.is_some();
        }
        crate::inject::pad_moves(last, *f)
    }

    /// Apply one decoded controller event: create or destroy by mask, then state. A slot may
    /// still hold the identity of a Steam Controller streamed on it before, which a new device
    /// would answer as. Moonlight sends none, so it is cleared first. The controller behind a new
    /// device was asked for no motion yet and plays no trigger level. The pad is on the roster
    /// before its device is up, since a driver can take longer than a launch waits for a pad.
    fn handle(&mut self, ev: &GamepadEvent) {
        let Some((wire, _)) = subject(ev) else {
            return;
        };
        let had_device = self.router.owner[wire].is_some();
        let Some(placed) = self.place(ev, std::time::Instant::now()) else {
            return;
        };
        self.note(wire);
        if !had_device {
            crate::inject::triton_proto::stage_identity(placed.slot, None);
            self.asked[wire] = 0;
            self.trigger_levels[wire] = (0, 0);
        }
        self.router.deliver(&placed);
    }

    /// [`PadRouter::place`], keeping the pad's last frame for [`Self::follow_buddies`]. A
    /// controller that unplugs takes the fingers on it and its motion along.
    fn place(&mut self, ev: &GamepadEvent, now: std::time::Instant) -> Option<Placed> {
        let (wire, present) = subject(ev)?;
        let placed = self.router.place(ev, now)?;
        if let GamepadEvent::State(f) = *ev {
            self.last[wire] = present.then_some(f);
        }
        if !present {
            self.fingers[wire] = Default::default();
            self.motion[wire] = LYING_STILL;
        }
        Some(placed)
    }

    /// A reading of a client controller's sensor, for the device of its pad.
    fn motion(&mut self, m: &PadMotion) {
        let Some((gyro, accel)) = self.motion.get_mut(m.pad) else {
            return;
        };
        match m.sensor {
            MotionSensor::Gyro => *gyro = m.axes,
            MotionSensor::Accel => *accel = m.axes,
        }
        self.router.apply_rich(RichInput::Motion {
            pad: m.pad as u8,
            gyro: *gyro,
            accel: *accel,
        });
    }

    /// The messages that ask the client for motion or stop it, where that changes. A controller
    /// reports each sensor it declared while its pad's device is a kind with motion and, as
    /// `playing` has it, may play: sensors cost a controller its battery.
    fn ask_motion(&mut self, playing: bool) -> Vec<Vec<u8>> {
        let mut owed = Vec::new();
        for wire in 0..MAX_PADS {
            let device = self.router.owner[wire].filter(|_| playing);
            let has_motion = device.is_some_and(GamepadPref::has_motion);
            let was = std::mem::take(&mut self.asked[wire]);
            for (cap, sensor) in [
                (gamepad::CCAP_ACCEL, MotionSensor::Accel),
                (gamepad::CCAP_GYRO, MotionSensor::Gyro),
            ] {
                let on = has_motion && self.declared[wire].has(cap);
                self.asked[wire] |= if on { cap } else { 0 };
                if on != (was & cap != 0) {
                    let hz = if on { MOTION_HZ } else { 0 };
                    owed.push(gamepad::motion_request_plaintext(wire as u16, sensor, hz));
                }
            }
        }
        owed
    }

    /// A finger on a client's controller, for the device of its pad. It keeps one of its
    /// touchpad's two contacts from down to up. A finger that finds both taken is left out, and
    /// so is a move or a lift of one that isn't down: a move can arrive after the lift.
    fn touch(&mut self, t: &PadTouch) {
        let Some(declared) = self.declared.get(t.pad) else {
            return;
        };
        let two = declared.has(gamepad::CCAP_DUAL_TOUCHPAD);
        let touchpads = &mut self.fingers[t.pad];
        if t.phase == TouchPhase::AllUp {
            for (touchpad, contacts) in touchpads.iter_mut().enumerate() {
                for (contact, finger) in contacts.iter_mut().enumerate() {
                    if finger.take().is_some() {
                        let lift = PadTouch { touchpad, ..*t }.rich(contact as u8, two);
                        self.router.apply_rich(lift);
                    }
                }
            }
            return;
        }
        if t.touchpad > usize::from(two) {
            return;
        }
        let contacts = &mut touchpads[t.touchpad];
        let mut contact = contacts.iter().position(|f| *f == Some(t.finger));
        if t.phase == TouchPhase::Down {
            contact = contact.or_else(|| contacts.iter().position(Option::is_none));
        }
        let Some(contact) = contact else {
            return;
        };
        contacts[contact] = (t.phase != TouchPhase::Up).then_some(t.finger);
        self.router.apply_rich(t.rich(contact as u8, two));
    }

    /// A buddy moved a slot one of these pads is on: write its last frame again. A pad kept for
    /// its buddies unplugs with the last of them.
    fn follow_buddies(&mut self) {
        for wire in 0..MAX_PADS {
            let Some(slot) = self.router.slots.slot_of(wire) else {
                continue;
            };
            let stamp = self.router.buddy.hub().posts_gen(slot);
            if stamp != self.posts_seen[usize::from(slot)] {
                self.posts_seen[usize::from(slot)] = stamp;
                self.rewrite(wire);
            }
            if self.router.buddies_left(wire) {
                self.unplug(wire);
            }
        }
    }

    /// Rests each pad's device, one in its unplug grace included: touch and motion clear, and it
    /// forgets the rumble its game last wrote, so a level still held goes to the client again. A
    /// finger still down counts again from its next touch. Buttons, sticks and triggers are the
    /// caller's.
    fn rest(&mut self) {
        self.fingers = Default::default();
        self.motion = [LYING_STILL; MAX_PADS];
        for wire in 0..MAX_PADS {
            let slot = self.router.slots.slot_of(wire);
            if let (Some(slot), Some(kind)) = (slot, self.router.device_kind(wire)) {
                self.router.backends.rest(kind, slot);
            }
        }
    }

    /// Pump force-feedback every tick, buddy posts first: games block inside the kernel
    /// handshake until answered. Then the reports a held pad owes its driver
    /// ([`PadRouter::heartbeat`]). Hands back the messages the client is owed, each on its own
    /// wire index, and only ones its controller declared it can play. With `forward` false the
    /// handshakes are still answered, and the client is owed nothing ([`PadRouter::pump`]).
    fn pump(&mut self, forward: bool) -> Vec<Vec<u8>> {
        self.follow_buddies();
        // Both callbacks add to it, in the order the games wrote.
        let owed = std::cell::RefCell::new(Vec::new());
        let (declared, played) = (&self.declared, &mut self.trigger_levels);
        self.router.pump(
            forward,
            |pad, low, high, lt, rt| {
                let mut owed = owed.borrow_mut();
                owed.push(gamepad::rumble_plaintext(pad, low, high));
                let wire = usize::from(pad);
                let has_motors = declared[wire].has(gamepad::CCAP_TRIGGER_RUMBLE);
                if has_motors && played[wire] != (lt, rt) {
                    played[wire] = (lt, rt);
                    owed.push(gamepad::trigger_rumble_plaintext(pad, lt, rt));
                }
            },
            |out| {
                let to = &declared[usize::from(out.pad())];
                owed.borrow_mut().extend(gamepad::feedback(to, &out));
            },
        );
        self.router.heartbeat();
        owed.into_inner()
    }

    /// The messages that still wire pad `pad`'s motors on the client and let go of its triggers.
    fn still(&mut self, pad: u16) -> Vec<Vec<u8>> {
        let mut owed = vec![gamepad::rumble_plaintext(pad, 0, 0)];
        if std::mem::take(&mut self.trigger_levels[usize::from(pad)]) != (0, 0) {
            owed.push(gamepad::trigger_rumble_plaintext(pad, 0, 0));
        }
        let to = &self.declared[usize::from(pad)];
        for release in BuddyHub::release_triggers() {
            owed.extend(gamepad::feedback(to, &release.with_pad(pad)));
        }
        owed
    }
}

/// Bind 47999 while any pairing exists, close it when none remain. Call wherever the
/// paired list changes (startup, pairing phase 4, unpair); race-free via [`Gate::running`].
pub(crate) fn sync(state: &Arc<GsState>) -> Result<()> {
    let gate = &state.control_gate;
    if !gate.enabled.load(Ordering::SeqCst) {
        return Ok(());
    }
    let mut slot = gate.running.lock().unwrap_or_else(|e| e.into_inner());
    // Reap a dead listener: a panic would leave a `Running` that serves nobody and
    // blocks every future rebind.
    if slot.as_ref().is_some_and(|r| r.thread.is_finished()) {
        if let Some(r) = slot.take() {
            let _ = r.thread.join();
        }
    }
    let want = !state
        .paired
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty();
    match (slot.is_some(), want) {
        (false, true) => {
            *slot = Some(spawn(state.clone())?);
            Ok(())
        }
        (true, false) => {
            let r = slot.take().expect("slot checked non-empty");
            r.stop.store(true, Ordering::SeqCst);
            // A datagram ends the loop's quiet one-second read; the filter drops it unread.
            if let Ok(poke) = UdpSocket::bind(("127.0.0.1", 0)) {
                let _ = poke.send_to(&[0], ("127.0.0.1", CONTROL_PORT));
            }
            // Join so the socket is closed before a re-pair rebinds. Bounded: the loop
            // ticks every 2 ms, plus ~100 ms farewell flush if a client was connected.
            let _ = r.thread.join();
            tracing::info!(
                port = CONTROL_PORT,
                "ENet control torn down — no paired clients remain"
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

/// [`rusty_enet::Socket`] that drops datagrams whose source IP is not the launch owner's.
///
/// Filtered here, before ENet allocates per-peer state, so an unauthenticated LAN peer
/// occupies no slot and holds no reassembly memory.
///
/// The launch is read live: no `/launch` → drop every datagram (nothing on this port is
/// legitimate yet; `accept_connect` agrees). With a launch, only the owner's IP passes.
///
/// ENet dispatches what a receive pass read only once `receive` reports none. So a pass's
/// first read waits up to `idle`, the loop's tick, and every read after a datagram is
/// non-blocking: the pass ends at the first empty read, not one `idle` later.
struct OwnerFilteredSocket {
    inner: UdpSocket,
    state: Arc<GsState>,
    /// The read timeout of a pass's first read: [`IDLE_TICK`] in service, [`QUIET_TICK`] with
    /// nothing owed.
    idle: Duration,
    /// The socket is non-blocking: this pass read a datagram.
    draining: bool,
}

impl OwnerFilteredSocket {
    fn new(inner: UdpSocket, state: Arc<GsState>, idle: Duration) -> OwnerFilteredSocket {
        OwnerFilteredSocket {
            inner,
            state,
            idle,
            draining: false,
        }
    }

    /// The next read's timeout.
    fn pace(&mut self, idle: Duration) -> std::io::Result<()> {
        if self.idle != idle {
            self.inner.set_read_timeout(Some(idle))?;
            self.idle = idle;
        }
        Ok(())
    }

    /// Non-blocking while a pass drains what is queued; blocking under `idle` otherwise.
    fn drain(&mut self, on: bool) -> std::io::Result<()> {
        if self.draining != on {
            self.inner.set_nonblocking(on)?;
            self.draining = on;
        }
        Ok(())
    }
}

impl rusty_enet::Socket for OwnerFilteredSocket {
    type Address = std::net::SocketAddr;
    type Error = std::io::Error;

    fn init(&mut self, opts: rusty_enet::SocketOptions) -> Result<(), std::io::Error> {
        rusty_enet::Socket::init(&mut self.inner, opts)?;
        // Blocking under the `idle` read timeout, re-asserted after the inner init sets
        // non-blocking. `receive` maps the timeout to the none rusty_enet expects.
        self.inner.set_nonblocking(false)?;
        self.draining = false;
        self.inner.set_read_timeout(Some(self.idle))
    }

    fn send(&mut self, address: Self::Address, buffer: &[u8]) -> Result<usize, std::io::Error> {
        rusty_enet::Socket::send(&mut self.inner, address, buffer)
    }

    fn receive(
        &mut self,
        buffer: &mut [u8; rusty_enet::MTU_MAX],
    ) -> Result<Option<(Self::Address, rusty_enet::PacketReceived)>, std::io::Error> {
        // A datagram, kept, dropped or lost (`is_dropped_datagram`), turns the reads after it
        // non-blocking; a return without one restores the `idle` wait, so the loop never spins.
        // Past `MAX_DROPS_PER_RECEIVE` drops it reports none, so ENet's ACK and timeout pass
        // runs. Timeout is `WouldBlock` on Unix and `TimedOut` on Windows; both mean empty.
        for _ in 0..MAX_DROPS_PER_RECEIVE {
            match rusty_enet::Socket::receive(&mut self.inner, buffer) {
                Ok(Some((addr, received))) => {
                    self.drain(true)?;
                    // Decide before rusty_enet allocates per-peer reassembly. No live
                    // launch → drop; launch with a known owner IP → keep only that IP.
                    let launch = *self.state.launch.lock().unwrap_or_else(|e| e.into_inner());
                    match launch.map(|s| s.peer_ip) {
                        None => continue,
                        Some(Some(ip)) if ip != addr.ip() => continue,
                        _ => return Ok(Some((addr, received))),
                    }
                }
                Ok(None) => break,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break
                }
                Err(e) if super::is_dropped_datagram(&e) => self.drain(true)?,
                Err(e) => {
                    self.drain(false)?;
                    return Err(e);
                }
            }
        }
        self.drain(false)?;
        Ok(None)
    }
}

/// Datagrams one [`OwnerFilteredSocket::receive`] reads and drops before it reports none.
/// ENet sends ACKs, checks timeouts and dispatches only once `receive` returns none, and a
/// flood from another host never leaves the read empty.
const MAX_DROPS_PER_RECEIVE: usize = 64;

/// The control loop's tick: the longest a receive pass waits for a datagram, and about the
/// longest the pumps (force-feedback answers, rumble, key repeat) wait between runs.
const IDLE_TICK: Duration = Duration::from_millis(2);

/// The tick while nothing is owed: no launch, no tracked peer, every ENet peer disconnected.
/// A connect datagram still ends the wait at once.
const QUIET_TICK: Duration = Duration::from_secs(1);

/// Admit a fresh ENet connect only behind a live `/launch` (Moonlight connects after
/// RTSP, so there is no legitimate connect without one). When both sides captured the
/// launching IP it must match, same bind as `rtsp::authorized_launch`. Free function so
/// tests exercise the same gate the session runs.
fn accept_connect(launch: Option<LaunchSession>, from: Option<IpAddr>) -> bool {
    match (launch.map(|l| l.peer_ip), from) {
        (None, _) => false,
        (Some(Some(want)), Some(got)) => want == got,
        // Address unknown on one side → launch-present only.
        _ => true,
    }
}

/// Largest control packet either side sends or accepts. Moonlight's control messages run to a
/// few hundred bytes; ENet's default is 32 MiB.
const MAX_CONTROL_PACKET: usize = 64 * 1024;

/// Most one peer may hold received but not yet dispatched, in what each queued command holds:
/// its payload, its structs and its fragment bitmap. ENet's default, 32 MiB, is pinned per peer
/// slot. A real sender keeps at most 64 KiB of reliable data in flight, which costs well under
/// this even in 40-byte messages.
const MAX_WAITING_DATA: usize = 4 * 1024 * 1024;

/// The control stream's ENet host: Moonlight's channel count, four peers, and the two caps
/// above in place of ENet's defaults. The session and the tests both build it here.
fn control_host<S: rusty_enet::Socket>(socket: S) -> Result<Host<S>> {
    // `Host::new` calls `init`, which installs the idle read timeout that paces the loop.
    let mut host = Host::new(
        socket,
        HostSettings {
            peer_limit: 4,
            // Moonlight uses CTRL_CHANNEL_COUNT (0x30) and sends gamepad on 0x10+n.
            // A smaller limit silently discards controller input.
            channel_limit: 0x30,
            ..Default::default()
        },
    )
    .map_err(|e| anyhow!("ENet host init: {e:?}"))?;
    host.set_maximum_packet_size(MAX_CONTROL_PACKET)
        .map_err(|e| anyhow!("cap the ENet packet size: {e:?}"))?;
    host.set_maximum_waiting_data(MAX_WAITING_DATA)
        .map_err(|e| anyhow!("cap the ENet waiting data: {e:?}"))?;
    Ok(host)
}

fn spawn(state: Arc<GsState>) -> Result<Running> {
    let socket = UdpSocket::bind(("0.0.0.0", CONTROL_PORT)).context("bind control UDP")?;
    let running = serve_on(socket, state)?;
    tracing::info!(port = CONTROL_PORT, "ENet control listening");
    Ok(running)
}

/// The control thread on `socket`, until its [`Running::stop`].
fn serve_on(socket: UdpSocket, state: Arc<GsState>) -> Result<Running> {
    let mut host = control_host(OwnerFilteredSocket::new(socket, state.clone(), IDLE_TICK))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_seen = stop.clone();
    let thread = std::thread::Builder::new()
        .name("punktfunk-control".into())
        .spawn(move || {
            crate::inject::raise_input_thread();
            // Keyboard/mouse goes to a host-lifetime injector thread, never inline: a slow
            // Wayland/libei/SendInput must not head-block ENet keepalive. The `inj_tx` clone
            // keeps `InjectorService` (non-Send compositor state) alive for this thread.
            let inj_tx = crate::inject::InjectorService::start().sender();
            let mut peer = ControlPeer::new();
            // Grant mask + deadline for the launch owner; `None` while no session is live.
            let mut access: Option<SessionAccess> = None;
            loop {
                // Last pairing removed while live: the host-side-end farewell, flushed so it
                // reaches the wire, then exit. Dropping `host` closes the socket.
                if stop_seen.load(Ordering::SeqCst) {
                    if peer.farewell(&mut host) {
                        let _ = host.socket_mut().pace(IDLE_TICK);
                        // ~100 ms (50 × 2 ms timeout) for ENet to emit termination and the
                        // disconnect handshake. Each empty receive already blocks 2 ms.
                        for _ in 0..50 {
                            while matches!(host.service(), Ok(Some(_))) {}
                        }
                    }
                    peer.reset(&inj_tx);
                    state.end_session("control stream stopped — last pairing removed");
                    tracing::info!(port = CONTROL_PORT, "control: stopped (no paired clients)");
                    return;
                }
                // A stolen display ends the whole session here; the host-side-ended arm
                // below then tells the client.
                state.end_if_preempted();
                tick_access(&mut access, &state, &mut peer, &inj_tx);
                peer.follow_desk(crate::inject::pads_play());
                peer.pads
                    .follow_pointer(filter_mask(&access));
                let quiet = peer.id.is_none()
                    && state
                        .launch
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_none()
                    && host
                        .peers()
                        .all(|p| p.state() == rusty_enet::PeerState::Disconnected);
                let _ = host
                    .socket_mut()
                    .pace(if quiet { QUIET_TICK } else { IDLE_TICK });
                // Events as they come, but a steady stream still yields to the pumps below once
                // a tick. What ENet holds back goes out first in the next pass.
                let pump_by = std::time::Instant::now() + IDLE_TICK;
                while std::time::Instant::now() < pump_by {
                    match host.service() {
                        Ok(Some(event)) => match event {
                            Event::Connect { peer: p, .. } => {
                                // Admit only the launch owner. The tracked peer's disconnect
                                // ends the session, so a refused peer is `disconnect_now` (no
                                // `Disconnect` event, slot freed this tick) — leaving it
                                // untracked would pin 32 MiB and one of four slots forever.
                                let launch = *state.launch.lock().unwrap_or_else(|e| e.into_inner());
                                let from = p.address().map(|a| a.ip());
                                if accept_connect(launch, from) {
                                    tracing::info!("control: client connected");
                                    peer.track(&state, p.id(), &inj_tx);
                                } else {
                                    tracing::warn!(
                                        ?from,
                                        "control: peer connected without a matching /launch — refusing"
                                    );
                                    p.disconnect_now(0);
                                }
                            }
                            Event::Disconnect { peer: p, .. } => {
                                // Only the tracked session peer. A probe, or the old peer's
                                // late timeout after a reconnect replaced it, must not end
                                // the live session or clobber its input state.
                                if peer.id != Some(p.id()) {
                                    tracing::debug!("control: non-session peer disconnected");
                                    continue;
                                }
                                tracing::info!("control: client disconnected");
                                peer.reset(&inj_tx);
                                // This stream is the session's liveness. Moonlight holds it
                                // for the whole stream; a quit or drop often sends no RTSP
                                // TEARDOWN / `/cancel`. UDP send only errors on ICMP, so
                                // without this end media would stream at a dead peer.
                                state.end_lost("control stream disconnected");
                            }
                            Event::Receive {
                                peer: p, packet, ..
                            } => {
                                // Honor only the tracked peer. The socket filter drops
                                // non-owners once a launch is recorded; this covers the
                                // window before the owner IP is captured.
                                if peer.id != Some(p.id()) {
                                    continue;
                                }

                                on_receive(
                                    &state,
                                    packet.data(),
                                    &mut peer,
                                    &inj_tx,
                                    filter_mask(&access),
                                );
                            }
                        },
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!(error = ?e, "control: service error");
                            break;
                        }
                    }
                }
                // Host-side end (`end_session` cleared `launch`): media going silent is not
                // a signal. Clearing the peer makes this fire once; the real `Disconnect`
                // then takes the non-session-peer branch.
                let ended = state
                    .launch
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_none();
                if ended && peer.farewell(&mut host) {
                    tracing::info!("control: the session ended — telling the client");
                    peer.reset(&inj_tx);
                }
                peer.pump_outbound(&mut host, &state, filter_mask(&access));
                peer.pump_repeat(&inj_tx, filter_mask(&access));
                // ENet handshake/keepalive/retransmit pacing is the receive pass's idle wait
                // above. Do not sleep on top of it.
            }
        })
        .context("spawn control thread")?;
    Ok(Running { stop, thread })
}

/// The mask the input filter judges each event against. With no session resolved it is full
/// control: input decrypts only under the `/launch` key, so that is the ≤2 ms before the next
/// tick's resolve, or a launch with no owner fingerprint.
fn filter_mask(access: &Option<SessionAccess>) -> u32 {
    access
        .as_ref()
        .map(|a| a.grants.load(Ordering::Relaxed))
        .unwrap_or(GRANT_ALL)
}

/// The live Moonlight row of the owner `fp_hex`. Asked each tick from PLAY until the stream
/// registers it, which is a few ticks.
fn moonlight_row(fp_hex: &str) -> Option<crate::session_status::SessionControls> {
    let row = crate::session_status::snapshot().into_iter().find(|s| {
        s.plane == Plane::Gamestream && crate::session_status::is_client(&s.client, fp_hex)
    })?;
    crate::session_status::controls(row.id)
}

/// Each 2 ms tick: resolve on a new owner, fold a console edit (watch poll), and cut the
/// session the tick the deadline passes or, within [`LOCK_EVERY`], once the owner's profile
/// stops opening for its device. Events read the mask this leaves.
fn tick_access(
    access: &mut Option<SessionAccess>,
    state: &GsState,
    peer: &mut ControlPeer,
    inj_tx: &InputSender,
) {
    let owner_fp = state
        .launch
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .and_then(|s| s.owner_fp);
    let Some(fp) = owner_fp else {
        *access = None;
        return;
    };
    let fp_hex = hex::encode(fp);
    if access.as_ref().is_none_or(|a| a.fp_hex != fp_hex) {
        *access = Some(SessionAccess::resolve(state.access.get(), fp_hex));
    } else if let Some(a) = access.as_mut() {
        let lost = a.poll();
        if lost != 0 {
            peer.withdraw(lost, inj_tx);
        }
    }
    if let Some(a) = access.as_mut() {
        a.follow_row(state.streaming.load(Ordering::SeqCst));
        peer.pads.follow_feed(a.row.as_ref().map(|row| &row.pads));
        a.ask_lock(state);
    }
    if let Some(a) = access
        .as_ref()
        .filter(|a| a.locked_out || a.state.run_out(crate::clock::unix_secs()))
    {
        // Expiry ends the session as a decision, not a network drop. `quit_session`
        // clears `launch`; the host-side-ended arm then sends TERMINATION + disconnect
        // (GameStream has no AccessUpdate).
        let why = if a.locked_out {
            "the owner's profile no longer opens for this device"
        } else if a.state.revoked {
            "gamestream access record removed"
        } else {
            "gamestream access expired"
        };
        tracing::info!(reason = why, "gamestream: ending the session");
        let operator = crate::events::SessionEndReason::StoppedByOperator;
        crate::session_status::end_on(crate::events::Plane::Gamestream, operator);
        state.quit_session(why);
        *access = None;
    }
}

/// Whose pads the launch owner's are, as the native plane keys them: its certificate, and the
/// player number the operator picked for that device. An owner with no certificate is nobody.
fn pad_identity(state: &GsState) -> PadIdentity {
    let launch = *state.launch.lock().unwrap_or_else(|e| e.into_inner());
    let fp_hex = launch.and_then(|l| l.owner_fp).map(hex::encode);
    let picked = (fp_hex.as_deref()).and_then(|fp| state.access.get()?.pad_slot_of(fp));
    PadIdentity::new(fp_hex.as_deref(), picked)
}

/// The connected control peer and everything scoped to it. [`ControlPeer::reset`] ends it;
/// `host_seq` and `last_key` outlive it.
struct ControlPeer {
    id: Option<PeerID>,
    /// GCM nonce scheme, locked on the first packet that authenticates.
    scheme: Option<Scheme>,
    /// Consecutive decrypt failures; throttles the warn so a junk flood stays bounded.
    decrypt_fails: u64,
    /// What the client last heard over HDR-mode (0x010e). A client starts in SDR.
    hdr_signalled: Option<HdrMeta>,
    pads: SessionPads,
    /// SS_PEN/SS_TOUCH → tablet / wire touch. Clients send these only after seeing
    /// `SS_FF_PEN_TOUCH_EVENTS` (rtsp.rs).
    pointer: super::pen::GsPointer,
    /// The injector outlives the peer: whatever it still holds is released when it goes.
    held: crate::inject::held::HeldInput,
    /// This peer's end flag, on every event it queues. [`ControlPeer::reset`] sets it and puts
    /// a fresh one in its place, so the injector drops what an ended peer queued, all but its
    /// releases.
    ended: Arc<AtomicBool>,
    /// Windows auto-repeat for the last held key; the tick injects what falls due.
    repeat: super::input::KeyRepeat,
    drops: GrantDrops,
    /// The client's last pad mask: the pads a rest or a withdrawn GAMEPAD grant reaches.
    pads_active: u16,
    /// Whether the pads play: false on macOS while another login session holds the console.
    desk: bool,
    /// Wire pads owed a rumble stop, sent with the next outbound pump.
    rumble_stop: u16,
    /// One host→client seq for every outbound message (rumble, HDR, termination). The GCM
    /// nonce is derived from it; a per-type counter would reuse (key, nonce) pairs.
    host_seq: u32,
    /// Last live GCM key. Ending a session clears `launch` (where the key lives), so without
    /// this copy the termination that must go out because it ended cannot seal.
    last_key: Option<[u8; 16]>,
}

impl ControlPeer {
    fn new() -> ControlPeer {
        ControlPeer {
            id: None,
            scheme: None,
            decrypt_fails: 0,
            hdr_signalled: None,
            pads: SessionPads::new(),
            pointer: super::pen::GsPointer::new(),
            held: Default::default(),
            ended: Arc::new(AtomicBool::new(false)),
            repeat: super::input::KeyRepeat::for_this_host(),
            drops: GrantDrops::new(Plane::Gamestream),
            pads_active: 0,
            desk: true,
            rumble_stop: 0,
            host_seq: 0,
            last_key: None,
        }
    }

    /// A grant withdrawn mid-session: let go of what it covered, or a key, button, stick or
    /// pen stays down until the peer resets (the native plane's `on_grants` and stroke timeout
    /// do this there). Keys, buttons and touches release through the injector and the pen on
    /// its tablet. The pads come to rest, since a device lingers for the unplug grace, then
    /// unplug, and their motors stop on the client. One that buddies play stays, at rest, for
    /// them ([`PadRouter::keep`]). What each arrival said stays: the client sends it once, and
    /// the pad's next state under a new grant builds it again.
    fn withdraw(&mut self, lost: u32, inj_tx: &InputSender) {
        let keys = lost & GRANT_KEYBOARD != 0;
        let pointer = lost & GRANT_POINTER != 0;
        for ev in self.held.release_classes(keys, pointer) {
            let _ = inj_tx.send(Queued::of_session(ev, &self.ended));
        }
        if keys {
            self.repeat = super::input::KeyRepeat::for_this_host();
        }
        if pointer {
            self.pointer.release();
        }
        if lost & GRANT_GAMEPAD != 0 {
            self.rest_pads();
            self.rumble_stop |= std::mem::take(&mut self.pads_active);
            for wire in 0..MAX_PADS {
                if !self.pads.router.keep(wire) {
                    self.pads.unplug(wire);
                }
            }
        }
    }

    /// Every pad back to rest in place, on the mask the client last sent, touch and motion
    /// included. That mask may name a pad with no device yet: none is built only to rest.
    fn rest_pads(&mut self) {
        for wire in (0..MAX_PADS).filter(|i| self.pads_active & (1 << i) != 0) {
            if self.pads.router.owner[wire].is_none() {
                continue;
            }
            self.pads.handle(&GamepadEvent::State(GamepadFrame {
                index: wire as i16,
                active_mask: self.pads_active,
                buttons: 0,
                left_trigger: 0,
                right_trigger: 0,
                ls_x: 0,
                ls_y: 0,
                rs_x: 0,
                rs_y: 0,
            }));
        }
        self.pads.rest();
    }

    /// Follows whether the pads play ([`crate::inject::pads_play`]). Off the console
    /// the pads rest in place, the client's rumble stops, and nothing a game writes goes back.
    /// Back on the console the next packet plays, and so does a rumble the game still holds
    /// ([`SessionPads::rest`]).
    fn follow_desk(&mut self, desk: bool) {
        if desk == self.desk {
            return;
        }
        self.desk = desk;
        if desk {
            tracing::info!("gamestream: pads play, this login session holds the console again");
            self.pads.rest();
            return;
        }
        tracing::info!("gamestream: pads at rest while another login session holds the console");
        self.rest_pads();
        self.rumble_stop |= self.pads_active;
    }

    /// Inject the held key's repeat when it falls due, under the same grant as the key.
    fn pump_repeat(&mut self, inj_tx: &InputSender, grants: u32) {
        if let Some(ev) = self.repeat.due(std::time::Instant::now()) {
            if self.drops.permitted(grants, classify(ev.kind)) {
                let _ = inj_tx.send(Queued::of_session(ev, &self.ended));
            }
        }
    }

    /// Make `id` the session's peer, its pads under the launch owner's player number and the
    /// controller its game names, if it names one. A reconnect that replaces a tracked peer
    /// releases what that peer held: its late Disconnect is ignored, so nothing else would.
    fn track(&mut self, state: &GsState, id: PeerID, inj_tx: &InputSender) {
        if self.id == Some(id) {
            return;
        }
        if self.id.is_some() {
            self.reset(inj_tx);
        }
        let launch = *state.launch.lock().unwrap_or_else(|e| e.into_inner());
        let named = launch.map(|l| l.gamepad).unwrap_or_default();
        let slots = PadSlotMap::new(pad_identity(state));
        self.pads.begin(slots, SessionKind::of_game(named));
        self.id = Some(id);
    }

    fn next_seq(&mut self) -> u32 {
        let seq = self.host_seq;
        self.host_seq = seq.wrapping_add(1);
        seq
    }

    /// Forget the peer: end what it queued and the injector has not reached, drop its pads and
    /// tablet (destroying the uinput pen releases a held tool or tip kernel-side), release what
    /// the injector still holds, log the drop totals. The next peer gets a fresh end flag.
    fn reset(&mut self, inj_tx: &InputSender) {
        self.ended.store(true, Ordering::SeqCst);
        self.ended = Arc::new(AtomicBool::new(false));
        self.id = None;
        self.scheme = None;
        self.decrypt_fails = 0;
        self.hdr_signalled = None;
        self.pads = SessionPads::new();
        self.pads_active = 0;
        self.rumble_stop = 0;
        self.pointer = super::pen::GsPointer::new();
        self.repeat = super::input::KeyRepeat::for_this_host();
        for ev in self.held.release() {
            let _ = inj_tx.send(Queued::of_session(ev, &self.ended));
        }
        if let Some(totals) =
            std::mem::replace(&mut self.drops, GrantDrops::new(Plane::Gamestream)).summary()
        {
            tracing::info!(drops = %totals, "gamestream: access-grant drop totals for the session");
        }
    }

    /// TERMINATION, then `disconnect_later`, which flushes it first: a bare disconnect reads
    /// as `-1` on the client. Sealed only once the scheme is known; otherwise the disconnect
    /// goes alone rather than a packet the client cannot read. `false` with no peer.
    fn farewell<S: rusty_enet::Socket>(&mut self, host: &mut Host<S>) -> bool {
        let Some(pid) = self.id else {
            return false;
        };
        if let (Some(scheme), Some(key)) = (self.scheme, self.last_key) {
            let seq = self.next_seq();
            let wire = encrypt_control(&key, &scheme, seq, &termination_plaintext());
            if let Err(e) = host.peer_mut(pid).send(0, &Packet::reliable(&wire[..])) {
                tracing::warn!(error = ?e, "control: termination send failed");
            }
        }
        host.peer_mut(pid).disconnect_later(0);
        true
    }

    /// Pump force-feedback every tick (games block in EVIOCSFF until answered) and send the
    /// HDR-mode cue ahead of rumble, then any rumble stops owed since the pads came to rest
    /// ([`Self::follow_desk`]) or unplugged ([`Self::withdraw`]), and what `grants` changes
    /// about the motion it is asked for ([`SessionPads::ask_motion`]). Legacy GCM nonces have
    /// no direction byte, so `host_seq` and the client's seq share (key, nonce) space; V2
    /// separates them with `iv[10..12]`. Do not invent a per-type counter to "fix" it.
    fn pump_outbound<S: rusty_enet::Socket>(
        &mut self,
        host: &mut Host<S>,
        state: &GsState,
        grants: u32,
    ) {
        let (Some(pid), Some(scheme)) = (self.id, self.scheme) else {
            // No client/scheme yet: still answer FF uploads so games do not block.
            self.pads.pump(false);
            return;
        };
        let key = state
            .launch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|s| s.gcm_key);
        let Some(key) = key else {
            return;
        };
        self.last_key = Some(key);
        let mut owed: Vec<Vec<u8>> = Vec::new();
        // HDR-mode (0x010e / `IDX_HDR_MODE`) follows the frames the video thread encodes,
        // off again when they turn SDR. Stock Moonlight switches the TV only on this cue.
        let encoded_hdr = *state.video_hdr.lock().unwrap_or_else(|e| e.into_inner());
        if encoded_hdr != self.hdr_signalled {
            let meta = encoded_hdr.or(self.hdr_signalled).unwrap_or_default();
            owed.push(hdr_mode_plaintext(encoded_hdr.is_some(), &meta));
            tracing::info!(
                on = encoded_hdr.is_some(),
                "control: signaled HDR mode to client (0x010e)"
            );
            self.hdr_signalled = encoded_hdr;
        }
        owed.extend(self.pads.pump(self.desk));
        // The stops owed since the pads came to rest or unplugged. Taken past both early
        // returns, so each one is sealed.
        let stop = std::mem::take(&mut self.rumble_stop);
        for index in (0..MAX_PADS as u16).filter(|i| stop & (1 << i) != 0) {
            owed.extend(self.pads.still(index));
        }
        let playing = self.desk && grants & GRANT_GAMEPAD != 0;
        owed.extend(self.pads.ask_motion(playing));
        for pt in owed {
            let wire = encrypt_control(&key, &scheme, self.next_seq(), &pt);
            if let Err(e) = host.peer_mut(pid).send(0, &Packet::reliable(&wire[..])) {
                tracing::warn!(error = ?e, "control send failed");
            }
        }
    }

    /// Open one encrypted control packet, locking the GCM scheme on the first that
    /// authenticates. A packet without the encrypted header is dropped before GCM and is not
    /// a decrypt failure; one no scheme opens counts, warned at 1, 2, 4, … so a junk flood
    /// stays bounded.
    fn open(&mut self, key: &[u8; 16], d: &[u8]) -> Option<Vec<u8>> {
        // Encrypted control packets begin with u16 LE encType = 0x0001 and an 8-byte header.
        if d.len() < 8 || d[0] != 0x01 || d[1] != 0x00 {
            return None;
        }
        match decrypt_control(key, d, &self.scheme) {
            Some((scheme, pt)) => {
                if self.scheme.is_none() {
                    tracing::info!(?scheme, "control: GCM scheme locked in");
                }
                self.scheme = Some(scheme);
                self.decrypt_fails = 0;
                Some(pt)
            }
            None => {
                self.decrypt_fails += 1;
                if self.decrypt_fails.is_power_of_two() {
                    tracing::warn!(
                        len = d.len(),
                        fails = self.decrypt_fails,
                        "control: GCM decrypt failed"
                    );
                }
                None
            }
        }
    }

    /// Inject one input plaintext under the grant mask, each class one mask test: gamepad to
    /// this session's pads, pen/touch through the pointer, keys and mouse to the injector.
    /// Keys, mouse, touch, pen and a pad's arrival lift the suspend veto whether or not they are
    /// granted. A pad's state lifts it only where it plays and moves the pad
    /// ([`SessionPads::moves`]), since a client repeats the state of a pad nobody touches; a
    /// finger on its touchpad lifts it where the pad plays; motion and a keepalive lift nothing. While the pads rest off the console a pad packet only removes
    /// pads: its mask goes through on a frame at rest. What an arrival says its pad is holds
    /// whether or not the pad may play yet. Keys and mouse carry this peer's end flag.
    fn inject(&mut self, state: &GsState, pt: &[u8], inj_tx: &InputSender, grants: u32) {
        // A client sends an arrival once, so it is kept before the checks that may drop it.
        if let Some(declared) = gamepad::decode_arrival(pt) {
            crate::sleep_inhibit::note_input();
            self.pads.declare(declared);
        }
        // Gate gamepad before the manager sees it: without GAMEPAD the creating event never
        // arrives, so no uinput node and no pad-audio streamer.
        if let Some(gp) = gamepad::decode(pt) {
            if !self.desk {
                if let GamepadEvent::State(f) = &gp {
                    if f.active_mask != self.pads_active && f.active_mask & !self.pads_active == 0 {
                        self.pads_active = f.active_mask;
                        self.pads.handle(&GamepadEvent::State(GamepadFrame {
                            index: f.index,
                            active_mask: f.active_mask,
                            ..Default::default()
                        }));
                    }
                }
                return;
            }
            if self.drops.permitted(grants, GrantClass::Gamepad) {
                state.counters.input_rich.fetch_add(1, Ordering::Relaxed);
                if let GamepadEvent::State(f) = &gp {
                    if self.pads.moves(f) {
                        crate::sleep_inhibit::note_input();
                    }
                    self.pads_active = f.active_mask;
                }
                if let Some((wire, true)) = subject(&gp) {
                    self.pads.router.resume(wire);
                }
                self.pads.follow_pointer(grants);
                self.pads.handle(&gp);
            }
            return;
        }
        if let Some(touch) = gamepad::decode_touch(pt) {
            if self.desk && self.drops.permitted(grants, GrantClass::Gamepad) {
                crate::sleep_inhibit::note_input();
                state.counters.input_rich.fetch_add(1, Ordering::Relaxed);
                self.pads.touch(&touch);
            }
            return;
        }
        if let Some(motion) = gamepad::decode_motion(pt) {
            if self.desk && self.drops.permitted(grants, GrantClass::Gamepad) {
                state.counters.input_rich.fetch_add(1, Ordering::Relaxed);
                self.pads.motion(&motion);
            }
            return;
        }
        if let Some(p) = super::input::decode_pointer(pt) {
            crate::sleep_inhibit::note_input();
            if self.drops.permitted(grants, GrantClass::Pointer) {
                state.counters.input_rich.fetch_add(1, Ordering::Relaxed);
                let (held, ended) = (&mut self.held, &self.ended);
                self.pointer.apply(&p, |ev| {
                    held.note(&ev);
                    let _ = inj_tx.send(Queued::of_session(ev, ended));
                });
            }
            return;
        }
        if super::input::is_pointer_magic(pt) {
            warn_malformed_pointer(pt);
            return;
        }
        let events = super::input::decode(pt);
        if events.is_empty() {
            return; // keepalive / QoS / unhandled input kind
        }
        crate::sleep_inhibit::note_input();
        // One mask test, then the injector thread. A closed channel means the injector
        // died at startup; input is lossy, so drop silently.
        for ev in events {
            if self.drops.permitted(grants, classify(ev.kind)) {
                state.counters.input_events.fetch_add(1, Ordering::Relaxed);
                self.held.note(&ev);
                self.repeat.note(&ev, std::time::Instant::now());
                let _ = inj_tx.send(Queued::of_session(ev, &self.ended));
            }
        }
    }
}

/// One control packet: open it under the session key, then either a loss-recovery
/// request for the video thread or input under the grant mask. Nothing before `/launch`.
fn on_receive(
    state: &GsState,
    d: &[u8],
    peer: &mut ControlPeer,
    inj_tx: &InputSender,
    grants: u32,
) {
    let Some(key) = state
        .launch
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|s| s.gcm_key)
    else {
        return;
    };
    let Some(pt) = peer.open(&key, d) else {
        return;
    };
    match ControlMsg::parse(&pt) {
        ControlMsg::Input => peer.inject(state, &pt, inj_tx, grants),
        msg => note_loss_recovery(state, msg),
    }
}

/// Apply a loss-recovery request to what the video thread drains: `rfi_range`,
/// `force_idr`, the loss counters. An RFI or keyframe ask also pokes the video thread's
/// wait, which then ends unless a tick carried an ask less than a poke window ago
/// (`send_pacing::ASK_EVERY`).
fn note_loss_recovery(state: &GsState, msg: ControlMsg) {
    match msg {
        ControlMsg::InvalidateFrames(first, last) => {
            // Merged with a range the video thread has not drained yet: each lost frame
            // must stay invalid. Too wide a merge becomes a keyframe there.
            let mut slot = state.rfi_range.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(match *slot {
                Some((pf, pl)) => (pf.min(first), pl.max(last)),
                None => (first, last),
            });
            drop(slot);
            crate::capture::fire_poke(&state.video_poke);
            tracing::debug!(first, last, "control: RFI request → invalidate ref frames");
        }
        ControlMsg::Keyframe(ty) => {
            state
                .force_idr
                .store(true, std::sync::atomic::Ordering::SeqCst);
            crate::capture::fire_poke(&state.video_poke);
            tracing::debug!(ty = %format_args!("{ty:#06x}"), "control: keyframe request");
        }
        ControlMsg::LossStats {
            lost,
            window_ms,
            last_good,
        } => {
            state
                .loss_stats
                .lost
                .fetch_add(lost, std::sync::atomic::Ordering::Relaxed);
            state
                .loss_stats
                .reports
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if lost > 0 {
                tracing::debug!(lost, window_ms, last_good, "control: client loss report");
            }
        }
        ControlMsg::FecLoss(lost) => {
            state
                .loss_stats
                .lost
                .fetch_add(lost, std::sync::atomic::Ordering::Relaxed);
            state
                .loss_stats
                .reports
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if lost > 0 {
                tracing::debug!(lost, "control: frame lost past FEC");
            }
        }
        ControlMsg::Ignored | ControlMsg::Input => {}
    }
}

/// Pointer magic whose body did not parse: a layout mismatch. The first few payloads go
/// out in hex so the log alone diagnoses it.
fn warn_malformed_pointer(pt: &[u8]) {
    static HEX_DUMPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if HEX_DUMPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 5 {
        let hex: String = pt.iter().map(|b| format!("{b:02x}")).collect();
        tracing::warn!(
            len = pt.len(),
            bytes = %hex,
            "gamestream: malformed SS_TOUCH/SS_PEN packet (unexpected layout)"
        );
    } else {
        tracing::warn!(
            len = pt.len(),
            "gamestream: malformed SS_TOUCH/SS_PEN packet (unexpected layout)"
        );
    }
}

/// Moonlight `SS_HDR_METADATA`: 26 bytes, little-endian (`BYTE_ORDER_LITTLE`).
/// Primaries are R, G, B on the wire; [`HdrMeta`]/ST.2086 stores G, B, R. Luminance:
/// `maxDisplayLuminance`/`maxFullFrameLuminance` in whole nits, `minDisplayLuminance`
/// in 1/10000-nit; content light levels already nits. No separate full-frame value, so
/// it mirrors the mastering peak.
fn ss_hdr_metadata(m: &HdrMeta) -> [u8; 26] {
    let max_display_nits = (m.max_display_mastering_luminance / 10_000).min(u16::MAX as u32) as u16;
    let min_display = m.min_display_mastering_luminance.min(u16::MAX as u32) as u16;
    let mut b = [0u8; 26];
    let mut o = 0;
    let mut put = |v: u16| {
        b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        o += 2;
    };
    // displayPrimaries[3] in R, G, B order (HdrMeta is G, B, R).
    for p in [
        m.display_primaries[2],
        m.display_primaries[0],
        m.display_primaries[1],
    ] {
        put(p[0]);
        put(p[1]);
    }
    put(m.white_point[0]);
    put(m.white_point[1]);
    put(max_display_nits); // maxDisplayLuminance (nits)
    put(min_display); // minDisplayLuminance (1/10000 nit)
    put(m.max_cll); // maxContentLightLevel (nits)
    put(m.max_fall); // maxFrameAverageLightLevel (nits)
    put(max_display_nits); // maxFullFrameLuminance (nits) — no separate value; mirror the peak
    debug_assert_eq!(o, 26);
    b
}

/// Host→client HDR-mode plaintext (`0x010e` / `IDX_HDR_MODE`):
/// `[u16 type][u16 length][u8 enabled][SS_HDR_METADATA]`, LE, `length` = enable + metadata.
/// Moonlight flips HDR picture mode on `enabled != 0`. We advertise Sunshine, so the
/// client (`IS_SUNSHINE()`) reads the full 26-byte metadata block.
fn hdr_mode_plaintext(enabled: bool, m: &HdrMeta) -> Vec<u8> {
    let meta = ss_hdr_metadata(m);
    let mut pt = Vec::with_capacity(4 + 1 + meta.len());
    pt.extend_from_slice(&0x010eu16.to_le_bytes());
    pt.extend_from_slice(&((1 + meta.len()) as u16).to_le_bytes()); // length = enable + metadata
    pt.push(enabled as u8);
    pt.extend_from_slice(&meta);
    pt
}

/// Host→client TERMINATION: the session ended on purpose. Without it, media going
/// silent looks like the host fell over (frozen last frame, or `-1` after disconnect).
///
/// Type `0x0109` from `packetTypesGen7Enc[IDX_TERMINATION]`. The client picks that table
/// iff `APP_VERSION_AT_LEAST(7, 1, 431)`, which [`super::APP_VERSION`] meets. Do not derive
/// the type from `NonceKind`: a client on the encrypted table ignores the plain table's
/// `0x0100`. Pin: moonlight-common-c `ControlStream.c`.
///
/// Payload is a big-endian `u32` (extended ≥6-byte branch; the short branch is LE `u16`).
/// `0x80030023` is `NVST_DISCONN_SERVER_TERMINATED_CLOSED` → `ML_ERROR_GRACEFUL_TERMINATION`
/// once a frame has been seen.
fn termination_plaintext() -> Vec<u8> {
    /// `packetTypesGen7Enc[IDX_TERMINATION]` — see the version gate above.
    const TERMINATION: u16 = 0x0109;
    /// `NVST_DISCONN_SERVER_TERMINATED_CLOSED` — a deliberate, graceful host-side end.
    const GRACEFUL: u32 = 0x8003_0023;
    let mut pt = Vec::with_capacity(8);
    pt.extend_from_slice(&TERMINATION.to_le_bytes());
    pt.extend_from_slice(&4u16.to_le_bytes()); // length = the reason that follows
    pt.extend_from_slice(&GRACEFUL.to_be_bytes()); // big-endian: the extended branch
    pt
}

#[cfg(test)]
mod tests {
    use super::super::control_wire::tests::{fec, loss, msg, rfi};
    use super::super::control_wire::{seal_control, Aad, NonceKind};
    use crate::inject::fake_pads::Buzzing;
    use punktfunk_core::quic::HidOutput;

    fn launched(peer_ip: Option<std::net::IpAddr>) -> Option<super::LaunchSession> {
        Some(super::LaunchSession {
            gcm_key: [0; 16],
            rikeyid: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            appid: 1,
            host_audio: false,
            peer_ip,
            owner_fp: None,
            gamepad: Default::default(),
        })
    }

    /// 47999 is open the idle life of a paired host: refuse connects with no `/launch`
    /// (they would squat one of four slots), and admit only the owner's IP. Unknown
    /// address on either side → launch-present-only, like `rtsp::authorized_launch`.
    #[test]
    fn connects_are_admitted_only_behind_a_matching_launch() {
        let owner: std::net::IpAddr = "192.168.1.20".parse().unwrap();
        let other: std::net::IpAddr = "192.168.1.99".parse().unwrap();
        assert!(!super::accept_connect(None, Some(owner)));
        assert!(!super::accept_connect(None, None));
        assert!(super::accept_connect(launched(Some(owner)), Some(owner)));
        assert!(!super::accept_connect(launched(Some(owner)), Some(other)));
        // Address unknown on one side → launch-present only.
        assert!(super::accept_connect(launched(Some(owner)), None));
        assert!(super::accept_connect(launched(None), Some(other)));
    }

    /// A flood of non-owner datagrams makes `receive` report none after the drop cap, so ENet's
    /// ACK and timeout pass runs; the datagrams behind the cap are read by the next call.
    #[test]
    fn a_non_owner_flood_does_not_hold_receive() {
        use rusty_enet::Socket;
        let state = super::super::test_state();
        let (mut sock, to) = filtered(&state, std::time::Duration::from_millis(500));
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let other: std::net::IpAddr = "10.9.9.9".parse().unwrap();
        *state.launch.lock().unwrap() = launched(Some(other));
        for _ in 0..super::MAX_DROPS_PER_RECEIVE + 5 {
            sender.send_to(&[1], to).unwrap();
        }
        let mut buf = [0u8; rusty_enet::MTU_MAX];
        assert!(sock.receive(&mut buf).unwrap().is_none());
        *state.launch.lock().unwrap() = launched(Some(sender.local_addr().unwrap().ip()));
        assert!(
            sock.receive(&mut buf).unwrap().is_some(),
            "the datagrams behind the cap stay queued for the owner"
        );
    }

    /// A filtered socket on loopback, initialised as `Host::new` does, whose first read of a
    /// pass waits `idle`.
    fn filtered(
        state: &std::sync::Arc<crate::gamestream::GsState>,
        idle: std::time::Duration,
    ) -> (super::OwnerFilteredSocket, std::net::SocketAddr) {
        use rusty_enet::Socket;
        let inner = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = inner.local_addr().unwrap();
        let mut sock = super::OwnerFilteredSocket::new(inner, state.clone(), idle);
        sock.init(rusty_enet::SocketOptions {
            receive_buffer: 0,
            send_buffer: 0,
        })
        .unwrap();
        (sock, to)
    }

    /// The read after a datagram never waits, since ENet dispatches that datagram only once a
    /// read comes back empty. The next pass's first read waits the idle timeout again.
    #[test]
    fn the_read_after_a_datagram_does_not_wait() {
        use rusty_enet::Socket;
        let idle = std::time::Duration::from_millis(500);
        let state = launched_state();
        let (mut sock, to) = filtered(&state, idle);
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.send_to(&[1], to).unwrap();
        let mut buf = [0u8; rusty_enet::MTU_MAX];
        assert!(sock.receive(&mut buf).unwrap().is_some());
        let drained = std::time::Instant::now();
        assert!(sock.receive(&mut buf).unwrap().is_none());
        assert!(
            drained.elapsed() < idle / 2,
            "the pass ends at the first empty read"
        );
        let waited = std::time::Instant::now();
        assert!(sock.receive(&mut buf).unwrap().is_none());
        assert!(waited.elapsed() >= idle / 2, "an idle pass waits");
    }

    /// Through a real ENet pair: a packet's `Event::Receive` leaves the pass that read it, not
    /// one idle timeout later.
    #[test]
    fn an_enet_packet_is_dispatched_without_the_idle_wait() {
        use rusty_enet::{Event, Host, HostSettings, Packet};
        use std::time::{Duration, Instant};
        let idle = Duration::from_millis(500);
        let (sock, to) = filtered(&launched_state(), idle);
        let (tx, rx) = channel();
        let server = std::thread::spawn(move || {
            let mut host = Host::new(sock, HostSettings::default()).unwrap();
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end {
                if let Ok(Some(Event::Receive { .. })) = host.service() {
                    let _ = tx.send(Instant::now());
                    return;
                }
            }
        });
        let client_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut client = Host::new(client_sock, HostSettings::default()).unwrap();
        let id = client.connect(to, 1, 0).unwrap().id();
        let end = Instant::now() + Duration::from_secs(20);
        while !matches!(client.service(), Ok(Some(Event::Connect { .. }))) {
            assert!(Instant::now() < end, "the client connects");
            std::thread::sleep(Duration::from_millis(1));
        }
        let sent = Instant::now();
        client
            .peer_mut(id)
            .send(0, &Packet::reliable(&[1, 2, 3][..]))
            .unwrap();
        client.flush();
        let got = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the host receives the packet");
        assert!(
            got.duration_since(sent) < idle / 2,
            "dispatched {:?} after the send",
            got.duration_since(sent)
        );
        server.join().unwrap();
    }

    /// The session's own host: a control-sized packet arrives, and one past
    /// `MAX_CONTROL_PACKET` is never reassembled or dispatched.
    #[test]
    fn the_control_host_drops_a_packet_over_its_cap() {
        use rusty_enet::{Event, Host, HostSettings, Packet};
        use std::time::{Duration, Instant};
        let (sock, to) = filtered(&launched_state(), Duration::from_millis(2));
        let (tx, rx) = channel();
        let server = std::thread::spawn(move || {
            let mut host = super::control_host(sock).unwrap();
            assert_eq!(host.maximum_packet_size(), super::MAX_CONTROL_PACKET);
            assert_eq!(host.maximum_waiting_data(), super::MAX_WAITING_DATA);
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end {
                if let Ok(Some(Event::Receive { packet, .. })) = host.service() {
                    let _ = tx.send(packet.data().len());
                }
            }
        });
        let client_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut client = Host::new(client_sock, HostSettings::default()).unwrap();
        let id = client.connect(to, 1, 0).unwrap().id();
        let end = Instant::now() + Duration::from_secs(20);
        while !matches!(client.service(), Ok(Some(Event::Connect { .. }))) {
            assert!(Instant::now() < end, "the client connects");
            std::thread::sleep(Duration::from_millis(1));
        }
        let small = [7u8; 200];
        let over = vec![0u8; super::MAX_CONTROL_PACKET + 1];
        client
            .peer_mut(id)
            .send(0, &Packet::reliable(&small[..]))
            .unwrap();
        client
            .peer_mut(id)
            .send(0, &Packet::reliable(&over[..]))
            .unwrap();
        // Keep servicing the client: the fragments go out, and go out again unacknowledged.
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            let _ = client.service();
            got.extend(rx.try_iter());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            got,
            vec![200],
            "only the control-sized packet is dispatched"
        );
        server.join().unwrap();
    }

    /// A datagram larger than the receive buffer, which Windows fails the read on, costs that
    /// datagram only: the owner's next one still arrives.
    #[test]
    fn an_oversize_datagram_does_not_fail_receive() {
        use rusty_enet::{PacketReceived, Socket};
        let (mut sock, to) = filtered(&launched_state(), std::time::Duration::from_millis(50));
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.send_to(&[0u8; 5000], to).unwrap();
        sender.send_to(&[1u8; 3], to).unwrap();
        let mut buf = [0u8; rusty_enet::MTU_MAX];
        let small = (0..3).any(|_| {
            matches!(
                sock.receive(&mut buf).unwrap(),
                Some((_, PacketReceived::Complete(3)))
            )
        });
        assert!(small, "the owner's small datagram arrives");
    }

    /// The session's `control_host` and a stock ENet client, connected on loopback with two
    /// channels. Tests write their own commands behind the client's header on channel 1, which
    /// the client never uses.
    struct EnetPair {
        host: rusty_enet::Host<std::net::UdpSocket>,
        client: rusty_enet::Host<std::net::UdpSocket>,
        /// The client as the host sees it.
        peer: rusty_enet::PeerID,
        /// The host as the client sees it.
        client_peer: rusty_enet::PeerID,
        to: std::net::SocketAddr,
    }

    impl EnetPair {
        fn new() -> EnetPair {
            use rusty_enet::{Event, Host, HostSettings};
            use std::time::{Duration, Instant};
            let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let to = sock.local_addr().unwrap();
            let mut host = super::control_host(sock).unwrap();
            let client_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut client = Host::new(client_sock, HostSettings::default()).unwrap();
            let client_peer = client.connect(to, 2, 0).unwrap().id();
            let (mut peer, mut up) = (None, false);
            let end = Instant::now() + Duration::from_secs(20);
            while peer.is_none() || !up {
                assert!(Instant::now() < end, "the client connects");
                if let Ok(Some(Event::Connect { peer: p, .. })) = host.service() {
                    peer = Some(p.id());
                }
                up |= matches!(client.service(), Ok(Some(Event::Connect { .. })));
                std::thread::sleep(Duration::from_millis(1));
            }
            EnetPair {
                host,
                client,
                peer: peer.unwrap(),
                client_peer,
                to,
            }
        }

        /// One datagram of `commands` behind the client's peer id and session. It carries no
        /// sent time, so the host acknowledges none of them.
        fn send_raw(&mut self, commands: &[u8]) {
            let client = format!("{:?}", self.client.peer(self.client_peer));
            let id = debug_field(&client, "outgoingPeerID") as u16;
            let session = debug_field(&client, "outgoingSessionID") as u16;
            let mut datagram = (id | ((session & 3) << 12)).to_be_bytes().to_vec();
            datagram.extend_from_slice(commands);
            self.client.socket().send_to(&datagram, self.to).unwrap();
        }

        /// Lets the host read what reached its socket. A burst of raw datagrams can otherwise
        /// overflow the receive buffer, which is small on Windows, and nothing resends them.
        fn read_pending(&mut self) {
            while let Ok(Some(event)) = self.host.service() {
                let dispatched = matches!(event, rusty_enet::Event::Receive { .. });
                assert!(!dispatched, "a held command dispatches nothing");
            }
        }

        /// A stock reliable send of `data` on channel 0.
        fn send(&mut self, data: &[u8]) {
            let packet = rusty_enet::Packet::reliable(data);
            self.client
                .peer_mut(self.client_peer)
                .send(0, &packet)
                .unwrap();
        }

        /// Services both ends until the host dispatches `last`, and returns every payload it
        /// dispatched.
        fn pump_until(&mut self, last: &[u8]) -> Vec<Vec<u8>> {
            use std::time::{Duration, Instant};
            let mut got: Vec<Vec<u8>> = Vec::new();
            let end = Instant::now() + Duration::from_secs(20);
            while !got.iter().any(|p| p == last) {
                assert!(Instant::now() < end, "the host dispatches {last:?}");
                while let Ok(Some(_)) = self.client.service() {}
                while let Ok(Some(event)) = self.host.service() {
                    if let rusty_enet::Event::Receive { packet, .. } = event {
                        got.push(packet.data().to_vec());
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            got
        }

        /// Every payload the host queued for the client on channel 0.
        fn sent_to_client(&mut self) -> Vec<Vec<u8>> {
            use std::time::{Duration, Instant};
            let mark = rusty_enet::Packet::reliable(&b"mark"[..]);
            self.host.peer_mut(self.peer).send(0, &mark).unwrap();
            let mut got: Vec<Vec<u8>> = Vec::new();
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                assert!(Instant::now() < end, "the client hears the mark");
                while let Ok(Some(_)) = self.host.service() {}
                while let Ok(Some(event)) = self.client.service() {
                    if let rusty_enet::Event::Receive { packet, .. } = event {
                        if packet.data() == b"mark" {
                            return got;
                        }
                        got.push(packet.data().to_vec());
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// What the host counts against `MAX_WAITING_DATA` for the client.
        fn waiting(&self) -> usize {
            debug_field(
                &format!("{:?}", self.host.peer(self.peer)),
                "totalWaitingData",
            )
        }
    }

    /// A numeric field of a rusty_enet `Debug` struct.
    fn debug_field(debug: &str, name: &str) -> usize {
        let at = debug.find(&format!("{name}: ")).expect("field present") + name.len() + 2;
        let digits: String = debug[at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().unwrap()
    }

    /// `SEND_RELIABLE` on channel 1: header, data length, data.
    fn reliable_cmd(seq: u16, data: &[u8]) -> Vec<u8> {
        let len = (data.len() as u16).to_be_bytes();
        [&[6, 1][..], &seq.to_be_bytes(), &len, data].concat()
    }

    /// `SEND_UNRELIABLE` on channel 1: header, unreliable sequence, data length, data.
    fn unreliable_cmd(reliable_seq: u16, seq: u16, data: &[u8]) -> Vec<u8> {
        let len = (data.len() as u16).to_be_bytes();
        [
            &[7, 1][..],
            &reliable_seq.to_be_bytes(),
            &seq.to_be_bytes(),
            &len,
            data,
        ]
        .concat()
    }

    /// `SEND_UNRELIABLE_FRAGMENT` on channel 1, start sequence 1: header, start sequence, data
    /// length, then fragment count, number, total length and offset, then data.
    fn unreliable_fragment_cmd(reliable_seq: u16, frag: [u32; 4], data: &[u8]) -> Vec<u8> {
        let len = (data.len() as u16).to_be_bytes();
        let mut cmd = [&[12, 1][..], &reliable_seq.to_be_bytes(), &[0, 1], &len].concat();
        frag.iter()
            .for_each(|f| cmd.extend_from_slice(&f.to_be_bytes()));
        cmd.extend_from_slice(data);
        cmd
    }

    /// An unreliable fragment claiming 2^20 fragments of a 1-byte packet is refused: queued, it
    /// would pin a 128 KiB bitmap. It sits at a future reliable sequence, so it is never freed.
    #[test]
    fn an_unreliable_fragment_with_more_fragments_than_bytes_is_refused() {
        let mut pair = EnetPair::new();
        pair.send_raw(&unreliable_fragment_cmd(1, [1 << 20, 0, 1, 0], &[0]));
        pair.send(b"mark");
        pair.pump_until(b"mark");
        assert_eq!(pair.waiting(), 0);
    }

    /// An empty unreliable send held behind a future reliable sequence still counts against the
    /// cap, so a flood of them is bounded.
    #[test]
    fn an_empty_held_command_counts_against_the_cap() {
        let mut pair = EnetPair::new();
        pair.send_raw(&unreliable_cmd(1, 1, &[]));
        pair.send(b"mark");
        pair.pump_until(b"mark");
        assert!(pair.waiting() > 0);
    }

    /// An incomplete unreliable packet, dropped once a reliable one passes it, releases what it
    /// counted.
    #[test]
    fn a_dropped_incomplete_fragment_releases_its_count() {
        let mut pair = EnetPair::new();
        // Fragments 0 and 2 of three; fragment 1 never comes.
        let mut held = unreliable_fragment_cmd(0, [3, 0, 3, 0], &[1]);
        held.extend(unreliable_fragment_cmd(0, [3, 2, 3, 2], &[3]));
        pair.send_raw(&held);
        pair.send(b"mark");
        pair.pump_until(b"mark");
        assert!(pair.waiting() > 0, "the incomplete packet is held");
        pair.send_raw(&reliable_cmd(1, b"next"));
        assert_eq!(pair.pump_until(b"next"), vec![b"next".to_vec()]);
        assert_eq!(pair.waiting(), 0);
    }

    /// A full 64 KiB reliable window of 40-byte messages, held behind one lost message, fits
    /// under the cap: everything arrives in order once the lost one does.
    #[test]
    fn a_held_reliable_window_fits_under_the_cap() {
        let mut pair = EnetPair::new();
        let msg = |seq: u16| [&seq.to_be_bytes()[..], &[7; 38]].concat();
        let last = (64 * 1024 / 40) as u16 + 1;
        let held: Vec<u16> = (2..=last).collect();
        for chunk in held.chunks(30) {
            let cmds: Vec<u8> = chunk
                .iter()
                .flat_map(|&s| reliable_cmd(s, &msg(s)))
                .collect();
            pair.send_raw(&cmds);
            pair.read_pending();
        }
        pair.send(b"mark");
        pair.pump_until(b"mark");
        let peak = pair.waiting();
        assert!(
            peak > 0 && peak < super::MAX_WAITING_DATA,
            "held {peak} bytes"
        );
        pair.send_raw(&reliable_cmd(1, &msg(1)));
        let got = pair.pump_until(&msg(last));
        let want: Vec<Vec<u8>> = (1..=last).map(msg).collect();
        assert_eq!(got, want);
        assert_eq!(pair.waiting(), 0);
    }

    /// Stock traffic through the session's host: small reliable, unreliable and unsequenced
    /// sends, then fragmented reliable and unreliable ones. Every reliable one arrives, and the
    /// count returns to 0.
    #[test]
    fn the_count_returns_to_zero_after_stock_traffic() {
        use rusty_enet::Packet;
        let mut pair = EnetPair::new();
        let big = |tag: u8| vec![tag; 3 * 1400];
        for round in 0..20u8 {
            let peer = pair.client.peer_mut(pair.client_peer);
            for i in 0..100u8 {
                peer.send(0, &Packet::reliable(&[b'R', round, i][..]))
                    .unwrap();
                peer.send(0, &Packet::unreliable(&[b'U', round, i][..]))
                    .unwrap();
                peer.send(0, &Packet::unreliable_unsequenced(&[b'S', round, i][..]))
                    .unwrap();
            }
            peer.send(0, &Packet::reliable(big(b'B'))).unwrap();
            peer.send(0, &Packet::always_unreliable(big(b'F'))).unwrap();
            let end = [b'E', round];
            pair.send(&end);
            let got = pair.pump_until(&end);
            let reliable = got.iter().filter(|p| p[0] == b'R' || p[0] == b'B').count();
            assert_eq!(reliable, 101, "round {round}");
        }
        assert_eq!(pair.waiting(), 0);
    }

    /// Wrong type table or reason endianness is ignored by the client (frozen stream or
    /// `-1`), not a failed decode. Pin: moonlight-common-c `ControlStream.c`.
    #[test]
    fn termination_plaintext_wire_layout() {
        let pt = super::termination_plaintext();
        assert_eq!(pt.len(), 8);
        // Encrypted table — the one every client at our advertised version reads.
        assert_eq!(&pt[0..2], &0x0109u16.to_le_bytes());
        assert_eq!(&pt[2..4], &4u16.to_le_bytes());
        // Reason is big-endian: the client's ≥6-byte extended branch.
        assert_eq!(&pt[4..8], &0x8003_0023u32.to_be_bytes());
    }

    /// Termination `0x0109` is correct only because we advertise ≥ 7.1.431:
    /// that is `encryptedControlStream`, which selects `packetTypesGen7Enc`. Below it
    /// the client reads `0x0100` and this test would still pass while the stream ends as `-1`.
    #[test]
    fn advertised_version_keeps_the_client_on_the_encrypted_packet_table() {
        let q: Vec<i32> = super::super::APP_VERSION
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect();
        let at_least = q[0] > 7 || (q[0] == 7 && (q[1] > 1 || (q[1] == 1 && q[2] >= 431)));
        assert!(
            at_least,
            "APP_VERSION {} is below 7.1.431, so clients read the PLAIN packet table and \
             termination must become 0x0100",
            super::super::APP_VERSION
        );
    }

    /// The HDR-mode plaintext must match what moonlight-common-c parses: `[u16 type=0x010e]
    /// [u16 length=27][u8 enable][SS_HDR_METADATA]`, 31 bytes, all little-endian, primaries R,G,B.
    #[test]
    fn hdr_mode_plaintext_wire_layout() {
        let pt = super::hdr_mode_plaintext(true, &pf_frame::hdr::generic_hdr10());
        assert_eq!(pt.len(), 31); // 4 header + 1 enable + 26 metadata
        assert_eq!(&pt[0..2], &0x010eu16.to_le_bytes());
        assert_eq!(&pt[2..4], &27u16.to_le_bytes()); // length = enable + metadata
        assert_eq!(pt[4], 1);
        // Metadata starts at byte 5, R primary first (HdrMeta stores G,B,R; wire is R,G,B).
        assert_eq!(&pt[5..7], &35400u16.to_le_bytes()); // red.x
        assert_eq!(&pt[7..9], &14600u16.to_le_bytes()); // red.y
        assert_eq!(&pt[9..11], &8500u16.to_le_bytes()); // green.x
        assert_eq!(&pt[13..15], &6550u16.to_le_bytes()); // blue.x
        assert_eq!(&pt[17..19], &15635u16.to_le_bytes()); // whitePoint.x
        assert_eq!(&pt[21..23], &1000u16.to_le_bytes()); // maxDisplayLuminance (nits)
        assert_eq!(&pt[23..25], &50u16.to_le_bytes()); // minDisplayLuminance (1/10000 nit)
        assert_eq!(&pt[25..27], &1000u16.to_le_bytes()); // maxContentLightLevel (MaxCLL)
        assert_eq!(&pt[27..29], &400u16.to_le_bytes()); // maxFrameAverageLightLevel (MaxFALL)
        assert_eq!(&pt[29..31], &1000u16.to_le_bytes()); // maxFullFrameLuminance mirrors the peak
    }

    #[test]
    fn hdr_mode_plaintext_disabled_still_well_formed() {
        let pt = super::hdr_mode_plaintext(false, &pf_frame::hdr::generic_hdr10());
        assert_eq!(pt.len(), 31);
        assert_eq!(&pt[2..4], &27u16.to_le_bytes());
        assert_eq!(pt[4], 0); // disabled
    }

    /// No grants record at session start is ungoverned (full control, back-compat for
    /// existing pairings). A record governs; console edits fold in within one poll; "expire
    /// now" is a past deadline on the same watch. Deleting the record under a live session
    /// ends it: a deletion must never widen a session it was governing.
    #[test]
    fn session_access_resolves_folds_edits_and_expires() {
        use crate::native_pairing::{Access, NativePairing};
        use punktfunk_core::quic::{GRANT_ALL, GRANT_GAMEPAD};
        let p = crate::test_support::scratch().join("pf-gs-session-access.json");
        let np =
            std::sync::Arc::new(NativePairing::load_with(Some(p.clone()), None, false).unwrap());
        let now = crate::clock::unix_secs();

        // No registry wired (a `GsState` that never went through `serve`): ungoverned forever.
        let a = super::SessionAccess::resolve(None, "ab12".into());
        assert_eq!(a.state.grants, GRANT_ALL);
        assert!(!a.state.run_out(now + 1_000_000));

        // Registry wired, no record: ungoverned — a stock Moonlight pairing keeps full control.
        let mut a = super::SessionAccess::resolve(Some(&np), "ab12".into());
        assert_eq!(a.state.grants, GRANT_ALL);
        assert_eq!(a.state.deadline_unix, None);

        // Console-created record governs within one watch poll.
        np.add_with_access(
            "Moonlight Deck",
            "AB12", // registry keys case-insensitively, like the store
            Some(Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(now + 60),
                until_disconnect: false,
            }),
        )
        .unwrap();
        a.poll();
        assert_eq!(a.state.grants, GRANT_GAMEPAD);
        assert!(!a.state.run_out(now + 59));
        assert!(
            a.state.run_out(now + 60),
            "the deadline second itself is expired"
        );

        // "Expire now" is just a deadline in the past arriving through the same watch.
        np.set_access(
            "ab12",
            Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(now - 1),
                until_disconnect: false,
            },
        )
        .unwrap();
        a.poll();
        assert!(a.state.run_out(now));

        // Deleting a governing record ends the session; it never widens it to full.
        np.set_access(
            "ab12",
            Access {
                grants: GRANT_GAMEPAD,
                expires_unix: None,
                until_disconnect: false,
            },
        )
        .unwrap();
        a.poll();
        assert!(!a.state.run_out(now));
        assert!(np.remove("ab12").unwrap());
        a.poll();
        assert_eq!(a.state.grants, 0);
        assert!(a.state.revoked);
        assert!(a.state.run_out(now));

        // A session that starts after the deletion is ungoverned again.
        let a = super::SessionAccess::resolve(Some(&np), "ab12".into());
        assert_eq!(a.state.grants, GRANT_ALL);
        assert!(!a.state.revoked);
        assert!(!a.state.run_out(now + 1_000_000));
        let _ = std::fs::remove_file(&p);
    }

    /// Every way a peer ends — client disconnect, host-side end, last pairing removed —
    /// releases what it still holds and forgets its scheme, while the GCM seq runs on.
    #[test]
    fn a_reset_peer_releases_held_input_and_keeps_the_nonce_sequence() {
        use punktfunk_core::input::{InputEvent, InputKind};
        let mut peer = super::ControlPeer::new();
        peer.decrypt_fails = 3;
        peer.last_key = Some([7; 16]);
        assert_eq!(peer.next_seq(), 0);
        peer.held.note(&InputEvent {
            kind: InputKind::KeyDown,
            _pad: [0; 3],
            code: 30,
            x: 0,
            y: 0,
            flags: 0,
        });
        let (tx, rx) = std::sync::mpsc::channel();
        peer.reset(&tx);
        let ups: Vec<_> = rx.try_iter().map(|q| (q.ev.kind, q.ev.code)).collect();
        assert_eq!(ups, [(InputKind::KeyUp, 30)]);
        assert!(peer.held.is_empty());
        assert_eq!(peer.decrypt_fails, 0);
        assert!(peer.scheme.is_none() && peer.id.is_none());
        assert_eq!(peer.last_key, Some([7; 16]));
        assert_eq!(peer.next_seq(), 1);
    }

    /// A key a peer queued before it ended stays untyped and its release still lands; the
    /// next peer's keys type.
    #[test]
    fn a_reset_peer_ends_what_it_queued() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        super::on_receive(
            &state,
            &client_seal(0, &key_msg(true, 30)),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        let press = rx.try_recv().expect("the key-down is queued");
        assert!(press.admitted(), "a live peer's key types");
        peer.reset(&tx);
        assert!(
            !press.admitted(),
            "the ended peer's queued key no longer types"
        );
        let up = rx.try_recv().expect("its release is queued");
        assert_eq!(up.ev.kind, InputKind::KeyUp);
        assert!(up.admitted(), "its release still lands");
        super::on_receive(
            &state,
            &client_seal(1, &key_msg(true, 31)),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        let next = rx.try_recv().expect("the next peer's key-down is queued");
        assert!(next.admitted(), "the next peer's key types");
    }

    use punktfunk_core::config::GamepadPref;
    use punktfunk_core::input::InputKind;
    use punktfunk_core::quic::{GRANT_ALL, GRANT_GAMEPAD, GRANT_KEYBOARD, GRANT_POINTER};
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::channel;

    const KEY: [u8; 16] = [0x42; 16];

    /// `NV_INPUT` keyboard packet: `size` BE, `magic` LE, flags, keyCode LE, modifiers.
    fn key_msg(down: bool, vk: u8) -> Vec<u8> {
        let magic: u32 = if down { 0x03 } else { 0x04 };
        let mut b = 12u32.to_be_bytes().to_vec();
        b.extend_from_slice(&magic.to_le_bytes());
        b.extend_from_slice(&[0, vk, 0, 0, 0, 0, 0, 0]);
        msg(0x0206, &b)
    }

    /// Gen5+ multi-controller frame: pad 0 active, one button down.
    fn gamepad_msg() -> Vec<u8> {
        gamepad_msg_with(1)
    }

    /// Pad 0 holding a button, under active mask `mask`.
    fn gamepad_msg_with(mask: u8) -> Vec<u8> {
        let mut b = 30u32.to_be_bytes().to_vec();
        b.extend_from_slice(&0x0Cu32.to_le_bytes());
        let mut body = [0u8; 26];
        body[4] = mask; // active mask
        body[8] = 0x10; // buttons, low half
        b.extend_from_slice(&body);
        msg(0x0206, &b)
    }

    /// Pad 0's arrival as a controller of `kind`, with rumble and no paddles.
    fn arrival_msg(kind: u8) -> Vec<u8> {
        arrival_with(kind, 0x0002)
    }

    /// Pad 0's arrival as a controller of `kind` that has `caps`, and no paddles.
    fn arrival_with(kind: u8, caps: u16) -> Vec<u8> {
        let mut b = 12u32.to_be_bytes().to_vec();
        b.extend_from_slice(&0x5500_0004u32.to_le_bytes());
        b.extend_from_slice(&[0, kind]);
        b.extend_from_slice(&caps.to_le_bytes());
        b.extend_from_slice(&[0xff, 0xff, 0x00, 0x00]);
        msg(0x0206, &b)
    }

    /// This session's pads on slots of the test's own, so no other test's pads are in the way.
    fn own_pads() -> super::SessionPads {
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        let pool: &'static PadSlotPool = Box::leak(Box::new(PadSlotPool::new()));
        super::SessionPads::with_slots(PadSlotMap::with_pool(pool))
    }

    /// [`own_pads`] with [`Buzzing`](crate::inject::fake_pads::Buzzing) as every device. They
    /// are DualSense pads: Linux has no manager row for an Xbox 360 one to stand in for.
    fn buzzing_pads() -> super::SessionPads {
        pads_playing(Buzzing::default())
    }

    /// [`own_pads`] with `game` writing to every device.
    fn pads_playing(game: Buzzing) -> super::SessionPads {
        let mut pads = own_pads();
        pads.router.kinds = [GamepadPref::DualSense; super::MAX_PADS];
        pads.router.backends.fake(GamepadPref::DualSense, game);
        pads
    }

    /// A connected client whose pad 0 arrived as a controller of `kind` with `caps`, plugged in
    /// while `game` writes to it. The session's game names the controller, so its device is the
    /// fake whatever the arrival says.
    struct Playing {
        pair: EnetPair,
        peer: super::ControlPeer,
        state: std::sync::Arc<crate::gamestream::GsState>,
        inj_tx: super::InputSender,
        grants: u32,
    }

    impl Playing {
        fn new(kind: u8, caps: u16, game: Buzzing) -> Playing {
            let pair = EnetPair::new();
            let mut peer = super::ControlPeer::new();
            peer.id = Some(pair.peer);
            peer.pads = pads_playing(game);
            peer.pads.session.pinned = true;
            let mut playing = Playing {
                pair,
                peer,
                state: launched_state(),
                inj_tx: channel().0,
                grants: GRANT_ALL,
            };
            playing.send(0, &arrival_with(kind, caps));
            playing.send(1, &gamepad_msg());
            playing
        }

        fn send(&mut self, seq: u32, msg: &[u8]) {
            let sealed = client_seal(seq, msg);
            super::on_receive(
                &self.state,
                &sealed,
                &mut self.peer,
                &self.inj_tx,
                self.grants,
            );
        }

        /// What one pass of the control loop sends the client, opened.
        fn hears(&mut self) -> Vec<Vec<u8>> {
            (self.peer).pump_outbound(&mut self.pair.host, &self.state, self.grants);
            let sealed_by_host = super::Scheme {
                nonce: NonceKind::V2 {
                    seq_be: false,
                    marker: *b"HC",
                },
                ..client_scheme()
            };
            (self.pair.sent_to_client().iter())
                .map(|wire| super::decrypt_control(&KEY, wire, &Some(sealed_by_host)))
                .map(|opened| opened.expect("sealed for this client").1)
                .collect()
        }
    }

    /// The device this host builds for a `kind`.
    fn built_for(kind: GamepadPref) -> GamepadPref {
        use crate::inject::pad_kind::{resolve_pad_kind, steam_forced};
        resolve_pad_kind(kind, steam_forced())
    }

    /// [`own_pads`] with a [`Recording`](crate::inject::fake_pads::Recording) for each of
    /// `kinds`, and every pad the first. No manager row stands in for Linux's Xbox 360 pad.
    fn recording_pads(
        kinds: &[GamepadPref],
    ) -> (super::SessionPads, crate::inject::fake_pads::Recording) {
        let written = crate::inject::fake_pads::Recording::default();
        let mut pads = own_pads();
        pads.router.kinds = [kinds[0]; super::MAX_PADS];
        for &kind in kinds {
            if !cfg!(target_os = "linux") || kind != GamepadPref::Xbox360 {
                pads.router.backends.fake(kind, written.clone());
            }
        }
        (pads, written)
    }

    /// Seal as stock Moonlight does (`SS_ENC_CONTROL_V2`): forward key, 12-byte nonce with
    /// `seq` LE and `b"CC"`, tag before ciphertext, no AAD.
    fn client_seal(seq: u32, pt: &[u8]) -> Vec<u8> {
        seal_control(&KEY, &client_scheme(), seq, pt)
    }

    fn client_scheme() -> super::Scheme {
        super::Scheme {
            key_rev: false,
            nonce: NonceKind::V2 {
                seq_be: false,
                marker: *b"CC",
            },
            tag_first: true,
            aad: Aad::None,
        }
    }

    fn launched_state() -> std::sync::Arc<crate::gamestream::GsState> {
        let state = super::super::test_state();
        *state.launch.lock().unwrap() =
            launched(None).map(|l| super::LaunchSession { gcm_key: KEY, ..l });
        state
    }

    /// Before `/launch` there is no key: nothing is tried, nothing counted.
    #[test]
    fn control_before_launch_is_ignored() {
        let state = super::super::test_state();
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        super::on_receive(
            &state,
            &client_seal(0, &key_msg(true, 30)),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        super::on_receive(&state, &[0xff; 40], &mut peer, &tx, GRANT_ALL);
        assert!(peer.scheme.is_none());
        assert_eq!(peer.decrypt_fails, 0);
        assert!(rx.try_iter().next().is_none());
    }

    /// A packet without the encrypted header is dropped before GCM and is not a decrypt
    /// failure; one with the header that no scheme opens counts as one and locks nothing.
    #[test]
    fn junk_never_locks_a_scheme_and_only_sealed_shapes_count_as_failures() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        for d in [
            &[][..],
            &[0x01, 0x00, 0x00][..],
            &[0x02, 0x00, 0, 0, 0, 0, 0, 0, 1, 2, 3][..],
        ] {
            super::on_receive(&state, d, &mut peer, &tx, GRANT_ALL);
        }
        assert_eq!(
            peer.decrypt_fails, 0,
            "header-rejected packets are not decrypt failures"
        );
        let mut junk = client_seal(1, &key_msg(true, 30));
        junk[20] ^= 0x80; // one tag bit
        super::on_receive(&state, &junk, &mut peer, &tx, GRANT_ALL);
        super::on_receive(
            &state,
            &[
                0x01, 0x00, 0, 0, 0, 0, 0, 0, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9,
            ],
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        assert_eq!(peer.decrypt_fails, 2);
        assert!(peer.scheme.is_none());
        assert!(rx.try_iter().next().is_none());
    }

    /// The first packet that authenticates locks the scheme stock Moonlight uses; a later
    /// packet in any other construction is dropped and the lock holds.
    #[test]
    fn first_authenticating_packet_locks_the_client_scheme() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        peer.decrypt_fails = 5;
        let (tx, rx) = channel();
        super::on_receive(
            &state,
            &client_seal(7, &msg(0x0200, &[])),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        let s = peer.scheme.expect("locked");
        assert!(matches!(s.nonce, NonceKind::V2 { seq_be: false, marker } if &marker == b"CC"));
        assert!(s.tag_first && !s.key_rev && matches!(s.aad, Aad::None));
        assert_eq!(peer.decrypt_fails, 0);
        // Same key under the legacy low-byte nonce: a sweep would open it, the lock does not.
        let legacy = super::Scheme {
            nonce: NonceKind::LegacyLowByte,
            ..client_scheme()
        };
        super::on_receive(
            &state,
            &seal_control(&KEY, &legacy, 8, &key_msg(true, 30)),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        assert_eq!(peer.decrypt_fails, 1);
        assert!(matches!(peer.scheme.unwrap().nonce, NonceKind::V2 { .. }));
        assert!(rx.try_iter().next().is_none());
    }

    /// RFI with a range merges into what the video thread has not drained; without a usable
    /// range, and on 0x0302 / 0x0305, it is a keyframe. Each of those pokes the video thread;
    /// loss reports only add up per report.
    #[test]
    fn loss_recovery_requests_land_in_the_shared_state() {
        let state = launched_state();
        let pokes = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = pokes.clone();
        *state.video_poke.lock().unwrap() = Some(std::sync::Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        let mut peer = super::ControlPeer::new();
        let (tx, _rx) = channel();
        let mut seq = 0u32;
        let mut send = |pt: &[u8]| {
            super::on_receive(&state, &client_seal(seq, pt), &mut peer, &tx, GRANT_ALL);
            seq += 1;
        };
        send(&rfi(40, 47));
        assert_eq!(*state.rfi_range.lock().unwrap(), Some((40, 47)));
        send(&rfi(30, 35));
        assert_eq!(
            *state.rfi_range.lock().unwrap(),
            Some((30, 47)),
            "merged, not replaced"
        );
        assert!(!state.force_idr.load(Ordering::SeqCst));
        send(&rfi(9, 4));
        assert!(
            state.force_idr.load(Ordering::SeqCst),
            "no usable range → keyframe"
        );
        for ty in [0x0302u16, 0x0305] {
            state.force_idr.store(false, Ordering::SeqCst);
            send(&msg(ty, &[]));
            assert!(state.force_idr.load(Ordering::SeqCst), "{ty:#06x}");
        }
        assert_eq!(pokes.load(Ordering::SeqCst), 5, "every ask pokes");
        send(&loss(3));
        send(&loss(0));
        send(&loss(-4)); // a negative count is none
        assert_eq!(state.loss_stats.lost.load(Ordering::Relaxed), 3);
        assert_eq!(state.loss_stats.reports.load(Ordering::Relaxed), 3);
        send(&fec(10, 6, 1));
        send(&fec(10, 8, 2));
        assert_eq!(state.loss_stats.lost.load(Ordering::Relaxed), 6);
        assert_eq!(state.loss_stats.reports.load(Ordering::Relaxed), 5);
        // A short 0x0201 and a 0x5502 that does not parse change nothing.
        send(&msg(0x0201, &[1, 0, 0, 0]));
        send(&msg(0x5502, &[0; 10]));
        assert_eq!(state.loss_stats.reports.load(Ordering::Relaxed), 5);
        assert_eq!(state.counters.input_events.load(Ordering::Relaxed), 0);
        assert_eq!(
            pokes.load(Ordering::SeqCst),
            5,
            "a loss report pokes nothing"
        );
    }

    /// A source whose paced wait runs to its deadline unless its poke fires.
    #[derive(Default)]
    struct Waiting(std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);

    impl pf_capture::Feed for Waiting {
        fn wait_arrival(&mut self, _deadline: std::time::Instant) {}

        fn wait_paced(
            &mut self,
            _not_before: std::time::Instant,
            deadline: std::time::Instant,
        ) -> pf_capture::Paced {
            let (poked, wake) = &*self.0;
            let mut poked = poked.lock().unwrap();
            while !*poked {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return pf_capture::Paced::Due;
                }
                poked = wake.wait_timeout(poked, left).unwrap().0;
            }
            *poked = false;
            pf_capture::Paced::Poked
        }

        fn arrival_poke(&self) -> Option<std::sync::Arc<dyn Fn() + Send + Sync>> {
            let shared = self.0.clone();
            Some(std::sync::Arc::new(move || {
                *shared.0.lock().unwrap() = true;
                shared.1.notify_all();
            }))
        }
    }

    impl crate::capture::Capturer for Waiting {
        fn next_frame(
            &mut self,
            _budget: pf_capture::FirstFrame,
        ) -> anyhow::Result<crate::capture::CapturedFrame> {
            anyhow::bail!("a wait-only source")
        }

        fn feed(&mut self) -> Option<&mut dyn pf_capture::Feed> {
            Some(self)
        }
    }

    /// Encodes nothing.
    struct NoEncoder;

    impl crate::encode::Encoder for NoEncoder {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    /// An RFI ends the video thread's tick wait through the poke its source published, rather
    /// than at the keep-alive three seconds out.
    #[test]
    fn an_rfi_ends_the_video_tick_wait() {
        use std::time::{Duration, Instant};
        let state = launched_state();
        let mut source = Waiting::default();
        crate::capture::publish_poke(&mut source, &state.video_poke);
        let interval = Duration::from_secs(2);
        let waiter = std::thread::spawn(move || {
            let frame = crate::capture::CapturedFrame {
                width: 4,
                height: 4,
                pts_ns: 0,
                format: crate::capture::PixelFormat::Bgrx,
                payload: pf_frame::FramePayload::Cpu(vec![0; 64]),
                cursor: None,
                provenance: Default::default(),
            };
            let start = Instant::now();
            let mut credit = crate::send_pacing::CaptureCredit::new(start - interval * 4);
            let mut next = start + interval;
            crate::send_pacing::wait_next_tick(
                &mut source,
                &mut NoEncoder,
                &frame,
                &mut credit,
                &mut next,
                None,
                interval,
                None,
            );
            start.elapsed()
        });
        let mut peer = super::ControlPeer::new();
        let (tx, _rx) = channel();
        super::on_receive(
            &state,
            &client_seal(0, &rfi(40, 47)),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        let waited = waiter.join().unwrap();
        assert!(waited < interval, "the ask ended the wait after {waited:?}");
    }

    /// Every decodable input is one mask test: granted → injected and counted, otherwise
    /// dropped and counted per class.
    #[test]
    fn input_is_injected_only_under_its_grant() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        super::on_receive(
            &state,
            &client_seal(0, &key_msg(true, 30)),
            &mut peer,
            &tx,
            GRANT_KEYBOARD,
        );
        let got: Vec<_> = rx.try_iter().map(|q| (q.ev.kind, q.ev.code)).collect();
        assert_eq!(got, [(InputKind::KeyDown, 30)]);
        assert!(!peer.held.is_empty());
        assert_eq!(state.counters.input_events.load(Ordering::Relaxed), 1);
        super::on_receive(
            &state,
            &client_seal(1, &key_msg(false, 30)),
            &mut peer,
            &tx,
            0,
        );
        assert!(
            rx.try_iter().next().is_none(),
            "no KEYBOARD grant → nothing injected"
        );
        // The dropped key-up alone leaves the key held; the grant's withdrawal is what
        // releases it (`a_grant_withdrawn_mid_press_releases_what_it_held`).
        assert!(!peer.held.is_empty());
        super::on_receive(
            &state,
            &client_seal(2, &gamepad_msg()),
            &mut peer,
            &tx,
            GRANT_GAMEPAD,
        );
        assert_eq!(state.counters.input_rich.load(Ordering::Relaxed), 1);
        super::on_receive(&state, &client_seal(3, &gamepad_msg()), &mut peer, &tx, 0);
        assert_eq!(state.counters.input_rich.load(Ordering::Relaxed), 1);
        assert_eq!(
            peer.drops.summary().as_deref(),
            Some("Gamepad=1 Keyboard=1")
        );
        // A keepalive is not input: no event, no count, no drop.
        super::on_receive(
            &state,
            &client_seal(4, &msg(0x0200, &[])),
            &mut peer,
            &tx,
            0,
        );
        assert_eq!(
            peer.drops.summary().as_deref(),
            Some("Gamepad=1 Keyboard=1")
        );
    }

    /// A pointer magic whose body does not parse is a layout mismatch: logged, never injected,
    /// never a grant drop.
    #[test]
    fn a_pointer_packet_that_does_not_parse_is_dropped_whole() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        let mut b = 6u32.to_be_bytes().to_vec();
        b.extend_from_slice(&0x5500_0003u32.to_le_bytes()); // SS_PEN
        b.extend_from_slice(&[1, 0]);
        super::on_receive(
            &state,
            &client_seal(0, &msg(0x0206, &b)),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        assert!(rx.try_iter().next().is_none());
        assert_eq!(state.counters.input_rich.load(Ordering::Relaxed), 0);
        assert!(peer.drops.summary().is_none());
    }

    /// Arbitrary bytes, with and without the encrypted header, mutated from a real packet or
    /// not, before and after the scheme locks: no panic, nothing injected without a grant,
    /// and the lock never moves.
    #[test]
    fn random_control_packets_never_panic_or_inject() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let valid = client_seal(1, &key_msg(true, 30));
        for round in 0..2 {
            for _ in 0..1500 {
                let mut d: Vec<u8> = (0..(next() % 80) as usize).map(|_| next() as u8).collect();
                match next() % 3 {
                    0 if d.len() >= 2 => {
                        d[0] = 1;
                        d[1] = 0;
                    }
                    1 => {
                        d = valid.clone();
                        let i = (next() as usize) % d.len();
                        d[i] ^= 1 << (next() % 8);
                    }
                    _ => {}
                }
                super::on_receive(&state, &d, &mut peer, &tx, 0);
                assert!(rx.try_iter().next().is_none());
            }
            if round == 0 {
                super::on_receive(&state, &valid, &mut peer, &tx, 0);
            }
            assert!(matches!(
                peer.scheme,
                Some(super::Scheme {
                    tag_first: true,
                    key_rev: false,
                    nonce: NonceKind::V2 { .. },
                    ..
                })
            ));
        }
    }

    /// A live session ends within a second once the owner's profile stops opening for its
    /// device: a lock without it, or a sign-out, and its summary says `stopped_by_operator`. A
    /// listed device plays on.
    #[test]
    fn a_session_ends_when_the_owner_s_lock_shuts_its_device_out() {
        let _registry = crate::session_status::tests::registry_lock();
        let (_row, life) = crate::session_status::tests::fake_compat();
        let owner = [0xcd; 32];
        let fp_hex = hex::encode(owner);
        let dir = crate::test_support::scratch();
        let path = dir.join("profiles.json");
        let profiles = crate::profiles::Profiles::load_with(Some(path), None);
        profiles.ensure_owner("box").unwrap();
        let owner_id = profiles.owner_id().unwrap();
        let profiles = std::sync::Arc::new(profiles);
        let state = launched_state();
        *state.launch.lock().unwrap() = launched(None).map(|l| super::LaunchSession {
            gcm_key: KEY,
            owner_fp: Some(owner),
            ..l
        });
        assert!(state.profiles.set(profiles.clone()).is_ok());
        let device = pf_seats::ipc::Device {
            fingerprint: fp_hex.clone(),
            name: "Moonlight".into(),
        };
        let locked = profiles.locks().edit(&owner_id, |lock, now| {
            lock.locked = true;
            lock.admit(&device, now, true)
        });
        assert!(locked.unwrap());
        let mut access = None;
        let mut peer = super::ControlPeer::new();
        let (tx, _rx) = channel();
        super::tick_access(&mut access, &state, &mut peer, &tx);
        assert!(
            state.launch.lock().unwrap().is_some(),
            "on the list: it plays"
        );

        let signed_out = profiles.locks().edit(&owner_id, |lock, _| {
            lock.list.sign_out(Some(&fp_hex));
        });
        signed_out.unwrap();
        let deadline = std::time::Instant::now() + super::LOCK_EVERY * 3;
        while state.launch.lock().unwrap().is_some() {
            assert!(std::time::Instant::now() < deadline, "the session ended");
            super::tick_access(&mut access, &state, &mut peer, &tx);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(access.is_none());
        let operator = Some(crate::events::SessionEndReason::StoppedByOperator);
        assert_eq!(life.reason(), operator);
    }

    /// A Moonlight session's row shows the mask its input filter reads: the owner's gamepad-only
    /// record, then a console edit of it, each within a tick.
    #[test]
    fn the_session_row_shows_the_mask_the_input_filter_reads() {
        use crate::native_pairing::{Access, NativePairing};
        let _registry = crate::session_status::tests::registry_lock();
        let owner = [0x5a; 32];
        let fp_hex = hex::encode(owner);
        let p = crate::test_support::scratch().join("pf-gs-row-mask.json");
        let np =
            std::sync::Arc::new(NativePairing::load_with(Some(p.clone()), None, false).unwrap());
        let only = |grants| Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        };
        np.add_with_access("Deck", &fp_hex, Some(only(GRANT_GAMEPAD)))
            .unwrap();
        let state = launched_state();
        *state.launch.lock().unwrap() = launched(None).map(|l| super::LaunchSession {
            gcm_key: KEY,
            owner_fp: Some(owner),
            ..l
        });
        let _ = state.access.set(np.clone());
        state.streaming.store(true, Ordering::SeqCst);
        let _row = crate::session_status::register(crate::session_status::Registration {
            plane: crate::events::Plane::Gamestream,
            ..crate::session_status::Registration::fake(&fp_hex[..12])
        });
        let row_mask = || {
            crate::session_status::snapshot()
                .iter()
                .find(|s| s.client == fp_hex[..12])
                .map(|s| s.grants)
        };
        let mut access = None;
        let mut peer = super::ControlPeer::new();
        let (tx, _rx) = channel();
        let (mut filter, mut rows) = (Vec::new(), Vec::new());
        for grants in [GRANT_GAMEPAD, GRANT_GAMEPAD | GRANT_KEYBOARD] {
            assert!(np.set_access(&fp_hex, only(grants)).unwrap());
            super::tick_access(&mut access, &state, &mut peer, &tx);
            filter.push(super::filter_mask(&access));
            rows.push(row_mask());
        }
        assert_eq!(filter, [GRANT_GAMEPAD, GRANT_GAMEPAD | GRANT_KEYBOARD]);
        assert_eq!(rows, filter.into_iter().map(Some).collect::<Vec<_>>());
        let _ = std::fs::remove_file(&p);
    }

    /// A Moonlight session's pads stand on its row's roster within a tick, each as the device it
    /// has, until they unplug: an emulator's players are read from there. A pad that came before
    /// the row is on it too.
    #[test]
    fn a_moonlight_sessions_pads_are_on_its_rows_roster() {
        use crate::pad_feed::RosterPad;
        let _registry = crate::session_status::tests::registry_lock();
        let owner = [0x6b; 32];
        let fp_hex = hex::encode(owner);
        let state = launched_state();
        if let Some(launch) = state.launch.lock().unwrap().as_mut() {
            launch.owner_fp = Some(owner);
        }
        let mut access = None;
        let mut peer = super::ControlPeer::new();
        let kind = built_for(GamepadPref::SwitchPro);
        peer.pads = recording_pads(&[kind]).0;
        let (tx, _rx) = channel();
        super::tick_access(&mut access, &state, &mut peer, &tx);
        let send = |peer: &mut super::ControlPeer, seq, msg: &[u8]| {
            super::on_receive(&state, &client_seal(seq, msg), peer, &tx, GRANT_ALL)
        };
        send(&mut peer, 0, &gamepad_msg());
        state.streaming.store(true, Ordering::SeqCst);
        let row = crate::session_status::register(crate::session_status::Registration {
            plane: crate::events::Plane::Gamestream,
            ..crate::session_status::Registration::fake(&fp_hex[..12])
        });
        let feed = crate::session_status::controls(row.id).unwrap().pads;
        super::tick_access(&mut access, &state, &mut peer, &tx);
        let first = RosterPad {
            pad: 0,
            kind,
            slot: Some(0),
        };
        assert_eq!(feed.roster(), [first]);
        send(&mut peer, 1, &gamepad_msg_with(0));
        super::tick_access(&mut access, &state, &mut peer, &tx);
        assert_eq!(feed.roster(), [], "unplugged");
        assert_eq!(feed.seen(), [kind], "it was this session's");
    }

    /// A grant withdrawn mid-press lets go of what it covered: the key-up the client can no
    /// longer send goes out from here, the pads unplug with their own grant, and what the other
    /// grants hold stays.
    #[test]
    fn a_grant_withdrawn_mid_press_releases_what_it_held() {
        use crate::native_pairing::{Access, NativePairing};
        let owner = [0xab; 32];
        let fp_hex = hex::encode(owner);
        let p = crate::test_support::scratch().join("pf-gs-withdraw.json");
        let np =
            std::sync::Arc::new(NativePairing::load_with(Some(p.clone()), None, false).unwrap());
        np.add_with_access(
            "Deck",
            &fp_hex,
            Some(Access {
                grants: GRANT_ALL,
                expires_unix: None,
                until_disconnect: false,
            }),
        )
        .unwrap();
        let state = launched_state();
        *state.launch.lock().unwrap() = launched(None).map(|l| super::LaunchSession {
            gcm_key: KEY,
            owner_fp: Some(owner),
            ..l
        });
        let _ = state.access.set(np.clone());
        let mut access = None;
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        super::tick_access(&mut access, &state, &mut peer, &tx);
        let mask = access.as_ref().expect("resolved").state.grants;
        assert_eq!(mask, GRANT_ALL);
        super::on_receive(
            &state,
            &client_seal(0, &key_msg(true, 30)),
            &mut peer,
            &tx,
            mask,
        );
        super::on_receive(
            &state,
            &client_seal(1, &gamepad_msg()),
            &mut peer,
            &tx,
            mask,
        );
        assert_eq!(rx.try_iter().count(), 1, "the key-down went out");
        assert_eq!(peer.pads_active, 1);

        np.set_access(
            &fp_hex,
            Access {
                grants: GRANT_ALL & !GRANT_KEYBOARD,
                expires_unix: None,
                until_disconnect: false,
            },
        )
        .unwrap();
        super::tick_access(&mut access, &state, &mut peer, &tx);
        let ups: Vec<_> = rx.try_iter().map(|q| (q.ev.kind, q.ev.code)).collect();
        assert_eq!(ups, [(InputKind::KeyUp, 30)]);
        assert!(peer.held.is_empty());
        assert_eq!(peer.pads_active, 1, "no pad goes with the keyboard");
        // The same edit again withdraws nothing more.
        super::tick_access(&mut access, &state, &mut peer, &tx);
        assert!(rx.try_iter().next().is_none());
        assert!(peer.pads.router.owner[0].is_some());

        np.set_access(
            &fp_hex,
            Access {
                grants: GRANT_POINTER,
                expires_unix: None,
                until_disconnect: false,
            },
        )
        .unwrap();
        super::tick_access(&mut access, &state, &mut peer, &tx);
        assert_eq!(
            (peer.pads_active, peer.pads.router.owner[0]),
            (0, None),
            "unplugged"
        );
        let _ = std::fs::remove_file(&p);
    }

    /// While another login session holds the console the pads rest and a move drops, uncounted.
    /// A removal still goes through, and once the console is back the next move plays.
    #[test]
    fn pads_rest_while_another_session_holds_the_console() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        let (tx, _rx) = channel();
        let rich = || state.counters.input_rich.load(Ordering::Relaxed);
        let send = |peer: &mut super::ControlPeer, seq, msg: &[u8]| {
            super::on_receive(&state, &client_seal(seq, msg), peer, &tx, GRANT_ALL)
        };
        send(&mut peer, 0, &gamepad_msg());
        assert_eq!((rich(), peer.pads_active), (1, 1));
        peer.follow_desk(false);
        assert_eq!((peer.pads_active, peer.rumble_stop), (1, 1));
        send(&mut peer, 1, &gamepad_msg());
        assert_eq!(rich(), 1);
        assert!(peer.drops.summary().is_none(), "a rest is not a grant drop");
        send(&mut peer, 2, &gamepad_msg_with(0));
        assert_eq!(peer.pads_active, 0, "a removal goes through");
        peer.follow_desk(true);
        send(&mut peer, 3, &gamepad_msg());
        assert_eq!((rich(), peer.pads_active), (2, 1));
    }

    /// A client repeats the state of a pad nobody touches, which must not lift the suspend veto:
    /// only the pad's first state, a change, a finger on its touchpad and its removal do.
    #[test]
    fn a_resting_pad_does_not_lift_the_suspend_veto() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        peer.pads = own_pads();
        let (tx, _rx) = channel();
        let held = gamepad_msg();
        let mut released = held.clone();
        released[20] = 0; // buttons, low half
        let gone = gamepad_msg_with(0);
        let mut seq = 0;
        let mut lifts = |msg: &[u8], grants| {
            let before = crate::sleep_inhibit::NOTED.get();
            super::on_receive(&state, &client_seal(seq, msg), &mut peer, &tx, grants);
            seq += 1;
            crate::sleep_inhibit::NOTED.get() - before
        };
        assert_eq!(lifts(&held, GRANT_ALL), 1, "the first state");
        assert_eq!(lifts(&held, GRANT_ALL), 0, "the same state again");
        assert_eq!(lifts(&released, GRANT_ALL), 1, "a button came up");
        assert_eq!(lifts(&released, GRANT_ALL), 0, "at rest");
        assert_eq!(lifts(&held, GRANT_KEYBOARD), 0, "a pad that may not play");
        let touch = touch_msg(1, 0, 0, 0.5, 0.5);
        assert_eq!(lifts(&touch, GRANT_ALL), 1, "a finger on its touchpad");
        assert_eq!(lifts(&touch, GRANT_KEYBOARD), 0, "one that may not play");
        let turn = motion_msg(2, [1.0, 0.0, 0.0]);
        assert_eq!(lifts(&turn, GRANT_ALL), 0, "a gyro never lies still");
        assert_eq!(lifts(&gone, GRANT_ALL), 1, "unplugged");
        assert_eq!(lifts(&gone, GRANT_ALL), 0, "its removal again");
        assert_eq!(lifts(&key_msg(true, 30), 0), 1, "a key, granted or not");
    }

    /// Every Moonlight input crosses the control thread, so it is raised as it starts, by the
    /// call the native input thread makes.
    #[test]
    fn the_control_thread_is_raised_as_it_starts() {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let running = super::serve_on(socket, launched_state()).unwrap();
        running.stop.store(true, Ordering::SeqCst);
        running.thread.join().unwrap();
        let raised = crate::inject::RAISED.lock().unwrap();
        assert!(
            raised.iter().any(|name| name == "punktfunk-control"),
            "raised: {raised:?}"
        );
    }

    /// A rumble the game holds while the pads rest off the console was stopped on the client, so
    /// it goes out again once the console is back, though its level never changed.
    #[test]
    fn a_held_rumble_plays_again_once_the_console_is_back() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        peer.pads = buzzing_pads();
        let (tx, _rx) = channel();
        super::on_receive(
            &state,
            &client_seal(0, &gamepad_msg()),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        let heard = |peer: &mut super::ControlPeer| peer.pads.pump(peer.desk);
        let buzz = [super::gamepad::rumble_plaintext(0, 0x8000, 0x4000)];
        let nothing = Vec::<Vec<u8>>::new();
        assert_eq!(heard(&mut peer), buzz);
        assert_eq!(heard(&mut peer), nothing, "a held level goes out once");
        peer.follow_desk(false);
        assert_eq!(heard(&mut peer), nothing, "off the console");
        peer.follow_desk(true);
        assert_eq!(heard(&mut peer), buzz, "the console is back");
    }

    /// A pad is the controller its client declares, from its first device until it unplugs: an
    /// arrival heard in between counts from the next device on. One the client cannot name is
    /// the session's default, whatever stood there before.
    #[test]
    fn a_moonlight_pad_is_the_kind_its_client_declares_until_it_unplugs() {
        use GamepadPref::{DualSense, DualShock4, SwitchPro};
        let state = launched_state();
        let (tx, _rx) = channel();
        let (sony, nintendo, session) = (
            built_for(DualSense),
            built_for(SwitchPro),
            built_for(DualShock4),
        );
        let mut peer = super::ControlPeer::new();
        peer.pads = recording_pads(&[session, sony, nintendo]).0;
        let slots = std::mem::take(&mut peer.pads.router.slots);
        let undeclared = super::SessionKind {
            kind: session,
            pinned: false,
        };
        peer.pads.begin(slots, undeclared);
        let mut seq = 0;
        let mut after = |msg: &[u8]| {
            super::on_receive(&state, &client_seal(seq, msg), &mut peer, &tx, GRANT_ALL);
            seq += 1;
            peer.pads.router.owner[0]
        };
        assert_eq!(after(&gamepad_msg()), Some(session), "no arrival");
        assert_eq!(after(&arrival_msg(2)), Some(session), "a late arrival");
        assert_eq!(after(&gamepad_msg()), Some(session), "still the same pad");
        assert_eq!(after(&gamepad_msg_with(0)), None);
        assert_eq!(after(&gamepad_msg()), Some(sony), "plugged in again");
        assert_eq!(after(&gamepad_msg_with(0)), None);
        assert_eq!(after(&arrival_msg(3)), Some(nintendo));
        assert_eq!(after(&gamepad_msg_with(0)), None);
        assert_eq!(after(&arrival_msg(0)), Some(session), "a pad it can't name");
    }

    /// The controller the launched game's override names holds for every pad of the session,
    /// whatever its client declares and across an unplug, as the kind this host builds for it.
    #[test]
    fn a_games_controller_beats_what_each_pad_declares() {
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        let (tx, _rx) = channel();
        for named in [GamepadPref::SwitchPro, GamepadPref::SteamDeck] {
            let want = built_for(named);
            let state = launched_state();
            if let Some(launch) = state.launch.lock().unwrap().as_mut() {
                launch.gamepad = named;
            }
            let mut peer = super::ControlPeer::new();
            peer.pads = recording_pads(&[want, built_for(GamepadPref::Xbox360)]).0;
            peer.track(&state, rusty_enet::PeerID(0), &tx);
            let pool: &'static PadSlotPool = Box::leak(Box::new(PadSlotPool::new()));
            peer.pads.router.slots = PadSlotMap::with_pool(pool);
            let mut seq = 0;
            let mut after = |msg: &[u8]| {
                super::on_receive(&state, &client_seal(seq, msg), &mut peer, &tx, GRANT_ALL);
                seq += 1;
                peer.pads.router.owner[0]
            };
            assert_eq!(after(&arrival_msg(1)), Some(want), "{named:?}, an Xbox pad");
            assert_eq!(after(&gamepad_msg_with(0)), None);
            assert_eq!(after(&arrival_msg(1)), Some(want), "{named:?}, again");
            let kinds = peer.pads.router.kinds;
            assert_eq!(kinds, [want; super::MAX_PADS], "{named:?}, every pad");
        }
    }

    /// A client says what its pad is once, so an arrival counts though the pad may not play yet:
    /// its client lacks the grant, or another login session holds the console.
    #[test]
    fn an_arrival_heard_before_the_pad_may_play_still_names_its_kind() {
        let state = launched_state();
        let (tx, _rx) = channel();
        let want = built_for(GamepadPref::SwitchPro);
        for (grants, desk) in [(GRANT_KEYBOARD, true), (GRANT_ALL, false)] {
            let mut peer = super::ControlPeer::new();
            peer.pads = recording_pads(&[GamepadPref::Xbox360, want]).0;
            peer.desk = desk;
            let sealed = client_seal(0, &arrival_msg(3));
            super::on_receive(&state, &sealed, &mut peer, &tx, grants);
            assert_eq!(peer.pads.router.owner[0], None, "no device yet");
            peer.desk = true;
            let sealed = client_seal(1, &gamepad_msg());
            super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
            assert_eq!(
                peer.pads.router.owner[0],
                Some(want),
                "grants {grants:#x}, on the console: {desk}"
            );
        }
    }

    /// A pad built while its client may not move the pointer is marked gamepad-only, so its
    /// touchpad moves none. A change of the grant follows at once, and each pad's last frame is
    /// written again: the change may have taken its device.
    #[test]
    fn a_pad_without_the_pointer_grant_is_gamepad_only() {
        let state = launched_state();
        let (tx, _rx) = channel();
        let mut peer = super::ControlPeer::new();
        let (pads, written) = recording_pads(&[built_for(GamepadPref::SwitchPro)]);
        peer.pads = pads;
        let sealed = client_seal(0, &gamepad_msg());
        super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL & !GRANT_POINTER);
        assert!(peer.pads.router.backends.gamepad_only, "no pointer grant");
        written.take();
        peer.pads.follow_pointer(GRANT_ALL);
        assert!(!peer.pads.router.backends.gamepad_only, "granted again");
        peer.pads.follow_pointer(GRANT_ALL);
        if built_for(GamepadPref::SwitchPro) == GamepadPref::SwitchPro {
            assert_eq!(written.take().len(), 1, "once, for the change alone");
        }
    }

    /// A pad held still is written again on the control loop's own passes, or its driver takes
    /// the silence for an unplug.
    #[test]
    fn a_held_moonlight_pad_is_written_with_no_new_input() {
        let state = launched_state();
        let (tx, _rx) = channel();
        let mut peer = super::ControlPeer::new();
        let (pads, written) = recording_pads(&[GamepadPref::DualSense]);
        peer.pads = pads;
        let sealed = client_seal(0, &gamepad_msg());
        super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
        let first = written.take();
        assert_eq!(first.len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(9));
        peer.pads.pump(true);
        let again = written.take();
        assert_eq!(again.len(), 1, "one report for the silent gap");
        assert_eq!(again[0].buttons, first[0].buttons, "the state it holds");
    }

    /// Access that ends mid-touch lifts the finger, stills the gyro and lets go of the triggers:
    /// the client can no longer send any of the three.
    #[test]
    fn a_withdrawn_pad_lets_go_of_touch_motion_and_triggers() {
        let state = launched_state();
        let (tx, _rx) = channel();
        let mut peer = super::ControlPeer::new();
        let (pads, written) = recording_pads(&[GamepadPref::DualSense]);
        peer.pads = pads;
        let mut squeezed = gamepad_msg();
        squeezed[22..24].fill(0xff);
        let sealed = client_seal(0, &squeezed);
        super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
        for (seq, msg) in [
            (1, touch_msg(1, 0, 0, 0.5, 0.5)),
            (2, motion_msg(2, [25.0, 0.0, 0.0])),
        ] {
            let sealed = client_seal(seq, &msg);
            super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
        }
        let held = |r: &crate::inject::dualsense_proto::DsState| {
            (r.touch[0].active, r.gyro[0], r.l2, r.r2)
        };
        let playing = written.take();
        assert_eq!(playing.last().map(held), Some((true, 500, 255, 255)));
        peer.withdraw(GRANT_GAMEPAD, &tx);
        assert_eq!(
            written.take().last().map(held),
            Some((false, 0, 0, 0)),
            "the pad at rest"
        );
        let sealed = client_seal(3, &gamepad_msg());
        super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
        assert_eq!(
            written.take().last().map(held),
            Some((false, 0, 0, 0)),
            "granted again"
        );
        let sealed = client_seal(4, &touch_msg(3, 0, 0, 0.5, 0.5));
        super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
        assert_eq!(written.take().len(), 0, "that finger is no longer down");
        let sealed = client_seal(5, &motion_msg(1, [0.0, 9.80665, 0.0]));
        super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
        let level = written.take().last().map(|r| (r.gyro, r.accel));
        assert_eq!(level, Some(([0; 3], [0, 10_000, 0])), "nor does it turn");
    }

    /// A game's rumble reaches the client as one sealed rumble message on its wire pad. The
    /// light bar colour set with it stays here: this client sent no arrival.
    #[test]
    fn a_games_rumble_reaches_the_client_in_these_bytes() {
        let state = launched_state();
        let mut pair = EnetPair::new();
        let mut peer = super::ControlPeer::new();
        peer.id = Some(pair.peer);
        peer.pads = buzzing_pads();
        let (tx, _rx) = channel();
        let sealed = client_seal(0, &gamepad_msg());
        super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
        peer.pump_outbound(&mut pair.host, &state, GRANT_ALL);
        #[rustfmt::skip]
        let rumble = [
            0x0b, 0x01, 10, 0, 0xee, 0xff, 0xc0, 0x00, // type, length, filler
            0, 0, 0x00, 0x80, 0x00, 0x40, // pad, low, high
        ];
        let want = super::encrypt_control(&KEY, &client_scheme(), 0, &rumble);
        assert_eq!(pair.sent_to_client(), [want]);
    }

    /// The trigger motors of an Xbox pad play on the client's controller in these bytes, each
    /// level once, and stop as its pads come to rest. A controller without such motors hears of
    /// none, and neither does one whose pad drives none.
    #[test]
    fn a_games_trigger_rumble_reaches_a_controller_with_trigger_motors() {
        #[rustfmt::skip]
        let handles = |low: u8, high: u8| vec![
            0x0b, 0x01, 10, 0, 0xee, 0xff, 0xc0, 0x00, // type, length, filler
            0, 0, 0, low, 0, high, // pad, low, high
        ];
        let buzz = vec![0x00, 0x55, 6, 0, 0, 0, 0x34, 0x12, 0x78, 0x56]; // type, length, pad, left, right
        let still = vec![0x00, 0x55, 6, 0, 0, 0, 0, 0, 0, 0];
        for (caps, triggers, want) in [
            (0x0006, (0x1234, 0x5678), true),
            (0x0002, (0x1234, 0x5678), false),
            (0x0006, (0, 0), false),
        ] {
            let of = |handles, triggers: &Vec<u8>| {
                let mut all = vec![handles];
                all.extend(want.then(|| triggers.clone()));
                all
            };
            let levels = (0x8000, 0x4000, triggers.0, triggers.1);
            let mut client = Playing::new(
                1,
                caps,
                Buzzing {
                    levels,
                    hidout: vec![],
                    ..Default::default()
                },
            );
            let case = format!("capabilities {caps:#06x}, triggers {triggers:x?}");
            assert_eq!(client.hears(), of(handles(0x80, 0x40), &buzz), "{case}");
            assert_eq!(client.hears(), Vec::<Vec<u8>>::new(), "{case}, held");
            client.peer.follow_desk(false);
            assert_eq!(client.hears(), of(handles(0, 0), &still), "{case}, at rest");
        }
    }

    /// A withdrawn grant unplugs the pad and stops its motors on the client, though the game
    /// plays on while the device lingers. The pad's next state under a new grant builds it again.
    #[test]
    fn a_withdrawn_grant_unplugs_a_pad_until_it_is_back() {
        let nothing = Vec::<Vec<u8>>::new();
        let mut client = Playing::new(
            1,
            0x0006,
            Buzzing {
                levels: (0x8000, 0x4000, 0x1234, 0x5678),
                hidout: vec![],
                ..Default::default()
            },
        );
        let playing = client.hears();
        assert_eq!(playing.len(), 2, "both motors and both triggers");
        let device = |client: &Playing| client.peer.pads.router.owner[0];
        let built = device(&client);
        assert!(built.is_some());

        client.grants = GRANT_ALL & !GRANT_GAMEPAD;
        client.peer.withdraw(GRANT_GAMEPAD, &client.inj_tx);
        let still = [
            super::gamepad::rumble_plaintext(0, 0, 0),
            super::gamepad::trigger_rumble_plaintext(0, 0, 0),
        ];
        assert_eq!(client.hears(), still);
        assert_eq!(client.hears(), nothing, "the device lingers");
        client.send(2, &gamepad_msg());
        assert_eq!(device(&client), None, "no input builds it");
        // Past the unplug grace, so the device is gone.
        std::thread::sleep(std::time::Duration::from_millis(310));
        assert_eq!(client.hears(), nothing);

        client.grants = GRANT_ALL;
        client.send(3, &gamepad_msg());
        assert_eq!(device(&client), built);
        assert_eq!(client.hears(), playing);
    }

    /// A native session shares this client's first player and holds a button there. With the
    /// grant gone the game keeps that device, which holds the buddy's button alone. Its client
    /// falls silent while the buddy still hears the rumble, and the client's second pad unplugs.
    /// The device is the client's again under a new grant, and goes with the last buddy without
    /// one.
    #[test]
    fn a_shared_player_keeps_its_device_without_the_leads_grant() {
        use crate::inject::fake_pads::Told;
        use crate::inject::pad_buddy::{BuddyHub, BuddyMember};
        use punktfunk_core::input::gamepad::{BTN_A, BTN_B, BTN_START};
        use punktfunk_core::input::GamepadFrame;
        let nothing = Vec::<Vec<u8>>::new();
        let rumble = |pad, low, high| super::gamepad::rumble_plaintext(pad, low, high);
        let told = std::sync::Arc::new(Told::default());
        let devices = || {
            let (plugged, made) = (&told.plugged, &told.made);
            (plugged.load(Ordering::SeqCst), made.load(Ordering::SeqCst))
        };
        // Past the unplug grace of a device.
        let grace = || std::thread::sleep(std::time::Duration::from_millis(310));
        let game = Buzzing {
            told: told.clone(),
            ..Default::default()
        };
        let mut client = Playing::new(1, 0x0002, game);
        let hub: &'static BuddyHub = Box::leak(Box::default());
        client.peer.pads.router.buddy = BuddyMember::new(hub);
        let mut second = gamepad_msg_with(3);
        second[14] = 1; // its pad
        client.send(2, &second);
        client.send(3, &gamepad_msg_with(3));
        let buddy = BuddyHub::member();
        let holds = |buttons| {
            let state = GamepadFrame {
                buttons,
                ..Default::default()
            };
            hub.post(0, buddy, 0, state);
        };
        holds(BTN_A);
        let both = [rumble(0, 0x8000, 0x4000), rumble(1, 0x8000, 0x4000)];
        assert_eq!(client.hears(), both);
        assert!(told.holds(0, BTN_START | BTN_A));
        assert_eq!(devices(), (0b11, 2));

        let withdraw = |client: &mut Playing| {
            client.grants = GRANT_ALL & !(GRANT_GAMEPAD | GRANT_POINTER);
            let lost = GRANT_GAMEPAD | GRANT_POINTER;
            client.peer.withdraw(lost, &client.inj_tx);
            client.peer.pads.follow_pointer(client.grants);
        };
        withdraw(&mut client);
        assert!(told.holds(0, BTN_A), "the buddy's button stays down");
        assert_eq!(client.hears(), [rumble(0, 0, 0), rumble(1, 0, 0)]);
        holds(BTN_B);
        assert_eq!(client.hears(), nothing);
        assert!(told.holds(0, BTN_B), "the buddy plays on");
        grace();
        assert_eq!(client.hears(), nothing);
        assert_eq!(devices(), (0b01, 2), "the same device, and no second pad");
        let level = hub.rumble_since(0, &mut None);
        assert_eq!(level, Some((0x8000, 0x4000, 0, 0)), "for the buddy");

        client.grants = GRANT_ALL;
        client.send(4, &gamepad_msg());
        assert!(told.holds(0, BTN_START | BTN_B));
        assert_eq!(client.hears(), both[..1], "its client's again");
        assert_eq!(devices(), (0b01, 2));

        withdraw(&mut client);
        hub.withdraw(buddy, None);
        assert_eq!(client.hears(), [rumble(0, 0, 0)]);
        assert!(client.peer.pads.router.owner[0].is_none());
        grace();
        assert_eq!(client.hears(), nothing);
        assert_eq!(devices(), (0, 2), "it went with the last buddy");
    }

    /// A mask names a pad before that pad's own first state comes. Coming to rest builds it no
    /// device.
    #[test]
    fn a_pad_with_no_device_is_not_built_to_rest() {
        let mut client = Playing::new(1, 0x0002, Buzzing::default());
        client.send(2, &gamepad_msg_with(3));
        client.peer.follow_desk(false);
        assert!(client.peer.pads.router.owner[0].is_some());
        assert!(client.peer.pads.router.owner[1].is_none());
    }

    /// The colour a game sets on its pad's light bar goes to the client's controller in these
    /// bytes, once. A controller with no such light hears of none.
    #[test]
    fn a_games_light_bar_colour_reaches_a_controller_with_a_light() {
        let light = vec![0x02, 0x55, 5, 0, 0, 0, 0x11, 0x22, 0x33]; // type, length, pad, r, g, b
        for (caps, want) in [(0x0082, vec![light]), (0x0002, vec![])] {
            let set = HidOutput::Led {
                pad: 0,
                r: 0x11,
                g: 0x22,
                b: 0x33,
            };
            let game = Buzzing {
                levels: (0, 0, 0, 0),
                hidout: vec![set],
                ..Default::default()
            };
            let mut client = Playing::new(2, caps, game);
            assert_eq!(client.hears(), want, "capabilities {caps:#06x}");
            assert_eq!(client.hears(), Vec::<Vec<u8>>::new(), "the same colour");
        }
    }

    /// A game's trigger effects go to a PlayStation controller in these bytes, each message for
    /// the one trigger it names, and let go as the pads come to rest. Another maker's controller
    /// hears of none, whatever it can do.
    #[test]
    fn a_games_trigger_effects_reach_a_playstation_controller() {
        let effect = |which, block: [u8; 11]| HidOutput::Trigger {
            pad: 0,
            which,
            effect: block.to_vec(),
        };
        #[rustfmt::skip]
        let (left, right) = (
            vec![0x03, 0x55, 25, 0, 0, 0, // type, length, pad
                 0x08, 0x26, 0x00, // the left trigger, its mode, the right one's
                 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            vec![0x03, 0x55, 25, 0, 0, 0,
                 0x04, 0x00, 0x21,
                 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
        );
        let let_go = |trigger: u8| {
            let mut pt = vec![0x03, 0x55, 25, 0, 0, 0, trigger];
            pt.resize(29, 0);
            pt
        };
        let still = super::gamepad::rumble_plaintext(0, 0, 0);
        for (kind, takes) in [(2, true), (1, false), (0, false)] {
            let game = Buzzing {
                levels: (0, 0, 0, 0),
                hidout: vec![
                    effect(1, [0x21, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20]),
                    effect(0, [0x26, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
                ],
                ..Default::default()
            };
            // Every capability but the sensors, which the client would be asked for.
            let mut client = Playing::new(kind, 0x01cf, game);
            let mut want = vec![right.clone(), left.clone()];
            let mut rest = vec![still.clone(), let_go(0x08), let_go(0x04)];
            if !takes {
                want.clear();
                rest.truncate(1);
            }
            assert_eq!(client.hears(), want, "type {kind}");
            client.peer.follow_desk(false);
            assert_eq!(client.hears(), rest, "type {kind}, at rest");
        }
    }

    /// Pad 0's touch `event` of finger `pointer` on touchpad `pad`, at `x` of its width and `y` of
    /// its height.
    fn touch_msg(event: u8, pad: u8, pointer: u32, x: f32, y: f32) -> Vec<u8> {
        let mut b = 24u32.to_be_bytes().to_vec();
        b.extend_from_slice(&0x5500_0005u32.to_le_bytes());
        b.extend_from_slice(&[0, event, 0, pad]);
        b.extend_from_slice(&pointer.to_le_bytes());
        for v in [x, y, 0.5] {
            b.extend_from_slice(&f32::to_le_bytes(v));
        }
        msg(0x0206, &b)
    }

    /// A client's fingers on its controller's touchpad are the game's: each keeps its contact
    /// from down to up, whatever number the client gives it. One that never came down, a hover
    /// and a position that is no number move nothing.
    #[test]
    fn a_clients_touch_reaches_the_pads_touchpad() {
        let state = launched_state();
        let (tx, _rx) = channel();
        let mut peer = super::ControlPeer::new();
        let (pads, written) = recording_pads(&[GamepadPref::DualSense]);
        peer.pads = pads;
        let mut seq = 0;
        let mut after = |msg: &[u8]| {
            super::on_receive(&state, &client_seal(seq, msg), &mut peer, &tx, GRANT_ALL);
            seq += 1;
            written
                .take()
                .last()
                .map(|st| st.touch.map(|t| t.active.then_some((t.x, t.y))))
        };
        #[rustfmt::skip]
        let down = [
            0x06, 0x02, 28, 0, // input, its length
            0, 0, 0, 24, 0x05, 0x00, 0x00, 0x55, // size, big-endian, then the touch packet's magic
            0, 1, 0, 0, 7, 0, 0, 0, // pad, down, zero, touchpad, finger
            0, 0, 0x80, 0x3f, 0, 0, 0, 0, 0, 0, 0, 0x3f, // x 1.0, y 0.0, pressure 0.5
        ];
        assert_eq!(down[..], touch_msg(1, 0, 7, 1.0, 0.0), "the packet in full");
        after(&gamepad_msg());
        assert_eq!(after(&down), Some([Some((1919, 0)), None]));
        let two = [Some((1919, 0)), Some((0, 1079))];
        assert_eq!(after(&touch_msg(1, 0, 90, 0.0, 1.0)), Some(two), "a second");
        assert_eq!(after(&touch_msg(1, 0, 91, 0.5, 0.5)), None, "a third");
        assert_eq!(after(&touch_msg(3, 0, 92, 0.5, 0.5)), None, "never down");
        assert_eq!(after(&touch_msg(0, 0, 7, 0.5, 0.5)), None, "a hover");
        assert_eq!(after(&touch_msg(3, 0, 7, f32::NAN, 0.5)), None);
        let moved = [Some((0, 0)), two[1]];
        assert_eq!(after(&touch_msg(3, 0, 7, 0.0, 0.0)), Some(moved));
        assert_eq!(after(&touch_msg(2, 0, 7, 0.0, 0.0)), Some([None, two[1]]));
        assert_eq!(
            after(&touch_msg(1, 0, 8, 1.0, 0.0)),
            Some(two),
            "a free contact"
        );
        let lost = touch_msg(4, 0, 90, f32::NAN, f32::NAN);
        assert_eq!(after(&lost), Some([two[0], None]), "one cancelled");
        assert_eq!(after(&touch_msg(1, 0, 90, 0.0, 1.0)), Some(two));
        assert_eq!(after(&touch_msg(7, 0, 0, 0.0, 0.0)), Some([None, None]));
    }

    /// What pad 0's motion `sensor` reads on its three axes.
    fn motion_msg(sensor: u8, axes: [f32; 3]) -> Vec<u8> {
        let mut b = 20u32.to_be_bytes().to_vec();
        b.extend_from_slice(&0x5500_0006u32.to_le_bytes());
        b.extend_from_slice(&[0, sensor, 0, 0]);
        for v in axes {
            b.extend_from_slice(&f32::to_le_bytes(v));
        }
        msg(0x0206, &b)
    }

    /// A client's gyro, in degrees a second, and its accelerometer, in m/s², are the pad's in the
    /// units its device takes, on the same axes. Each comes in a packet of its own and leaves the
    /// other as it was. A value past the range reads as its end; one that is no number, and a
    /// sensor of another kind, move nothing.
    #[test]
    fn a_clients_motion_reaches_the_pad() {
        let state = launched_state();
        let (tx, _rx) = channel();
        let mut peer = super::ControlPeer::new();
        let (pads, written) = recording_pads(&[GamepadPref::DualSense]);
        peer.pads = pads;
        let mut seq = 0;
        let mut after = |msg: &[u8]| {
            super::on_receive(&state, &client_seal(seq, msg), &mut peer, &tx, GRANT_ALL);
            seq += 1;
            written.take().last().map(|st| (st.gyro, st.accel))
        };
        #[rustfmt::skip]
        let turn = [
            0x06, 0x02, 24, 0, // input, its length
            0, 0, 0, 20, 0x06, 0x00, 0x00, 0x55, // size, big-endian, then the motion packet's magic
            0, 2, 0, 0, // pad, gyro, zero
            0, 0, 0x80, 0x3f, 0, 0, 0x20, 0xc0, 0, 0, 0xfa, 0x43, // 1.0, -2.5, 500.0
        ];
        assert_eq!(
            turn[..],
            motion_msg(2, [1.0, -2.5, 500.0]),
            "the packet in full"
        );
        after(&gamepad_msg());
        let (turning, upright) = ([20, -50, 10_000], [0, 10_000, 0]);
        assert_eq!(after(&turn), Some((turning, upright)));
        let tilt = motion_msg(1, [-9.80665, 0.0, 4.903325]);
        assert_eq!(after(&tilt), Some((turning, [-10_000, 0, 5_000])));
        let fast = motion_msg(2, [2000.0, -2000.0, 0.0]);
        let ends = [i16::MAX, i16::MIN, 0];
        assert_eq!(after(&fast), Some((ends, [-10_000, 0, 5_000])));
        assert_eq!(after(&motion_msg(2, [0.0, f32::NAN, 0.0])), None);
        assert_eq!(after(&motion_msg(3, [1.0, 1.0, 1.0])), None);
    }

    /// A client is asked for the motion its controller declared, in these bytes, while its pad
    /// is a kind that has it and may play: once as that begins, and told to stop as it ends. A
    /// controller plugged in again is asked again.
    #[test]
    fn a_client_is_asked_for_motion_while_its_pad_can_use_it() {
        let quiet = || Buzzing {
            levels: (0, 0, 0, 0),
            hidout: vec![],
            ..Default::default()
        };
        // Type, length, pad, rate, sensor.
        let ask = |sensor: u8, hz: u8| vec![0x01, 0x55, 5, 0, 0, 0, hz, 0, sensor];
        let (start, stop) = ([ask(1, 250), ask(2, 250)], [ask(1, 0), ask(2, 0)]);
        let mut client = Playing::new(3, 0x0032, quiet());
        assert_eq!(client.hears(), start);
        assert_eq!(client.hears(), Vec::<Vec<u8>>::new(), "once");
        client.peer.follow_desk(false);
        let mut rest = vec![super::gamepad::rumble_plaintext(0, 0, 0)];
        rest.extend(stop.clone());
        assert_eq!(client.hears(), rest, "off the console");
        client.peer.follow_desk(true);
        assert_eq!(client.hears(), start, "back on it");
        client.grants = GRANT_ALL & !GRANT_GAMEPAD;
        assert_eq!(client.hears(), stop, "its grant withdrawn");
        client.grants = GRANT_ALL;
        assert_eq!(client.hears(), start, "granted again");
        client.send(2, &gamepad_msg_with(0));
        assert_eq!(client.hears(), stop, "unplugged");
        client.send(3, &gamepad_msg());
        assert_eq!(client.hears(), start, "plugged in again");
        client.send(4, &gamepad_msg_with(0));
        client.send(5, &gamepad_msg());
        assert_eq!(client.hears(), start, "both between two passes");
        client.peer.pads.router.owner[0] = Some(GamepadPref::XboxOne);
        assert_eq!(client.hears(), stop, "a pad with no motion");
        for (caps, want) in [
            (0x0010, vec![ask(1, 250)]),
            (0x0020, vec![ask(2, 250)]),
            (0x0002, vec![]),
        ] {
            let mut client = Playing::new(3, caps, quiet());
            assert_eq!(client.hears(), want, "capabilities {caps:#06x}");
        }
    }

    /// Two touchpads on the client's controller are the left and the right one: on a DualSense,
    /// its two halves. The second counts only from a controller that declared two.
    #[test]
    fn a_controllers_two_touchpads_stay_apart() {
        for (caps, want) in [
            (0x0108, [Some((959, 0)), Some((960, 1079))]),
            (0x0008, [Some((1919, 0)), None]),
        ] {
            let state = launched_state();
            let (tx, _rx) = channel();
            let mut peer = super::ControlPeer::new();
            let (pads, written) = recording_pads(&[GamepadPref::DualSense]);
            peer.pads = pads;
            peer.pads.session.pinned = true;
            for (seq, msg) in [
                arrival_with(0, caps),
                gamepad_msg(),
                touch_msg(1, 0, 0, 1.0, 0.0),
                touch_msg(1, 1, 0, 0.0, 1.0),
            ]
            .iter()
            .enumerate()
            {
                let sealed = client_seal(seq as u32, msg);
                super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL);
            }
            let last = written.take().pop().expect("a report");
            let touch = last.touch.map(|t| t.active.then_some((t.x, t.y)));
            assert_eq!(touch, want, "capabilities {caps:#06x}");
        }
    }

    /// A touch on a pad whose client may not move the pointer stays on that pad, which is marked
    /// so its touchpad moves none, and nothing goes to the injector. Off the console, or without
    /// the pad's own grant, it goes nowhere.
    #[test]
    fn a_touch_on_a_gamepad_only_pad_moves_no_pointer() {
        for (grants, desk, lands) in [
            (GRANT_ALL & !GRANT_POINTER, true, true),
            (GRANT_ALL & !GRANT_GAMEPAD, true, false),
            (GRANT_ALL & !GRANT_POINTER, false, false),
        ] {
            let state = launched_state();
            let (tx, rx) = channel();
            let mut peer = super::ControlPeer::new();
            let (pads, written) = recording_pads(&[GamepadPref::SwitchPro]);
            peer.pads = pads;
            let sealed = client_seal(0, &gamepad_msg());
            super::on_receive(&state, &sealed, &mut peer, &tx, GRANT_ALL & !GRANT_POINTER);
            written.take();
            peer.desk = desk;
            let sealed = client_seal(1, &touch_msg(1, 0, 0, 0.5, 0.5));
            super::on_receive(&state, &sealed, &mut peer, &tx, grants);
            let touched = written.take().iter().any(|st| st.touch[0].active);
            let case = format!("grants {grants:#x}, on the console: {desk}");
            assert_eq!(touched, lands, "{case}");
            assert!(peer.pads.router.backends.gamepad_only, "{case}");
            assert_eq!(rx.try_iter().count(), 0, "{case}");
        }
    }

    /// A Moonlight pad takes a host-wide slot: alone, wire 0 is slot 0; beside a native
    /// session that holds slot 0, it is made elsewhere and still answers to wire 0.
    #[test]
    fn moonlight_pads_take_host_wide_slots() {
        use super::{GamepadEvent, GamepadFrame, SessionPads};
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool, RELEASE_GRACE};
        let pool = || -> &'static PadSlotPool { Box::leak(Box::new(PadSlotPool::new())) };
        let frame = |index, active_mask| {
            GamepadEvent::State(GamepadFrame {
                index,
                active_mask,
                ..Default::default()
            })
        };
        let os = |placed: Option<super::Placed>| match placed.map(|p| p.ev) {
            Some(GamepadEvent::State(f)) => Some((f.index, f.active_mask)),
            Some(GamepadEvent::Arrival { index, .. }) => Some((i16::from(index), 0)),
            None => None,
        };
        let now = std::time::Instant::now();

        let mut lone = SessionPads::with_slots(PadSlotMap::with_pool(pool()));
        assert_eq!(os(lone.place(&frame(0, 0b1), now)), Some((0, 0b1)));

        let shared = pool();
        let mut native = PadSlotMap::with_pool(shared);
        assert_eq!(native.claim_for(0), Some(0));
        let mut gs = SessionPads::with_slots(PadSlotMap::with_pool(shared));
        assert_eq!(os(gs.place(&frame(0, 0b1), now)), Some((1, 0b10)));
        let arrival = GamepadEvent::Arrival {
            index: 1,
            kind: 1,
            capabilities: 0,
            audio_caps: 0,
        };
        assert_eq!(os(gs.place(&arrival, now)), Some((2, 0)));
        assert_eq!(
            gs.router.slots.wire_of(1),
            Some(0),
            "rumble on slot 1 is wire pad 0"
        );
        assert_eq!(native.wire_of(1), None);

        // Wire 0 unplugs: the frame reaches its device, and the slot follows it out.
        assert_eq!(os(gs.place(&frame(0, 0b10), now)), Some((1, 0b100)));
        gs.router
            .slots
            .release_due(now + RELEASE_GRACE - std::time::Duration::from_millis(1));
        assert_eq!(
            gs.router.slots.slot_of(0),
            Some(1),
            "held through the device's grace"
        );
        gs.router.slots.release_due(now + RELEASE_GRACE);
        assert_eq!(gs.router.slots.slot_of(0), None);

        assert_eq!(
            os(gs.place(&frame(3, 0), now)),
            None,
            "no slot, nothing to remove"
        );
        assert_eq!(os(gs.place(&frame(-1, 0xffff), now)), None);
        assert_eq!(os(gs.place(&frame(16, 0xffff), now)), None);
    }

    /// A live session ends on the tick its owner's access runs out: on the deadline's own
    /// second, and once the record is deleted. Both end it as a quit, and its summary says
    /// `stopped_by_operator` as a native session's does. Before that it plays on.
    #[test]
    fn a_live_session_ends_the_tick_its_access_runs_out() {
        use crate::native_pairing::{Access, NativePairing};
        let _registry = crate::session_status::tests::registry_lock();
        let owner = [0xef; 32];
        let fp_hex = hex::encode(owner);
        let p = crate::test_support::scratch().join("pf-gs-access-ends.json");
        let np =
            std::sync::Arc::new(NativePairing::load_with(Some(p.clone()), None, false).unwrap());
        let until = |expires_unix| Access {
            grants: GRANT_ALL,
            expires_unix,
            until_disconnect: false,
        };
        let now = crate::clock::unix_secs();
        let expire =
            |np: &NativePairing| assert!(np.set_access(&fp_hex, until(Some(now))).unwrap());
        let unpair = |np: &NativePairing| assert!(np.remove(&fp_hex).unwrap());
        for (why, end) in [
            ("expiry", &expire as &dyn Fn(&NativePairing)),
            ("unpair", &unpair),
        ] {
            np.add_with_access("Deck", &fp_hex, Some(until(Some(now + 600))))
                .unwrap();
            let state = launched_state();
            *state.launch.lock().unwrap() = launched(None).map(|l| super::LaunchSession {
                gcm_key: KEY,
                owner_fp: Some(owner),
                ..l
            });
            let _ = state.access.set(np.clone());
            let (_row, life) = crate::session_status::tests::fake_compat();
            let mut access = None;
            let mut peer = super::ControlPeer::new();
            let (tx, _rx) = channel();
            super::tick_access(&mut access, &state, &mut peer, &tx);
            assert!(
                state.launch.lock().unwrap().is_some(),
                "{why}: plays before"
            );
            end(&np);
            super::tick_access(&mut access, &state, &mut peer, &tx);
            assert!(state.launch.lock().unwrap().is_none(), "{why}: ended");
            assert!(
                state.quit.load(Ordering::SeqCst),
                "{why}: a quit, not a drop"
            );
            assert!(access.is_none(), "{why}");
            let operator = Some(crate::events::SessionEndReason::StoppedByOperator);
            assert_eq!(life.reason(), operator, "{why}");
        }
        let _ = std::fs::remove_file(&p);
    }

    /// A control peer that replaces the tracked one lets go of what the first held: its key
    /// comes up and its queued key no longer types. The same peer again releases nothing.
    #[test]
    fn a_peer_that_replaces_another_releases_what_the_first_held() {
        let state = launched_state();
        let mut peer = super::ControlPeer::new();
        let (tx, rx) = channel();
        peer.track(&state, rusty_enet::PeerID(0), &tx);
        super::on_receive(
            &state,
            &client_seal(0, &key_msg(true, 30)),
            &mut peer,
            &tx,
            GRANT_ALL,
        );
        let press = rx.try_recv().expect("the key-down is queued");
        peer.track(&state, rusty_enet::PeerID(0), &tx);
        assert!(rx.try_recv().is_err(), "the same peer keeps its keys");
        assert!(press.admitted());
        peer.track(&state, rusty_enet::PeerID(1), &tx);
        let ups: Vec<_> = rx.try_iter().map(|q| (q.ev.kind, q.ev.code)).collect();
        assert_eq!(ups, [(InputKind::KeyUp, 30)]);
        assert!(
            !press.admitted(),
            "the first peer's queued key no longer types"
        );
        assert!(peer.held.is_empty());
        assert_eq!(peer.id, Some(rusty_enet::PeerID(1)));
    }

    /// A Moonlight device's pads take the player number the operator picked for it. Without a
    /// pick, a reconnect plays on the number it had, as a native device's does.
    #[test]
    fn a_moonlight_devices_pads_take_its_player_number() {
        use crate::native_pairing::NativePairing;
        /// High enough that no other test's pads on the host-wide pool reach it.
        const PLAYER: u8 = 13;
        let owner = [0xd3; 32];
        let fp_hex = hex::encode(owner);
        let p = crate::test_support::scratch().join("pf-gs-player-number.json");
        let np = std::sync::Arc::new(NativePairing::load_with(Some(p), None, false).unwrap());
        np.add("Deck", &fp_hex).unwrap();
        assert!(np.set_pad_slot(&fp_hex, Some(PLAYER)).unwrap());
        let state = launched_state();
        if let Some(launch) = state.launch.lock().unwrap().as_mut() {
            launch.owner_fp = Some(owner);
        }
        let _ = state.access.set(np.clone());
        let mut peer = super::ControlPeer::new();
        let (tx, _rx) = channel();

        peer.track(&state, rusty_enet::PeerID(0), &tx);
        assert_eq!(
            peer.pads.router.slots.claim_for(0),
            Some(PLAYER),
            "the pick"
        );
        assert!(np.set_pad_slot(&fp_hex, None).unwrap());
        peer.reset(&tx);
        peer.track(&state, rusty_enet::PeerID(0), &tx);
        assert_eq!(
            peer.pads.router.slots.claim_for(0),
            Some(PLAYER),
            "a reconnect"
        );
    }

    /// A removal sent again restarts the pad's grace: the slot goes back 400 ms after the last
    /// one, and a re-plug after that lands on the same slot.
    #[test]
    fn a_removal_sent_twice_restarts_a_moonlight_pads_grace() {
        use super::{GamepadEvent, GamepadFrame, SessionPads};
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        let ms = std::time::Duration::from_millis;
        let frame = |active_mask| {
            GamepadEvent::State(GamepadFrame {
                index: 0,
                active_mask,
                ..Default::default()
            })
        };
        let os = |placed: Option<super::Placed>| match placed.map(|p| p.ev) {
            Some(GamepadEvent::State(f)) => Some((f.index, f.active_mask)),
            _ => None,
        };
        let pool: &'static PadSlotPool = Box::leak(Box::new(PadSlotPool::new()));
        let mut gs = SessionPads::with_slots(PadSlotMap::with_pool(pool));
        let t = std::time::Instant::now();
        assert_eq!(os(gs.place(&frame(0b1), t)), Some((0, 0b1)));
        assert_eq!(os(gs.place(&frame(0), t)), Some((0, 0)));
        assert_eq!(os(gs.place(&frame(0), t + ms(300))), Some((0, 0)));
        gs.router.slots.release_due(t + ms(699));
        assert_eq!(
            gs.router.slots.slot_of(0),
            Some(0),
            "the second removal restarted it"
        );
        gs.router.slots.release_due(t + ms(700));
        assert_eq!(gs.router.slots.slot_of(0), None);
        assert_eq!(os(gs.place(&frame(0b1), t + ms(800))), Some((0, 0b1)));
    }

    /// A Steam Controller a native client streamed leaves its identity on its slot. A Moonlight
    /// pad there clears it before its device is built, and answers as itself.
    #[test]
    fn a_moonlight_pad_takes_no_earlier_sessions_identity() {
        use super::{GamepadEvent, GamepadFrame, SessionPads};
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool};
        use crate::inject::triton_proto::{identity_for, stage_identity, Sc2Identity};
        /// The pool's last: other tests build their pads on the first ones.
        const SLOT: u8 = 15;
        let pool: &'static PadSlotPool = Box::leak(Box::new(PadSlotPool::new()));
        let mut others = PadSlotMap::with_pool(pool);
        for wire in 0..usize::from(SLOT) {
            others.claim_for(wire);
        }
        let mut gs = SessionPads::with_slots(PadSlotMap::with_pool(pool));
        gs.router.kinds = [GamepadPref::DualSense; super::MAX_PADS];
        let fake = crate::inject::fake_pads::Recording::default();
        gs.router.backends.fake(GamepadPref::DualSense, fake);
        let theirs = Sc2Identity::from_wire(&punktfunk_core::quic::PadIdentity {
            serial: "FXA0000000001".into(),
            ..Default::default()
        });
        stage_identity(SLOT, theirs.map(std::sync::Arc::new));
        assert!(identity_for(SLOT).is_some());
        gs.handle(&GamepadEvent::State(GamepadFrame {
            active_mask: 1,
            ..Default::default()
        }));
        assert_eq!(gs.router.slots.slot_of(0), Some(SLOT));
        assert!(identity_for(SLOT).is_none());
    }

    /// The rumble pump gives back the slot of a removed pad once its grace has run.
    #[test]
    fn the_rumble_pump_releases_a_removed_pads_slot() {
        use super::{GamepadEvent, GamepadFrame, SessionPads};
        use crate::inject::pad_pool::{PadSlotMap, PadSlotPool, RELEASE_GRACE};
        let frame = |active_mask| {
            GamepadEvent::State(GamepadFrame {
                index: 0,
                active_mask,
                ..Default::default()
            })
        };
        let pool: &'static PadSlotPool = Box::leak(Box::new(PadSlotPool::new()));
        let mut gs = SessionPads::with_slots(PadSlotMap::with_pool(pool));
        let now = std::time::Instant::now();
        assert!(gs.place(&frame(0b1), now).is_some());
        assert!(gs.place(&frame(0), now - RELEASE_GRACE).is_some());
        assert_eq!(
            gs.router.slots.slot_of(0),
            Some(0),
            "held until something frees it"
        );
        gs.pump(true);
        assert_eq!(
            gs.router.slots.slot_of(0),
            None,
            "the pump left the slot held"
        );
        assert!(!pool.is_taken(0), "the pool never got the slot back");
    }
}
