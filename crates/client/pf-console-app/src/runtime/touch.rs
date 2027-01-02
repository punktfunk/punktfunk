//! The console's screen as a touch screen on the host: fingers in, `Touch*` events out, placed on
//! the stream's picture. Or, while the console draws something over the stream, one finger as the
//! pointer there. Pure: fingers in, events out.

use pf_client_core::console::{PointerButton, PointerInput};
use punktfunk_core::input::{InputEvent, InputKind};
use punktfunk_core::video_fit::{self, VideoFit};

use crate::core::input::event;
use crate::platform::TouchPoint;

/// Where the picture sits: the output it is drawn in and the stream frame, both in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    pub output: (u32, u32),
    pub frame: (u32, u32),
}

impl Screen {
    /// A finger, across the screen, in frame pixels. Off the picture it lands on its edge.
    fn to_frame(self, x: f32, y: f32) -> (i32, i32) {
        let place = video_fit::place(VideoFit::Fit, self.output, self.frame);
        let (fx, fy) = place.to_frame(
            f64::from(x) * f64::from(self.output.0),
            f64::from(y) * f64::from(self.output.1),
        );
        let last = |n: u32| f64::from(n.saturating_sub(1));
        (
            fx.round().min(last(self.frame.0)) as i32,
            fy.round().min(last(self.frame.1)) as i32,
        )
    }

    /// The frame size as the touch events carry it.
    fn flags(self) -> u32 {
        ((self.frame.0 & 0xffff) << 16) | (self.frame.1 & 0xffff)
    }
}

/// A finger the host holds: the console's id, the host's slot, where it was last sent.
struct Held {
    id: u32,
    slot: u32,
    at: (i32, i32),
}

/// The fingers the host holds, by the compact slots the wire reuses after an up.
#[derive(Default)]
pub struct TouchRouter {
    held: Vec<Held>,
}

impl TouchRouter {
    /// Diffs the fingers down now against the last step: ups first, then downs and moves.
    pub fn step(&mut self, fingers: &[TouchPoint], screen: Screen, wire: &mut Vec<InputEvent>) {
        self.held.retain(|h| {
            let stays = fingers.iter().any(|f| f.id == h.id);
            if !stays {
                wire.push(up(h.slot));
            }
            stays
        });
        if screen.frame.0 == 0 || screen.frame.1 == 0 {
            return;
        }
        for f in fingers {
            let at = screen.to_frame(f.x, f.y);
            if let Some(h) = self.held.iter_mut().find(|h| h.id == f.id) {
                if h.at != at {
                    h.at = at;
                    wire.push(event(InputKind::TouchMove, h.slot, at, screen.flags()));
                }
                continue;
            }
            let slot = (0..)
                .find(|s| self.held.iter().all(|h| h.slot != *s))
                .unwrap_or(0);
            self.held.push(Held { id: f.id, slot, at });
            wire.push(event(InputKind::TouchDown, slot, at, screen.flags()));
        }
    }

    /// Lifts every finger the host holds.
    pub fn release_all(&mut self, wire: &mut Vec<InputEvent>) {
        wire.extend(self.held.drain(..).map(|h| up(h.slot)));
    }
}

/// The finger on what the console draws over the stream.
#[derive(Default)]
pub struct OverlayFinger {
    /// Its id, and where it was last handed on.
    held: Option<(u32, (f32, f32))>,
    /// Fingers that are down and not for the console: they were down while nothing took them here.
    others: Vec<u32>,
}

impl OverlayFinger {
    /// What the finger did since the last step, in the pixels of a canvas of `size`. The first one that
    /// lands has it until it lifts, and another that is down counts from then on. Without `open` nothing
    /// over the stream takes one: the finger lifts, and no finger that is down counts before it lands anew.
    pub fn step(
        &mut self,
        fingers: &[TouchPoint],
        open: bool,
        size: (u32, u32),
    ) -> Option<PointerInput> {
        let button = PointerButton::Primary;
        let down = |id: u32| fingers.iter().any(|f| f.id == id);
        match open {
            true => self.others.retain(|id| down(*id)),
            false => {
                self.others.clear();
                self.others.extend(fingers.iter().map(|f| f.id));
            }
        }
        let was = self.held.take();
        let mut ours = fingers.iter().filter(|f| !self.others.contains(&f.id));
        let on = ours.find(|f| was.is_none_or(|(id, _)| id == f.id));
        self.held = on.map(|f| (f.id, (f.x * size.0 as f32, f.y * size.1 as f32)));
        match (was, self.held) {
            (None, Some((_, (x, y)))) => Some(PointerInput::Down {
                x,
                y,
                button,
                touch: true,
            }),
            (Some((_, at)), Some((_, (x, y)))) => {
                (at != (x, y)).then_some(PointerInput::Move { x, y })
            }
            (Some((_, (x, y))), None) => Some(PointerInput::Up { x, y, button }),
            (None, None) => None,
        }
    }
}

