//! The Linux pen's [`PenTransition`]s → the evdev events the "Punktfunk Pen" tablet writes.
//!
//! Pure, like `pen_plan`, so its tests run on any OS; `pen.rs` declares the device and writes
//! these events. Each frame ends in `SYN_REPORT`. A frame closes before `ProximityIn`, so the
//! entry carries its own position (libinput otherwise reports a stale point), and before a
//! second `Motion`: `[ProxIn, Motion, TipDown]` is one frame, `[Motion, Motion]` is two. A code
//! written again with another value opens a new frame, so a tap inside one batch presses before
//! it lifts, and a contact's last sample keeps its pressure.
//!
//! libinput takes a pen out of range after 50 ms without a frame, and the kernel drops a
//! repeated sample, so a still pen sends none. [`PenFrames::keepalive`] is a frame that changes
//! nothing and keeps the pen in range.

use punktfunk_core::quic::{
    tilt_xy_deg, PenSample, PenTool, PenTransition, PEN_ANGLE_UNKNOWN, PEN_BARREL1, PEN_BARREL2,
    PEN_DISTANCE_UNKNOWN, PEN_TOUCHING,
};

// `linux/input-event-codes.h`. `uinput_abi` holds the same codes, but only on Linux.
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const EV_MSC: u16 = 0x04;
const SYN_REPORT: u16 = 0;
/// Carries no state: libinput's tablet ignores it.
const MSC_SCAN: u16 = 0x04;

pub(crate) const ABS_X: u16 = 0x00;
pub(crate) const ABS_Y: u16 = 0x01;
/// Barrel roll, as a Wacom Art Pen reports it.
pub(crate) const ABS_Z: u16 = 0x02;
pub(crate) const ABS_PRESSURE: u16 = 0x18;
pub(crate) const ABS_DISTANCE: u16 = 0x19;
pub(crate) const ABS_TILT_X: u16 = 0x1a;
pub(crate) const ABS_TILT_Y: u16 = 0x1b;
pub(crate) const BTN_TOOL_PEN: u16 = 0x140;
pub(crate) const BTN_TOOL_RUBBER: u16 = 0x141;
pub(crate) const BTN_TOUCH: u16 = 0x14a;
pub(crate) const BTN_STYLUS: u16 = 0x14b;
pub(crate) const BTN_STYLUS2: u16 = 0x14c;

/// Full-scale wire pressure (u16) → the declared 0..4095 axis.
const PRESSURE_SHIFT: u32 = 4;
pub(crate) const PRESSURE_MAX: i32 = 4095;
/// Just past libinput's tip-down threshold, 5 % of the axis truncated.
const TIP_DOWN_FLOOR: i32 = PRESSURE_MAX * 5 / 100 + 1;
/// Just past libinput's tip-up threshold, 1 % of the axis truncated.
const TIP_HOLD_FLOOR: i32 = PRESSURE_MAX / 100 + 1;
/// Wire hover distance (u16, 0xFFFF = unknown) → the declared 0..1023 axis.
const DISTANCE_SHIFT: u32 = 6;
const ABS_RANGE: f32 = 65535.0;
/// libinput reads ABS_Z as an Art Pen's barrel, 90° past its value; this value reads as 0°.
pub(crate) const ROLL_ZERO: i32 = 270;

/// One evdev event: type, code, value.
pub(crate) type Event = (u16, u16, i32);

/// Evdev key for the in-proximity tool. The tracker re-enters on a tool switch,
/// so this only names the key to release on `ProximityOut`.
fn tool_key(tool: PenTool) -> u16 {
    match tool {
        PenTool::Eraser => BTN_TOOL_RUBBER,
        // Unknown = a newer client's future tool — nearest ink-capable behavior is the pen.
        PenTool::Pen | PenTool::Unknown => BTN_TOOL_PEN,
    }
}

