//! The client half of a VR session ([`crate::quic::v2::vr`]). It exists only while VR is in
//! force: this client described a headset and the host's `ServerHello` both set
//! [`FEATURE_VR`](crate::quic::v2::registry::FEATURE_VR) and answered it. Every other session
//! stays plain: no frame loses bytes, no state leaves, no output is handed out.

use crate::quic::v2::vr::{
    split_trailer, FrameTrailer, Hand, HandOutput, NewestOutput, Output, State, VrAnswer,
    TRAILER_LEN,
};
use crate::session::Frame;
use std::collections::VecDeque;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Render poses kept for [`VrLink::render_pose`]. A pose is kept from the frame's arrival, and
/// before a decoder takes the frame at most the preroll, the format-epoch hold and the full
/// frame queue fill behind it: the frame's own pose and that many more.
pub(crate) const RENDER_POSES: usize = 1
    + super::frame_channel::PREROLL_AUS
    + super::pump::data::HOLD_MAX
    + super::frame_channel::FRAME_QUEUE_HARD_CAP;

/// How long the newest trailer speaks for the host. A host whose game draws sends one with every
/// frame; one whose SteamVR is gone sends none, and its last one may still ask for the gaze.
const TRAILER_COUNTS_FOR: Duration = Duration::from_secs(1);

/// Sends one encoded VR state datagram at once. It shares the connection's datagram send buffer
/// ([`DATAGRAM_SEND_BUFFER`](crate::config::DATAGRAM_SEND_BUFFER)): while the congestion window
/// holds sends back, about 11 complete ones queue there in order, and a datagram that does not
/// fit pushes out the oldest queued one, whatever its kind.
pub(crate) type StateTx =
    Box<dyn Fn(Vec<u8>) -> std::result::Result<(), quinn::SendDatagramError> + Send + Sync>;

/// A VR session on the client: the host's answer, the sender of VR state with its next number,
/// and the render poses split off the newest frames.
pub(crate) struct VrLink {
    pub(crate) answer: VrAnswer,
    send: StateTx,
    /// The next datagram's number, held across the send so numbers leave in order.
    next_seq: Mutex<u32>,
    /// Each frame's index, its trailer and when the frame arrived.
    poses: Mutex<VecDeque<(u32, FrameTrailer, Instant)>>,
}

impl VrLink {
    pub(crate) fn new(answer: VrAnswer, send: StateTx) -> VrLink {
        VrLink {
            answer,
            send,
            next_seq: Mutex::new(0),
            poses: Mutex::new(VecDeque::with_capacity(RENDER_POSES)),
        }
    }

    /// Take the frame trailer off a whole video frame before any decoder sees it, and keep the
    /// render pose it holds. A frame whose tail was lost still loses its last
    /// [`TRAILER_LEN`] bytes, and keeps no pose.
    pub(crate) fn split(&self, frame: &mut Frame) {
        if frame.part.is_some() || frame.data.len() < TRAILER_LEN {
            return;
        }
        let (body, trailer) = split_trailer(&frame.data);
        let body = body.len();
        frame.data.truncate(body);
        let Some(trailer) = trailer else {
            return;
        };
        let mut poses = self.poses.lock().unwrap_or_else(|e| e.into_inner());
        if poses.len() == RENDER_POSES {
            poses.pop_front();
        }
        poses.push_back((frame.frame_index, trailer, Instant::now()));
    }

    /// The render pose of frame `frame_index`, while it is among the newest
    /// [`RENDER_POSES`] frames that carried one.
    pub(crate) fn render_pose(&self, frame_index: u32) -> Option<FrameTrailer> {
        let poses = self.poses.lock().unwrap_or_else(|e| e.into_inner());
        poses
            .iter()
            .rev()
            .find(|(i, ..)| *i == frame_index)
            .map(|&(_, t, _)| t)
    }

    /// Whether the newest trailer asks for the player's gaze and arrived within
    /// [`TRAILER_COUNTS_FOR`]; no trailer asks for none. The newest has the highest index: a frame
    /// that a resend completes comes after later frames.
    fn gaze_wanted(&self) -> bool {
        let poses = self.poses.lock().unwrap_or_else(|e| e.into_inner());
        let newest = poses.iter().max_by_key(|(i, ..)| *i);
        newest.is_some_and(|(_, t, at)| t.gaze_wanted && at.elapsed() < TRAILER_COUNTS_FOR)
    }

    /// Send `state` under the next number. Its gaze stays here while the host does not ask for
    /// one.
    pub(crate) fn send(&self, state: &State) -> std::result::Result<(), quinn::SendDatagramError> {
        let gaze = state.gaze.filter(|_| self.gaze_wanted());
        let mut seq = self.next_seq.lock().unwrap_or_else(|e| e.into_inner());
        let datagram = State { gaze, ..*state }.encode(*seq);
        *seq = seq.wrapping_add(1);
        (self.send)(datagram)
    }
}

