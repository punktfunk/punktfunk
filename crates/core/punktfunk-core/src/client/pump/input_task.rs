//! Embedder events → QUIC datagrams.
//!
//! Toward `HOST_CAP_GAMEPAD_STATE`, per-transition gamepad events fold into seq-stamped
//! `GamepadSnapshot`s. The datagram plane drops, reorders, and sheds oldest-first at the 4 KiB
//! send cap, so a lost edge would leave a held trigger stuck until the next change. Snapshots
//! heal on the next send; seq drops stale reorders; a 100 ms refresh of every touched pad bounds
//! loss to one interval (the host's rumble lease renewal is the same idea), and one that changes
//! buttons goes out again within milliseconds ([`CHANGE_REPEATS`]). Keyboard/mouse/touch pass
//! through. An older host keeps the legacy per-transition gamepad events. `HOST_CAP_PAD_AUDIO`
//! gates flags bits 8/9; without it the whole flags word is the pad index. Events already queued
//! behind the one just received fold into the same snapshot, so a pad report an embedder pushes
//! as one event per axis leaves as one datagram. The drain never waits.
//!
//! A full controller-mouse pad ([`super::super::pad_mouse`]) bypasses the fold: its host
//! snapshot stays neutral and alive on the refresh, and its events become pointer, scroll and
//! key events. A touchpad-mode pad folds as usual except its touchpad click; its touchpads, like
//! a full pad's, arrive as contacts and move the pointer.
//!
//! Every datagram passes the live grants ([`granted`]): what they refuse never goes out. A pad's
//! arrival and removal always go out. The host drops the same events; the gate runs after the
//! controller-mouse fold, so those pads need only the pointer grant.

use super::super::pad_mouse::{PadMouse, TICK};
use super::super::pad_touch::Contact;
use super::*;
use crate::input::gamepad::BTN_TOUCHPAD;
use crate::input::scroll::ScrollOutput;
use crate::input::{GamepadSnapshot, InputKind, PadMouseMode, MAX_PADS, TAP_HOLD, TAP_RELEASE};
use crate::quic::CHANGE_REPEATS;

/// What the input task reads beside its queue.
pub(super) struct MouseArgs {
    /// Live grants (pointer and key outputs each need theirs), the stream mode pointer speed
    /// scales with, the invert-scroll toggle, the pad-mouse request and pad-audio caps.
    pub(super) client: Arc<ClientShared>,
    /// Host advertised `HOST_CAP2_SCROLL`: normalized events go out unchanged.
    pub(super) normalized_scroll: bool,
    /// The session runs `FEATURE_SCROLL_AXIS_UNITS`: axis-unit scroll keeps its mark.
    pub(super) scroll_axis_units: bool,
    /// The control stream's writer, toward a host that reads key, mouse-button and text
    /// events there (`HOST_CAP2_INPUT_EDGES`). `None` keeps every event on the datagram plane.
    pub(super) edges: Option<tokio::sync::mpsc::Sender<CtrlRequest>>,
}

/// The final outbound gate for every ordinary input event — raw embedder sends
/// and controller-mouse output share it, so validation, the invert toggle, the
/// old-host `MouseScroll` conversion and the key lane each happen exactly once.
fn send_input(conn: &ClientConn, out: &mut ScrollOutput, args: &MouseArgs, ev: InputEvent) {
    let invert = args
        .client
        .scroll_invert
        .load(std::sync::atomic::Ordering::Relaxed);
    let Some(ev) = out.prepare(ev, invert) else {
        return;
    };
    if !granted(&args.client.access_grants, ev) {
        return;
    }
    // An edge goes reliable when the host reads it there. A full control queue means
    // the control task is wedged; the datagram is then the better bet than a stall.
    if let Some(ctrl) = args.edges.as_ref().filter(|_| is_edge(ev.kind)) {
        if ctrl.try_send(CtrlRequest::InputEdge(ev)).is_ok() {
            return;
        }
    }
    let _ = conn.send_datagram(ev.wire());
}

/// The kinds whose loss sticks: a dropped release holds the key or button, a dropped
/// character is missing text. Text shares the lane so an IME's Backspaces stay ahead of it.
fn is_edge(kind: InputKind) -> bool {
    matches!(
        kind,
        InputKind::KeyDown
            | InputKind::KeyUp
            | InputKind::MouseButtonDown
            | InputKind::MouseButtonUp
            | InputKind::TextInput
    )
}

/// Whether the live grants let `ev` out ([`crate::quic::input_passes`]).
fn granted(grants: &AtomicU32, ev: InputEvent) -> bool {
    let grants = grants.load(std::sync::atomic::Ordering::Relaxed);
    crate::quic::input_passes(grants, ev.kind)
}

/// Send `ev` as a datagram when the live grants cover it.
fn send_granted(conn: &ClientConn, grants: &AtomicU32, ev: InputEvent) {
    if granted(grants, ev) {
        let _ = conn.send_datagram(ev.wire());
    }
}

fn send_all(conn: &ClientConn, out: &mut ScrollOutput, args: &MouseArgs, evs: Vec<InputEvent>) {
    for ev in evs {
        send_input(conn, out, args, ev);
    }
}

/// Match the translator to the embedder's masks under the live grants. A pad changing mode
/// releases what it held first. A full-mouse pad's host snapshot goes neutral; a touchpad-mode
/// pad's loses only its touchpad click. No pointer grant clears every mode.
fn sync_mouse(
    conn: &ClientConn,
    mouse: &mut PadMouse,
    args: &MouseArgs,
    out: &mut ScrollOutput,
    pads: &mut [Option<GamepadSnapshot>; MAX_PADS],
    dirty: &mut [bool; MAX_PADS],
) {
    let grants = args
        .client
        .access_grants
        .load(std::sync::atomic::Ordering::Relaxed);
    if grants & crate::quic::GRANT_POINTER == 0 {
        args.client.pad_mouse.clear_all();
    }
    let full = args.client.pad_mouse.active(grants);
    let touchpad = args.client.pad_mouse.touchpad_active(grants);
    for idx in 0..MAX_PADS {
        let bit = 1u16 << idx;
        let want = if full & bit != 0 {
            PadMouseMode::Full
        } else if touchpad & bit != 0 {
            PadMouseMode::Touchpad
        } else {
            PadMouseMode::Off
        };
        let have = mouse.mode(idx);
        if want == have {
            continue;
        }
        if have != PadMouseMode::Off {
            send_all(conn, out, args, mouse.leave(idx));
        }
        if want == PadMouseMode::Off {
            continue;
        }
        let pad = idx as u8;
        mouse.enter(
            idx,
            want,
            pads[idx].unwrap_or(GamepadSnapshot {
                pad,
                ..Default::default()
            }),
        );
        if let Some(snap) = pads[idx].as_mut() {
            *snap = if want == PadMouseMode::Full {
                GamepadSnapshot {
                    pad,
                    seq: snap.seq,
                    ..Default::default()
                }
            } else {
                GamepadSnapshot {
                    buttons: snap.buttons & !BTN_TOUCHPAD,
                    ..*snap
                }
            };
            dirty[idx] = true;
        }
    }
}

