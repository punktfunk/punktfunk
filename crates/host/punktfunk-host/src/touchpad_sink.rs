//! One session's touchpad: [`TouchpadTracker`] gates frames by `seq` and turns each into the
//! states to present, a tombstone's doubt before its lift. Each lands on a [`VirtualTouchpad`]
//! in pad units ([`TouchpadFrame::to_pad`]), touching contacts only. The device appears on the
//! first frame, an empty one included, and dies with the session. While the session does not
//! offer the touchpad, every frame drops and none is built. While another user's session holds
//! the desk ([`crate::inject::desk_is_ours`]), the device goes and the frames drop.
//!
//! Clients repeat their frame while anything is down, so [`TOUCHPAD_TIMEOUT_MS`] without one
//! lifts everything. A repeat keeps its `seq`: the gate drops it, the clock still counts it.

use crate::inject::touchpad::VirtualTouchpad;
use punktfunk_core::quic::{PadState, TouchpadFrame, TouchpadTracker, TOUCHPAD_TIMEOUT_MS};
use std::time::{Duration, Instant};

/// What the sink drives: [`VirtualTouchpad`] in a session, a recorder in tests.
pub(crate) trait PadDevice: Sized {
    fn create() -> anyhow::Result<Self>;
    fn apply(&mut self, pad: &PadState);
    /// Whether a device made now reaches this host's own user.
    fn desk_is_ours() -> bool {
        crate::inject::desk_is_ours()
    }
}

impl PadDevice for VirtualTouchpad {
    fn create() -> anyhow::Result<Self> {
        VirtualTouchpad::create()
    }

    fn apply(&mut self, pad: &PadState) {
        VirtualTouchpad::apply(self, pad);
    }
}

pub(crate) struct TouchpadSink<D = VirtualTouchpad> {
    tracker: TouchpadTracker,
    dev: Option<D>,
    /// The session did not offer the touchpad: frames drop and no device is built.
    withheld: bool,
    /// Create failed once: never retry at frame rate. The tracker still follows the frames.
    create_failed: bool,
    last_rx: Instant,
}

impl<D: PadDevice> TouchpadSink<D> {
    /// A session's sink, for a touchpad that is `offered` or not.
    pub(crate) fn new(offered: bool) -> Self {
        TouchpadSink {
            tracker: TouchpadTracker::default(),
            dev: None,
            withheld: !offered,
            create_failed: false,
            last_rx: Instant::now(),
        }
    }

    pub(crate) fn apply(&mut self, frame: &TouchpadFrame) {
        self.apply_at(frame, Instant::now());
    }