/// What each VR controller plays, between the demux and the embedder's thread: the newest of each
/// hand, no queue. Dropping the sender closes it, as a channel's disconnect does.
#[derive(Default)]
struct OutputSlot {
    /// The outputs, and whether the sender is gone: the session ended.
    state: Mutex<(NewestOutput, bool)>,
    changed: Condvar,
}

pub(crate) fn output_slot() -> (OutputSender, OutputReceiver) {
    let slot = Arc::new(OutputSlot::default());
    (OutputSender(slot.clone()), OutputReceiver(slot))
}

pub(crate) struct OutputSender(Arc<OutputSlot>);

impl OutputSender {
    /// Take the datagram numbered `seq`, which arrived now.
    pub(crate) fn take(&self, seq: u32, output: &Output) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.0.take(seq, output, Instant::now());
        drop(state);
        self.0.changed.notify_one();
    }
}

impl Drop for OutputSender {
    fn drop(&mut self) {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        self.0.changed.notify_all();
    }
}

pub(crate) struct OutputReceiver(Arc<OutputSlot>);

impl OutputReceiver {
    /// The next change of one hand, waiting up to `timeout`. The wait itself ends a hand the host
    /// fell silent about. `Disconnected` once the sender is gone and nothing is left.
    pub(crate) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> std::result::Result<(Hand, HandOutput), RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            if let Some(change) = state.0.next_change(now) {
                return Ok(change);
            }
            if state.1 {
                return Err(RecvTimeoutError::Disconnected);
            }
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            let until = state.0.silent_at().map_or(deadline, |at| at.min(deadline));
            let waited = self.0.changed.wait_timeout(state, until - now);
            state = waited.unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quic::v2::vr::{append_trailer, DynamicRange, FLAT};

    fn frame(index: u32, data: Vec<u8>) -> Frame {
        Frame {
            data: data.into(),
            frame_index: index,
            pts_ns: 0,
            flags: 0,
            epoch: 0,
            stream: 0,
            complete: true,
            part: None,
            received_ns: 0,
            new_format: None,
        }
    }

    fn trailer(z: f32) -> FrameTrailer {
        FrameTrailer {
            position: [0.0, 1.6, z],
            orientation: [1.0, 0.0, 0.0, 0.0],
            predicted_ns: 42,
            range: DynamicRange::Sdr,
            gaze_wanted: false,
            shape: FLAT,
        }
    }

    fn link() -> (VrLink, Arc<Mutex<Vec<Vec<u8>>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let log = sent.clone();
        let send: StateTx = Box::new(move |d| {
            log.lock().unwrap().push(d);
            Ok(())
        });
        (VrLink::new(VrAnswer::new(2000, 2040).unwrap(), send), sent)
    }

    /// The decoder gets the unit without its trailer, and the pose stays findable by index.
    #[test]
    fn a_frame_hands_its_render_pose_over() {
        let (vr, _) = link();
        let mut au = vec![7u8; 300];
        append_trailer(&mut au, &trailer(-0.5));
        let mut f = frame(9, au);
        vr.split(&mut f);
        assert_eq!(&f.data[..], &[7u8; 300][..]);
        assert_eq!(vr.render_pose(9), Some(trailer(-0.5)));
        assert_eq!(vr.render_pose(8), None);
    }

    /// A zero-filled tail is stripped and gives no pose.
    #[test]
    fn a_lost_tail_is_no_pose() {
        let (vr, _) = link();
        let mut f = frame(3, vec![0u8; 400]);
        vr.split(&mut f);
        assert_eq!(f.data.len(), 400 - TRAILER_LEN);
        assert_eq!(vr.render_pose(3), None);
    }

    /// A gaze leaves only while the newest trailer that reads asks for it, and the rest of the
    /// state leaves either way. Newest is by index: a frame that a resend completes comes late. A
    /// host that asked and then sent no frame for a second gets no gaze until it asks again.
    #[test]
    fn a_gaze_leaves_only_while_the_newest_trailer_asks() {
        use crate::quic::v2::vr::{Eye, Eyes, Head, Moment};
        let (vr, sent) = link();
        let state = State {
            moment: Some(Moment::default()),
            head: Some(Head::default()),
            gaze: Some(Eyes {
                eyes: [Eye {
                    gaze: Some([0.0, 0.0, -1.0]),
                    openness: Some(1.0),
                }; 2],
                measured_ns: 5,
            }),
            ..State::default()
        };
        let leaves = |with_gaze: bool, when: &str| {
            vr.send(&state).unwrap();
            let (_, read) = State::decode(sent.lock().unwrap().last().unwrap()).unwrap();
            let gaze = state.gaze.filter(|_| with_gaze);
            assert_eq!(read, State { gaze, ..state }, "{when}");
        };
        let arrives = |index: u32, gaze_wanted: bool, reads: bool| {
            let mut au = vec![7u8; 30];
            append_trailer(
                &mut au,
                &FrameTrailer {
                    gaze_wanted,
                    ..trailer(0.0)
                },
            );
            *au.last_mut().unwrap() ^= u8::from(!reads);
            vr.split(&mut frame(index, au));
        };
        leaves(false, "no trailer yet");
        arrives(1, true, false);
        leaves(false, "the first trailer does not read");
        arrives(2, true, true);
        leaves(true, "wanted");
        arrives(3, false, false);
        leaves(true, "a trailer that does not read");
        arrives(5, false, true);
        leaves(false, "no longer wanted");
        arrives(4, true, true);
        leaves(false, "an older frame, completed late");
        arrives(6, true, false);
        leaves(false, "another trailer that does not read");
        arrives(7, true, true);
        leaves(true, "wanted again");
        let passes = |time: Duration| {
            let mut poses = vr.poses.lock().unwrap();
            poses.iter_mut().for_each(|(.., at)| *at -= time);
        };
        passes(Duration::from_millis(500));
        leaves(true, "half a second later");
        passes(Duration::from_millis(600));
        leaves(false, "1.1 s without a frame");
        arrives(6, true, true);
        leaves(false, "an older frame after the silence");
        arrives(8, true, true);
        leaves(true, "a game draws again");
    }