/// Per pad: the buttons last stamped, and the copies still owed of a snapshot that changed them,
/// at [`CHANGE_REPEATS`]. A copy is the same datagram with the same seq: the host applies the
/// first that lands and drops the rest as stale, so a tap whose press is lost still reaches the
/// game, in order, ahead of its release.
#[derive(Default)]
struct EdgeRepeats {
    buttons: [u32; MAX_PADS],
    /// The datagram, when it went out, and how many [`CHANGE_REPEATS`] have followed it.
    owed: [Option<(InputEvent, tokio::time::Instant, usize)>; MAX_PADS],
}

impl EdgeRepeats {
    /// Pad `idx` just sent `snap`. It supersedes the copies owed there, and owes its own when
    /// its buttons changed; an axis-only change owes none.
    fn sent(&mut self, idx: usize, snap: &GamepadSnapshot, now: tokio::time::Instant) {
        let changed = std::mem::replace(&mut self.buttons[idx], snap.buttons) != snap.buttons;
        self.owed[idx] = changed.then(|| (snap.to_event(), now, 0));
    }

    /// Pad `idx` was removed: nothing more goes out for it, and its next state starts at rest.
    fn forget(&mut self, idx: usize) {
        self.buttons[idx] = 0;
        self.owed[idx] = None;
    }

    fn next_due(&self) -> Option<tokio::time::Instant> {
        let due = |&(_, at, n): &(InputEvent, tokio::time::Instant, usize)| at + CHANGE_REPEATS[n];
        self.owed.iter().flatten().map(due).min()
    }

    /// Hands each copy due by `now` to `send`. A pad whose copies fell behind sends one.
    fn send_due(&mut self, now: tokio::time::Instant, mut send: impl FnMut(InputEvent)) {
        for slot in &mut self.owed {
            let Some((ev, at, n)) = slot else { continue };
            let reached = CHANGE_REPEATS.iter().filter(|&&d| *at + d <= now).count();
            if reached > *n {
                send(*ev);
                *n = reached;
            }
            if *n == CHANGE_REPEATS.len() {
                *slot = None;
            }
        }
    }
}

/// Releases the embedder marked [`TAP_RELEASE`], in queue order, each with when it is due:
/// [`TAP_HOLD`] after it was queued.
#[derive(Default)]
struct TapReleases(std::collections::VecDeque<(InputEvent, tokio::time::Instant)>);

impl TapReleases {
    /// Hands `ev` to `send`; a marked release is parked instead, without the bit. Ahead of `ev`
    /// go the parked releases it must not meet still held: every key's before a key press or
    /// typed text, every button's before a button press or a pointer move, and its own key's
    /// or button's before a release. A parked release only ever leaves sooner.
    fn pass(
        &mut self,
        ev: InputEvent,
        now: tokio::time::Instant,
        mut send: impl FnMut(InputEvent),
    ) {
        let (up, every) = match ev.kind {
            InputKind::KeyDown | InputKind::TextInput => (InputKind::KeyUp, true),
            InputKind::MouseButtonDown | InputKind::MouseMove | InputKind::MouseMoveAbs => {
                (InputKind::MouseButtonUp, true)
            }
            InputKind::KeyUp | InputKind::MouseButtonUp => (ev.kind, false),
            _ => return send(ev),
        };
        self.0.retain(|&(owed, _)| {
            let early = owed.kind == up && (every || owed.code == ev.code);
            if early {
                send(owed);
            }
            !early
        });
        // The bit is a mark on a key or a button only: a mouse move's same bit is its own.
        let marked = ev.flags & TAP_RELEASE != 0
            && !matches!(
                ev.kind,
                InputKind::MouseMove | InputKind::MouseMoveAbs | InputKind::TextInput
            );
        let ev = InputEvent {
            flags: if marked {
                ev.flags & !TAP_RELEASE
            } else {
                ev.flags
            },
            ..ev
        };
        if marked && ev.kind == up {
            self.0.push_back((ev, now + TAP_HOLD));
        } else {
            send(ev);
        }
    }

    fn next_due(&self) -> Option<tokio::time::Instant> {
        self.0.front().map(|&(_, at)| at)
    }

    /// Hands each release due by `now` to `send`, in queue order.
    fn send_due(&mut self, now: tokio::time::Instant, mut send: impl FnMut(InputEvent)) {
        while let Some(&(ev, _)) = self.0.front().filter(|&&(_, at)| at <= now) {
            self.0.pop_front();
            send(ev);
        }
    }
}

/// One seq-stamped snapshot per pad flagged in `dirty`; clears the flags. Each send replaces
/// the pad's owed copies ([`EdgeRepeats::sent`]). A snapshot the grants refuse takes no seq: a
/// removal goes out without the grant, and one stamped 128 past the last snapshot the host heard
/// reads as stale there.
fn flush_dirty(
    conn: &ClientConn,
    grants: &AtomicU32,
    pads: &mut [Option<GamepadSnapshot>; MAX_PADS],
    seq: &mut [u8; MAX_PADS],
    dirty: &mut [bool; MAX_PADS],
    repeats: &mut EdgeRepeats,
) {
    for idx in 0..MAX_PADS {
        if !std::mem::take(&mut dirty[idx]) {
            continue;
        }
        if let Some(snap) = pads[idx].as_mut().filter(|s| granted(grants, s.to_event())) {
            seq[idx] = seq[idx].wrapping_add(1);
            snap.seq = seq[idx];
            send_granted(conn, grants, snap.to_event());
            repeats.sent(idx, snap, tokio::time::Instant::now());
        }
    }
}

