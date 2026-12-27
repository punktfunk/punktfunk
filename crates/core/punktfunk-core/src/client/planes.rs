//! The side planes the host fills: [`channels`] builds every queue at its depth, the worker
//! keeps the [`PlaneTx`] halves and [`NativeClient`](super::NativeClient) the [`PlaneRx`] ones.

use crate::clipboard::ClipEventCore;
use crate::files::FileEvent;
use crate::input::MAX_PADS;
use crate::quic::{AccessUpdate, CursorState, HdrMeta, HidOutput, HostTiming, PadAudioFrame};
use crate::rumble::{RumbleFeed, RumbleShared};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

/// What the datagram demux fills.
pub(crate) struct DatagramTx {
    pub(crate) audio: SyncSender<AudioPacket>,
    pub(crate) rumble: SyncSender<RawRumble>,
    /// Feed half of the rumble policy engine. Its `Drop` (demux task end) marks the
    /// engine closed, so the command API always sees teardown.
    pub(crate) rumble_feed: RumbleFeed,
    pub(crate) hidout: SyncSender<HidOutput>,
    /// Inbound `0xD1` pad-audio frames (voice-coil haptics + speaker).
    pub(crate) pad_audio: PadAudioSender,
    pub(crate) hdr_meta: SyncSender<HdrMeta>,
    pub(crate) host_timing: SyncSender<HostTiming>,
    pub(crate) cursor_state: SyncSender<CursorState>,
    pub(crate) vr_output: super::vr::OutputSender,
}

/// The worker's halves. Dropping one closes its plane, which the embedder reads as the end.
pub(crate) struct PlaneTx {
    pub(crate) datagram: DatagramTx,
    /// The control task pushes ClipState/ClipOffer, the clipboard task fetch data.
    pub(crate) clip_event: SyncSender<ClipEventCore>,
    /// The file task's events. Unbounded: a send's last event must not be dropped, and a send
    /// makes at most ten a second.
    pub(crate) file_event: std::sync::mpsc::Sender<FileEvent>,
    /// Host shapes off the control stream.
    pub(crate) cursor_shape: ShapeSender,
    /// Pushed by the control task only AFTER it has folded the update into
    /// `shared.access_grants` / `shared.access_deadline_unix`.
    pub(crate) access: SyncSender<AccessUpdate>,
    /// Pushed by the control task only AFTER `shared.host_caps` holds the update.
    pub(crate) caps: SyncSender<()>,
}

/// The embedder's halves. A mutex per plane keeps [`NativeClient`](super::NativeClient) `Sync`:
/// the C ABI drains each plane from its own thread, so the lock is uncontended there, and two
/// threads racing one plane serialize instead of UB.
pub(crate) struct PlaneRx {
    pub(crate) audio: Mutex<Receiver<AudioPacket>>,
    pub(crate) rumble: Mutex<Receiver<RawRumble>>,
    /// Policy engine in parallel with the raw `rumble` queue. Consume ONE of the two APIs
    /// ([`NativeClient::next_rumble_command`](super::NativeClient::next_rumble_command)).
    pub(crate) rumble_sched: Arc<RumbleShared>,
    pub(crate) hidout: Mutex<Receiver<HidOutput>>,
    /// DualSense haptics/speaker Opus. Empty unless [`crate::quic::CLIENT_CAP_PAD_AUDIO`] met
    /// [`crate::quic::HOST_CAP_PAD_AUDIO`].
    pub(crate) pad_audio: PadAudioReceiver,
    pub(crate) hdr_meta: Mutex<Receiver<HdrMeta>>,
    /// Per-AU capture→send timings. The client always advertises
    /// [`crate::quic::VIDEO_CAP_HOST_TIMING`]; an older host never sends any.
    pub(crate) host_timing: Mutex<Receiver<HostTiming>>,
    /// Per-frame cursor state (`0xD0`). Same negotiation gate as shapes.
    pub(crate) cursor_state: Mutex<Receiver<CursorState>>,
    /// What each VR controller plays (`0xD9`). Nothing unless VR is in force.
    pub(crate) vr_output: super::vr::OutputReceiver,
    pub(crate) clip: Mutex<Receiver<ClipEventCore>>,
    pub(crate) file: Mutex<Receiver<FileEvent>>,
    /// Control-stream shapes. Empty unless [`crate::quic::CLIENT_CAP_CURSOR`] met
    /// [`crate::quic::HOST_CAP_CURSOR`].
    pub(crate) cursor_shape: ShapeReceiver,
    /// Wake-up plane for `next_access_update`. Truth is `access_grants` /
    /// `access_deadline_unix`; a dropped event loses news, never accuracy.
    pub(crate) access: Mutex<Receiver<AccessUpdate>>,
    /// Wake-up plane for `next_caps_update`. Truth is `host_caps`.
    pub(crate) caps: Mutex<Receiver<()>>,
}