    /// Builds the device on the first frame of a session that offered it, then presents. While
    /// the desk is another user's, the device goes; the first frame after builds a new one,
    /// and libinput may miss that frame's touch while it adds the device.
    fn apply_at(&mut self, frame: &TouchpadFrame, now: Instant) {
        if self.withheld {
            return;
        }
        self.last_rx = now;
        if !D::desk_is_ours() {
            self.dev = None;
        } else if self.dev.is_none() && !self.create_failed {
            match D::create() {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    self.create_failed = true;
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "virtual touchpad not created; touchpad input is dropped this session"
                    );
                }
            }
        }
        for state in self.tracker.apply(frame) {
            self.present(&state);
        }
    }

    /// The session's compositor takes the touchpad, or does not. Withheld, every contact lifts
    /// and the device goes. Offered again, the next frame builds a new one, also after a failed
    /// create.
    pub(crate) fn set_offered(&mut self, offered: bool) {
        if self.withheld != offered {
            return;
        }
        self.withheld = !offered;
        if offered {
            self.create_failed = false;
        } else {
            self.force_release();
            self.dev = None;
            self.tracker = TouchpadTracker::default();
        }
    }

    /// Lift everything, at session end and when the client went silent.
    pub(crate) fn force_release(&mut self) {
        if let Some(lifted) = self.tracker.force_release() {
            self.present(&lifted);
        }
    }

    /// The input loop wakes at least every 100 ms while this is active, so the timeout runs.
    pub(crate) fn active(&self) -> bool {
        self.tracker.is_active()
    }

    /// Opens the seq gate of an idle sink: the next frame applies whatever its `seq`. A sink
    /// that took a frame since the grant returned already follows the client.
    pub(crate) fn restart(&mut self) {
        if !self.active() {
            self.tracker = TouchpadTracker::default();
        }
    }

    pub(crate) fn check_timeout(&mut self) {
        self.check_timeout_at(Instant::now());
    }

    fn check_timeout_at(&mut self, now: Instant) {
        let deadline = Duration::from_millis(u64::from(TOUCHPAD_TIMEOUT_MS));
        if self.active() && now.saturating_duration_since(self.last_rx) >= deadline {
            tracing::debug!("touchpad frames went silent; lifting every contact");
            self.force_release();
        }
    }

    fn present(&mut self, frame: &TouchpadFrame) {
        if let Some(dev) = self.dev.as_mut() {
            dev.apply(&frame.to_pad());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::TouchpadContact;
    use std::cell::RefCell;

    thread_local! {
        static CREATES: RefCell<u32> = const { RefCell::new(0) };
        static FAIL: RefCell<bool> = const { RefCell::new(false) };
        /// What the last device dropped was shown last.
        static LAST: RefCell<Option<PadState>> = const { RefCell::new(None) };
        static DESK: RefCell<bool> = const { RefCell::new(true) };
    }

    #[derive(Default)]
    struct Recorder(Vec<PadState>);

    impl Drop for Recorder {
        fn drop(&mut self) {
            LAST.with(|l| *l.borrow_mut() = self.0.last().copied());
        }
    }

    impl PadDevice for Recorder {
        fn create() -> anyhow::Result<Self> {
            CREATES.with(|c| *c.borrow_mut() += 1);
            if FAIL.with(|f| *f.borrow()) {
                anyhow::bail!("recorder refuses");
            }
            Ok(Recorder::default())
        }

        fn apply(&mut self, pad: &PadState) {
            self.0.push(*pad);
        }

        fn desk_is_ours() -> bool {
            DESK.with(|d| *d.borrow())
        }
    }

    fn sink(fail: bool) -> TouchpadSink<Recorder> {
        CREATES.with(|c| *c.borrow_mut() = 0);
        FAIL.with(|f| *f.borrow_mut() = fail);
        DESK.with(|d| *d.borrow_mut() = true);
        TouchpadSink::new(true)
    }

    fn creates() -> u32 {
        CREATES.with(|c| *c.borrow())
    }

    fn frame(seq: u16, contacts: &[TouchpadContact]) -> TouchpadFrame {
        TouchpadFrame::new(seq, false, 700, 1500, contacts).unwrap()
    }

    fn finger(x: u16) -> TouchpadContact {
        TouchpadContact {
            id: 0,
            tip: true,
            confident: true,
            x,
            y: 0,
        }
    }

    fn applied(s: &TouchpadSink<Recorder>) -> &[PadState] {
        &s.dev.as_ref().unwrap().0
    }

    #[test]
    fn an_empty_frame_builds_the_device_and_stale_ones_never_reach_it() {
        let mut s = sink(false);
        s.apply(&frame(0, &[]));
        assert_eq!(creates(), 1);
        assert!(applied(&s)[0].contacts().is_empty());
        s.apply(&frame(1, &[finger(0)]));
        s.apply(&frame(1, &[finger(0)]));
        s.apply(&frame(0, &[]));
        assert_eq!(creates(), 1);
        assert_eq!(applied(&s).len(), 2, "the repeat and the stale frame drop");
        assert_eq!(applied(&s)[1].contacts()[0].x, 12500, "in pad units");
        assert!(s.active());
    }

    /// Another user's desk takes the device away; the tracker keeps following, and the first
    /// frame once the desk is ours again builds a new device that holds the contact.
    #[test]
    fn another_user_s_desk_drops_the_touchpad_until_it_is_ours_again() {
        let mut s = sink(false);
        s.apply(&frame(0, &[finger(0)]));
        assert_eq!(creates(), 1);
        DESK.with(|d| *d.borrow_mut() = false);
        s.apply(&frame(1, &[finger(5)]));
        assert!(
            s.dev.is_none() && s.active(),
            "no device; the tracker follows"
        );
        assert_eq!(creates(), 1);
        DESK.with(|d| *d.borrow_mut() = true);
        s.apply(&frame(2, &[finger(10)]));
        assert_eq!(creates(), 2);
        let held = applied(&s).last().unwrap().contacts()[0];
        assert_eq!(held.x, frame(2, &[finger(10)]).to_pad().contacts()[0].x);
    }

    #[test]
    fn a_session_that_offered_no_touchpad_builds_no_device() {
        CREATES.with(|c| *c.borrow_mut() = 0);
        let mut s = TouchpadSink::<Recorder>::new(false);
        s.apply(&frame(0, &[]));
        s.apply(&frame(1, &[finger(0)]));
        assert_eq!(creates(), 0);
        assert!(s.dev.is_none() && !s.active(), "the frames drop");
    }

    /// A contact lifts on its device before the device goes, and an offered touchpad gets a new
    /// device and a new seq gate, also after a failed create.
    #[test]
    fn a_withheld_touchpad_lifts_and_an_offered_one_starts_over() {
        let mut s = sink(false);
        s.apply(&frame(10, &[finger(0)]));
        s.set_offered(true);
        assert!(s.active() && creates() == 1, "nothing moved");
        s.set_offered(false);
        assert!(s.dev.is_none() && !s.active());
        let last = LAST.with(|l| *l.borrow()).expect("the device was driven");
        assert!(last.contacts().is_empty(), "lifted before it went");
        s.apply(&frame(11, &[finger(0)]));
        assert_eq!(creates(), 1, "the frame drops");
        s.create_failed = true;
        s.set_offered(true);
        s.apply(&frame(3, &[finger(5)]));
        assert_eq!(creates(), 2);
        assert_eq!(applied(&s).len(), 1, "no seq gate from before the move");
        assert!(s.active());
    }

    #[test]
    fn a_failed_create_is_not_retried() {
        let mut s = sink(true);
        s.apply(&frame(0, &[finger(0)]));
        s.apply(&frame(1, &[finger(5)]));
        s.check_timeout_at(Instant::now() + Duration::from_secs(1));
        assert_eq!(creates(), 1);
        assert!(s.dev.is_none());
        assert!(!s.active(), "the tracker still follows");
    }

    #[test]
    fn silence_lifts_every_contact_and_repeats_hold_it_down() {
        let mut s = sink(false);
        let t0 = Instant::now();
        s.apply_at(&frame(0, &[finger(0)]), t0);
        s.apply_at(&frame(0, &[finger(0)]), t0 + Duration::from_millis(150));
        s.check_timeout_at(t0 + Duration::from_millis(300));
        assert!(s.active(), "a repeat keeps the clock running");
        s.check_timeout_at(t0 + Duration::from_millis(350));
        assert!(!s.active());
        let last = applied(&s).last().unwrap();
        assert!(last.contacts().is_empty() && !last.button);
        let n = applied(&s).len();
        s.force_release();
        assert_eq!(applied(&s).len(), n, "nothing left to lift");
    }

    /// A live contact stays down through a restart. Once the timeout lifts it, a restart lets a
    /// frame from half the seq space ahead through.
    #[test]
    fn a_restart_takes_a_frame_from_half_the_seq_space_ahead() {
        let mut s = sink(false);
        let t0 = Instant::now();
        s.apply_at(&frame(0, &[finger(0)]), t0);
        s.restart();
        assert!(s.active(), "a live contact stays down");
        assert_eq!(applied(&s).len(), 1);
        s.check_timeout_at(t0 + Duration::from_secs(1));
        assert_eq!(applied(&s).len(), 2, "the grant's gap lifts it");
        s.apply(&frame(0x8000, &[finger(5)]));
        assert_eq!(applied(&s).len(), 2, "reads as stale");
        s.restart();
        s.apply(&frame(0x8000, &[finger(5)]));
        let pad = frame(0x8000, &[finger(5)]).to_pad();
        assert_eq!(
            applied(&s).last().unwrap().contacts()[0].x,
            pad.contacts()[0].x
        );
        assert!(s.active());
    }

    /// The backend sees the doubted finger, then the lift, and never a contact that is not
    /// touching; a tombstone frame alone holds nothing down, so no timeout follows it.
    #[test]
    fn a_tombstone_reaches_the_backend_as_doubt_then_lift() {
        let mut s = sink(false);
        s.apply(&frame(0, &[finger(300)]));
        let tomb = TouchpadContact {
            tip: false,
            confident: false,
            ..finger(900)
        };
        s.apply(&frame(1, &[tomb]).stamped(4321));
        let states = &applied(&s)[1..];
        assert_eq!(states.len(), 2);
        assert!(
            states.iter().all(|p| p.scan_time == 4321),
            "both at the capture time"
        );
        let doubt = states[0].contacts()[0];
        assert_eq!((doubt.tip, doubt.confident), (true, false));
        assert_eq!(
            doubt.x,
            frame(0, &[finger(300)]).to_pad().contacts()[0].x,
            "where it was"
        );
        assert!(states[1].contacts().is_empty());
        assert!(!s.active());
        s.apply(&frame(2, &[tomb]));
        assert!(
            applied(&s)[3].contacts().is_empty(),
            "a carried copy changes nothing"
        );
    }
}