pub(super) async fn run(
    conn: ClientConn,
    mut input_rx: tokio::sync::mpsc::UnboundedReceiver<InputEvent>,
    mut pad_touch_rx: tokio::sync::mpsc::UnboundedReceiver<Contact>,
    gamepad_snapshots: bool,
    // HOST_CAP_PAD_AUDIO: only then do arrivals carry flags 8/9. An older host
    // reads the whole flags word as the pad index and would drop the kind.
    pad_audio: bool,
    mouse_args: MouseArgs,
) {
    use std::sync::atomic::Ordering;
    // bit0 haptics, bit1 speaker. Fed by [`NativeClient::set_pad_audio_caps`] and
    // by arrival events that already carry the bits.
    let pad_audio_caps = &mouse_args.client.pad_audio_caps;
    let mut mouse = PadMouse::default();
    // One seam for every outbound input event: Scroll stays whole toward a
    // normalized host, converts once to MouseScroll against an older one, and
    // the live invert flag applies to both plus controller-mouse output.
    let mut scroll_out =
        ScrollOutput::new(mouse_args.normalized_scroll, mouse_args.scroll_axis_units);
    let mut mouse_tick = tokio::time::interval(TICK);
    mouse_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Unset while no stick is deflected, so a fresh push starts from one nominal tick.
    let mut last_mouse_tick: Option<std::time::Instant> = None;
    // Slot appears on the first event for that index; refresh never invents a pad.
    let mut pads: [Option<GamepadSnapshot>; MAX_PADS] = [None; MAX_PADS];
    // Pads folded into since their last send — see [`flush_dirty`].
    let mut dirty = [false; MAX_PADS];
    // Wrapping seq persists across remove/re-add on the same index. Removal takes
    // seq+1; a re-add continues, so the host does not reject a restarted-at-0 seq.
    let mut seq: [u8; MAX_PADS] = [0; MAX_PADS];
    // Removal re-sends still owed. A single lost removal strands a ghost pad; a few
    // time-spread seq-rising repeats, canceled the moment the pad is driven again.
    const REMOVE_RESENDS: u8 = 2;
    let mut remove_owed: [u8; MAX_PADS] = [0; MAX_PADS];
    // Declared kind, its placed mark, and owed re-sends. The host needs the kind before the
    // first frame (mixed types); same lossy-plane burst as removal.
    const ARRIVAL_RESENDS: u8 = 2;
    let mut arrival: [Option<(u8, u32)>; MAX_PADS] = [None; MAX_PADS];
    let mut arrival_owed: [u8; MAX_PADS] = [0; MAX_PADS];
    // Caps the last arrival actually carried. `set_pad_audio_caps` cannot reach this
    // task, so the tick re-arms the burst when the live registry moves.
    let mut arrival_caps_sent: [u8; MAX_PADS] = [0; MAX_PADS];
    let caps_now = |idx: usize| -> u8 {
        if pad_audio {
            pad_audio_caps[idx].load(Ordering::Relaxed)
        } else {
            0
        }
    };
    // Index plus bits 8/9 toward a PAD_AUDIO host; else byte-identical to the index.
    let arrival_flags = |idx: usize| -> u32 {
        let caps = caps_now(idx);
        crate::input::encode_gamepad_arrival(idx as u8, caps)
    };
    let mut refresh = tokio::time::interval(Duration::from_millis(100));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut repeats = EdgeRepeats::default();
    let repeat_at = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(repeat_at);
    // Owed releases die with the task: the host lifts what a session held when it ends.
    let mut taps = TapReleases::default();
    let tap_at = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(tap_at);
    loop {
        let repeat_due = repeats.next_due();
        if let Some(at) = repeat_due.filter(|&at| at != repeat_at.deadline()) {
            repeat_at.as_mut().reset(at);
        }
        let tap_due = taps.next_due();
        if let Some(at) = tap_due.filter(|&at| at != tap_at.deadline()) {
            tap_at.as_mut().reset(at);
        }
        tokio::select! {
            ev = input_rx.recv() => {
                let Some(first) = ev else { break };
                let mut pending = Some(first);
                while let Some(ev) = pending.take().or_else(|| input_rx.try_recv().ok()) {
                    let idx = ev.flags as usize;
                    if ev.kind == InputKind::GamepadButton
                        && ev.code == BTN_TOUCHPAD
                        && mouse.mode(idx) != PadMouseMode::Off
                    {
                        flush_dirty(&conn, &mouse_args.client.access_grants, &mut pads, &mut seq, &mut dirty, &mut repeats);
                        let grants = mouse_args.client.access_grants.load(Ordering::Relaxed);
                        send_all(&conn, &mut scroll_out, &mouse_args, mouse.touchpad_click(idx, ev.x != 0, grants));
                        continue;
                    }
                    if matches!(ev.kind, InputKind::GamepadButton | InputKind::GamepadAxis)
                        && mouse.is_on(idx)
                    {
                        flush_dirty(&conn, &mouse_args.client.access_grants, &mut pads, &mut seq, &mut dirty, &mut repeats);
                        let grants = mouse_args.client.access_grants.load(Ordering::Relaxed);
                        send_all(&conn, &mut scroll_out, &mouse_args, mouse.fold(idx, &ev, grants));
                        continue;
                    }
                    if ev.kind == InputKind::GamepadRemove && mouse.mode(idx) != PadMouseMode::Off {
                        send_all(&conn, &mut scroll_out, &mouse_args, mouse.leave(idx));
                        mouse_args.client.pad_mouse.clear(idx);
                    }
                    if gamepad_snapshots
                        && matches!(ev.kind, InputKind::GamepadButton | InputKind::GamepadAxis)
                        && idx < MAX_PADS
                    {
                        // Driven again: cancel owed removal (fresh snapshot seq already wins).
                        remove_owed[idx] = 0;
                        let snap = pads[idx].get_or_insert(GamepadSnapshot {
                            pad: idx as u8,
                            ..Default::default()
                        });
                        // Unknown axis: nothing to send (host legacy fold drops them too).
                        dirty[idx] |= snap.fold(&ev);
                        continue;
                    }
                    // Anything else goes out behind the snapshots folded so far.
                    flush_dirty(&conn, &mouse_args.client.access_grants, &mut pads, &mut seq, &mut dirty, &mut repeats);
                    if gamepad_snapshots && ev.kind == InputKind::GamepadRemove && idx < MAX_PADS {
                        // Seq-stamped removal in the shared seq space so no reorder resurrects
                        // the pad. Arm the burst; drop owed arrival (a re-plug sends its own).
                        pads[idx] = None;
                        arrival[idx] = None;
                        arrival_owed[idx] = 0;
                        repeats.forget(idx);
                        seq[idx] = seq[idx].wrapping_add(1);
                        remove_owed[idx] = REMOVE_RESENDS;
                        let rem = crate::input::InputEvent {
                            flags: crate::input::encode_gamepad_remove(idx as u8, seq[idx]),
                            ..ev
                        };
                        send_granted(&conn, &mouse_args.client.access_grants, rem);
                        continue;
                    }
                    if gamepad_snapshots && ev.kind == InputKind::GamepadArrival {
                        // Index is the low byte; bits 8/9 may carry caps (raw events). Fold
                        // them into the registry so the burst keeps them.
                        let (pad, ev_caps) = crate::input::decode_gamepad_arrival(ev.flags);
                        let idx = pad as usize;
                        if idx < MAX_PADS {
                            if ev_caps != 0 {
                                pad_audio_caps[idx].fetch_or(ev_caps, Ordering::Relaxed);
                            }
                            // Kind + burst so the host learns it before the first frame under loss.
                            let placed = ev.flags & crate::input::ARRIVAL_FLAG_PLACED;
                            arrival[idx] = Some((ev.code as u8, placed));
                            arrival_owed[idx] = ARRIVAL_RESENDS;
                            arrival_caps_sent[idx] = caps_now(idx);
                            let arr = crate::input::InputEvent {
                                flags: arrival_flags(idx) | placed,
                                ..ev
                            };
                            send_granted(&conn, &mouse_args.client.access_grants, arr);
                            continue;
                        }
                    }
                    taps.pass(ev, tokio::time::Instant::now(), |ev| {
                        send_input(&conn, &mut scroll_out, &mouse_args, ev)
                    });
                }
                flush_dirty(&conn, &mouse_args.client.access_grants, &mut pads, &mut seq, &mut dirty, &mut repeats);
                if !mouse.moving() {
                    last_mouse_tick = None;
                }
                let live = (0..MAX_PADS)
                    .filter(|&i| pads[i].is_some() || arrival[i].is_some())
                    .fold(0u16, |m, i| m | 1 << i);
                mouse_args.client.pad_mouse.set_live(live);
            }
            _ = mouse_args.client.pad_mouse.changed.notified() => {
                sync_mouse(&conn, &mut mouse, &mouse_args, &mut scroll_out, &mut pads, &mut dirty);
                flush_dirty(&conn, &mouse_args.client.access_grants, &mut pads, &mut seq, &mut dirty, &mut repeats);
                if !mouse.moving() {
                    last_mouse_tick = None;
                }
            }
            Some(contact) = pad_touch_rx.recv() => {
                let height = mouse_args.client.mode.lock().map(|m| m.height).unwrap_or(0);
                let grants = mouse_args.client.access_grants.load(Ordering::Relaxed);
                send_all(&conn, &mut scroll_out, &mouse_args, mouse.contact(contact, height, grants));
            }
            _ = mouse_tick.tick(), if mouse.moving() => {
                let now = std::time::Instant::now();
                let dt = last_mouse_tick.map_or(TICK, |t| now.duration_since(t));
                last_mouse_tick = Some(now);
                let height = mouse_args.client.mode.lock().map(|m| m.height).unwrap_or(0);
                let grants = mouse_args.client.access_grants.load(Ordering::Relaxed);
                send_all(&conn, &mut scroll_out, &mouse_args, mouse.tick(dt.as_secs_f64(), height, grants));
            }
            () = &mut repeat_at, if repeat_due.is_some() => {
                let grants = &mouse_args.client.access_grants;
                repeats.send_due(tokio::time::Instant::now(), |ev| send_granted(&conn, grants, ev));
            }
            () = &mut tap_at, if tap_due.is_some() => {
                taps.send_due(tokio::time::Instant::now(), |ev| {
                    send_input(&conn, &mut scroll_out, &mouse_args, ev)
                });
            }
            _ = refresh.tick() => {
                // Grants arrive without a wake-up; losing the pointer grant ends mouse mode here.
                sync_mouse(&conn, &mut mouse, &mouse_args, &mut scroll_out, &mut pads, &mut dirty);
                for idx in 0..MAX_PADS {
                    if pads[idx].is_some() {
                        dirty[idx] = true;
                    } else if remove_owed[idx] > 0 {
                        // Fresh-seq removal, ahead of an owed arrival: after a type change the
                        // last word on this index is the arrival. Host no-op if already gone.
                        remove_owed[idx] -= 1;
                        seq[idx] = seq[idx].wrapping_add(1);
                        let rem = crate::input::InputEvent {
                            kind: InputKind::GamepadRemove,
                            _pad: [0; 3],
                            code: 0,
                            x: 0,
                            y: 0,
                            flags: crate::input::encode_gamepad_remove(idx as u8, seq[idx]),
                        };
                        send_granted(&conn, &mouse_args.client.access_grants, rem);
                    }
                    // Caps moved after the burst drained: re-arm. Live declared pads only;
                    // a steady session sends nothing.
                    if arrival[idx].is_some()
                        && arrival_owed[idx] == 0
                        && caps_now(idx) != arrival_caps_sent[idx]
                    {
                        arrival_owed[idx] = ARRIVAL_RESENDS;
                    }
                    // Owed kind, even if the pad is still idle. Idempotent on the host.
                    if arrival_owed[idx] > 0 {
                        if let Some((kind, placed)) = arrival[idx] {
                            arrival_owed[idx] -= 1;
                            arrival_caps_sent[idx] = caps_now(idx);
                            let arr = crate::input::InputEvent {
                                kind: InputKind::GamepadArrival,
                                _pad: [0; 3],
                                code: kind as u32,
                                x: 0,
                                y: 0,
                                flags: arrival_flags(idx) | placed,
                            };
                            send_granted(&conn, &mouse_args.client.access_grants, arr);
                        } else {
                            arrival_owed[idx] = 0;
                        }
                    }
                }
                flush_dirty(&conn, &mouse_args.client.access_grants, &mut pads, &mut seq, &mut dirty, &mut repeats);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{gamepad, InputEvent, InputKind};

    async fn loopback() -> (
        quinn::Endpoint,
        quinn::Endpoint,
        ClientConn,
        quinn::Connection,
    ) {
        let (server, client, host_conn, client_conn) = crate::quic::test_util::connect_pair().await;
        (server, client, ClientConn::new(client_conn), host_conn)
    }

    /// The input datagram inside a client datagram's kind.
    fn input_payload(dg: &[u8]) -> Vec<u8> {
        match crate::quic::v2::dgram::decode(dg) {
            Some(crate::quic::v2::dgram::Dgram::InputState(p)) => p.to_vec(),
            other => panic!("not an input datagram: {other:?}"),
        }
    }

    fn client(grants: u32) -> Arc<ClientShared> {
        let c = ClientShared::new(Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        });
        c.access_grants.store(grants, Ordering::Relaxed);
        Arc::new(c)
    }

    fn mouse_args(client: &Arc<ClientShared>) -> MouseArgs {
        MouseArgs {
            client: client.clone(),
            normalized_scroll: true,
            scroll_axis_units: false,
            edges: None,
        }
    }

    fn key_up(vk: u32) -> InputEvent {
        InputEvent {
            kind: InputKind::KeyUp,
            ..key_down(vk)
        }
    }

    /// Toward a host that reads them, key and mouse-button edges leave on the control stream
    /// and nothing else does; a closed control lane falls back to the datagram.
    #[tokio::test]
    async fn edges_take_the_control_stream_when_the_host_reads_them() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::channel(8);
        let client = client(crate::quic::GRANT_ALL);
        let args = MouseArgs {
            edges: Some(ctrl_tx),
            ..mouse_args(&client)
        };
        let task = tokio::spawn(run(client_conn, rx, no_touch(), true, false, args));

        let click = InputEvent {
            kind: InputKind::MouseButtonDown,
            code: 1,
            ..key_down(0)
        };
        let release = InputEvent {
            kind: InputKind::MouseButtonUp,
            ..click
        };
        tx.send(key_down(0x41)).unwrap();
        tx.send(key_up(0x41)).unwrap();
        tx.send(click).unwrap();
        tx.send(release).unwrap();
        tx.send(InputEvent {
            kind: InputKind::MouseMove,
            _pad: [0; 3],
            code: 0,
            x: 3,
            y: -2,
            flags: 0,
        })
        .unwrap();
        for want in [key_down(0x41), key_up(0x41), click, release] {
            match ctrl_rx.recv().await {
                Some(CtrlRequest::InputEdge(ev)) => assert_eq!(ev, want),
                _ => panic!("an edge on the control lane"),
            }
        }
        let motion = next_event(&host_conn, &[]).await;
        assert_eq!((motion.kind, motion.x), (InputKind::MouseMove, 3));
        assert!(
            tokio::time::timeout(Duration::from_millis(150), host_conn.read_datagram())
                .await
                .is_err(),
            "no edge as a datagram"
        );

        drop(ctrl_rx);
        tx.send(key_down(0x42)).unwrap();
        let fallback = next_event(&host_conn, &[]).await;
        assert_eq!((fallback.kind, fallback.code), (InputKind::KeyDown, 0x42));
        task.abort();
    }

    /// The input task under paused time, its edges on the control lane: what to queue on, the
    /// lane, and what must stay alive while it runs.
    async fn paused_edges() -> (
        tokio::sync::mpsc::UnboundedSender<InputEvent>,
        tokio::sync::mpsc::Receiver<CtrlRequest>,
        impl Sized,
    ) {
        let (server, client_end, client_conn, host_conn) = loopback().await;
        tokio::time::pause();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(8);
        let client = client(crate::quic::GRANT_ALL);
        let args = MouseArgs {
            edges: Some(ctrl_tx),
            ..mouse_args(&client)
        };
        tokio::spawn(run(client_conn, rx, no_touch(), true, false, args));
        (tx, ctrl_rx, (server, client_end, host_conn))
    }

    /// The next edge on the control lane, and how long after `from` it left.
    async fn next_edge(
        ctrl: &mut tokio::sync::mpsc::Receiver<CtrlRequest>,
        from: tokio::time::Instant,
    ) -> (InputEvent, Duration) {
        match tokio::time::timeout(Duration::from_secs(2), ctrl.recv()).await {
            Ok(Some(CtrlRequest::InputEdge(ev))) => (ev, from.elapsed()),
            _ => panic!("an edge on the control lane"),
        }
    }

    /// A made-up press leaves at once; its marked release follows after the hold, unmarked.
    #[tokio::test]
    async fn a_tap_release_leaves_after_the_hold_without_its_mark() {
        let (tx, mut ctrl, _alive) = paused_edges().await;
        let start = tokio::time::Instant::now();
        tx.send(key_down(0x79)).unwrap();
        tx.send(key_up(0x79).tap_release()).unwrap();
        assert_eq!(
            next_edge(&mut ctrl, start).await,
            (key_down(0x79), Duration::ZERO)
        );
        let (up, at) = next_edge(&mut ctrl, start).await;
        assert_eq!(up, key_up(0x79));
        assert!(at >= TAP_HOLD, "released after {at:?}");
    }

    /// A release without the mark is real input: it leaves at once.
    #[tokio::test]
    async fn an_unmarked_release_leaves_at_once() {
        let (tx, mut ctrl, _alive) = paused_edges().await;
        let start = tokio::time::Instant::now();
        tx.send(key_down(0x79)).unwrap();
        tx.send(key_up(0x79)).unwrap();
        for want in [key_down(0x79), key_up(0x79)] {
            assert_eq!(next_edge(&mut ctrl, start).await, (want, Duration::ZERO));
        }
    }

    /// Shift+Tab's releases leave in the order they were queued: Tab, then Shift.
    #[tokio::test]
    async fn a_chords_tap_releases_keep_their_order() {
        let (tx, mut ctrl, _alive) = paused_edges().await;
        let start = tokio::time::Instant::now();
        for ev in [
            key_down(0x10),
            key_down(0x09),
            key_up(0x09).tap_release(),
            key_up(0x10).tap_release(),
        ] {
            tx.send(ev).unwrap();
        }
        for want in [key_down(0x10), key_down(0x09), key_up(0x09), key_up(0x10)] {
            assert_eq!(next_edge(&mut ctrl, start).await.0, want);
        }
        assert!(start.elapsed() >= TAP_HOLD);
    }

    /// The same key pressed again inside the hold: its owed release leaves first, early.
    #[tokio::test]
    async fn a_press_inside_the_hold_follows_its_owed_release() {
        let (tx, mut ctrl, _alive) = paused_edges().await;
        let start = tokio::time::Instant::now();
        tx.send(key_down(0x79)).unwrap();
        tx.send(key_up(0x79).tap_release()).unwrap();
        assert_eq!(next_edge(&mut ctrl, start).await.0, key_down(0x79));
        tokio::time::sleep(Duration::from_millis(10)).await;
        tx.send(key_down(0x79)).unwrap();
        let (up, released) = next_edge(&mut ctrl, start).await;
        let (down, pressed) = next_edge(&mut ctrl, start).await;
        assert_eq!((up, down), (key_up(0x79), key_down(0x79)));
        assert!(released < TAP_HOLD && released == pressed, "{released:?}");
    }

    /// A parked release leaves ahead of the next press of its kind: a pointer move takes the
    /// button's, a key press every key's in queue order, and neither takes the other's.
    #[test]
    fn a_parked_release_leaves_ahead_of_the_next_press() {
        let button_up = InputEvent {
            kind: InputKind::MouseButtonUp,
            ..key_down(1)
        };
        let moved = InputEvent {
            kind: InputKind::MouseMoveAbs,
            flags: crate::input::MOUSE_MOVE_TIMED,
            ..key_down(0)
        };
        let mut taps = TapReleases::default();
        let now = tokio::time::Instant::now();
        let mut sent = Vec::new();
        for ev in [key_up(0x09), key_up(0x10), button_up] {
            taps.pass(ev.tap_release(), now, |ev| sent.push(ev));
        }
        taps.pass(moved, now, |ev| sent.push(ev));
        assert_eq!(sent, [button_up, moved]);
        taps.pass(key_down(0x41), now, |ev| sent.push(ev));
        assert_eq!(sent[2..], [key_up(0x09), key_up(0x10), key_down(0x41)]);
        assert_eq!(taps.next_due(), None);
    }

    fn text(c: char) -> InputEvent {
        InputEvent {
            kind: InputKind::TextInput,
            code: c as u32,
            ..key_down(0)
        }
    }

    /// An IME's composition diff (Backspace twice, then the new syllable) reaches the control
    /// lane in the order it was sent; none of it goes out as a datagram.
    #[tokio::test]
    async fn text_keeps_its_order_against_backspace_on_the_control_stream() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::channel(8);
        let client = client(crate::quic::GRANT_ALL);
        let args = MouseArgs {
            edges: Some(ctrl_tx),
            ..mouse_args(&client)
        };
        let task = tokio::spawn(run(client_conn, rx, no_touch(), true, false, args));

        let diff = [
            key_down(0x08),
            key_up(0x08),
            key_down(0x08),
            key_up(0x08),
            text('한'),
            text('국'),
        ];
        for ev in diff {
            tx.send(ev).unwrap();
        }
        for want in diff {
            match tokio::time::timeout(Duration::from_secs(2), ctrl_rx.recv()).await {
                Ok(Some(CtrlRequest::InputEdge(ev))) => assert_eq!(ev, want),
                _ => panic!("{want:?} on the control lane"),
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(150), host_conn.read_datagram())
                .await
                .is_err(),
            "no text as a datagram"
        );
        task.abort();
    }

    /// A host without `HOST_CAP2_INPUT_EDGES` still gets text as datagrams.
    #[tokio::test]
    async fn text_stays_a_datagram_toward_an_older_host() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            no_touch(),
            true,
            false,
            mouse_args(&client),
        ));

        tx.send(text('漢')).unwrap();
        assert_eq!(next_event(&host_conn, &[]).await, text('漢'));
        task.abort();
    }

    /// A touch queue nobody feeds.
    fn no_touch() -> tokio::sync::mpsc::UnboundedReceiver<Contact> {
        tokio::sync::mpsc::unbounded_channel().1
    }

    fn lead(pad: u8, x: f64) -> Contact {
        Contact {
            pad,
            surface: 0,
            finger: 0,
            touch: true,
            click: None,
            x,
            y: 0.0,
            raw: false,
        }
    }

    fn key_down(vk: u32) -> InputEvent {
        InputEvent {
            kind: InputKind::KeyDown,
            _pad: [0; 3],
            code: vk,
            x: 0,
            y: 0,
            flags: 0,
        }
    }

    fn button(bit: u32, pad: u32) -> InputEvent {
        InputEvent {
            kind: InputKind::GamepadButton,
            _pad: [0; 3],
            code: bit,
            x: 1,
            y: 0,
            flags: pad,
        }
    }

    /// Next datagram that is not a snapshot of a pad in `skip`, each `(pad, buttons)`: a skipped
    /// snapshot must hold those buttons. A mouse pad holds none.
    async fn next_event(host: &quinn::Connection, skip: &[(u8, u32)]) -> InputEvent {
        loop {
            let dg = tokio::time::timeout(Duration::from_secs(2), host.read_datagram())
                .await
                .expect("a datagram")
                .unwrap();
            let ev = InputEvent::decode(&input_payload(&dg)).unwrap();
            let Some(s) = GamepadSnapshot::from_event(&ev) else {
                return ev;
            };
            match skip.iter().find(|&&(pad, _)| pad == s.pad) {
                Some(&(pad, held)) => assert_eq!(s.buttons, held, "pad {pad} holds its buttons"),
                None => return ev,
            }
        }
    }

    /// A placed pad's arrival and both of its re-sends carry the placed mark; an unplaced pad's
    /// carry its bare index, as before.
    #[tokio::test]
    async fn an_arrival_repeats_its_placed_mark() {
        use crate::input::ARRIVAL_FLAG_PLACED;
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        let args = mouse_args(&client);
        let task = tokio::spawn(run(client_conn, rx, no_touch(), true, false, args));
        let arrival = |flags| InputEvent {
            kind: InputKind::GamepadArrival,
            code: 2,
            flags,
            ..key_down(0)
        };
        tx.send(arrival(1 | ARRIVAL_FLAG_PLACED)).unwrap();
        tx.send(arrival(3)).unwrap();
        let mut seen = Vec::new();
        for _ in 0..6 {
            let ev = next_event(&host_conn, &[]).await;
            assert_eq!((ev.kind, ev.code), (InputKind::GamepadArrival, 2));
            seen.push(ev.flags);
        }
        seen.sort_unstable();
        let placed = 1 | ARRIVAL_FLAG_PLACED;
        assert_eq!(seen, [3, 3, 3, placed, placed, placed]);
        task.abort();
    }

    /// A pad swapped while the gamepad grant is away: its removal and the next pad's arrival go
    /// out, and its state does not. The removal's seq follows the last one the host heard.
    #[tokio::test]
    async fn a_pad_is_declared_without_the_gamepad_grant() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL & !crate::quic::GRANT_GAMEPAD);
        let args = mouse_args(&client);
        let task = tokio::spawn(run(client_conn, rx, no_touch(), true, false, args));
        let event = |kind| InputEvent {
            kind,
            code: 2,
            ..key_down(0)
        };
        tx.send(button(gamepad::BTN_A, 0)).unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        tx.send(event(InputKind::GamepadRemove)).unwrap();
        tx.send(event(InputKind::GamepadArrival)).unwrap();
        tx.send(button(gamepad::BTN_B, 0)).unwrap();
        let first = next_event(&host_conn, &[]).await;
        assert_eq!(first.kind, InputKind::GamepadRemove, "no state before it");
        assert_eq!(crate::input::decode_gamepad_remove(first.flags), (0, 1));
        // The arrival, then its two re-sends: the pressed button cancels the removal's.
        for _ in 0..3 {
            let next = next_event(&host_conn, &[]).await;
            assert_eq!(next.kind, InputKind::GamepadArrival, "still no state");
        }
        task.abort();
    }

    /// A pad that changes its type sends a removal, then an arrival on the same index. Their
    /// re-sends keep that order, so the last word the host hears is the arrival.
    #[tokio::test]
    async fn a_type_change_ends_on_its_arrival() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        let args = mouse_args(&client);
        let task = tokio::spawn(run(client_conn, rx, no_touch(), true, false, args));
        let remove = InputEvent {
            kind: InputKind::GamepadRemove,
            ..key_down(0)
        };
        let arrival = InputEvent {
            kind: InputKind::GamepadArrival,
            code: 2,
            ..key_down(0)
        };
        tx.send(remove).unwrap();
        tx.send(arrival).unwrap();
        let mut kinds = Vec::new();
        for _ in 0..6 {
            kinds.push(next_event(&host_conn, &[]).await.kind);
        }
        let last_arrival = kinds.iter().rposition(|k| *k == InputKind::GamepadArrival);
        assert_eq!(last_arrival, Some(5), "{kinds:?}");
        task.abort();
    }

    /// The next datagram within `wait_ms`, as sent, and the snapshot it carries.
    async fn next_snapshot(
        host: &quinn::Connection,
        wait_ms: u64,
    ) -> Option<(Vec<u8>, GamepadSnapshot)> {
        let dg = tokio::time::timeout(Duration::from_millis(wait_ms), host.read_datagram())
            .await
            .ok()?
            .unwrap();
        let ev = InputEvent::decode(&input_payload(&dg)).unwrap();
        Some((
            dg.to_vec(),
            GamepadSnapshot::from_event(&ev).expect("a snapshot"),
        ))
    }

    /// A tap whose press snapshot is lost: a copy with the same seq follows within milliseconds,
    /// so the host's seq gate applies the press, then the release sent 60 ms later.
    #[tokio::test]
    async fn a_tap_whose_press_is_lost_still_reaches_the_host_before_its_release() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            no_touch(),
            true,
            false,
            mouse_args(&client),
        ));
        // The refresh ticks once at start; a press after it has 95 ms before the next.
        tokio::time::sleep(Duration::from_millis(5)).await;

        let pressed = tokio::time::Instant::now();
        tx.send(button(gamepad::BTN_A, 0)).unwrap();
        let (lost, _) = next_snapshot(&host_conn, 2000).await.expect("the press");
        let (copy, press) = next_snapshot(&host_conn, 2000).await.expect("its copy");
        assert_eq!(copy, lost, "the same datagram");
        tokio::time::sleep_until(pressed + Duration::from_millis(60)).await;
        tx.send(InputEvent {
            x: 0,
            ..button(gamepad::BTN_A, 0)
        })
        .unwrap();

        // The host's gate: a newer seq applies, the same or an older one is stale. Wait for the
        // release however long it takes, then until 50 ms pass with nothing.
        let (mut gate, mut seen) = (None, Vec::new());
        let mut next = Some(press);
        while let Some(s) = next {
            if GamepadSnapshot::seq_newer(s.seq, gate) {
                gate = Some(s.seq);
                if seen.last() != Some(&s.buttons) {
                    seen.push(s.buttons);
                }
            }
            let wait = if seen.last() == Some(&0) { 50 } else { 2000 };
            next = next_snapshot(&host_conn, wait).await.map(|(_, s)| s);
        }
        assert_eq!(seen, [gamepad::BTN_A, 0], "press, then release");
        task.abort();
    }

    /// A newer snapshot of the pad ends the copies owed of the one before, and a stick-only
    /// change owes none: after it, neither seq goes out again.
    #[tokio::test]
    async fn a_newer_snapshot_ends_the_copies_owed() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            no_touch(),
            true,
            false,
            mouse_args(&client),
        ));
        tokio::time::sleep(Duration::from_millis(5)).await;

        tx.send(button(gamepad::BTN_A, 0)).unwrap();
        let (_, press) = next_snapshot(&host_conn, 2000).await.expect("the press");
        tx.send(InputEvent {
            kind: InputKind::GamepadAxis,
            code: gamepad::AXIS_LS_X,
            x: 1_000,
            ..button(0, 0)
        })
        .unwrap();
        // A copy that left before the stick moved arrives ahead of it.
        let moved = loop {
            let (_, s) = next_snapshot(&host_conn, 2000).await.expect("the stick");
            if s.seq != press.seq {
                break s;
            }
        };
        assert_eq!(
            (moved.seq, moved.buttons, moved.ls_x),
            (press.seq.wrapping_add(1), gamepad::BTN_A, 1_000)
        );
        while let Some((_, s)) = next_snapshot(&host_conn, 50).await {
            assert!(
                s.seq != press.seq && s.seq != moved.seq,
                "seq {} went out again",
                s.seq
            );
        }
        task.abort();
    }

    /// Entering sends the pad neutral; its presses become keys and its touchpad moves the pointer
    /// while pad 1 still forwards.
    #[tokio::test]
    async fn a_mouse_pad_goes_neutral_and_its_buttons_become_keys() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (touch_tx, touch_rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            touch_rx,
            true,
            false,
            mouse_args(&client),
        ));

        tx.send(button(gamepad::BTN_A, 0)).unwrap();
        let held = next_event(&host_conn, &[]).await;
        assert_eq!(
            GamepadSnapshot::from_event(&held).unwrap().buttons,
            gamepad::BTN_A
        );

        client.pad_mouse.request(1);
        // Copies or a refresh of the held A may come first; the neutral snapshot follows them.
        loop {
            let snap = GamepadSnapshot::from_event(&next_event(&host_conn, &[]).await)
                .expect("only snapshots so far");
            if snap.buttons == 0 {
                assert_eq!(snap.pad, 0);
                break;
            }
        }

        tx.send(button(gamepad::BTN_B, 0)).unwrap();
        let esc = next_event(&host_conn, &[(0, 0)]).await;
        assert_eq!((esc.kind, esc.code), (InputKind::KeyDown, 0x1B));

        for x in [0.0, 1.0 / 3.0] {
            touch_tx.send(lead(0, x)).unwrap();
        }
        let moved = next_event(&host_conn, &[(0, 0)]).await;
        assert_eq!(moved.kind, InputKind::MouseMove);
        // Half a stream height, and a quarter more: two contacts sent at once are a fast finger.
        assert!((674..=675).contains(&moved.x), "{}", moved.x);

        tx.send(button(gamepad::BTN_A, 1)).unwrap();
        let other = next_event(&host_conn, &[(0, 0)]).await;
        let other = GamepadSnapshot::from_event(&other).expect("pad 1 forwards");
        assert_eq!((other.pad, other.buttons), (1, gamepad::BTN_A));
        assert_eq!(
            client.pad_mouse.live(),
            0b11,
            "both pads are live on the host"
        );

        client.pad_mouse.request(0);
        let up = next_event(&host_conn, &[(0, 0), (1, gamepad::BTN_A)]).await;
        assert_eq!(
            (up.kind, up.code),
            (InputKind::KeyUp, 0x1B),
            "leaving releases Escape"
        );
        task.abort();
    }

    /// A touchpad-mode pad keeps playing: its buttons reach the host snapshot, its touchpad
    /// click and touch become the mouse.
    #[tokio::test]
    async fn a_touchpad_mode_pad_plays_while_its_touchpad_clicks() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (touch_tx, touch_rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        client.pad_mouse.set_mode(1, PadMouseMode::Touchpad);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            touch_rx,
            true,
            false,
            mouse_args(&client),
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;

        tx.send(button(gamepad::BTN_A, 0)).unwrap();
        let snap = GamepadSnapshot::from_event(&next_event(&host_conn, &[]).await).unwrap();
        assert_eq!(snap.buttons, gamepad::BTN_A, "the game still gets A");

        tx.send(button(BTN_TOUCHPAD, 0)).unwrap();
        let click = next_event(&host_conn, &[(0, gamepad::BTN_A)]).await;
        assert_eq!((click.kind, click.code), (InputKind::MouseButtonDown, 1));
        for x in [0.0, 0.5] {
            touch_tx.send(lead(0, x)).unwrap();
        }
        assert_eq!(
            next_event(&host_conn, &[(0, gamepad::BTN_A)]).await.kind,
            InputKind::MouseMove
        );
        task.abort();
    }

    /// A controller-only session sends its pad and never the key queued ahead of it.
    #[tokio::test]
    async fn a_key_without_the_keyboard_grant_stays_off_the_wire() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_GAMEPAD);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            no_touch(),
            true,
            false,
            mouse_args(&client),
        ));

        tx.send(key_down(0x41)).unwrap();
        tx.send(button(gamepad::BTN_A, 0)).unwrap();
        let first = next_event(&host_conn, &[]).await;
        let snap = GamepadSnapshot::from_event(&first).expect("the pad, not the key");
        assert_eq!((snap.pad, snap.buttons), (0, gamepad::BTN_A));
        task.abort();
    }

    /// Without the gamepad grant a pad sends nothing, but a controller-mouse pad still
    /// drives keys: the gate runs after the fold.
    #[tokio::test]
    async fn a_pad_without_the_gamepad_grant_only_reaches_the_host_as_a_mouse() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_POINTER | crate::quic::GRANT_KEYBOARD);
        client.pad_mouse.request(1);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            no_touch(),
            true,
            false,
            mouse_args(&client),
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;

        tx.send(button(gamepad::BTN_B, 0)).unwrap();
        tx.send(button(gamepad::BTN_A, 1)).unwrap();
        tx.send(key_down(0x41)).unwrap();
        for want in [0x1B, 0x41] {
            let ev = next_event(&host_conn, &[]).await;
            assert_eq!(
                (ev.kind, ev.code),
                (InputKind::KeyDown, want),
                "no pad snapshot"
            );
        }
        task.abort();
    }

    /// Six axis events queued together — one pad report — leave as ONE snapshot carrying all six,
    /// not six datagrams each carrying one more axis. Current-thread runtime, so the task cannot
    /// run between the sends.
    #[tokio::test]
    async fn one_pad_report_leaves_as_one_snapshot() {
        let (_server, _client, client_conn, host_conn) = loopback().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client(crate::quic::GRANT_ALL);
        let task = tokio::spawn(run(
            client_conn,
            rx,
            no_touch(),
            true,
            false,
            mouse_args(&client),
        ));
        let axes = [
            (gamepad::AXIS_LS_X, 1_000),
            (gamepad::AXIS_LS_Y, -2_000),
            (gamepad::AXIS_RS_X, 3_000),
            (gamepad::AXIS_RS_Y, -4_000),
            (gamepad::AXIS_LT, 50),
            (gamepad::AXIS_RT, 200),
        ];
        for (code, x) in axes {
            tx.send(InputEvent {
                kind: InputKind::GamepadAxis,
                _pad: [0; 3],
                code,
                x,
                y: 0,
                flags: 0,
            })
            .unwrap();
        }
        let dg = tokio::time::timeout(Duration::from_secs(2), host_conn.read_datagram())
            .await
            .expect("a datagram")
            .unwrap();
        let snap = GamepadSnapshot::from_event(&InputEvent::decode(&input_payload(&dg)).unwrap())
            .expect("a snapshot");
        assert_eq!(
            (
                snap.seq,
                snap.ls_x,
                snap.ls_y,
                snap.rs_x,
                snap.rs_y,
                snap.left_trigger,
                snap.right_trigger
            ),
            (1, 1_000, -2_000, 3_000, -4_000, 50, 200),
            "the first datagram is the whole report under seq 1"
        );
        task.abort();
    }
}
