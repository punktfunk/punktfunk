//! A stylus's [`PenTransition`]s → the synthetic-pointer frames the Windows pen injects.
//!
//! Pure, so its tests run on every OS; `pointer_windows.rs` turns each frame into
//! `POINTER_FLAGS` and injects it. Proximity-enter lands with its position, tip edges own
//! DOWN/UP frames, range-leave is a final frame without `INRANGE`.
//!
//! A lift and a range-leave repeat the position of the frame before them. Microsoft documents
//! that rule for touch injection, which fails an UP that moved; this pen keeps it, as Apollo's
//! pen does.

use punktfunk_core::quic::{PenSample, PenTool, PenTransition, PEN_BARREL1, PEN_TOUCHING};

/// The pen as its frames report it. The refresher re-injects it while in range.
#[derive(Default)]
pub(crate) struct PenState {
    pub in_range: bool,
    pub touching: bool,
    pub barrel: bool,
    pub eraser: bool,
    pub x: f32,
    pub y: f32,
    pub pressure: u16,
    pub tilt_deg: u8,
    pub azimuth_deg: u16,
    pub roll_deg: u16,
}

impl PenState {
    fn set_axes(&mut self, s: &PenSample) {
        self.x = s.x;
        self.y = s.y;
        self.pressure = s.pressure;
        self.tilt_deg = s.tilt_deg;
        self.azimuth_deg = s.azimuth_deg;
        self.roll_deg = s.roll_deg;
    }
}

/// A frame's pointer edge: `POINTER_FLAG_DOWN`, `_UP` or `_UPDATE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    Down,
    Up,
    Update,
}

/// The frame a batch is building: its edge, whether it brings the pointer in, whether it holds
/// a change yet, and its sample.
#[derive(Default)]
struct Frame {
    down: bool,
    up: bool,
    is_new: bool,
    dirty: bool,
    /// The state takes this sample's axes when the frame goes out, so between frames it holds
    /// the last emitted position.
    motion: Option<PenSample>,
}

impl Frame {
    /// Writes the frame's sample into `st` and hands the frame to `emit` if it holds anything,
    /// then starts the next one.
    fn flush(&mut self, st: &mut PenState, emit: &mut impl FnMut(&PenState, Edge, bool)) {
        if self.dirty {
            if let Some(m) = &self.motion {
                st.set_axes(m);
            }
            let edge = if self.down {
                Edge::Down
            } else if self.up {
                Edge::Up
            } else {
                Edge::Update
            };
            emit(st, edge, self.is_new);
        }
        *self = Frame::default();
    }
}

