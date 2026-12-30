//! The cursor decisions behind the run loop's `cursor_tick`: who draws the pointer, when
//! the host's relative hint flips the mouse model, and when the local cursor follows a
//! pointer the host moved. Pure: the loop gathers [`Inputs`] from SDL and the capture,
//! asks [`CursorModel::decide`], applies the flip, gathers again and asks
//! [`CursorModel::follow`]. The second gather reads the capture after the flip.
//!
//! Pinned by the table test below, one row per fix it carries.

use std::time::{Duration, Instant};

/// Outlasts the pointer hide Windows does for a click, short against a game's grab.
pub(crate) const HINT_SETTLE: Duration = Duration::from_millis(250);

/// How long past a round trip the user's mouse is still before the host's pointer counts as
/// moved by someone else: the host's report of the user's own motion is in by then.
pub(crate) const FOLLOW_HOST_AFTER: Duration = Duration::from_millis(250);

/// A backend warps to a whole window coordinate, so its motion event is less than this off.
const WARP_ROUNDING: f32 = 1.0;

/// Rounding between window and frame pixels; a smaller difference is the same spot.
pub(crate) const FOLLOW_SLACK_PX: i32 = 2;

/// The capture as a decision reads it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CaptureFacts {
    pub(crate) captured: bool,
    pub(crate) desktop: bool,
    pub(crate) buttons_held: bool,
    /// The session holds the pointer grant.
    pub(crate) pointer: bool,
    /// Game Mode keeps the mouse captured, so no flip to desktop lands.
    pub(crate) pinned: bool,
    /// Where the client last put the host's pointer, in frame pixels.
    pub(crate) last_abs: Option<(i32, i32)>,
}

