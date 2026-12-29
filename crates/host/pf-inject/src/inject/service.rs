//! Off-thread pointer/keyboard injector plus the pre-injection [`coalesce`] pass.
//!
//! The backend owns non-`Send` compositor state (Wayland / xkb / EIS), so it lives on one thread
//! and is fed over a clonable `Send` channel. GameStream and native punktfunk/1 both forward
//! decoded input here instead of injecting inline.

use super::*;
use punktfunk_core::input::KEY_BY_CHARACTER;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// One event on its way to the injector, with the end flag of the session that sent it. Once
/// that session has ended, only its releases (key, button and touch ups) and scroll stops still
/// inject, so nothing it pressed stays down and nothing it queued types on after it.
#[derive(Clone)]
pub struct Queued {
    pub ev: InputEvent,
    ended: Option<Arc<AtomicBool>>,
}

impl Queued {
    /// An event of the session whose end sets `ended`.
    pub fn of_session(ev: InputEvent, ended: &Arc<AtomicBool>) -> Queued {
        Queued {
            ev,
            ended: Some(ended.clone()),
        }
    }

    /// An event no session sent (a tool, a test): it always injects.
    pub fn without_session(ev: InputEvent) -> Queued {
        Queued { ev, ended: None }
    }

    /// Whether this event still injects: a release or a scroll stop always does, anything else
    /// only while its session has not ended.
    pub fn admitted(&self) -> bool {
        let release = matches!(
            self.ev.kind,
            InputKind::KeyUp | InputKind::MouseButtonUp | InputKind::TouchUp
        ) || punktfunk_core::input::scroll::ScrollEvent::from_event(&self.ev)
            .is_some_and(|s| s.is_stop());
        let live = (self.ended.as_ref()).is_none_or(|e| !e.load(Ordering::SeqCst));
        release || live
    }
}

/// The sending end of an [`InjectorService`].
pub type InputSender = std::sync::mpsc::Sender<Queued>;

/// Host-lifetime injector on its own thread. A slow inject (portal stall, desktop switch) must
/// not head-block the network thread's keepalive/retransmit. Backend is non-`Send`.
pub struct InjectorService {
    tx: InputSender,
}

impl InjectorService {
    pub fn start() -> InjectorService {
        // Without a pointing device, win32k reports no cursor and DWM composites none into the
        // IDD frame — SendInput then moves an invisible pointer. Idempotent.
        #[cfg(target_os = "windows")]
        super::mouse_windows::ensure_resident();

        Self::start_inner(None)
    }

    /// Session-lifetime injector pinned to one gamescope EIS relay (`design/gamescope-multiuser.md`).
    /// Never follows the published session backend. Dropping the service (and every sender clone)
    /// ends the thread and closes the EIS connection.
    #[cfg(target_os = "linux")]
    pub fn start_at(relay: std::path::PathBuf) -> InjectorService {
        Self::start_inner(Some(relay))
    }

    fn start_inner(pin: Option<std::path::PathBuf>) -> InjectorService {
        let (tx, rx) = std::sync::mpsc::channel::<Queued>();
        if let Err(e) = std::thread::Builder::new()
            .name("punktfunk-injector".into())
            .spawn(move || injector_service_thread(rx, pin))
        {
            tracing::error!(error = %e, "injector service thread spawn failed — pointer/keyboard input disabled");
        }
        InjectorService { tx }
    }

    /// Cloned per caller. Dropping a clone does not stop the service; it runs while any sender lives.
    pub fn sender(&self) -> InputSender {
        self.tx.clone()
    }
}

/// At least 2 s from one open to the next, so a dead portal is not hit once per event. An
/// injector that dies later than that after its open is reopened for the event it failed on.
const INJECTOR_REOPEN_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);

/// How often an idle service checks whether the session that switched a lock on has ended.
/// Local typing can carry the lock for that long. With no such lock on, the service never
/// wakes for it.
const LOCK_CHECK: std::time::Duration = std::time::Duration::from_millis(250);

/// The service thread's injector and its reopen policy.
#[derive(Default)]
struct InjectorSlot {
    injector: Option<Box<dyn InputInjector>>,
    /// Backend of the last open. `None` while pinned or after a failure.
    open_backend: Option<Backend>,
    /// Last open, done or failed. The next one waits [`INJECTOR_REOPEN_BACKOFF`] from it.
    last_open: Option<std::time::Instant>,
    /// Every lock ([`InputInjector::locks`]) a session switched on and nobody switched off
    /// since, with that session's end flag.
    locks: Vec<(u32, Arc<AtomicBool>)>,
    by_character: ByCharacter,
}

/// The keys down that a client named by character ([`KEY_BY_CHARACTER`]): wire code → the
/// position pressed for it. A release, flagged or not, lets go of the position its press took,
/// whatever the layout is by then.
#[derive(Default)]
struct ByCharacter(std::collections::HashMap<u32, u32>);

impl ByCharacter {
    /// `ev` with its position in place of the character it names. `typed`
    /// ([`InputInjector::typed_keys`]) is asked for a fresh press alone.
    fn place(&mut self, ev: InputEvent, typed: impl FnOnce() -> Vec<(u8, char)>) -> InputEvent {
        let code = match ev.kind {
            InputKind::KeyDown if ev.flags & KEY_BY_CHARACTER != 0 => *self
                .0
                .entry(ev.code)
                .or_insert_with(|| crate::keymap::key_by_character(ev.code as u8, &typed()).into()),
            InputKind::KeyDown | InputKind::KeyUp => self.0.remove(&ev.code).unwrap_or(ev.code),
            _ => return ev,
        };
        InputEvent {
            code,
            flags: ev.flags & !KEY_BY_CHARACTER,
            ..ev
        }
    }
}

