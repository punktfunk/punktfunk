//! Which side of the window an input event acts on, as windows do it. Keys and text go to the
//! side the keyboard is on; motion and the wheel to the side under the pointer. A press or a
//! touch goes to the side under it and clicks that side, so the keyboard is there from then on.
//! While a button is held, the pointer stays on the side the button went down on, and a capture
//! that locks the pointer keeps every pointer event on the keyboard's side. A finger stays with
//! the side it touched until it lifts.
//!
//! When a click moves the keyboard, the side it leaves lets go of what it holds ([`leave`]),
//! so no key or button stays down there. A stream's end leaves its side open ([`on_end`]).
//!
//! Pure: the loop reads the event and the sides, and performs the answer. Pinned by the table
//! tests below.

use pf_client_core::sides::{SideId, Sides};

/// An input event as aiming reads it. Positions are in window pixels.
#[derive(Clone, Copy, Debug)]
pub(super) enum Input {
    /// A key or text.
    Keys,
    /// Motion or the wheel, with the pointer at `x`, `y`.
    Pointer { x: u32, y: u32 },
    /// A mouse button goes down.
    Press { x: u32, y: u32 },
    /// A mouse button comes up.
    Lift,
    /// A finger touches.
    Touch { finger: u64, x: u32, y: u32 },
    /// A finger moves; `gone` when it lifts or is cancelled.
    Finger { finger: u64, gone: bool },
    /// The window's own: focus, size, the loop's events.
    Window,
}

/// What aiming reads of the window.
pub(super) struct Facts<'a> {
    pub(super) layout: &'a Sides,
    /// The window's size in pixels.
    pub(super) size: (u32, u32),
    /// The capture of the keyboard's side locks the pointer.
    pub(super) locked: bool,
}

/// Where an event goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// The window, for every side.
    Window,
    /// One side.
    Side(SideId),
    /// One side, which the keyboard moves to.
    Click(SideId),
}

/// The held buttons' and the fingers' sides between events.
#[derive(Default)]
pub(super) struct Aim {
    /// The side a mouse button went down on, and how many buttons are down.
    grab: Option<(SideId, u8)>,
    /// The side each finger touched.
    fingers: Vec<(u64, SideId)>,
}

impl Aim {
    pub(super) fn step(&mut self, input: Input, f: &Facts) -> Target {
        let keyboard = f.layout.keyboard();
        let (w, h) = f.size;
        // A locked pointer has no position: it stays on the keyboard's side.
        let held = match f.locked {
            true => Some(keyboard),
            false => self.grab.map(|(side, _)| side),
        };
        match input {
            Input::Window => Target::Window,
            Input::Keys => Target::Side(keyboard),
            Input::Pointer { x, y } => {
                let under = || f.layout.side_at(w, h, x, y).unwrap_or(keyboard);
                Target::Side(held.unwrap_or_else(under))
            }
            Input::Press { x, y } => {
                let under = || f.layout.side_at(w, h, x, y).unwrap_or(keyboard);
                let side = held.unwrap_or_else(under);
                let down = self.grab.map_or(0, |(_, n)| n);
                self.grab = Some((side, down.saturating_add(1)));
                match f.locked {
                    true => Target::Side(side),
                    false => Target::Click(side),
                }
            }
            Input::Lift => {
                self.grab = match self.grab {
                    Some((side, n)) if n > 1 => Some((side, n - 1)),
                    _ => None,
                };
                Target::Side(held.unwrap_or(keyboard))
            }
            Input::Touch { finger, x, y } => {
                let side = f.layout.side_at(w, h, x, y).unwrap_or(keyboard);
                self.fingers.retain(|&(id, _)| id != finger);
                self.fingers.push((finger, side));
                Target::Click(side)
            }
            Input::Finger { finger, gone } => {
                let on = self.fingers.iter().find(|&&(id, _)| id == finger);
                let side = on.map_or(keyboard, |&(_, side)| side);
                if gone {
                    self.fingers.retain(|&(id, _)| id != finger);
                }
                Target::Side(side)
            }
        }
    }