/// Applies one batch to `st` and emits its frames: `[ProxIn, Motion, TipDown]` is one frame,
/// consecutive motions split, tip edges own their frames, range-leave is a final frame
/// without `INRANGE`. `emit` gets the state, the edge, and whether the frame is `NEW`.
///
/// A lift first sends a pending contact (its DOWN, or a touching motion) with its own
/// pressure, then UP at that position. The lift sample follows as hover. A range-leave first
/// sends a pending entry or motion, then leaves at its position.
pub(crate) fn plan_batch(
    st: &mut PenState,
    transitions: &[PenTransition],
    mut emit: impl FnMut(&PenState, Edge, bool),
) {
    let mut f = Frame::default();
    for t in transitions {
        match t {
            PenTransition::ProximityIn { tool } => {
                f.flush(st, &mut emit);
                st.in_range = true;
                st.eraser = *tool == PenTool::Eraser;
                f.is_new = true;
                f.dirty = true;
            }
            PenTransition::Motion { sample } => {
                if f.motion.is_some() {
                    f.flush(st, &mut emit);
                }
                f.motion = Some(*sample);
                f.dirty = true;
            }
            PenTransition::TipDown => {
                st.touching = true;
                f.down = true;
                f.dirty = true;
            }
            PenTransition::ButtonsChanged { pressed, released } => {
                let barrel =
                    (st.barrel || pressed & PEN_BARREL1 != 0) && released & PEN_BARREL1 == 0;
                // A sample already carries its own buttons, so only a release after it in the
                // batch disagrees: the sample goes out with the buttons it had.
                if f.motion
                    .is_some_and(|m| (m.state & PEN_BARREL1 != 0) != barrel)
                {
                    f.flush(st, &mut emit);
                }
                st.barrel = barrel;
                f.dirty = true;
            }
            PenTransition::TipUp => {
                let lift = f.motion.take_if(|m| m.state & PEN_TOUCHING == 0);
                if f.down || f.motion.is_some() {
                    f.flush(st, &mut emit);
                }
                st.touching = false;
                f.up = true;
                f.dirty = true;
                f.flush(st, &mut emit); // UP owns its frame (still INRANGE)
                if lift.is_some() {
                    f.motion = lift;
                    f.dirty = true;
                }
            }
            PenTransition::ProximityOut => {
                if f.is_new || f.motion.is_some() {
                    f.flush(st, &mut emit);
                }
                st.in_range = false;
                f.dirty = true;
                f.flush(st, &mut emit); // final frame without INRANGE
            }
        }
    }
    f.flush(st, &mut emit);
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::{PenBatch, PenTracker, PEN_IN_RANGE, PEN_TOUCHING};
    use Edge::{Down, Up, Update};

    /// The `POINTER_FLAGS` bits `pointer_windows.rs` adds to a frame's edge, by name.
    const INRANGE: u8 = 1;
    const INCONTACT: u8 = 2;
    const NEW: u8 = 4;

    fn hover(x: f32) -> PenSample {
        PenSample {
            state: PEN_IN_RANGE,
            x,
            y: 0.5,
            ..Default::default()
        }
    }

    fn touch(x: f32) -> PenSample {
        PenSample {
            state: PEN_IN_RANGE | PEN_TOUCHING,
            pressure: 30000,
            ..hover(x)
        }
    }

    /// Feeds samples through a real tracker, as the pen sink does, one batch per call.
    #[derive(Default)]
    struct Pen {
        tracker: PenTracker,
        st: PenState,
        seq: u16,
    }

    impl Pen {
        /// `(edge, flags, x)` of each frame the batch injects.
        fn send(&mut self, samples: &[PenSample]) -> Vec<(Edge, u8, f32)> {
            let mut t = Vec::new();
            self.tracker
                .apply(&PenBatch::new(self.seq, samples), &mut t);
            self.seq += 1;
            let mut frames = Vec::new();
            plan_batch(&mut self.st, &t, |st, edge, is_new| {
                let bit = |on: bool, b: u8| if on { b } else { 0 };
                let flags = bit(st.in_range, INRANGE) | bit(st.touching, INCONTACT);
                frames.push((edge, flags | bit(is_new, NEW), st.x));
            });
            frames
        }
    }

    /// Entering range with a contact is one DOWN frame; the next motion owns the next frame.
    #[test]
    fn a_pen_lands_in_one_frame_and_each_motion_owns_one() {
        let mut pen = Pen::default();
        assert_eq!(
            pen.send(&[touch(0.2), touch(0.25)]),
            [
                (Down, INRANGE | INCONTACT | NEW, 0.2),
                (Update, INRANGE | INCONTACT, 0.25),
            ]
        );
    }

    /// An in-range lift sends UP where the last contact frame was; the lift sample hovers.
    #[test]
    fn a_lift_repeats_the_position_of_the_frame_before_it() {
        let mut pen = Pen::default();
        assert_eq!(
            pen.send(&[touch(0.2)]),
            [(Down, INRANGE | INCONTACT | NEW, 0.2)]
        );
        assert_eq!(
            pen.send(&[touch(0.25)]),
            [(Update, INRANGE | INCONTACT, 0.25)]
        );
        assert_eq!(
            pen.send(&[hover(0.3)]),
            [(Up, INRANGE, 0.25), (Update, INRANGE, 0.3)]
        );
    }

    /// A touch and an out-of-range sample in one batch still press before they lift.
    #[test]
    fn a_tap_inside_one_batch_keeps_its_contact() {
        let mut pen = Pen::default();
        assert_eq!(
            pen.send(&[touch(0.2), PenSample::default()]),
            [
                (Down, INRANGE | INCONTACT | NEW, 0.2),
                (Up, INRANGE, 0.2),
                (Update, 0, 0.2),
            ]
        );
    }

    /// A hover and an out-of-range sample in one batch enter before they leave.
    #[test]
    fn a_hover_inside_one_batch_enters_before_it_leaves() {
        let mut pen = Pen::default();
        assert_eq!(
            pen.send(&[hover(0.3), PenSample::default()]),
            [(Update, INRANGE | NEW, 0.3), (Update, 0, 0.3)]
        );
    }

    /// A contact sample that a release follows in its batch inks before the lift.
    #[test]
    fn a_contact_released_in_its_batch_inks_first() {
        let mut pen = Pen::default();
        pen.send(&[touch(0.1)]);
        assert_eq!(
            pen.send(&[touch(0.2), PenSample::default()]),
            [
                (Update, INRANGE | INCONTACT, 0.2),
                (Up, INRANGE, 0.2),
                (Update, 0, 0.2),
            ]
        );
    }

    /// A release that ends a barrel-held contact in its batch keeps the barrel on the contact.
    #[test]
    fn a_release_in_the_batch_keeps_the_contacts_barrel() {
        let tap = PenSample {
            state: PEN_IN_RANGE | PEN_TOUCHING | PEN_BARREL1,
            ..touch(0.2)
        };
        let mut t = Vec::new();
        PenTracker::default().apply(&PenBatch::new(0, &[tap, PenSample::default()]), &mut t);
        let mut barrels = Vec::new();
        plan_batch(&mut PenState::default(), &t, |st, edge, _| {
            barrels.push((edge, st.barrel))
        });
        assert_eq!(barrels, [(Down, true), (Up, false), (Update, false)]);
    }
}