/// Every side plane, each at its depth below.
pub(crate) fn channels() -> (PlaneTx, PlaneRx) {
    fn plane<T>(depth: usize) -> (SyncSender<T>, Mutex<Receiver<T>>) {
        let (tx, rx) = sync_channel(depth);
        (tx, Mutex::new(rx))
    }
    let (audio, audio_rx) = plane(AUDIO_QUEUE);
    let (rumble, rumble_rx) = plane(RUMBLE_QUEUE);
    let rumble_sched = Arc::new(RumbleShared::new());
    let (hidout, hidout_rx) = plane(HIDOUT_QUEUE);
    let (pad_audio, pad_audio_rx) = pad_audio_queues();
    let (hdr_meta, hdr_meta_rx) = plane(HDR_META_QUEUE);
    let (host_timing, host_timing_rx) = plane(HOST_TIMING_QUEUE);
    let (cursor_state, cursor_state_rx) = plane(CURSOR_STATE_QUEUE);
    let (vr_output, vr_output_rx) = super::vr::output_slot();
    let (clip_event, clip_rx) = plane(CLIP_EVENT_QUEUE);
    let (file_event, file_rx) = std::sync::mpsc::channel();
    let (cursor_shape, cursor_shape_rx) = shape_queue();
    let (access, access_rx) = plane(ACCESS_QUEUE);
    let (caps, caps_rx) = plane(CAPS_QUEUE);
    let tx = PlaneTx {
        datagram: DatagramTx {
            audio,
            rumble,
            rumble_feed: RumbleFeed(rumble_sched.clone()),
            hidout,
            pad_audio,
            hdr_meta,
            host_timing,
            cursor_state,
            vr_output,
        },
        clip_event,
        file_event,
        cursor_shape,
        access,
        caps,
    };
    let rx = PlaneRx {
        audio: audio_rx,
        rumble: rumble_rx,
        rumble_sched,
        hidout: hidout_rx,
        pad_audio: pad_audio_rx,
        hdr_meta: hdr_meta_rx,
        host_timing: host_timing_rx,
        cursor_state: cursor_state_rx,
        vr_output: vr_output_rx,
        clip: clip_rx,
        file: Mutex::new(file_rx),
        cursor_shape: cursor_shape_rx,
        access: access_rx,
        caps: caps_rx,
    };
    (tx, rx)
}

/// Audio packets for the embedder. 64 × 5 ms = 320 ms of slack at the Opus
/// frame; overflow drops the newest (the renderer conceals the gap).
///
/// Depth is packets, not ms, and lossless `0xD3` shares it: a 2 ms PCM frame
/// then holds ~128 ms, still above the 15–90 ms de-jitter target. A
/// format-dependent depth would make overflow session-dependent.
const AUDIO_QUEUE: usize = 64;

/// Rumble updates for the embedder. Overflow drops the newest; the host
/// renews (v2) or re-sends (v1), so a dropped transition heals in one period.
const RUMBLE_QUEUE: usize = 16;