/// The tablet's frame state between and within batches.
#[derive(Default)]
pub(crate) struct PenFrames {
    /// In-proximity `BTN_TOOL_*`; the `ProximityOut` release target.
    tool: Option<u16>,
    /// The open frame already has a Motion; a second Motion starts a new frame.
    frame_has_motion: bool,
    frame_dirty: bool,
    /// Between `TipDown` and `TipUp`: a touching sample is past the contact's start.
    touching: bool,
}

impl PenFrames {
    /// The frame that keeps a still pen in range, `None` out of range. The frame resets
    /// libinput's 50 ms range timer and reports nothing.
    pub(crate) fn keepalive(&self) -> Option<[Event; 2]> {
        self.tool
            .map(|_| [(EV_MSC, MSC_SCAN, 0), (EV_SYN, SYN_REPORT, 0)])
    }

    /// Appends one batch of tracker transitions to `out` as SYN frames, the last one closed.
    /// Returns whether the batch brought the pen into range.
    pub(crate) fn plan(&mut self, transitions: &[PenTransition], out: &mut Vec<Event>) -> bool {
        let was_in_range = self.tool.is_some();
        for t in transitions {
            match t {
                PenTransition::ProximityIn { tool } => {
                    self.flush(out);
                    let key = tool_key(*tool);
                    self.tool = Some(key);
                    self.push(out, EV_KEY, key, 1);
                }
                PenTransition::Motion { sample } => {
                    if self.frame_has_motion {
                        self.flush(out);
                    }
                    self.motion(sample, out);
                    self.frame_has_motion = true;
                }
                PenTransition::TipDown => {
                    self.touching = true;
                    self.push(out, EV_KEY, BTN_TOUCH, 1);
                }
                PenTransition::ButtonsChanged { pressed, released } => {
                    for (bit, key) in [(PEN_BARREL1, BTN_STYLUS), (PEN_BARREL2, BTN_STYLUS2)] {
                        if pressed & bit != 0 {
                            self.push(out, EV_KEY, key, 1);
                        }
                        if released & bit != 0 {
                            self.push(out, EV_KEY, key, 0);
                        }
                    }
                }
                PenTransition::TipUp => {
                    self.touching = false;
                    // Pressure first: when it closes a frame, BTN_TOUCH 0 joins the zero.
                    self.push(out, EV_ABS, ABS_PRESSURE, 0);
                    self.push(out, EV_KEY, BTN_TOUCH, 0);
                }
                PenTransition::ProximityOut => {
                    let key = self.tool.take().unwrap_or(BTN_TOOL_PEN);
                    self.push(out, EV_KEY, key, 0);
                }
            }
        }
        self.flush(out);
        !was_in_range && self.tool.is_some()
    }

    fn push(&mut self, out: &mut Vec<Event>, ty: u16, code: u16, value: i32) {
        // A frame is one instant: a code given two values in it keeps only the last, and a key
        // presses and releases at once, so the second value opens the next frame.
        let mut open = out.iter().rev().take_while(|e| e.0 != EV_SYN);
        if open.any(|e| e.0 == ty && e.1 == code && e.2 != value) {
            self.flush(out);
        }
        out.push((ty, code, value));
        self.frame_dirty = true;
    }

    fn flush(&mut self, out: &mut Vec<Event>) {
        if self.frame_dirty {
            out.push((EV_SYN, SYN_REPORT, 0));
            self.frame_dirty = false;
            self.frame_has_motion = false;
        }
    }