impl InjectorSlot {
    /// Block for the next event, running the injector's `on_deadline` whenever its deadline
    /// passes first and clearing an ended session's locks within [`LOCK_CHECK`]. Then drain the
    /// backlog behind it into `batch`, which keeps its capacity from wake to wake. Events
    /// [`Queued::admitted`] refuses leave the batch here, before [`coalesce`] and the warp see
    /// them. `false` once every sender has dropped.
    fn next_batch(
        &mut self,
        rx: &std::sync::mpsc::Receiver<Queued>,
        batch: &mut Vec<Queued>,
    ) -> bool {
        use std::sync::mpsc::RecvTimeoutError;
        let first = loop {
            let due = self.injector.as_ref().and_then(|i| i.deadline());
            let check = (!self.locks.is_empty()).then(|| std::time::Instant::now() + LOCK_CHECK);
            let Some(due) = due.into_iter().chain(check).min() else {
                match rx.recv() {
                    Ok(ev) => break ev,
                    Err(_) => return false,
                }
            };
            match rx.recv_timeout(due.saturating_duration_since(std::time::Instant::now())) {
                Ok(ev) => break ev,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(Err(e)) = self.injector.as_mut().map(|i| i.on_deadline()) {
                        self.fail(&e);
                    }
                    self.clear_ended_locks();
                }
                Err(RecvTimeoutError::Disconnected) => return false,
            }
        };
        batch.clear();
        batch.push(first);
        batch.extend(rx.try_iter());
        batch.retain(Queued::admitted);
        true
    }

    /// Drop a dead injector (portal or EIS worker gone).
    fn fail(&mut self, e: &anyhow::Error) {
        tracing::warn!(error = %format!("{e:#}"), "inject failed — reopening injector");
        self.injector = None;
        self.open_backend = None;
    }

    /// Unpinned: drop an injector serving another backend than `want`, so input follows the
    /// active session instead of a stale EIS socket. The reopen skips the backoff.
    fn follow(&mut self, want: Backend) {
        if self.injector.is_some() && self.open_backend != Some(want) {
            tracing::info!(
                open_backend = ?self.open_backend,
                ?want,
                "input: backend changed — reopening injector for the active session"
            );
            self.injector = None;
            self.last_open = None;
        }
    }

    /// Open with `open` when closed and the backoff since the last open has run out. Events
    /// that arrive inside the backoff drop; input is lossy.
    fn ensure_open(
        &mut self,
        want: Option<Backend>,
        open: impl FnOnce() -> Result<Box<dyn InputInjector>>,
    ) {
        let backing_off = self
            .last_open
            .is_some_and(|t| t.elapsed() < INJECTOR_REOPEN_BACKOFF);
        if self.injector.is_some() || backing_off {
            return;
        }
        match open() {
            Ok(i) => {
                self.injector = Some(i);
                self.open_backend = want;
            }
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "pointer/keyboard injection unavailable — will retry");
            }
        }
        self.last_open = Some(std::time::Instant::now());
    }

    /// Clear the locks that ended sessions switched on. A lock another session switched on, and
    /// one that was on before, stay.
    fn clear_ended_locks(&mut self) {
        let mut over = 0;
        self.locks.retain(|(locks, ended)| {
            let live = !ended.load(Ordering::SeqCst);
            if !live {
                over |= locks;
            }
            live
        });
        if over == 0 {
            return;
        }
        if let Some(Err(e)) = self.injector.as_mut().map(|i| i.clear_locks(over)) {
            self.fail(&e);
        }
    }

    /// Inject in order, each event tested again right before it goes, so a session that ends
    /// mid-batch stops typing there. An ended session's locks go first, so a session that
    /// follows it types without them; a lock an event switches on is noted for its session.
    /// Without an injector ([`Self::deliver`]) the rest of the batch drops.
    fn inject_batch(
        &mut self,
        batch: &[Queued],
        want: Option<Backend>,
        open: &dyn Fn() -> Result<Box<dyn InputInjector>>,
    ) {
        self.clear_ended_locks();
        for q in batch.iter().filter(|q| q.admitted()) {
            let Some(inj) = self.injector.as_mut() else {
                return;
            };
            let q = &Queued {
                ev: self.by_character.place(q.ev, || inj.typed_keys()),
                ended: q.ended.clone(),
            };
            let Some((before, after)) = self.deliver(q, want, open) else {
                return;
            };
            if after == before {
                continue;
            }
            self.locks.retain_mut(|(locks, _)| {
                *locks &= before & after;
                *locks != 0
            });
            if let (Some(ended), on @ 1..) = (&q.ended, after & !before) {
                self.locks.push((on, ended.clone()));
            }
        }
    }

    /// Inject `q`, once more on a new injector when this one turns out dead: a backend that
    /// queues says so only when it refuses an event. The locks before and after it; `None` when
    /// it did not go.
    fn deliver(
        &mut self,
        q: &Queued,
        want: Option<Backend>,
        open: &dyn Fn() -> Result<Box<dyn InputInjector>>,
    ) -> Option<(u32, u32)> {
        for _ in 0..2 {
            self.ensure_open(want, open);
            let inj = self.injector.as_mut()?;
            let before = inj.locks();
            match inj.inject_queued(q) {
                Ok(()) => return Some((before, inj.locks())),
                Err(e) => self.fail(&e),
            }
        }
        None
    }
}