/// Embedder rumble: `(pad, low, high, ttl_ms)`. `Some(ms)` is a v2 envelope
/// (render at most that long); `None` is legacy v1 (renderer staleness).
/// The v2 seq is consumed by the datagram reorder gate and is not forwarded.
pub(crate) type RawRumble = (u16, u16, u16, Option<u16>);

/// HID output (DualSense lightbar / LEDs / triggers, raw passthrough
/// reports). Overflow drops newest; the host re-sends on the next feedback
/// change.
const HIDOUT_QUEUE: usize = 32;

/// Pad-audio (`0xD1` voice-coil + speaker), per queue of [`pad_audio_queues`]. Same 64 and
/// newest-drop as [`AUDIO_QUEUE`].
const PAD_AUDIO_QUEUE: usize = 64;

/// The pads whose frames go to a queue of their own, by wire index.
type PadQueues = Mutex<[Option<SyncSender<PadAudioFrame>>; MAX_PADS]>;

/// The pad-audio plane: one queue every pad shares, which an embedder with one renderer reads
/// and splits by `pad`, and a queue per pad for the pads that asked for one
/// ([`PadAudioReceiver::open`]).
fn pad_audio_queues() -> (PadAudioSender, PadAudioReceiver) {
    let (tx, rx) = sync_channel(PAD_AUDIO_QUEUE);
    let own = Arc::new(PadQueues::default());
    (
        PadAudioSender {
            shared: tx,
            own: own.clone(),
        },
        PadAudioReceiver {
            shared: Mutex::new(rx),
            own,
        },
    )
}

pub(crate) struct PadAudioSender {
    shared: SyncSender<PadAudioFrame>,
    own: Arc<PadQueues>,
}

impl PadAudioSender {
    /// Queue `f` for its pad's own reader, or on the shared queue when there is none. A full
    /// queue drops it.
    pub(crate) fn send(&self, mut f: PadAudioFrame) {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(queue) = own.get_mut(usize::from(f.pad)) {
            if let Some(tx) = queue {
                match tx.try_send(f) {
                    Err(TrySendError::Disconnected(unread)) => f = unread,
                    Ok(()) | Err(TrySendError::Full(_)) => return,
                }
            }
            // No reader, or one that has gone.
            *queue = None;
        }
        let _ = self.shared.try_send(f);
    }
}

pub(crate) struct PadAudioReceiver {
    pub(crate) shared: Mutex<Receiver<PadAudioFrame>>,
    own: Arc<PadQueues>,
}

impl PadAudioReceiver {
    /// A queue of `pad`'s own, empty now. Its frames go there until the receiver is dropped or
    /// `pad` is opened again, which disconnects it.
    pub(crate) fn open(&self, pad: u8) -> Receiver<PadAudioFrame> {
        let (tx, rx) = sync_channel(PAD_AUDIO_QUEUE);
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(queue) = own.get_mut(usize::from(pad)) {
            *queue = Some(tx);
        }
        rx
    }
}

/// Static HDR metadata (ST.2086 + CLL). One on start, re-sent on mastering
/// changes / keyframes; 8 is ample.
const HDR_META_QUEUE: usize = 8;

/// Host-timing (`0xCF`, one datagram per AU). 512 holds a 240 fps stream
/// drained once per second with headroom. Overflow drops newest: observability,
/// not state.
pub(crate) const HOST_TIMING_QUEUE: usize = 512;

/// Clipboard events. Human-paced; 32 is ample. Overflow drops newest: a
/// dropped offer heals on the next copy, a dropped fetch-request times out.
const CLIP_EVENT_QUEUE: usize = 32;

/// Cursor-shape ([`crate::quic::CursorShape`]). Human-paced but bursty.
/// Overflow evicts the OLDEST ([`shape_queue`]): the host sends a shape once
/// per change and its state names the newest, so losing that one would leave
/// the embedder on a stale pointer until the next change.
const CURSOR_SHAPE_QUEUE: usize = 8;