    /// Writes a sample's axes. libinput sets the tip by pressure, not `BTN_TOUCH`: down at 5 % of
    /// the axis, up at 1 %. The sample that starts a contact posts at least the 5 %, later
    /// touching samples at least past the 1 %.
    fn motion(&mut self, s: &PenSample, out: &mut Vec<Event>) {
        self.push(out, EV_ABS, ABS_X, (s.x * ABS_RANGE) as i32);
        self.push(out, EV_ABS, ABS_Y, (s.y * ABS_RANGE) as i32);
        // Hover posts 0. A touching sample posts at least the floor that starts or holds contact.
        let pressure = match (s.state & PEN_TOUCHING != 0, self.touching) {
            (false, _) => 0,
            (true, false) => i32::from(s.pressure >> PRESSURE_SHIFT).max(TIP_DOWN_FLOOR),
            (true, true) => i32::from(s.pressure >> PRESSURE_SHIFT).max(TIP_HOLD_FLOOR),
        };
        self.push(out, EV_ABS, ABS_PRESSURE, pressure);
        if s.distance != PEN_DISTANCE_UNKNOWN {
            self.push(
                out,
                EV_ABS,
                ABS_DISTANCE,
                (s.distance >> DISTANCE_SHIFT) as i32,
            );
        }
        // The shared projection ([`tilt_xy_deg`]). An unknown tilt is upright.
        let (tx, ty) = tilt_xy_deg(s.tilt_deg, s.azimuth_deg).unwrap_or((0.0, 0.0));
        self.push(out, EV_ABS, ABS_TILT_X, tx.round() as i32);
        self.push(out, EV_ABS, ABS_TILT_Y, ty.round() as i32);
        // An unknown roll reads 0°, the value Windows and macOS post.
        let roll = if s.roll_deg == PEN_ANGLE_UNKNOWN {
            ROLL_ZERO
        } else {
            (i32::from(s.roll_deg % 360) + ROLL_ZERO) % 360
        };
        self.push(out, EV_ABS, ABS_Z, roll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::{
        PenBatch, PenTracker, PEN_IN_RANGE, PEN_TILT_UNKNOWN, PEN_TOUCHING,
    };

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
        frames: PenFrames,
        seq: u16,
        /// What the last batch's `plan` returned.
        entered: bool,
    }

    impl Pen {
        /// The batch's events, split into frames at each `SYN_REPORT`.
        fn send(&mut self, samples: &[PenSample]) -> Vec<Vec<Event>> {
            let mut t = Vec::new();
            self.tracker
                .apply(&PenBatch::new(self.seq, samples), &mut t);
            self.seq += 1;
            let mut events = Vec::new();
            self.entered = self.frames.plan(&t, &mut events);
            assert_eq!(events.last(), Some(&(EV_SYN, SYN_REPORT, 0)));
            events
                .split(|e| *e == (EV_SYN, SYN_REPORT, 0))
                .filter(|f| !f.is_empty())
                .map(<[Event]>::to_vec)
                .collect()
        }
    }

    /// The value `frame` writes for `code`, if it writes one.
    fn value(frame: &[Event], ty: u16, code: u16) -> Option<i32> {
        frame
            .iter()
            .rev()
            .find(|e| e.0 == ty && e.1 == code)
            .map(|e| e.2)
    }

    /// Each frame's key events, in order.
    fn keys(frames: &[Vec<Event>]) -> Vec<Vec<(u16, i32)>> {
        let keys = |f: &Vec<Event>| {
            f.iter()
                .filter(|e| e.0 == EV_KEY)
                .map(|e| (e.1, e.2))
                .collect()
        };
        frames.iter().map(keys).collect()
    }

    /// A touch and an out-of-range sample in one batch press in one frame and lift in the next.
    #[test]
    fn a_tap_inside_one_batch_presses_before_it_lifts() {
        let mut pen = Pen::default();
        let frames = pen.send(&[touch(0.2), PenSample::default()]);
        assert_eq!(
            keys(&frames),
            [
                vec![(BTN_TOOL_PEN, 1), (BTN_TOUCH, 1)],
                vec![(BTN_TOUCH, 0), (BTN_TOOL_PEN, 0)],
            ]
        );
        assert_eq!(value(&frames[0], EV_ABS, ABS_X), Some(13107));
    }

    /// A hover and an out-of-range sample in one batch enter in one frame and leave in the next.
    #[test]
    fn a_hover_inside_one_batch_enters_before_it_leaves() {
        let mut pen = Pen::default();
        let frames = pen.send(&[hover(0.3), PenSample::default()]);
        assert_eq!(
            keys(&frames),
            [vec![(BTN_TOOL_PEN, 1)], vec![(BTN_TOOL_PEN, 0)]]
        );
    }

    /// A contact sample that a release follows in its batch keeps its pressure; the lift is the
    /// next frame.
    #[test]
    fn a_contact_released_in_its_batch_keeps_its_pressure() {
        let mut pen = Pen::default();
        pen.send(&[touch(0.1)]);
        let frames = pen.send(&[touch(0.2), PenSample::default()]);
        assert_eq!(
            keys(&frames),
            [vec![], vec![(BTN_TOUCH, 0), (BTN_TOOL_PEN, 0)]]
        );
        assert_eq!(value(&frames[0], EV_ABS, ABS_PRESSURE), Some(1875));
        assert_eq!(value(&frames[1], EV_ABS, ABS_PRESSURE), Some(0));
    }

    /// A barrel pressed in a tap's sample is released in a later frame than it is pressed.
    #[test]
    fn a_button_inside_one_batch_presses_before_it_releases() {
        let mut pen = Pen::default();
        let tap = PenSample {
            state: PEN_IN_RANGE | PEN_TOUCHING | PEN_BARREL1,
            ..touch(0.2)
        };
        let frames = pen.send(&[tap, PenSample::default()]);
        assert_eq!(
            keys(&frames),
            [
                vec![(BTN_TOOL_PEN, 1), (BTN_TOUCH, 1), (BTN_STYLUS, 1)],
                vec![(BTN_STYLUS, 0), (BTN_TOUCH, 0), (BTN_TOOL_PEN, 0)],
            ]
        );
    }

    /// libinput's rotation reading of an ABS_Z value on the declared 0..359 axis.
    fn libinput_rotation(z: i32) -> i32 {
        (z + 90) % 360
    }

    #[test]
    fn roll_reads_back_as_the_wire_angle() {
        let mut pen = Pen::default();
        let mut rotation = |roll_deg| {
            let frames = pen.send(&[PenSample {
                roll_deg,
                ..hover(0.5)
            }]);
            value(&frames[0], EV_ABS, ABS_Z).map(libinput_rotation)
        };
        for roll in [0u16, 90, 270, 359, 450] {
            assert_eq!(rotation(roll), Some(i32::from(roll % 360)), "roll {roll}");
        }
        assert_eq!(rotation(PEN_ANGLE_UNKNOWN), Some(0));
    }

    #[test]
    fn tilt_is_the_shared_projection_and_an_unknown_tilt_is_upright() {
        let mut pen = Pen::default();
        let mut tilt = |tilt_deg, azimuth_deg| {
            let frames = pen.send(&[PenSample {
                tilt_deg,
                azimuth_deg,
                ..hover(0.5)
            }]);
            let axis = |code| value(&frames[0], EV_ABS, code);
            (axis(ABS_TILT_X), axis(ABS_TILT_Y))
        };
        assert_eq!(tilt(30, 90), (Some(30), Some(0)));
        assert_eq!(tilt(45, 0), (Some(0), Some(-45)));
        assert_eq!(tilt(PEN_TILT_UNKNOWN, 90), (Some(0), Some(0)));
        assert_eq!(tilt(200, 90), (Some(90), Some(0)));
        assert_eq!(tilt(90, 0), (Some(0), Some(-90)));
        assert_eq!(tilt(90, 90), (Some(90), Some(0)));
    }

    /// The `ABS_PRESSURE` the batch's first frame posts last.
    fn pressure(pen: &mut Pen, samples: &[PenSample]) -> Option<i32> {
        value(&pen.send(samples)[0], EV_ABS, ABS_PRESSURE)
    }

    fn pressed(state: u8, pressure: u16) -> PenSample {
        PenSample {
            state,
            pressure,
            ..hover(0.5)
        }
    }

    /// A contact enters past libinput's 5 % trigger, then passes unchanged above its 1 % release.
    #[test]
    fn a_contact_starts_at_the_trigger_and_keeps_its_light_end() {
        let touching = PEN_IN_RANGE | PEN_TOUCHING;
        let mut pen = Pen::default();
        assert_eq!(pressure(&mut pen, &[pressed(PEN_IN_RANGE, 9000)]), Some(0));
        assert!(pressure(&mut pen, &[pressed(touching, 16)]) >= Some(204));
        assert_eq!(pressure(&mut pen, &[pressed(touching, 82 << 4)]), Some(82));
        assert_eq!(pressure(&mut pen, &[pressed(touching, 30 << 4)]), Some(41));
        assert_eq!(pressure(&mut pen, &[pressed(touching, 40000)]), Some(2500));
        assert_eq!(pressure(&mut pen, &[pressed(PEN_IN_RANGE, 9000)]), Some(0));
        // A tap inside one batch presses at the trigger too.
        let tap = [pressed(touching, 16), PenSample::default()];
        assert!(pressure(&mut pen, &tap) >= Some(204));
    }

    #[test]
    fn an_entry_carries_its_position_and_each_sample_is_a_frame() {
        let mut pen = Pen::default();
        let frames = pen.send(&[touch(0.5), touch(0.6)]);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0][0], (EV_KEY, BTN_TOOL_PEN, 1));
        assert_eq!(value(&frames[0], EV_ABS, ABS_X), Some(32767));
        assert_eq!(value(&frames[0], EV_KEY, BTN_TOUCH), Some(1));
        assert_eq!(value(&frames[1], EV_ABS, ABS_X), Some(39321));
        assert_eq!(value(&frames[1], EV_KEY, BTN_TOUCH), None);

