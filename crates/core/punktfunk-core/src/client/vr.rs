//! The client half of a VR session ([`crate::quic::v2::vr`]). It exists only while VR is in
//! force: this client described a headset and the host's `ServerHello` both set
//! [`FEATURE_VR`](crate::quic::v2::registry::FEATURE_VR) and answered it. Every other session
//! stays plain: no frame loses bytes, no pose leaves, no haptic pulse is handed out.

use crate::quic::v2::vr::{split_trailer, FrameTrailer, Pose, VrAnswer, TRAILER_LEN};
use crate::session::Frame;
use std::collections::VecDeque;
use std::sync::Mutex;

/// Render poses kept for [`VrLink::render_pose`]. 16 frames are 178 ms at 90 Hz, longer than
/// any decoder holds a frame.
const RENDER_POSES: usize = 16;

/// Sends one encoded pose datagram at once; the transport drops its oldest unsent datagram
/// when its buffer is full, so a pose is never queued behind an older one.
pub(crate) type PoseTx =
    Box<dyn Fn(Vec<u8>) -> std::result::Result<(), quinn::SendDatagramError> + Send + Sync>;

/// A VR session's state on the client: the host's answer, the pose sender and the render
/// poses split off the newest frames.
pub(crate) struct VrLink {
    pub(crate) answer: VrAnswer,
    send: PoseTx,
    poses: Mutex<VecDeque<(u32, FrameTrailer)>>,
}

impl VrLink {
    pub(crate) fn new(answer: VrAnswer, send: PoseTx) -> VrLink {
        VrLink {
            answer,
            send,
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

    pub(crate) fn send(&self, pose: &Pose) -> std::result::Result<(), quinn::SendDatagramError> {
        (self.send)(pose.encode())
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
        let send: PoseTx = Box::new(move |d| {
            log.lock().unwrap().push(d);
            Ok(())
        });
        (
            VrLink::new(
                VrAnswer {
                    eye_render: (2000, 2040),
                },
                send,
            ),
            sent,
        )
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

    #[test]
    fn a_pose_leaves_as_its_encoding() {
        let (vr, sent) = link();
        let pose = Pose {
            seq: 5,
            ..Pose::default()
        };
        vr.send(&pose).unwrap();
        assert_eq!(*sent.lock().unwrap(), vec![pose.encode()]);
    }
}