type ShapeSlot = (
    std::collections::VecDeque<crate::quic::CursorShape>,
    // The sender is gone: the session ended.
    bool,
);

#[derive(Default)]
struct ShapeShared {
    slot: std::sync::Mutex<ShapeSlot>,
    ready: std::sync::Condvar,
}

/// A [`CURSOR_SHAPE_QUEUE`]-deep queue that evicts the oldest shape when full. Dropping the
/// sender closes it, as a channel's disconnect does.
fn shape_queue() -> (ShapeSender, ShapeReceiver) {
    let shared = std::sync::Arc::new(ShapeShared::default());
    (ShapeSender(shared.clone()), ShapeReceiver(shared))
}

pub(crate) struct ShapeSender(std::sync::Arc<ShapeShared>);

impl ShapeSender {
    pub(crate) fn send(&self, shape: crate::quic::CursorShape) {
        let mut slot = self.0.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.0.len() == CURSOR_SHAPE_QUEUE {
            slot.0.pop_front();
        }
        slot.0.push_back(shape);
        drop(slot);
        self.0.ready.notify_one();
    }
}

impl Drop for ShapeSender {
    fn drop(&mut self) {
        self.0.slot.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        self.0.ready.notify_all();
    }
}

pub(crate) struct ShapeReceiver(std::sync::Arc<ShapeShared>);

impl ShapeReceiver {
    /// The oldest queued shape, waiting up to `timeout`; `Disconnected` once the sender is
    /// gone and nothing is left.
    pub(crate) fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<crate::quic::CursorShape, std::sync::mpsc::RecvTimeoutError> {
        let slot = self.0.slot.lock().unwrap_or_else(|e| e.into_inner());
        let (mut slot, _) = self
            .0
            .ready
            .wait_timeout_while(slot, timeout, |s| s.0.is_empty() && !s.1)
            .unwrap_or_else(|e| e.into_inner());
        match slot.0.pop_front() {
            Some(shape) => Ok(shape),
            None if slot.1 => Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
            None => Err(std::sync::mpsc::RecvTimeoutError::Timeout),
        }
    }
}

/// Cursor-state (`0xD0`, one datagram per captured frame). Latest-wins; a
/// tiny ring only bridges scheduling jitter. Overflow heals next frame.
const CURSOR_STATE_QUEUE: usize = 8;

/// Console edits and expiry warnings — a handful per session. Live grants/deadline
/// slots hold the truth, so a full queue drops news the embedder would re-derive.
const ACCESS_QUEUE: usize = 8;

/// One wake-up stands for every change since the last read: the reader takes the values from the
/// getters after it.
const CAPS_QUEUE: usize = 1;

/// One packet from the host audio datagram: Opus off `0xC9`/`0xD2`
/// (48 kHz, 5 ms), lossless PCM off `0xD3` (or rejoined from `0xD5` parts)
/// at the negotiated rate/depth and one rung of
/// [`crate::audio::pcm::FRAME_US_LADDER`], or one whole AC-3 / E-AC-3
/// access unit off `0xD4` ([`crate::audio::bitstream`]).
///
/// The planes share this type because they share `seq` / `pts_ns`. They do
/// not share how `data` is read — the session
/// [`NativeClient::audio_codec`](crate::client::NativeClient::audio_codec)
/// says which, until a packet's `new_format` moves it.
#[derive(Clone, Debug)]
pub struct AudioPacket {
    /// One per packet: a bitstream unit has one seq however many parts carried it.
    pub seq: u32,
    pub pts_ns: u64,
    /// Opus: one decoder frame. PCM: interleaved LE integers for
    /// [`crate::audio::pcm::to_f32`]. Bitstream: the access unit's bytes, for the receiver.
    /// Empty is a DTX silence marker (Opus).
    pub data: Vec<u8>,
    /// `Some` on the first packet of a new audio format: reopen the decoder and player for it
    /// before this packet. Only under
    /// [`FEATURE_AUDIO_EPOCH`](crate::quic::v2::registry::FEATURE_AUDIO_EPOCH).
    pub new_format: Option<crate::audio::plane::PlaneFormat>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    fn shape(serial: u32) -> crate::quic::CursorShape {
        crate::quic::CursorShape {
            serial,
            w: 1,
            h: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: vec![0; 4],
        }
    }