        // A tool switch in range leaves as the pen, then enters as the eraser in a new frame.
        let eraser = PenSample {
            tool: PenTool::Eraser,
            ..hover(0.6)
        };
        let frames = pen.send(&[eraser]);
        assert_eq!(frames.len(), 2);
        assert_eq!(value(&frames[0], EV_KEY, BTN_TOUCH), Some(0));
        assert_eq!(value(&frames[0], EV_KEY, BTN_TOOL_PEN), Some(0));
        assert_eq!(frames[1][0], (EV_KEY, BTN_TOOL_RUBBER, 1));
        assert_eq!(value(&frames[1], EV_ABS, ABS_X), Some(39321));

        let frames = pen.send(&[PenSample::default()]);
        assert_eq!(frames, [vec![(EV_KEY, BTN_TOOL_RUBBER, 0)]]);
    }

    #[test]
    fn only_a_pen_in_range_gets_keepalive_frames() {
        let mut pen = Pen::default();
        assert_eq!(pen.frames.keepalive(), None);
        pen.send(&[hover(0.5)]);
        assert_eq!(
            pen.frames.keepalive(),
            Some([(EV_MSC, MSC_SCAN, 0), (EV_SYN, SYN_REPORT, 0)])
        );
        pen.send(&[PenSample::default()]);
        assert_eq!(pen.frames.keepalive(), None);
    }

    #[test]
    fn only_the_batch_that_brings_the_pen_in_range_wakes_the_keepalive() {
        let mut pen = Pen::default();
        let mut entered = |samples: &[PenSample]| {
            pen.send(samples);
            pen.entered
        };
        assert!(entered(&[hover(0.5)]));
        assert!(!entered(&[hover(0.6)]));
        assert!(!entered(&[touch(0.6)]));
        // A tool switch leaves and enters inside one batch: the pen stays in range.
        let eraser = PenSample {
            tool: PenTool::Eraser,
            ..hover(0.6)
        };
        assert!(!entered(&[eraser]));
        assert!(!entered(&[PenSample::default()]));
        assert!(entered(&[hover(0.5)]));
    }
}
