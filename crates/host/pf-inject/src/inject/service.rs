//! Off-thread pointer/keyboard injector plus the pre-injection [`coalesce`] pass.
//!
//! The backend owns non-`Send` compositor state (Wayland / xkb / EIS), so it lives on one thread
//! and is fed over a clonable `Send` channel. GameStream and native punktfunk/1 both forward
//! decoded input here instead of injecting inline.

use super::*;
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

/// 2 s between reopen attempts after open/worker death, so a dead portal is not hit once per event.
const INJECTOR_REOPEN_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);

/// The service thread's injector and its reopen policy.
#[derive(Default)]
struct InjectorSlot {
    injector: Option<Box<dyn InputInjector>>,
    /// Backend of the last open. `None` while pinned or after a failure.
    open_backend: Option<Backend>,
    /// Last open or inject failure. The next open waits [`INJECTOR_REOPEN_BACKOFF`] from it.
    last_failed: Option<std::time::Instant>,
}

impl InjectorSlot {
    /// Block for the next event, running the injector's `on_deadline` whenever its deadline
    /// passes first, then drain the backlog behind it into `batch`, which keeps its capacity
    /// from wake to wake. Events [`Queued::admitted`] refuses leave the batch here, before
    /// [`coalesce`] and the warp see them. `false` once every sender has dropped.
    fn next_batch(
        &mut self,
        rx: &std::sync::mpsc::Receiver<Queued>,
        batch: &mut Vec<Queued>,
    ) -> bool {
        use std::sync::mpsc::RecvTimeoutError;
        let first = loop {
            let Some(due) = self.injector.as_ref().and_then(|i| i.deadline()) else {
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

    /// Drop a dead injector (portal or EIS worker gone). The next open waits out the backoff.
    fn fail(&mut self, e: &anyhow::Error) {
        tracing::warn!(error = %format!("{e:#}"), "inject failed — reopening injector");
        self.injector = None;
        self.open_backend = None;
        self.last_failed = Some(std::time::Instant::now());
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
            self.last_failed = None;
        }
    }

    /// Open with `open` when closed and the backoff since the last failure has run out. Events
    /// that arrive inside the backoff drop; input is lossy.
    fn ensure_open(
        &mut self,
        want: Option<Backend>,
        open: impl FnOnce() -> Result<Box<dyn InputInjector>>,
    ) {
        let backing_off = self
            .last_failed
            .is_some_and(|t| t.elapsed() < INJECTOR_REOPEN_BACKOFF);
        if self.injector.is_some() || backing_off {
            return;
        }
        match open() {
            Ok(i) => {
                self.injector = Some(i);
                self.open_backend = want;
                self.last_failed = None;
            }
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "pointer/keyboard injection unavailable — will retry");
                self.last_failed = Some(std::time::Instant::now());
            }
        }
    }

    /// Inject in order, each event tested again right before it goes, so a session that ends
    /// mid-batch stops typing there. A failure drops the injector and the rest of the batch,
    /// which is stale by the time a later event reopens it.
    fn inject_batch(&mut self, batch: &[Queued]) {
        let Some(inj) = self.injector.as_mut() else {
            return;
        };
        for q in batch.iter().filter(|q| q.admitted()) {
            if let Err(e) = inj.inject_queued(q) {
                self.fail(&e);
                return;
            }
        }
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
        slot.ensure_open(want, || {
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
        });
        if let Some(reports) = slot.injector.as_ref().map(|i| i.motion_reports()) {
            let (generation, extent) = crate::aim_head();
            coalesce(&batch, reports, &mut out);
            warp_onto_stream_head(&mut out, generation, &mut warped_gen, extent);
            slot.inject_batch(&out);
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
    use std::cell::RefCell;
    use std::rc::Rc;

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
            Ok(())
        }
    }

    fn fake(log: &Rc<RefCell<Vec<u32>>>, fail_on: Option<u32>) -> Result<Box<dyn InputInjector>> {
        Ok(Box::new(Fake {
            log: log.clone(),
            fail_on,
            ends: None,
        }))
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
            }))
        });
        let batch = [
            mk(InputKind::KeyDown, 1, 0, 0),
            mk(InputKind::KeyDown, 2, 0, 0),
            mk(InputKind::KeyUp, 3, 0, 0),
        ]
        .map(|ev| Queued::of_session(ev, &ended));
        slot.inject_batch(&batch);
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
        slot.last_failed = std::time::Instant::now().checked_sub(INJECTOR_REOPEN_BACKOFF);
        let log = Rc::default();
        slot.ensure_open(None, || fake(&log, None));
        assert!(slot.injector.is_some() && slot.last_failed.is_none());
    }

    /// A dead worker takes the stale rest of its batch with it, and the reopen backs off.
    #[test]
    fn an_inject_failure_drops_the_rest_of_the_batch() {
        let log = Rc::default();
        let mut slot = InjectorSlot::default();
        slot.ensure_open(None, || fake(&log, Some(2)));
        slot.inject_batch(&keys(&[1, 2, 3]));
        assert_eq!(*log.borrow(), [1, 2]);
        assert!(slot.injector.is_none() && slot.last_failed.is_some());
        let mut opened = false;
        slot.ensure_open(None, || {
            opened = true;
            fake(&log, None)
        });
        assert!(!opened);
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
        slot.inject_batch(&keys(&[0x41, 0x41, 0x41]));
        assert_eq!(*log.borrow(), [0x41, 0x41, 0x41]);
    }
}