/// The host's forwarded cursor state.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HostCursor {
    pub(crate) relative_hint: bool,
    pub(crate) visible: bool,
    /// Frame pixels.
    pub(crate) pos: (i32, i32),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Inputs {
    /// The cursor channel is negotiated: the host takes `client_draws`.
    pub(crate) negotiated: bool,
    pub(crate) host: Option<HostCursor>,
    pub(crate) capture: Option<CaptureFacts>,
    /// SDL's pointer focus is the stream window.
    pub(crate) over_us: bool,
    pub(crate) ring_open: bool,
    /// A frame is shown, so a host position maps onto the window.
    pub(crate) video: bool,
    /// The link's smoothed round trip: how old the host's report of our motion is.
    pub(crate) rtt: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Actions {
    /// Tell the host whether the client draws the pointer.
    pub(crate) client_draws: Option<bool>,
    /// The settled hint asks for the other mouse model (`true` = desktop). The capture
    /// applies it unless Game Mode pins it; a flip to desktop warps the pointer to the host's.
    pub(crate) want_desktop: Option<bool>,
}

pub(crate) struct CursorModel {
    /// Auto-flip fires on changes only, so it never fights a user who chorded away.
    last_hint: Option<bool>,
    /// When `last_hint` last changed; the flip waits out [`HINT_SETTLE`] from here.
    hint_since: Instant,
    /// The user flipped the model by chord. The standing hint stops driving until the
    /// host's intent next changes.
    hint_override: bool,
    /// When the user last moved the mouse.
    last_user_motion: Instant,
    /// Where our last warp put the local cursor, in window coordinates, until the user moves.
    warped_to: Option<(f32, f32)>,
    /// Last `client_draws` told to the host; `None` = nothing sent yet. Edge-detected so
    /// chord, auto-flip, and engage/release share one path.
    sent_client_draws: Option<bool>,
    /// The hint's flip to relative came under a held button: a game's press-to-look. It
    /// flips back the moment the pointer returns.
    press_grab: bool,
    /// Desktop motion went out as deltas under a press; the local cursor rejoins the
    /// host's pointer when it returns.
    rejoin: bool,
    /// Where the host's pointer was when it first showed. It stands in for
    /// [`CaptureFacts::last_abs`] while only a controller has moved the pointer.
    found: Option<(i32, i32)>,
}

impl CursorModel {
    pub(crate) fn new(now: Instant) -> CursorModel {
        CursorModel {
            last_hint: None,
            hint_since: now,
            hint_override: false,
            last_user_motion: now,
            warped_to: None,
            sent_client_draws: None,
            press_grab: false,
            rejoin: false,
            found: None,
        }
    }

    /// The host changed what this session may do. A host that starts to forward its pointer
    /// draws it itself until it hears who draws, so that is said again. On a new compositor
    /// (`picked`: the player's model there, `true` = desktop) the old hint is gone too: no app
    /// holds the pointer until a state says so, and a player who picked Capture stays there
    /// until then, as after a chord.
    pub(crate) fn host_changed(&mut self, picked: Option<bool>, now: Instant) {
        self.sent_client_draws = None;
        if let Some(desktop) = picked {
            *self = CursorModel {
                last_hint: Some(false),
                hint_override: !desktop,
                ..CursorModel::new(now)
            };
        }
    }

    /// Desktop motion goes out as deltas while a host app hides the pointer under a held
    /// button and the settle has not flipped the model yet: positions would spin a camera
    /// that recentres the pointer each frame. Once started they last until the pointer
    /// returns, past the release.
    pub(crate) fn takes_deltas(&mut self, desktop: bool, buttons_held: bool) -> bool {
        let deltas = desktop
            && (buttons_held || self.rejoin)
            && !self.hint_override
            && self.last_hint == Some(true);
        self.rejoin |= deltas;
        deltas
    }

    /// The user moved the mouse.
    pub(crate) fn user_moved(&mut self, now: Instant) {
        self.warped_to = None;
        self.last_user_motion = now;
    }

    /// The local cursor was warped to `at`, in window coordinates.
    pub(crate) fn warped(&mut self, at: (f32, f32)) {
        self.warped_to = Some(at);
    }

    /// Whether motion to `at` is the event SDL posts for our own warp. It must not reach the
    /// host: the host reports it back a round trip later, the local cursor follows that, and
    /// the positions on the link go round for good.
    pub(crate) fn is_warp_echo(&self, at: (f32, f32)) -> bool {
        self.warped_to.is_some_and(|(x, y)| {
            (x - at.0).abs() < WARP_ROUNDING && (y - at.1).abs() < WARP_ROUNDING
        })
    }

    /// A manual flip outranks the standing hint until the host's intent next changes.
    pub(crate) fn manual_flip(&mut self) {
        self.hint_override = true;
    }

    /// Who draws the pointer, and the mouse model the host's hint asks for.
    pub(crate) fn decide(&mut self, i: &Inputs, now: Instant) -> Actions {
        let mut a = Actions::default();
        // We draw while released (a released cursor over a composited one is a frozen twin),
        // in desktop mode, or relative on the hint until its flip back lands: a compositing
        // host sends no state, so the hint would never clear and the flip would warp to a
        // stale spot. Without the pointer grant the host draws.
        let client_draws = i.capture.is_none_or(|c| {
            let hint_relative =
                !self.hint_override && self.last_hint.is_some_and(|h| h || !c.pinned);
            (!c.captured || c.desktop || hint_relative) && c.pointer
        });
        if i.negotiated && self.sent_client_draws != Some(client_draws) {
            self.sent_client_draws = Some(client_draws);
            a.client_draws = Some(client_draws);
        }
        let Some(h) = i.host else {
            return a;
        };
        // Edge-triggered so a manual chord is not fought.
        if self.last_hint != Some(h.relative_hint) {
            self.last_hint = Some(h.relative_hint);
            self.hint_override = false;
            self.hint_since = now;
        }
        // A hide must hold (Windows hides the pointer for a click or a keystroke), and a grab
        // needs the pointer over this window. The flip back waits for no button down, but a
        // press-to-look lets go at once.
        let settled = now.saturating_duration_since(self.hint_since) >= HINT_SETTLE;
        let over = !h.relative_hint || i.over_us;
        if let Some(c) = i.capture.filter(|_| !self.hint_override) {
            let ready = if h.relative_hint {
                settled
            } else {
                self.press_grab || settled && !c.buttons_held
            };
            let flips = c.desktop == h.relative_hint;
            if flips && ready && c.captured && over && !i.ring_open {
                self.press_grab = h.relative_hint && c.buttons_held;
                self.rejoin = false;
                a.want_desktop = Some(!h.relative_hint);
            }
        }
        a
    }

    /// Whether the local cursor goes where the host put the pointer. Something else moved
    /// it (controller mouse, a trackpad gesture, an app warping it) and the user's own mouse
    /// has been still for longer than a round trip, or the pointer returns after
    /// [`Self::takes_deltas`] moved only the host's.
    pub(crate) fn follow(&mut self, i: &Inputs, now: Instant) -> bool {
        let (Some(h), Some(c), true) = (i.host, i.capture, i.video) else {
            return false;
        };
        let rejoin = !h.relative_hint && std::mem::take(&mut self.rejoin);
        let still =
            now.saturating_duration_since(self.last_user_motion) >= FOLLOW_HOST_AFTER + i.rtt;
        if h.visible {
            self.found.get_or_insert(h.pos);
        }
        let drifted = c.last_abs.or(self.found).is_some_and(|(x, y)| {
            (x - h.pos.0).abs() > FOLLOW_SLACK_PX || (y - h.pos.1).abs() > FOLLOW_SLACK_PX
        });
        c.captured && c.desktop && h.visible && i.over_us && (rejoin || still && drifted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const HOST_AT: (i32, i32) = (100, 100);

    fn captured(desktop: bool) -> CaptureFacts {
        CaptureFacts {
            captured: true,
            desktop,
            buttons_held: false,
            pointer: true,
            pinned: false,
            last_abs: Some(HOST_AT),
        }
    }

    fn inputs(capture: CaptureFacts, relative_hint: bool) -> Inputs {
        Inputs {
            negotiated: true,
            host: Some(HostCursor {
                relative_hint,
                visible: true,
                pos: HOST_AT,
            }),
            capture: Some(capture),
            over_us: true,
            ring_open: false,
            video: true,
            rtt: Duration::ZERO,
        }
    }

    /// One step of a row: a tick at `ms`, the user moving the mouse, or the chord.
    enum Op {
        Tick {
            ms: u64,
            inputs: Inputs,
            want: Actions,
            follow: bool,
        },
        Moved(u64),
        Chord,
        /// A motion event with the button held or not, and whether it goes out as deltas.
        Motion(bool, bool),
    }

    fn tick(ms: u64, inputs: Inputs, want: Actions, follow: bool) -> Op {
        Op::Tick {
            ms,
            inputs,
            want,
            follow,
        }
    }

    fn act(client_draws: Option<bool>, want_desktop: Option<bool>) -> Actions {
        Actions {
            client_draws,
            want_desktop,
        }
    }

    /// Runs a row as the run loop does: decide, apply the flip, then follow.
    fn run(fix: &str, ops: &[Op]) {
        let t0 = Instant::now();
        let mut m = CursorModel::new(t0);
        for (n, op) in ops.iter().enumerate() {
            match op {
                Op::Moved(ms) => m.user_moved(t0 + Duration::from_millis(*ms)),
                Op::Chord => m.manual_flip(),
                Op::Motion(held, deltas) => {
                    assert_eq!(
                        m.takes_deltas(true, *held),
                        *deltas,
                        "{fix}: step {n} deltas"
                    );
                }
                Op::Tick {
                    ms,
                    inputs,
                    want,
                    follow,
                } => {
                    let now = t0 + Duration::from_millis(*ms);
                    let a = m.decide(inputs, now);
                    assert_eq!(a, *want, "{fix}: step {n}");
                    let mut after = *inputs;
                    if let (Some(c), Some(d)) = (after.capture.as_mut(), a.want_desktop) {
                        c.desktop = d;
                    }
                    assert_eq!(m.follow(&after, now), *follow, "{fix}: step {n} follow");
                }
            }
        }
    }

    #[test]
    fn every_cursor_fix_holds() {
        let drifted = CaptureFacts {
            last_abs: Some((HOST_AT.0 + 3, HOST_AT.1)),
            ..captured(true)
        };
        let unplaced = CaptureFacts {
            last_abs: None,
            ..captured(true)
        };
        let moved = Inputs {
            host: Some(HostCursor {
                relative_hint: false,
                visible: true,
                pos: (HOST_AT.0 + 3, HOST_AT.1),
            }),
            ..inputs(unplaced, false)
        };
        let not_over = Inputs {
            over_us: false,
            ..inputs(captured(true), true)
        };
        let held = CaptureFacts {
            buttons_held: true,
            ..captured(true)
        };
        let held_relative = CaptureFacts {
            buttons_held: true,
            ..captured(false)
        };
        let ring = Inputs {
            ring_open: true,
            ..inputs(captured(true), true)
        };
        let released = CaptureFacts {
            captured: false,
            ..captured(false)
        };
        let released_no_grant = CaptureFacts {
            pointer: false,
            ..released
        };
        let desktop_no_grant = CaptureFacts {
            pointer: false,
            ..captured(true)
        };
        let pinned = CaptureFacts {
            pinned: true,
            ..captured(false)
        };
        let table: Vec<(&str, Vec<Op>)> = vec![
            (
                "8c565ba17 flip the mouse model only on a settled host hint",
                vec![
                    tick(
                        0,
                        inputs(captured(true), true),
                        act(Some(true), None),
                        false,
                    ),
                    tick(249, inputs(captured(true), true), act(None, None), false),
                    tick(250, not_over, act(None, None), false),
                    tick(250, ring, act(None, None), false),
                    tick(
                        250,
                        inputs(captured(true), true),
                        act(None, Some(false)),
                        false,
                    ),
                    // Releasing to desktop needs no pointer over the window; it waits for the
                    // buttons.
                    tick(300, inputs(captured(false), false), act(None, None), false),
                    tick(550, inputs(held_relative, false), act(None, None), false),
                    tick(
                        550,
                        Inputs {
                            over_us: false,
                            ..inputs(captured(false), false)
                        },
                        act(None, Some(true)),
                        false,
                    ),
                ],
            ),
            (
                "a pointer hidden under a held button is a press-to-look",
                vec![
                    tick(0, inputs(held, true), act(Some(true), None), false),
                    Op::Motion(true, true),
                    tick(249, inputs(held, true), act(None, None), false),
                    tick(250, inputs(held, true), act(None, Some(false)), false),
                    tick(300, inputs(held_relative, true), act(None, None), false),
                    // The pointer is back: no settle, and the press need not end.
                    tick(
                        400,
                        inputs(held_relative, false),
                        act(None, Some(true)),
                        false,
                    ),
                ],
            ),
            (
                "a flick shorter than the settle rejoins the host's pointer",
                vec![
                    tick(
                        0,
                        inputs(captured(true), true),
                        act(Some(true), None),
                        false,
                    ),
                    // A hide without a press stays on positions.
                    Op::Motion(false, false),
                    Op::Motion(true, true),
                    Op::Moved(100),
                    // Released, but the host has not shown the pointer yet.
                    Op::Motion(false, true),
                    tick(150, inputs(captured(true), true), act(None, None), false),
                    // Neither still nor drifted: the rejoin alone warps.
                    tick(160, inputs(captured(true), false), act(None, None), true),
                    Op::Motion(false, false),
                    tick(170, inputs(captured(true), false), act(None, None), false),
                ],
            ),
            (
                "keep drawing until the hint's flip back to desktop lands",
                vec![
                    tick(
                        0,
                        inputs(captured(true), true),
                        act(Some(true), None),
                        false,
                    ),
                    tick(
                        250,
                        inputs(captured(true), true),
                        act(None, Some(false)),
                        false,
                    ),
                    // The pointer is back. Composited, the host would stop its state, and the
                    // flip below would warp to where the pointer reappeared.
                    tick(300, inputs(captured(false), false), act(None, None), false),
                    tick(310, inputs(captured(false), false), act(None, None), false),
                    tick(
                        550,
                        inputs(captured(false), false),
                        act(None, Some(true)),
                        false,
                    ),
                ],
            ),
            (
                "a pinned stream's host composites once the hint clears",
                vec![
                    tick(0, inputs(pinned, true), act(Some(false), None), false),
                    tick(10, inputs(pinned, true), act(Some(true), None), false),
                    tick(20, inputs(pinned, false), act(None, None), false),
                    tick(30, inputs(pinned, false), act(Some(false), None), false),
                ],
            ),
            (
                "780dc6fd5 follow host-driven pointer motion in desktop mode",
                vec![
                    tick(0, inputs(drifted, false), act(Some(true), None), false),
                    Op::Moved(100),
                    tick(349, inputs(drifted, false), act(None, None), false),
                    tick(350, inputs(drifted, false), act(None, None), true),
                    // The user takes the pointer back at once.
                    Op::Moved(380),
                    tick(380, inputs(drifted, false), act(None, None), false),
                    tick(630, inputs(drifted, false), act(None, None), true),
                    // Within the slack it is the same spot.
                    tick(640, inputs(captured(true), false), act(None, None), false),
                ],
            ),
            (
                "follow a pointer that only a controller has moved",
                vec![
                    tick(0, inputs(unplaced, false), act(Some(true), None), false),
                    // Where the pointer was found is no reason to move the local one there.
                    tick(400, inputs(unplaced, false), act(None, None), false),
                    tick(410, moved, act(None, None), true),
                ],
            ),
            (
                "27f12aab6 keep cursor state flowing in hint-driven capture",
                vec![
                    tick(
                        0,
                        inputs(captured(false), true),
                        act(Some(false), None),
                        false,
                    ),
                    // The hint seen last tick makes relative capture a client draw.
                    tick(
                        10,
                        inputs(captured(false), true),
                        act(Some(true), None),
                        false,
                    ),
                    Op::Chord,
                    tick(
                        20,
                        inputs(captured(false), true),
                        act(Some(false), None),
                        false,
                    ),
                ],
            ),
            (
                "6c17c4bbf let the host draw for a guest without pointer access",
                vec![
                    tick(0, inputs(released, false), act(Some(true), None), false),
                    tick(
                        10,
                        inputs(released_no_grant, false),
                        act(Some(false), None),
                        false,
                    ),
                    tick(20, inputs(desktop_no_grant, false), act(None, None), false),
                ],
            ),
        ];
        for (fix, ops) in &table {
            run(fix, ops);
        }
    }

    #[test]
    fn a_chord_holds_until_the_hint_next_changes() {
        let t0 = Instant::now();
        let mut m = CursorModel::new(t0);
        let at = |ms| t0 + Duration::from_millis(ms);
        m.decide(&inputs(captured(true), true), at(0));
        m.manual_flip();
        let a = m.decide(&inputs(captured(true), true), at(500));
        assert_eq!(a.want_desktop, None);
        m.decide(&inputs(captured(true), false), at(600));
        let a = m.decide(&inputs(captured(false), false), at(850));
        assert_eq!(a.want_desktop, Some(true));
    }

    /// Off, on, and on across a switch this client saw only the end of: each time the host
    /// composites until it hears who draws.
    #[test]
    fn who_draws_is_said_again_after_the_host_changed() {
        let t0 = Instant::now();
        let mut m = CursorModel::new(t0);
        let on = inputs(captured(true), false);
        let off = Inputs {
            negotiated: false,
            host: None,
            ..on
        };
        assert_eq!(m.decide(&off, t0).client_draws, None, "no channel");
        m.host_changed(Some(true), t0);
        assert_eq!(m.decide(&on, t0).client_draws, Some(true));
        assert_eq!(m.decide(&on, t0).client_draws, None, "said once");
        m.host_changed(None, t0);
        assert_eq!(m.decide(&on, t0).client_draws, Some(true));
    }

    /// The new desktop's first state says no app holds the pointer. That is no change of the
    /// host's intent, so a player who toggled to Capture is not flipped back.
    #[test]
    fn a_picked_capture_holds_on_the_next_desktop() {
        for (picked, want) in [(false, None), (true, Some(true))] {
            let t0 = Instant::now();
            let at = |ms| t0 + Duration::from_millis(ms);
            let mut m = CursorModel::new(t0);
            m.decide(&inputs(captured(true), true), at(0));
            m.host_changed(Some(picked), at(100));
            let relative = inputs(captured(false), false);
            m.decide(&relative, at(110));
            assert_eq!(m.decide(&relative, at(900)).want_desktop, want);
            // An app takes the pointer and gives it back: the host's intent drives again.
            m.decide(&inputs(captured(false), true), at(1000));
            m.decide(&relative, at(1300));
            assert_eq!(m.decide(&relative, at(1600)).want_desktop, Some(true));
        }
    }

    /// The host's pointer moves over several frames, so several positions are on the link at
    /// once. The local cursor lands on the last one and nothing moves after that.
    #[test]
    fn following_the_host_settles_on_a_long_link() {
        const HALF_RTT: u64 = 48;
        const TICK: u64 = 11;
        let t0 = Instant::now();
        let mut m = CursorModel::new(t0);
        let (mut host, mut last_abs) = (HOST_AT, HOST_AT);
        let (mut up, mut down) = (VecDeque::new(), VecDeque::from([(0, HOST_AT)]));
        let (mut events, mut last_warp) = (Vec::new(), 0);
        for ms in (0..5_000).step_by(TICK as usize) {
            while up.front().is_some_and(|&(due, _)| due <= ms) {
                host = up.pop_front().unwrap().1;
            }
            if (1_000..1_060).contains(&ms) {
                host.0 += 10;
            }
            down.push_back((ms + HALF_RTT, host));
            for (x, y) in events.drain(..) {
                if !m.is_warp_echo((x, y)) {
                    m.user_moved(t0 + Duration::from_millis(ms));
                    last_abs = (x as i32, y as i32);
                    up.push_back((ms + HALF_RTT, last_abs));
                }
            }
            while down.len() > 1 && down[1].0 <= ms {
                down.pop_front();
            }
            let mut i = inputs(captured(true), false);
            i.rtt = Duration::from_millis(2 * HALF_RTT);
            i.host.as_mut().unwrap().pos = down[0].1;
            i.capture.as_mut().unwrap().last_abs = Some(last_abs);
            if m.follow(&i, t0 + Duration::from_millis(ms)) {
                last_abs = down[0].1;
                let at = (last_abs.0 as f32, last_abs.1 as f32);
                m.warped(at);
                events.push(at);
                last_warp = ms;
            }
        }
        assert_eq!((last_abs, host), ((160, 100), (160, 100)));
        assert!(last_warp < 1_200, "still warping at {last_warp} ms");
    }

    #[test]
    fn a_warp_echo_is_known_by_its_place() {
        let t0 = Instant::now();
        let mut m = CursorModel::new(t0);
        assert!(!m.is_warp_echo((66.7, 40.0)), "no warp yet");
        m.warped((66.7, 40.0));
        // SDL posts the exact target, then the window system the rounded one.
        assert!(m.is_warp_echo((66.7, 40.0)) && m.is_warp_echo((67.0, 40.0)));
        assert!(!m.is_warp_echo((68.0, 40.0)));
        m.user_moved(t0);
        assert!(
            !m.is_warp_echo((67.0, 40.0)),
            "the user came back to the spot"
        );
    }

    #[test]
    fn a_longer_round_trip_is_a_longer_wait() {
        let t0 = Instant::now();
        let mut m = CursorModel::new(t0);
        let mut i = inputs(captured(true), false);
        i.capture.as_mut().unwrap().last_abs = Some((HOST_AT.0 + 50, HOST_AT.1));
        i.rtt = Duration::from_millis(300);
        assert!(!m.follow(&i, t0 + Duration::from_millis(549)));
        assert!(m.follow(&i, t0 + Duration::from_millis(550)));
    }
}