/// Lazy-open worker over an [`InjectorSlot`], raised by the [`crate::set_thread_boost`] hook.
/// Exits when every sender drops (host shutdown, or session end for a pin). `pin` is the
/// gamescope relay ([`InjectorService::start_at`]); `None` follows [`default_backend`]. Each
/// wake drops what ended sessions queued ([`Queued::admitted`]), then drains the backlog
/// through [`coalesce`], so a slow backend cannot queue stale relative-mouse/scroll; buttons,
/// keys, and absolute moves stay ordered. A wake allocates nothing: both batch buffers live as
/// long as the thread.
fn injector_service_thread(rx: std::sync::mpsc::Receiver<Queued>, pin: Option<std::path::PathBuf>) {
    crate::boost_this_thread();
    let mut slot = InjectorSlot::default();
    let mut warped_gen = crate::aim_head().0;
    let (mut batch, mut out) = (Vec::new(), Vec::new());
    while slot.next_batch(&rx, &mut batch) {
        // `default_backend` reads the published backend from its `RwLock`, not `getenv`
        // (`SESSION_BACKEND` says why). A pin never follows; its target can only die.
        let want = pin.is_none().then(default_backend);
        if let Some(want) = want {
            slot.follow(want);
        }
        // Lazy open also covers pin ordering: the service is created before gamescope, and the
        // relay exists by the first event (the libei worker polls it).
        let open_wanted = || {
            let opened = match (&pin, want) {
                #[cfg(target_os = "linux")]
                (Some(relay), _) => crate::open_gamescope_at(relay.clone()),
                #[cfg(not(target_os = "linux"))]
                (Some(_), _) => unreachable!("pinned injector is Linux-only (start_at)"),
                (None, Some(want)) => open(want),
                (None, None) => unreachable!("unpinned resolve always yields a backend"),
            }?;
            match &pin {
                Some(relay) => tracing::info!(relay = %relay.display(),
                    "input injector ready (session-pinned gamescope)"),
                None => tracing::info!(backend = ?want, "input injector ready (host-lifetime)"),
            }
            Ok(opened)
        };
        slot.ensure_open(want, open_wanted);
        if let Some(reports) = slot.injector.as_ref().map(|i| i.motion_reports()) {
            let (generation, extent) = crate::aim_head();
            coalesce(&batch, reports, &mut out);
            warp_onto_stream_head(&mut out, generation, &mut warped_gen, extent);
            slot.inject_batch(&out, want, &open_wanted);
        }
    }
    tracing::debug!("injector service stopped (host shutting down)");
}

/// Centre of the streamed head: a sample at half of `extent`, which is the head's own mode once
/// [`crate::set_stream_extent`] published it — libei resolves its region by that size — and
/// `2×2` otherwise, since every other backend normalizes the position and takes any extent.
fn head_centre(extent: Option<(u16, u16)>) -> InputEvent {
    let (w, h) = extent.filter(|(w, h)| *w > 1 && *h > 1).unwrap_or((2, 2));
    InputEvent {
        kind: InputKind::MouseMoveAbs,
        _pad: [0; 3],
        code: 0,
        x: i32::from(w / 2),
        y: i32::from(h / 2),
        flags: (u32::from(w) << 16) | u32::from(h),
    }
}

/// Start a session's first pointer motion on the streamed head. The host pointer sits wherever
/// the operator left it — on an extended desktop that is another monitor, and a relative delta
/// has no way to cross onto the streamed one. Absolute motion already lands there and only
/// clears the debt. One warp per capture bring-up ([`crate::AimState::generation`]), and only
/// once the client actually moves, so an idle session never takes the operator's pointer. The
/// warp goes into `events` in place, under the end flag of the move it precedes.
fn warp_onto_stream_head(
    events: &mut Vec<Queued>,
    aim: u64,
    warped_gen: &mut u64,
    extent: Option<(u16, u16)>,
) {
    if aim == *warped_gen {
        return;
    }
    let Some(at) = events
        .iter()
        .position(|q| matches!(q.ev.kind, InputKind::MouseMove | InputKind::MouseMoveAbs))
    else {
        return;
    };
    *warped_gen = aim;
    if events[at].ev.kind != InputKind::MouseMoveAbs {
        let warp = Queued {
            ev: head_centre(extent),
            ..events[at].clone()
        };
        events.insert(at, warp);
    }
}

