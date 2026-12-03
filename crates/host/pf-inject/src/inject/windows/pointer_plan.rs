//! A stylus's [`PenTransition`]s → the synthetic-pointer frames the Windows pen injects.
//!
//! Pure, so its tests run on every OS; `pointer_windows.rs` turns each frame into
//! `POINTER_FLAGS` and injects it. Frame grouping matches Linux uinput: proximity-enter lands
//! with its position, tip edges own DOWN/UP frames, range-leave is a final frame without
//! `INRANGE`.

use punktfunk_core::quic::{PenSample, PenTool, PenTransition, PEN_BARREL1};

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

/// The frame a batch is building: its edge, whether it brings the pointer in, and whether it
/// holds a change or a motion yet.
#[derive(Default)]
struct Frame {
    down: bool,
    up: bool,
    is_new: bool,
    dirty: bool,
    moved: bool,
}

impl Frame {
    /// Hands the frame to `emit` if it holds anything, then starts the next one.
    fn flush(&mut self, st: &PenState, emit: &mut impl FnMut(&PenState, Edge, bool)) {
        if self.dirty {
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
                if f.moved {
                    f.flush(st, &mut emit);
                }
                st.set_axes(sample);
                f.dirty = true;
                f.moved = true;
            }
            PenTransition::TipDown => {
                st.touching = true;
                f.down = true;
                f.dirty = true;
            }
            PenTransition::ButtonsChanged { pressed, released } => {
                if pressed & PEN_BARREL1 != 0 {
                    st.barrel = true;
                }
                if released & PEN_BARREL1 != 0 {
                    st.barrel = false;
                }
                f.dirty = true;
            }
            PenTransition::TipUp => {
                st.touching = false;
                f.up = true;
                f.dirty = true;
                f.flush(st, &mut emit); // UP owns its frame (still INRANGE)
            }
            PenTransition::ProximityOut => {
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
    use Edge::{Down, Update};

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
}