fn up(slot: u32) -> InputEvent {
    event(InputKind::TouchUp, slot, (0, 0), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HANDHELD: Screen = Screen {
        output: (1280, 720),
        frame: (1280, 720),
    };

    fn finger(id: u32, x: f32, y: f32) -> TouchPoint {
        TouchPoint { id, x, y }
    }

    fn kinds(wire: &[InputEvent]) -> Vec<(InputKind, u32, i32, i32)> {
        wire.iter().map(|e| (e.kind, e.code, e.x, e.y)).collect()
    }

    #[test]
    fn a_tap_goes_down_and_up_on_the_picture() {
        let mut r = TouchRouter::default();
        let mut wire = Vec::new();
        r.step(&[finger(7, 0.5, 0.25)], HANDHELD, &mut wire);
        r.step(&[finger(7, 0.5, 0.25)], HANDHELD, &mut wire);
        r.step(&[], HANDHELD, &mut wire);
        assert_eq!(
            kinds(&wire),
            [
                (InputKind::TouchDown, 0, 640, 180),
                (InputKind::TouchUp, 0, 0, 0)
            ]
        );
        assert_eq!(wire[0].flags, (1280 << 16) | 720);
    }

    const BUTTON: PointerButton = PointerButton::Primary;

    fn lands(x: f32, y: f32) -> Option<PointerInput> {
        let (button, touch) = (BUTTON, true);
        Some(PointerInput::Down {
            x,
            y,
            button,
            touch,
        })
    }

    fn lifts(x: f32, y: f32) -> Option<PointerInput> {
        Some(PointerInput::Up {
            x,
            y,
            button: BUTTON,
        })
    }

    /// Over the stream the first finger is a pointer in the canvas's pixels, and only a change is one.
    /// The next one waits for it to lift.
    #[test]
    fn a_finger_over_the_stream_is_a_pointer() {
        let mut f = OverlayFinger::default();
        let mut step = |fingers: &[TouchPoint]| f.step(fingers, true, (1280, 720));
        let (first, second) = (finger(3, 0.5, 0.25), finger(8, 0.0, 1.0));
        assert_eq!(step(&[first]), lands(640.0, 180.0));
        assert_eq!(step(&[first]), None, "it rests");
        assert_eq!(step(&[second, first]), None, "another one lands");
        let moved = PointerInput::Move { x: 320.0, y: 180.0 };
        assert_eq!(step(&[second, finger(3, 0.25, 0.25)]), Some(moved));
        assert_eq!(step(&[second]), lifts(320.0, 180.0));
        assert_eq!(step(&[second]), lands(0.0, 720.0));
        assert_eq!(step(&[]), lifts(0.0, 720.0));
        assert_eq!(step(&[]), None);
    }

    /// What covers the stream goes with a finger on it, and that one lifts. One that was on the stream
    /// before is not for what comes over it.
    #[test]
    fn a_finger_counts_only_while_the_stream_is_covered() {
        let mut f = OverlayFinger::default();
        let (on, size) = ([finger(1, 0.5, 0.5)], (1280, 720));
        assert_eq!(f.step(&on, false, size), None);
        assert_eq!(f.step(&on, true, size), None, "it was on the stream");
        assert_eq!(f.step(&[], true, size), None);
        assert_eq!(f.step(&on, true, size), lands(640.0, 360.0));
        assert_eq!(f.step(&on, false, size), lifts(640.0, 360.0));
        assert_eq!(f.step(&on, false, size), None);
    }

    #[test]
    fn a_second_finger_takes_the_next_slot_and_slots_are_reused() {
        let mut r = TouchRouter::default();
        let mut wire = Vec::new();
        r.step(
            &[finger(3, 0.0, 0.0), finger(9, 1.0, 1.0)],
            HANDHELD,
            &mut wire,
        );
        r.step(&[finger(9, 0.5, 0.5)], HANDHELD, &mut wire);
        r.step(
            &[finger(9, 0.5, 0.5), finger(4, 0.25, 0.5)],
            HANDHELD,
            &mut wire,
        );
        assert_eq!(
            kinds(&wire),
            [
                (InputKind::TouchDown, 0, 0, 0),
                (InputKind::TouchDown, 1, 1279, 719),
                (InputKind::TouchUp, 0, 0, 0),
                (InputKind::TouchMove, 1, 640, 360),
                (InputKind::TouchDown, 0, 320, 360),
            ]
        );
    }

    #[test]
    fn a_smaller_frame_scales_and_bars_clamp() {
        let mut r = TouchRouter::default();
        let mut wire = Vec::new();
        // A 4:3 frame on the 16:9 screen: bars left and right, the middle is the frame's.
        let screen = Screen {
            output: (1280, 720),
            frame: (960, 720),
        };
        r.step(
            &[finger(1, 0.5, 0.5), finger(2, 0.0, 0.5)],
            screen,
            &mut wire,
        );
        assert_eq!(
            kinds(&wire),
            [
                (InputKind::TouchDown, 0, 480, 360),
                (InputKind::TouchDown, 1, 0, 360)
            ]
        );
    }

    #[test]
    fn release_lifts_everything() {
        let mut r = TouchRouter::default();
        let mut wire = Vec::new();
        r.step(
            &[finger(1, 0.5, 0.5), finger(2, 0.1, 0.1)],
            HANDHELD,
            &mut wire,
        );
        wire.clear();
        r.release_all(&mut wire);
        assert_eq!(
            kinds(&wire),
            [(InputKind::TouchUp, 0, 0, 0), (InputKind::TouchUp, 1, 0, 0)]
        );
        wire.clear();
        r.release_all(&mut wire);
        assert!(wire.is_empty());
    }
}