    /// `side` closed: no button or finger is held on it any more.
    pub(super) fn forget(&mut self, side: SideId) {
        self.grab = self.grab.filter(|&(on, _)| on != side);
        self.fingers.retain(|&(_, on)| on != side);
    }
}

/// What the side the keyboard leaves lets go of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Leave {
    /// Its capture lets go: what its host holds lifts, and the pointer is the window's again.
    pub(super) release: bool,
    /// Its capture was already let go: what its host still holds lifts.
    pub(super) lift: bool,
    /// Its console or its ring drops a press in flight.
    pub(super) cancel: bool,
}

/// What a side lets go of when the keyboard leaves it. `captured`: its stream's capture is
/// engaged, `None` without one. `drawn`: its console or its ring is up.
pub(super) fn leave(captured: Option<bool>, drawn: bool) -> Leave {
    Leave {
        release: captured == Some(true),
        lift: captured == Some(false),
        cancel: drawn,
    }
}

/// What a stream's end does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    /// The process ends with it.
    Exit,
    /// Its side stays open, its console in front.
    Side,
}

/// What a stream's end does. A browse window keeps every side; one stream alone ends the
/// single-stream process, and one beside others leaves its side open.
pub(super) fn on_end(browse: bool, others_stream: bool) -> End {
    match browse || others_stream {
        true => End::Side,
        false => End::Exit,
    }
}