    fn pad_frame(pad: u8, seq: u32) -> PadAudioFrame {
        PadAudioFrame {
            pad,
            kind: crate::quic::PAD_AUDIO_KIND_HAPTICS,
            seq,
            pts_ns: 0,
            opus: vec![pad],
        }
    }

    /// The `(pad, seq)` of every frame waiting in `rx`.
    fn waiting(rx: &Receiver<PadAudioFrame>) -> Vec<(u8, u32)> {
        rx.try_iter().map(|f| (f.pad, f.seq)).collect()
    }

    /// Two pads with readers of their own and one without, their frames interleaved: each reader
    /// sees its pad's frames only, and the third pad's go to the shared queue.
    #[test]
    fn each_pad_reader_sees_its_own_frames_only() {
        let (tx, rx) = pad_audio_queues();
        let (one, two) = (rx.open(1), rx.open(2));
        for seq in 0..3 {
            for pad in [1, 2, 0] {
                tx.send(pad_frame(pad, seq));
            }
        }
        assert_eq!(waiting(&one), [(1, 0), (1, 1), (1, 2)]);
        assert_eq!(waiting(&two), [(2, 0), (2, 1), (2, 2)]);
        let shared = rx.shared.lock().unwrap();
        assert_eq!(waiting(&shared), [(0, 0), (0, 1), (0, 2)]);
    }

    /// A pad nobody reads fast enough loses its own frames, never another pad's.
    #[test]
    fn a_pad_reader_that_stalls_costs_the_others_nothing() {
        let (tx, rx) = pad_audio_queues();
        let (stalled, quick) = (rx.open(1), rx.open(2));
        for seq in 0..PAD_AUDIO_QUEUE as u32 * 3 {
            tx.send(pad_frame(1, seq));
            tx.send(pad_frame(0, seq));
            tx.send(pad_frame(2, seq));
            assert_eq!(waiting(&quick), [(2, seq)]);
        }
        assert_eq!(waiting(&stalled).len(), PAD_AUDIO_QUEUE);
    }

    /// A reader that goes hands its pad back to the shared queue. One that opens a pad again
    /// starts empty and ends the reader before it.
    #[test]
    fn a_pad_reader_comes_and_goes() {
        let (tx, rx) = pad_audio_queues();
        let first = rx.open(1);
        tx.send(pad_frame(1, 0));
        let second = rx.open(1);
        tx.send(pad_frame(1, 1));
        assert_eq!(waiting(&first), [(1, 0)]);
        assert!(matches!(
            first.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        ));
        assert_eq!(waiting(&second), [(1, 1)]);
        drop(second);
        tx.send(pad_frame(1, 2));
        assert_eq!(waiting(&rx.shared.lock().unwrap()), [(1, 2)]);
    }

    #[test]
    fn a_full_shape_queue_keeps_the_newest() {
        let (tx, rx) = shape_queue();
        for serial in 0..CURSOR_SHAPE_QUEUE as u32 + 3 {
            tx.send(shape(serial));
        }
        let got: Vec<u32> = std::iter::from_fn(|| rx.recv_timeout(Duration::ZERO).ok())
            .map(|s| s.serial)
            .collect();
        assert_eq!(got.len(), CURSOR_SHAPE_QUEUE);
        assert_eq!(got.last(), Some(&(CURSOR_SHAPE_QUEUE as u32 + 2)));
        assert!(matches!(
            rx.recv_timeout(Duration::ZERO),
            Err(RecvTimeoutError::Timeout)
        ));
        drop(tx);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        ));
    }
}