    #[test]
    fn only_the_newest_poses_are_kept() {
        let (vr, _) = link();
        for i in 0..(RENDER_POSES as u32 + 4) {
            let mut au = vec![1u8; 10];
            append_trailer(&mut au, &trailer(i as f32));
            vr.split(&mut frame(i, au));
        }
        assert_eq!(vr.render_pose(3), None);
        assert_eq!(vr.render_pose(4), Some(trailer(4.0)));
        assert!(vr.render_pose(RENDER_POSES as u32 + 3).is_some());
    }

    /// A pose a frame carried is still there after as many later frames as the preroll, the
    /// format-epoch hold and the frame queue can hold together.
    #[test]
    fn a_pose_outlasts_every_wait_its_frame_can_have() {
        let (vr, _) = link();
        let waits = super::super::frame_channel::PREROLL_AUS
            + super::super::pump::data::HOLD_MAX
            + super::super::frame_channel::FRAME_QUEUE_HARD_CAP;
        for i in 0..=waits as u32 {
            let mut au = vec![1u8; 10];
            append_trailer(&mut au, &trailer(i as f32));
            vr.split(&mut frame(i, au));
        }
        assert_eq!(vr.render_pose(0), Some(trailer(0.0)));
    }

    /// A thread that waits wakes for a change, for a host that fell silent and for the end. It
    /// passes each on, and the next step waits for that: no step relies on how fast it ran.
    #[test]
    fn a_waiting_app_wakes_for_every_change() {
        use crate::quic::v2::vr::OUTPUT_SILENCE;
        let (tx, rx) = output_slot();
        let pulse = HandOutput {
            pulse: 1,
            amplitude: 0.5,
            ..HandOutput::default()
        };
        let right = Output {
            hands: [None, Some(pulse)],
        };
        let played = Ok((Hand::Right, pulse));
        let silent = Ok((Hand::Right, HandOutput::default()));
        assert_eq!(
            rx.recv_timeout(Duration::ZERO),
            Err(RecvTimeoutError::Timeout)
        );
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || loop {
            let change = rx.recv_timeout(Duration::from_secs(3600));
            if tell.send(change).is_err() || change.is_err() {
                return;
            }
        });
        let next = || {
            told.recv_timeout(Duration::from_secs(60))
                .expect("the app wakes")
        };
        // Time for the app to start its wait: the first change then has to wake it.
        std::thread::sleep(Duration::from_millis(200));
        for seq in 1..=2 {
            let before = Instant::now();
            tx.take(seq, &right);
            // An app that gets no processor for a whole second is told of the silence alone.
            let change = next();
            if change != silent || before.elapsed() < OUTPUT_SILENCE {
                assert_eq!(change, played);
                assert_eq!(next(), silent);
            }
        }
        drop(tx);
        assert_eq!(next(), Err(RecvTimeoutError::Disconnected));
    }

    /// A change that came before the end is still handed out after it.
    #[test]
    fn the_end_hides_no_change() {
        let (tx, rx) = output_slot();
        tx.take(
            1,
            &Output {
                hands: [Some(HandOutput::default()), None],
            },
        );
        drop(tx);
        let hour = Duration::from_secs(3600);
        assert_eq!(
            rx.recv_timeout(hour),
            Ok((Hand::Left, HandOutput::default()))
        );
        assert_eq!(rx.recv_timeout(hour), Err(RecvTimeoutError::Disconnected));
    }

    /// Core numbers what leaves, a complete state and one with a controller alone in one count.
    #[test]
    fn states_leave_numbered_in_order() {
        use crate::quic::v2::vr::{Controller, Moment};
        let (vr, sent) = link();
        let complete = State {
            moment: Some(Moment::default()),
            ..State::default()
        };
        let pressed = State {
            controllers: [None, Some(Controller::default())],
            ..State::default()
        };
        vr.send(&complete).unwrap();
        vr.send(&pressed).unwrap();
        let sent = sent.lock().unwrap();
        let read: Vec<_> = sent.iter().map(|d| State::decode(d).unwrap()).collect();
        assert_eq!(read, [(0, complete), (1, pressed)]);
    }
}