/// A window-normalized position `n` on an axis `whole` pixels long, normalized to the part of
/// that axis from pixel `lo`, `len` long. A part that is the whole axis keeps `n` as it is.
pub(super) fn across(n: f32, lo: u32, len: u32, whole: u32) -> f32 {
    if lo == 0 && len == whole {
        return n;
    }
    (n * whole as f32 - lo as f32) / len.max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::sides::Who;

    /// Two sides side by side on a 1920×1080 window: `a` the left half, `b` the right.
    fn two() -> (Sides, SideId, SideId) {
        let mut layout = Sides::new(2);
        let b = layout.open(Who::Keyboard).unwrap();
        (layout, SideId::FIRST, b)
    }

    /// Each row is one event, with the keyboard on `kb` and the pointer locked or not, and
    /// where it goes. The rows run in order on one aim, so a held button or finger carries
    /// into the rows after it.
    #[test]
    fn events_go_to_the_side_they_act_on() {
        use Input::*;
        let (mut layout, a, b) = two();
        let (left, right) = ((100, 10), (1500, 10));
        let press = |(x, y)| Press { x, y };
        let pointer = |(x, y)| Pointer { x, y };
        let touch = |finger, (x, y)| Touch { finger, x, y };
        let rows: &[(Input, SideId, bool, Target)] = &[
            // Keys and text go to the keyboard's side.
            (Keys, a, false, Target::Side(a)),
            (Keys, b, false, Target::Side(b)),
            (pointer(left), a, false, Target::Side(a)),
            // Unheld, the pointer moves and scrolls on the side under it.
            (pointer(right), a, false, Target::Side(b)),
            // A press clicks the side under it; the drag stays there until the last lift.
            (press(right), a, false, Target::Click(b)),
            (pointer(left), b, false, Target::Side(b)),
            (press(left), b, false, Target::Click(b)),
            (Lift, b, false, Target::Side(b)),
            (Lift, b, false, Target::Side(b)),
            (press(left), b, false, Target::Click(a)),
            (Lift, a, false, Target::Side(a)),
            // A locked pointer stays on the keyboard's side, a press included.
            (press(right), a, true, Target::Side(a)),
            (pointer(right), a, true, Target::Side(a)),
            (Lift, a, true, Target::Side(a)),
            (press(right), a, false, Target::Click(b)),
            (Lift, b, false, Target::Side(b)),
            // A finger clicks the side it touches and stays with it until it lifts.
            (touch(7, left), b, false, Target::Click(a)),
            (
                Finger {
                    finger: 7,
                    gone: false,
                },
                b,
                false,
                Target::Side(a),
            ),
            (
                Finger {
                    finger: 7,
                    gone: true,
                },
                a,
                false,
                Target::Side(a),
            ),
            (
                Finger {
                    finger: 7,
                    gone: false,
                },
                b,
                false,
                Target::Side(b),
            ),
            // Focus, size and the loop's events are the window's.
            (Window, a, false, Target::Window),
        ];
        let mut aim = Aim::default();
        for (i, &(input, kb, locked, want)) in rows.iter().enumerate() {
            layout.click(kb);
            let facts = Facts {
                layout: &layout,
                size: (1920, 1080),
                locked,
            };
            assert_eq!(aim.step(input, &facts), want, "row {i}: {input:?}");
        }
    }

    /// With one side every event lands on it, wherever it is.
    #[test]
    fn one_side_takes_every_event() {
        use Input::*;
        let layout = Sides::new(4);
        let facts = Facts {
            layout: &layout,
            size: (1920, 1080),
            locked: false,
        };
        let first = SideId::FIRST;
        let mut aim = Aim::default();
        assert_eq!(aim.step(Keys, &facts), Target::Side(first));
        let far = Press { x: 5000, y: 5000 };
        assert_eq!(aim.step(far, &facts), Target::Click(first));
        assert_eq!(aim.step(Lift, &facts), Target::Side(first));
        let touch = Touch {
            finger: 1,
            x: 10,
            y: 10,
        };
        assert_eq!(aim.step(touch, &facts), Target::Click(first));
    }

    /// A closed side's held button and fingers go with it.
    #[test]
    fn a_closed_side_holds_nothing() {
        let (mut layout, a, b) = two();
        let mut aim = Aim::default();
        {
            let facts = Facts {
                layout: &layout,
                size: (1920, 1080),
                locked: false,
            };
            aim.step(Input::Press { x: 1500, y: 0 }, &facts);
            aim.step(
                Input::Touch {
                    finger: 3,
                    x: 1500,
                    y: 0,
                },
                &facts,
            );
        }
        aim.forget(b);
        layout.close(b);
        let facts = Facts {
            layout: &layout,
            size: (1920, 1080),
            locked: false,
        };
        let finger = Input::Finger {
            finger: 3,
            gone: false,
        };
        assert_eq!(aim.step(finger, &facts), Target::Side(a));
        let pointer = Input::Pointer { x: 100, y: 0 };
        assert_eq!(aim.step(pointer, &facts), Target::Side(a));
    }

    /// What the side the keyboard leaves lets go of.
    #[test]
    fn the_side_left_lets_go_of_what_it_holds() {
        let none = Leave::default();
        let rows = [
            // An engaged capture lets go; one already let go lifts what is still held.
            (
                Some(true),
                false,
                Leave {
                    release: true,
                    ..none
                },
            ),
            (Some(false), false, Leave { lift: true, ..none }),
            // A console or a ring drops its press; a side with neither has nothing held.
            (
                None,
                true,
                Leave {
                    cancel: true,
                    ..none
                },
            ),
            (
                Some(true),
                true,
                Leave {
                    release: true,
                    cancel: true,
                    ..none
                },
            ),
            (None, false, none),
        ];
        for (captured, drawn, want) in rows {
            assert_eq!(leave(captured, drawn), want, "{captured:?} {drawn}");
        }
    }

    /// A position on the right half of the window is that half's own position.
    #[test]
    fn a_position_lands_in_its_part() {
        assert_eq!(across(0.75, 960, 960, 1920), 0.5);
        assert_eq!(across(0.5, 960, 960, 1920), 0.0);
        assert_eq!(across(0.3, 0, 1920, 1920), 0.3);
    }

    /// One stream alone ends a single-stream process; anything else keeps its side.
    #[test]
    fn a_stream_end_ends_the_process_only_alone() {
        let rows = [
            (false, false, End::Exit),
            (false, true, End::Side),
            (true, false, End::Side),
            (true, true, End::Side),
        ];
        for (browse, others, want) in rows {
            assert_eq!(
                on_end(browse, others),
                want,
                "browse {browse}, others {others}"
            );
        }
    }
}
