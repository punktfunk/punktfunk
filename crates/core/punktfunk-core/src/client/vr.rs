//! The client half of a VR session ([`crate::quic::v2::vr`]). It exists only while VR is in
//! force: this client described a headset and the host's `ServerHello` both set
//! [`FEATURE_VR`](crate::quic::v2::registry::FEATURE_VR) and answered it. Every other session
//! stays plain: no frame loses bytes, no state leaves, no output is handed out.

use crate::quic::v2::vr::{split_trailer, FrameTrailer, State, VrAnswer, TRAILER_LEN};
use crate::session::Frame;
use std::collections::VecDeque;
use std::sync::Mutex;

/// Render poses kept for [`VrLink::render_pose`]. A pose is kept from the frame's arrival, and
/// before a decoder takes the frame at most the preroll, the format-epoch hold and the full
/// frame queue fill behind it: the frame's own pose and that many more.
pub(crate) const RENDER_POSES: usize = 1
    + super::frame_channel::PREROLL_AUS
    + super::pump::data::HOLD_MAX
    + super::frame_channel::FRAME_QUEUE_HARD_CAP;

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
    poses: Mutex<VecDeque<(u32, FrameTrailer)>>,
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
        poses.push_back((frame.frame_index, trailer));
    }

    /// The render pose of frame `frame_index`, while it is among the newest
    /// [`RENDER_POSES`] frames that carried one.
    pub(crate) fn render_pose(&self, frame_index: u32) -> Option<FrameTrailer> {
        let poses = self.poses.lock().unwrap_or_else(|e| e.into_inner());
        poses
            .iter()
            .rev()
            .find(|(i, _)| *i == frame_index)
            .map(|&(_, t)| t)
    }

    /// Send `state` under the next number.
    pub(crate) fn send(&self, state: &State) -> std::result::Result<(), quinn::SendDatagramError> {
        let mut seq = self.next_seq.lock().unwrap_or_else(|e| e.into_inner());
        let datagram = state.encode(*seq);
        *seq = seq.wrapping_add(1);
        (self.send)(datagram)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quic::v2::vr::{append_trailer, DynamicRange};
    use std::sync::Arc;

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