/// Sum same-axis, same-precision scroll, and the batch's runs of adjacent relative motion into
/// moves of equal share. The motion of the whole batch takes `motion_reports` less one per other
/// event, and never fewer than one per run: an overflowing ring drops a key's release. A sum is
/// its last move with the travel of all: it keeps that move's capture time, so the speed over
/// the run reads true. A mouse's own counts never sum with finished distances. Buttons, keys,
/// moves, and type changes pass through in order: a key between two moves flushes the motion
/// before it first. A sum carries its last part's end flag. The result replaces what `out` held.
fn coalesce(events: &[Queued], motion_reports: usize, out: &mut Vec<Queued>) {
    let alike = |a: &Queued, b: &Queued| {
        a.ev.kind == InputKind::MouseMove
            && b.ev.kind == InputKind::MouseMove
            && a.ev.mouse_counts_time().is_some() == b.ev.mouse_counts_time().is_some()
    };
    let moves = events
        .iter()
        .filter(|q| q.ev.kind == InputKind::MouseMove)
        .count();
    let runs = (events.iter().enumerate())
        .filter(|&(i, q)| {
            q.ev.kind == InputKind::MouseMove && (i == 0 || !alike(&events[i - 1], q))
        })
        .count();
    let budget = motion_reports.saturating_sub(events.len() - moves);
    let share = if budget > runs {
        moves.div_ceil(budget - runs)
    } else {
        moves
    };
    out.clear();
    let mut rest = events;
    while let Some(q) = rest.first() {
        let ev = q.ev;
        if ev.kind == InputKind::MouseMove {
            let run = rest.iter().take_while(|e| alike(q, e)).count();
            for group in rest[..run].chunks(share.max(1)) {
                let (last, before) = group.split_last().expect("chunks are never empty");
                let mut sum = last.clone();
                for e in before {
                    sum.ev.x = sum.ev.x.saturating_add(e.ev.x);
                    sum.ev.y = sum.ev.y.saturating_add(e.ev.y);
                }
                out.push(sum);
            }
            rest = &rest[run..];
            continue;
        }
        match out.last_mut() {
            Some(last)
                if last.ev.kind == InputKind::MouseScroll
                    && ev.kind == InputKind::MouseScroll
                    && last.ev.code == ev.code
                    && last.ev.flags == ev.flags =>
            {
                last.ev.x = last.ev.x.saturating_add(ev.x);
                last.ended = q.ended.clone();
            }
            _ => out.push(q.clone()),
        }
        rest = &rest[1..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::input::{InputEvent, InputKind, SCROLL_FLAG_PRECISE};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[test]
    fn a_key_named_by_character_goes_up_where_it_went_down() {
        let german = || vec![(0x59, 'z'), (0x5A, 'y')];
        let ev = |kind, flags| InputEvent {
            flags,
            ..mk(kind, 0x5A, 0, 0)
        };
        let mut keys = ByCharacter::default();
        let down = keys.place(ev(InputKind::KeyDown, KEY_BY_CHARACTER | 4), german);
        assert_eq!((down.code, down.flags), (0x59, 4));
        let asked = || panic!("a repeat keeps the first answer");
        let repeat = keys.place(ev(InputKind::KeyDown, KEY_BY_CHARACTER), asked);
        assert_eq!(repeat.code, 0x59);
        // The release a session's end makes up carries no flag.
        let up = keys.place(ev(InputKind::KeyUp, 0), asked);
        assert_eq!(up.code, 0x59);
        let plain = keys.place(ev(InputKind::KeyDown, 0), asked);
        assert_eq!(plain.code, 0x5A, "a place stays a place");
    }

    fn coalesced(events: Vec<InputEvent>, motion_reports: usize) -> Vec<InputEvent> {
        let events: Vec<_> = events.into_iter().map(Queued::without_session).collect();
        let mut out = Vec::new();
        coalesce(&events, motion_reports, &mut out);
        out.into_iter().map(|q| q.ev).collect()
    }

    fn mk(kind: InputKind, code: u32, x: i32, y: i32) -> InputEvent {
        InputEvent {
            kind,
            _pad: [0; 3],
            code,
            x,
            y,
            flags: 0,
        }
    }

    #[test]
    fn coalesce_sums_adjacent_motion_and_preserves_order() {
        let events = vec![
            mk(InputKind::MouseMove, 0, 1, 2),
            mk(InputKind::MouseMove, 0, 3, -1),
            mk(InputKind::KeyDown, 30, 0, 0),
            mk(InputKind::MouseMove, 0, 5, 5),
            mk(InputKind::MouseScroll, 0, 1, 0),
            mk(InputKind::MouseScroll, 0, 2, 0),
            mk(InputKind::MouseScroll, 1, 1, 0),
        ];
        let out = coalesced(events, 1);
        assert_eq!(out.len(), 5);
        assert_eq!(
            (out[0].kind, out[0].x, out[0].y),
            (InputKind::MouseMove, 4, 1)
        );
        assert_eq!(out[1].kind, InputKind::KeyDown);
        assert_eq!(
            (out[2].kind, out[2].x, out[2].y),
            (InputKind::MouseMove, 5, 5)
        );
        assert_eq!(
            (out[3].kind, out[3].code, out[3].x),
            (InputKind::MouseScroll, 0, 3)
        );
        assert_eq!(
            (out[4].kind, out[4].code, out[4].x),
            (InputKind::MouseScroll, 1, 1)
        );
    }

    /// Normalized scroll carries gesture phases a sum would erase: adjacent
    /// `Scroll` events never merge, even same-axis.
    #[test]
    fn coalesce_never_merges_normalized_scroll() {
        let events = vec![
            mk(InputKind::Scroll, 0, 100, 0),
            mk(InputKind::Scroll, 0, 200, 0),
        ];
        assert_eq!(coalesced(events, 1).len(), 2);
    }

    /// A backend that keeps reports apart gets a short backlog unsummed and a long one in
    /// equal groups: the travel and the order stay.
    #[test]
    fn coalesce_keeps_motion_reports_apart_up_to_the_cap() {
        let run = |n: i32| -> Vec<InputEvent> {
            (1..=n)
                .map(|i| mk(InputKind::MouseMove, 0, i, -i))
                .collect()
        };
        let xs = |out: &[InputEvent]| out.iter().map(|e| e.x).collect::<Vec<_>>();
        assert_eq!(xs(&coalesced(run(5), 32)), [1, 2, 3, 4, 5]);
        let out = coalesced(run(70), 32);
        assert_eq!(out.len(), 24); // groups of ceil(70 / (32 - 1 run)) = 3
        assert_eq!(xs(&out)[..2], [1 + 2 + 3, 4 + 5 + 6]);
        assert_eq!(out.iter().map(|e| e.x).sum::<i32>(), (1..=70).sum::<i32>());
        assert_eq!(out.iter().map(|e| e.y).sum::<i32>(), -(1..=70).sum::<i32>());
        assert_eq!(xs(&coalesced(run(70), 1)), [(1..=70).sum::<i32>()]);
    }

    /// The cap holds for the whole batch: runs split by keys share it, and the keys keep room.
    #[test]
    fn coalesce_budgets_motion_across_the_batch() {
        let moves = |n| (0..n).map(|_| mk(InputKind::MouseMove, 0, 1, 0));
        let mut events: Vec<InputEvent> = moves(40).collect();
        events.push(mk(InputKind::KeyDown, 30, 0, 0));
        events.extend(moves(40));
        events.push(mk(InputKind::KeyUp, 30, 0, 0));
        let out = coalesced(events, 32);
        assert!(out.len() <= 32, "{} reports", out.len());
        let keys: Vec<_> = (out.iter().enumerate())
            .filter(|(_, e)| e.kind != InputKind::MouseMove)
            .map(|(i, e)| (i, e.kind))
            .collect();
        assert_eq!(keys[1], (out.len() - 1, InputKind::KeyUp));
        assert_eq!(out.iter().map(|e| e.x).sum::<i32>(), 80);
        let tight: Vec<_> = (0..40)
            .flat_map(|_| {
                [
                    mk(InputKind::MouseMove, 0, 1, 0),
                    mk(InputKind::KeyDown, 30, 0, 0),
                ]
            })
            .collect();
        assert_eq!(coalesced(tight, 32).len(), 80); // one report per run, never fewer
    }

    fn warp(events: Vec<InputEvent>, aim: u64, warped: &mut u64) -> Vec<InputEvent> {
        let mut events: Vec<_> = events.into_iter().map(Queued::without_session).collect();
        warp_onto_stream_head(&mut events, aim, warped, Some((3840, 2160)));
        events.into_iter().map(|q| q.ev).collect()
    }

    /// The operator's pointer is on another monitor and a delta cannot cross to the stream, so
    /// the session's first move starts at the streamed head's centre — and only the first.
    #[test]
    fn the_first_relative_move_of_a_session_warps() {
        let mut warped = 0;
        let out = warp(vec![mk(InputKind::MouseMove, 0, 5, 5)], 1, &mut warped);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].kind, InputKind::MouseMoveAbs);
        // Centre at the head's own mode, so a region resolved by size still matches.
        assert_eq!(
            (out[0].x, out[0].y, out[0].flags),
            (1920, 1080, (3840 << 16) | 2160)
        );
        assert_eq!(out[1].kind, InputKind::MouseMove);
        let out = warp(vec![mk(InputKind::MouseMove, 0, 5, 5)], 1, &mut warped);
        assert_eq!(out.len(), 1);
        // The next bring-up owes its own warp.
        let out = warp(vec![mk(InputKind::MouseMove, 0, 5, 5)], 2, &mut warped);
        assert_eq!(out.len(), 2);
    }

    /// An unpublished mode still warps: every backend but libei normalizes the position.
    #[test]
    fn an_unknown_mode_warps_at_the_neutral_extent() {
        let mut warped = 0;
        let mut out = vec![Queued::without_session(mk(InputKind::MouseMove, 0, 5, 5))];
        warp_onto_stream_head(&mut out, 1, &mut warped, None);
        let at = out[0].ev;
        assert_eq!((at.x, at.y, at.flags), (1, 1, (2 << 16) | 2));
    }

    /// An absolute sample (TV remote, touch, pen) already lands on the streamed head. Warping
    /// first would drag the pointer through the centre on every session's first sample.
    #[test]
    fn an_absolute_move_pays_the_debt_without_a_warp() {
        let mut warped = 0;
        let out = warp(vec![mk(InputKind::MouseMoveAbs, 0, 7, 7)], 1, &mut warped);
        assert_eq!(out.len(), 1);
        let out = warp(vec![mk(InputKind::MouseMove, 0, 5, 5)], 1, &mut warped);
        assert_eq!(out.len(), 1);
    }

    /// Keys and buttons must not spend the warp: the pointer has not moved yet.
    #[test]
    fn a_keystroke_leaves_the_warp_owed() {
        let mut warped = 0;
        let out = warp(vec![mk(InputKind::KeyDown, 30, 0, 0)], 1, &mut warped);
        assert_eq!(out.len(), 1);
        let out = warp(vec![mk(InputKind::MouseMove, 0, 5, 5)], 1, &mut warped);
        assert_eq!(out.len(), 2);
    }

    /// Records the codes it injected, fails on `fail_on`, and ends the session of `ends` on its
    /// first inject.
    struct Fake {
        log: Rc<RefCell<Vec<u32>>>,
        fail_on: Option<u32>,
        ends: Option<Arc<AtomicBool>>,
        /// Flipped by each key-down of [`CAPS`] or [`NUM`], as a keyboard's own state is.
        locks: Rc<Cell<u32>>,
    }

    const CAPS: u32 = 0x14;
    const NUM: u32 = 0x90;

    fn lock_bit(code: u32) -> u32 {
        u32::from(code == CAPS) | u32::from(code == NUM) << 1
    }

    impl InputInjector for Fake {
        fn inject(&mut self, ev: &InputEvent) -> Result<()> {
            self.log.borrow_mut().push(ev.code);
            if let Some(ended) = &self.ends {
                ended.store(true, Ordering::SeqCst);
            }
            if self.fail_on == Some(ev.code) {
                anyhow::bail!("worker died");
            }
            if ev.kind == InputKind::KeyDown {
                self.locks.set(self.locks.get() ^ lock_bit(ev.code));
            }
            Ok(())
        }

        fn locks(&self) -> u32 {
            self.locks.get()
        }

        fn clear_locks(&mut self, locks: u32) -> Result<()> {
            self.locks.set(self.locks.get() & !locks);
            Ok(())
        }
    }

    fn fake(log: &Rc<RefCell<Vec<u32>>>, fail_on: Option<u32>) -> Result<Box<dyn InputInjector>> {
        Ok(Box::new(Fake {
            log: log.clone(),
            fail_on,
            ends: None,
            locks: Rc::default(),
        }))
    }

    /// A slot over a [`Fake`] whose locks the test reads, and two sessions' end flags.
    fn locking() -> (InjectorSlot, Rc<Cell<u32>>, [Arc<AtomicBool>; 2]) {
        let locks: Rc<Cell<u32>> = Rc::default();
        let mut slot = InjectorSlot::default();
        slot.ensure_open(None, || {
            Ok(Box::new(Fake {
                log: Rc::default(),
                fail_on: None,
                ends: None,
                locks: locks.clone(),
            }))
        });
        (slot, locks, Default::default())
    }

    fn press(slot: &mut InjectorSlot, session: &Arc<AtomicBool>, code: u32) {
        let ev = mk(InputKind::KeyDown, code, 0, 0);
        inject(slot, &[Queued::of_session(ev, session)]);
    }

    /// Inject `batch` where no reopen is due.
    fn inject(slot: &mut InjectorSlot, batch: &[Queued]) {
        slot.inject_batch(batch, None, &|| panic!("nothing to reopen for"));
    }

    /// Of two sessions on one injector, the one that ends takes only the locks it switched on
    /// last. What another session or no session switched on stays.
    #[test]
    fn an_ended_session_takes_only_its_own_locks() {
        // (who presses which key, what stays on once the first session has ended)
        type Presses = &'static [(Option<usize>, u32)];
        let rows: [(&str, Presses, u32); 6] = [
            ("its own", &[(Some(0), CAPS), (Some(0), NUM)], 0),
            ("the other's", &[(Some(1), CAPS), (Some(0), NUM)], CAPS),
            ("on before", &[(None, CAPS), (Some(0), NUM)], CAPS),
            (
                "switched off and on again by the other",
                &[(Some(0), CAPS), (Some(1), CAPS), (Some(1), CAPS)],
                CAPS,
            ),
            ("off again", &[(Some(0), CAPS), (Some(0), CAPS)], 0),
            (
                "on before, off and on again",
                &[(None, CAPS), (Some(0), CAPS), (Some(0), CAPS)],
                0,
            ),
        ];
        for (name, presses, stays) in rows {
            let (mut slot, locks, sessions) = locking();
            for &(who, code) in presses {
                match who {
                    Some(i) => press(&mut slot, &sessions[i], code),
                    None => inject(&mut slot, &keys(&[code])),
                }
            }
            sessions[0].store(true, Ordering::SeqCst);
            slot.clear_ended_locks();
            assert_eq!(locks.get(), lock_bit(stays), "{name}");
        }
    }

    /// A client that reconnects at once and presses Caps Lock switches it on: the ended
    /// session's lock goes before the press.
    #[test]
    fn a_reconnect_starts_without_the_last_sessions_locks() {
        let (mut slot, locks, [first, next]) = locking();
        press(&mut slot, &first, CAPS);
        first.store(true, Ordering::SeqCst);
        press(&mut slot, &next, CAPS);
        assert_eq!(locks.get(), lock_bit(CAPS));
        next.store(true, Ordering::SeqCst);
        slot.clear_ended_locks();
        assert_eq!(locks.get(), 0);
    }

    /// The injector is idle once its session ended, and no event says so: the wait itself
    /// clears the lock.
    #[test]
    fn an_idle_service_clears_an_ended_sessions_lock() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut slot, locks, [session, _]) = locking();
        press(&mut slot, &session, CAPS);
        session.store(true, Ordering::SeqCst);
        let late = std::thread::spawn(move || {
            std::thread::sleep(LOCK_CHECK * 3);
            tx.send(keys(&[1]).remove(0)).unwrap();
        });
        assert!(slot.next_batch(&rx, &mut Vec::new()));
        assert_eq!(locks.get(), 0);
        late.join().unwrap();
    }

    fn keys(codes: &[u32]) -> Vec<Queued> {
        codes
            .iter()
            .map(|&c| Queued::without_session(mk(InputKind::KeyDown, c, 0, 0)))
            .collect()
    }

    /// Once its session has ended, an event injects only if it lets go of something.
    #[test]
    fn an_ended_session_keeps_only_its_releases() {
        use punktfunk_core::input::scroll::{ScrollEvent, ScrollPhase, ScrollSource};
        let scroll = |phase, delta| {
            ScrollEvent {
                source: ScrollSource::Finger,
                phase,
                axis: 0,
                delta,
                axis_units: false,
            }
            .to_event()
        };
        let presses = [
            mk(InputKind::KeyDown, 30, 0, 0),
            mk(InputKind::TextInput, u32::from('a'), 0, 0),
            mk(InputKind::MouseButtonDown, 1, 0, 0),
            mk(InputKind::MouseMove, 0, 4, 4),
            scroll(ScrollPhase::Update, 256),
        ];
        let releases = [
            mk(InputKind::KeyUp, 30, 0, 0),
            mk(InputKind::MouseButtonUp, 1, 0, 0),
            mk(InputKind::TouchUp, 2, 0, 0),
            scroll(ScrollPhase::End, 0),
        ];
        let ended = Arc::new(AtomicBool::new(false));
        for ev in presses.iter().chain(&releases) {
            assert!(Queued::of_session(*ev, &ended).admitted(), "{ev:?}");
        }
        ended.store(true, Ordering::SeqCst);
        for ev in presses {
            assert!(!Queued::of_session(ev, &ended).admitted(), "{ev:?}");
            assert!(Queued::without_session(ev).admitted(), "{ev:?}");
        }
        for ev in releases {
            assert!(Queued::of_session(ev, &ended).admitted(), "{ev:?}");
        }
    }

    /// A session that ends mid-batch stops typing at that point, and its release still lands.
    #[test]
    fn a_session_that_ends_mid_batch_stops_typing() {
        let log = Rc::default();
        let ended = Arc::new(AtomicBool::new(false));
        let mut slot = InjectorSlot::default();
        let ends = Some(ended.clone());
        slot.ensure_open(None, || {
            Ok(Box::new(Fake {
                log: Rc::clone(&log),
                fail_on: None,
                ends,
                locks: Rc::default(),
            }))
        });
        let batch = [
            mk(InputKind::KeyDown, 1, 0, 0),
            mk(InputKind::KeyDown, 2, 0, 0),
            mk(InputKind::KeyUp, 3, 0, 0),
        ]
        .map(|ev| Queued::of_session(ev, &ended));
        inject(&mut slot, &batch);
        assert_eq!(*log.borrow(), [1, 3]);
    }

    /// What an ended session queued leaves the batch before coalescing and the warp, all but
    /// its releases; a live session's events stay.
    #[test]
    fn a_wake_drops_what_an_ended_session_queued() {
        let (tx, rx) = std::sync::mpsc::channel();
        let gone = Arc::new(AtomicBool::new(true));
        let live = Arc::new(AtomicBool::new(false));
        for (ev, flag) in [
            (mk(InputKind::MouseMove, 0, 9, 9), &gone),
            (mk(InputKind::KeyUp, 30, 0, 0), &gone),
            (mk(InputKind::MouseMove, 0, 1, 1), &live),
        ] {
            tx.send(Queued::of_session(ev, flag)).unwrap();
        }
        let mut slot = InjectorSlot::default();
        let mut batch = Vec::new();
        assert!(slot.next_batch(&rx, &mut batch));
        let got: Vec<_> = batch.iter().map(|q| (q.ev.kind, q.ev.x)).collect();
        assert_eq!(got, [(InputKind::KeyUp, 0), (InputKind::MouseMove, 1)]);
    }

    /// Moves of one session sum as unstamped ones do, and the sum still ends with it.
    #[test]
    fn a_summed_move_keeps_its_session() {
        let ended = Arc::new(AtomicBool::new(false));
        let events = [
            mk(InputKind::MouseMove, 0, 1, 2),
            mk(InputKind::MouseMove, 0, 3, -1),
        ]
        .map(|ev| Queued::of_session(ev, &ended));
        let mut out = Vec::new();
        coalesce(&events, 1, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].ev.x, out[0].ev.y), (4, 1));
        ended.store(true, Ordering::SeqCst);
        assert!(!out[0].admitted());
    }

    /// A dead portal is retried once per backoff, not once per event.
    #[test]
    fn a_failed_open_waits_out_the_backoff() {
        let mut slot = InjectorSlot::default();
        let mut opens = 0;
        for _ in 0..2 {
            slot.ensure_open(None, || {
                opens += 1;
                anyhow::bail!("portal down")
            });
        }
        assert_eq!(opens, 1);
        slot.last_open = std::time::Instant::now().checked_sub(INJECTOR_REOPEN_BACKOFF);
        let log = Rc::default();
        slot.ensure_open(None, || fake(&log, None));
        assert!(slot.injector.is_some());
    }

    /// A slot whose injector, opened a backoff ago, dies on `fail_on`.
    fn dying(log: &Rc<RefCell<Vec<u32>>>, fail_on: u32) -> InjectorSlot {
        let mut slot = InjectorSlot::default();
        slot.ensure_open(None, || fake(log, Some(fail_on)));
        slot.last_open = std::time::Instant::now().checked_sub(INJECTOR_REOPEN_BACKOFF);
        slot
    }

    /// The event that finds the injector dead and the rest of its batch go to a new one, each
    /// once and in order.
    #[test]
    fn a_dead_injector_is_reopened_for_the_event_it_failed_on() {
        let log = Rc::default();
        let mut slot = dying(&log, 2);
        slot.inject_batch(&keys(&[1, 2, 3]), None, &|| {
            log.borrow_mut().push(0);
            fake(&log, None)
        });
        assert_eq!(*log.borrow(), [1, 2, 0, 2, 3]);
        assert!(slot.injector.is_some());
    }

    /// An event that ends the new injector too is given up with the rest of its batch.
    #[test]
    fn an_event_is_tried_on_one_new_injector_only() {
        let log = Rc::default();
        let mut slot = dying(&log, 2);
        slot.inject_batch(&keys(&[1, 2, 3]), None, &|| fake(&log, Some(2)));
        assert_eq!(*log.borrow(), [1, 2, 2]);
        assert!(slot.injector.is_none());
    }

    /// A release that finds the injector dead keeps the position its press took.
    #[test]
    fn a_reopen_keeps_the_position_of_a_key_named_by_character() {
        let log = Rc::default();
        let mut slot = dying(&log, 0x59);
        slot.by_character.0.insert(0x5A, 0x59);
        let up = Queued::without_session(mk(InputKind::KeyUp, 0x5A, 0, 0));
        slot.inject_batch(&[up], None, &|| fake(&log, None));
        assert_eq!(*log.borrow(), [0x59, 0x59]);
    }

    /// A lock switched on through a reopen is its session's as any other.
    #[test]
    fn a_lock_switched_on_through_a_reopen_ends_with_its_session() {
        let (locks, log): (Rc<Cell<u32>>, _) = Default::default();
        let mut slot = dying(&log, CAPS);
        let session = Arc::new(AtomicBool::new(false));
        let caps = Queued::of_session(mk(InputKind::KeyDown, CAPS, 0, 0), &session);
        slot.inject_batch(&[caps], None, &|| {
            Ok(Box::new(Fake {
                log: Rc::default(),
                fail_on: None,
                ends: None,
                locks: locks.clone(),
            }))
        });
        assert_eq!(locks.get(), lock_bit(CAPS));
        session.store(true, Ordering::SeqCst);
        slot.clear_ended_locks();
        assert_eq!(locks.get(), 0);
    }

    /// A worker that dies right after its open takes the rest of its batch with it, and the
    /// reopen backs off.
    #[test]
    fn an_injector_that_dies_at_once_waits_out_the_backoff() {
        let log = Rc::default();
        let mut slot = InjectorSlot::default();
        slot.ensure_open(None, || fake(&log, Some(2)));
        inject(&mut slot, &keys(&[1, 2, 3]));
        assert_eq!(*log.borrow(), [1, 2]);
        slot.ensure_open(None, || panic!("opened inside the backoff"));
        assert!(slot.injector.is_none());
    }

    /// Input follows the session's published backend instead of a stale EIS socket.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_backend_change_reopens_for_the_active_session() {
        let log = Rc::default();
        let mut slot = InjectorSlot::default();
        slot.ensure_open(Some(Backend::WlrVirtual), || fake(&log, None));
        slot.follow(Backend::WlrVirtual);
        assert!(slot.injector.is_some());
        slot.follow(Backend::Libei);
        assert!(slot.injector.is_none());
        slot.ensure_open(Some(Backend::Libei), || fake(&log, None));
        assert_eq!(slot.open_backend, Some(Backend::Libei));
    }

    #[test]
    fn a_wake_drains_the_backlog_and_the_last_sender_ends_the_loop() {
        let (tx, rx) = std::sync::mpsc::channel();
        for ev in keys(&[1, 2, 3]) {
            tx.send(ev).unwrap();
        }
        drop(tx);
        let mut slot = InjectorSlot::default();
        let mut batch = Vec::new();
        assert!(slot.next_batch(&rx, &mut batch));
        assert_eq!(batch.len(), 3);
        assert!(!slot.next_batch(&rx, &mut batch));
    }

    /// A summed backlog of a mouse's counts is stamped where its last move was captured, and
    /// stays apart from a finished distance beside it.
    #[test]
    fn coalesce_keeps_the_last_capture_time_and_counts_apart() {
        use punktfunk_core::input::mouse_counts_flags;
        let counts = |x, us| InputEvent {
            flags: mouse_counts_flags(us),
            ..mk(InputKind::MouseMove, 0, x, 0)
        };
        let out = coalesced(
            vec![
                counts(1, 1_000),
                counts(2, 2_000),
                mk(InputKind::MouseMove, 0, 5, 0),
                counts(4, 3_000),
            ],
            1,
        );
        let got: Vec<_> = out.iter().map(|e| (e.x, e.mouse_counts_time())).collect();
        assert_eq!(got, [(3, Some(20)), (5, None), (4, Some(30))]);
    }

    #[test]
    fn coalesce_handles_empty_and_singleton() {
        assert!(coalesced(vec![], 1).is_empty());
        assert_eq!(
            coalesced(vec![mk(InputKind::MouseMove, 0, 7, 8)], 1).len(),
            1
        );
    }

    /// A trackpad delta and a wheel detent mean different distances, so summing one into the
    /// other would inject the pair at whichever precision happened to arrive first.
    #[test]
    fn coalesce_keeps_precise_scroll_apart_from_wheel() {
        let wheel = mk(InputKind::MouseScroll, 0, 120, 0);
        let mut precise = mk(InputKind::MouseScroll, 0, 12, 0);
        precise.flags = SCROLL_FLAG_PRECISE;
        let out = coalesced(vec![precise, precise, wheel, wheel], 1);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].x, out[0].flags), (24, SCROLL_FLAG_PRECISE));
        assert_eq!((out[1].x, out[1].flags), (240, 0));
    }

    /// Every key event reaches the injector: each Linux device gates its own keys in its plan,
    /// and `SendInput` keeps every repeat because it never repeats on its own.
    #[test]
    fn the_service_passes_every_key_event() {
        let log = Rc::default();
        let mut slot = InjectorSlot::default();
        slot.ensure_open(None, || fake(&log, None));
        inject(&mut slot, &keys(&[0x41, 0x41, 0x41]));
        assert_eq!(*log.borrow(), [0x41, 0x41, 0x41]);
    }
}
