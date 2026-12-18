//! A VR session's side of the native plane: the driver socket the host holds while
//! `PUNKTFUNK_VR=1`, the answer to a client's headset, and the stream that sends what the VR
//! driver draws.
//!
//! A VR session's first video stream is the driver's frames ([`pf_vr::VrCapturer`]). It opens no
//! display: the stream loop runs on [`NoDisplay`], and every rebuild but a rate change is
//! refused. Each AU of that stream ends in a frame trailer with the render pose of its frame,
//! looked up by the frame's stamp before any restamp, or a trailer with no pose.
//!
//! Off Linux there is no VR driver: every type here is empty and no session gets one.

use super::pipeline::{BuildRequest, Pipeline};
use crate::vdisplay::{Compositor, DisplayKind, VirtualDisplay, VirtualOutput};

#[cfg(target_os = "linux")]
pub(in crate::native) use imp::*;
#[cfg(not(target_os = "linux"))]
pub(in crate::native) use none::*;

/// The compositor a VR session's display rows read. gamescope's rows keep the stream loop off
/// the seat pointer and off live resize.
pub(super) const STAND_IN: Compositor = Compositor::Gamescope;

/// The display of a VR session, which has none: every create is refused.
pub(super) struct NoDisplay;

impl VirtualDisplay for NoDisplay {
    fn kind(&self) -> DisplayKind {
        DisplayKind::Own(STAND_IN)
    }

    fn create(&mut self, _screen: &crate::vdisplay::Screen) -> anyhow::Result<VirtualOutput> {
        anyhow::bail!("a vr session opens no display")
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::super::pipeline::open_session_encoder_with;
    use super::super::state::StreamState;
    use super::super::swap::{Next, SwapReason};
    use super::*;
    use anyhow::{Context, Result};
    use pf_capture::{Capturer, FirstFrame};
    use pf_vr::proto::msg::{range, SessionStart};
    use pf_vr::{PoolKind, SessionSpec, VrCapturer, VrControl, VrFrameMeta, VrServer};
    use punktfunk_core::quic::v2::clock::SessionClock;
    use punktfunk_core::quic::v2::hello::ClientHello;
    use punktfunk_core::quic::v2::vr::{
        append_trailer, DynamicRange, FrameTrailer, VrAnswer, VrHeadset, TRAILER_LEN,
    };
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Buffers in a session's pool: one the driver renders into, one the encoder reads, one spare.
    const POOL_DEPTH: u32 = 3;
    /// Submitted frames whose trailer is kept until their AU leaves.
    const SENT_KEPT: usize = 16;
    /// How long a session whose driver left waits for a driver to start a new source.
    #[cfg(not(test))]
    const RETURN_WITHIN: Duration = Duration::from_secs(20);
    #[cfg(test)]
    const RETURN_WITHIN: Duration = Duration::from_secs(3);

    #[cfg(not(test))]
    use crate::encode::open_video;
    #[cfg(test)]
    use tests::open_video;

    /// The host's end of the VR driver socket, for as long as the host runs with the gate on.
    pub(crate) struct VrHost {
        server: VrServer,
    }

    impl VrHost {
        /// Listen for the VR driver when `gate` is on. A socket that does not bind is logged, and
        /// the host serves without VR.
        pub(in crate::native) fn start(gate: bool) -> Option<Arc<VrHost>> {
            if !gate {
                return None;
            }
            let bound = VrServer::default_path().and_then(|path| VrServer::bind(&path));
            match bound {
                Ok(server) => {
                    tracing::info!("vr driver socket listening");
                    Some(Arc::new(VrHost { server }))
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "vr driver socket not bound");
                    None
                }
            }
        }

        /// The VR session `first` asks for at `mode`, both eyes side by side: answered and opened
        /// on the driver. `None` is a plain session: no headset, an unreadable one, no driver
        /// connected now, or another VR session live.
        pub(in crate::native) fn open(
            self: &Arc<Self>,
            first: &ClientHello,
            mode: punktfunk_core::Mode,
            clock: &Arc<SessionClock>,
        ) -> Option<(VrAnswer, VrSession)> {
            let asked = first
                .features
                .has(punktfunk_core::quic::v2::registry::FEATURE_VR);
            let headset = first.vr.as_ref().filter(|_| asked)?;
            if !self.server.driver_connected() {
                tracing::info!("vr asked with no vr driver connected: plain session");
                return None;
            }
            let eye = (mode.width / 2, mode.height);
            let answer = VrAnswer::new(eye.0, eye.1)?;
            let spec = SessionSpec {
                headset: session_start(headset, eye, mode.millihz()),
                fourcc: pf_vr::proto::XB24,
                pool: pool_kind(),
                depth: POOL_DEPTH,
                encoder_modifiers: None,
            };
            match self.server.open(spec.clone()) {
                Ok(source) => {
                    tracing::info!(eye_width = eye.0, eye_height = eye.1, "vr session opened");
                    let control = source.control();
                    let session = VrSession {
                        host: self.clone(),
                        clock: clock.clone(),
                        spec,
                        source: Some(source),
                        control,
                        held: None,
                        sent: VecDeque::with_capacity(SENT_KEPT),
                    };
                    Some((answer, session))
                }
                Err(e) => {
                    tracing::info!(error = %format!("{e:#}"), "vr session not opened: plain session");
                    None
                }
            }
        }
    }

    /// What the driver is told of the headset. 8-bit SDR until the pool can switch to XB30.
    fn session_start(h: &VrHeadset, (eye_width, eye_height): (u32, u32), mhz: u32) -> SessionStart {
        SessionStart {
            session: 0,
            eye_width,
            eye_height,
            refresh_mhz: mhz,
            flags: 0,
            vsync_to_photons_ns: 0,
            ipd_m: (h.eye_offset[1][0] - h.eye_offset[0][0]).abs(),
            projection: h.projection,
        }
    }

    /// GBM buffers on the encoder's render node. A test has no GPU: its driver renders into
    /// memfds.
    #[cfg(not(test))]
    fn pool_kind() -> PoolKind {
        PoolKind::Gbm {
            node: pf_gpu::linux_render_node(),
        }
    }

    #[cfg(test)]
    fn pool_kind() -> PoolKind {
        PoolKind::Memfd
    }

    /// One VR session: its source until bring-up takes it, and the trailers of the frames on
    /// their way to the wire. Dropping the source ends the session on the driver.
    pub(in crate::native) struct VrSession {
        host: Arc<VrHost>,
        /// The session's media clock: the trailer's target time.
        clock: Arc<SessionClock>,
        spec: SessionSpec,
        source: Option<VrCapturer>,
        control: VrControl,
        /// The trailer of the frame the loop holds; `None` is a trailer with no pose.
        held: Option<FrameTrailer>,
        /// Submitted frames' trailers by the stamp their AU's meta carries, oldest first.
        sent: VecDeque<(u64, Option<FrameTrailer>)>,
    }

    impl VrSession {
        /// The first pipeline: the source opened at the handshake, its first frame, an encoder.
        pub(in crate::native::stream) fn first_pipeline(
            &mut self,
            req: &BuildRequest,
        ) -> Result<Pipeline> {
            let mut source = self.source.take().context("the vr source was taken")?;
            let frame = source
                .next_frame(FirstFrame::Default)
                .context("first vr frame")?;
            self.pipeline(source, frame, req)
        }

        /// A new source once the last one died: up to [`RETURN_WITHIN`] for a driver to start
        /// one, or `stopping`. The dead source was dropped first, which ended its session.
        fn reopen(&mut self, req: &BuildRequest, stopping: impl Fn() -> bool) -> Result<Pipeline> {
            let deadline = Instant::now() + RETURN_WITHIN;
            loop {
                let mut source = self.host.server.open(self.spec.clone())?;
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() || stopping() {
                        anyhow::bail!(
                            "no vr driver started a source within {}s",
                            RETURN_WITHIN.as_secs()
                        );
                    }
                    let slice = FirstFrame::Within(left.min(Duration::from_secs(1)));
                    match source.next_frame(slice) {
                        Ok(frame) => return self.pipeline(source, frame, req),
                        Err(_) if source.is_alive() => {}
                        Err(_) => break,
                    }
                }
                drop(source);
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        /// `source` and an encoder opened on its first `frame`, at the request's rate. That frame
        /// is the one the loop holds, with its render pose.
        fn pipeline(
            &mut self,
            mut source: VrCapturer,
            frame: crate::capture::CapturedFrame,
            req: &BuildRequest,
        ) -> Result<Pipeline> {
            if let Some(feed) = source.feed() {
                feed.set_active(true);
            }
            self.control = source.control();
            self.sent.clear();
            self.on_frame(frame.pts_ns);
            let (intent, terms) = (req.intent, &req.terms);
            let mode = intent.mode();
            let built =
                crate::native::geometry::Geometry::built(intent, (mode.refresh_hz, mode.millihz()));
            let price = |g: &crate::native::geometry::Geometry| {
                g.rate_kbps(
                    req.bitrate_kbps,
                    req.bitrate_auto,
                    &req.plan,
                    terms.pyrowave_max_kbps,
                )
            };
            let (enc, reframe) = open_session_encoder_with(
                &terms.encoder,
                &req.plan,
                &source,
                &frame,
                intent.framing(),
                built.hz(),
                |f| req.enc_of.enc_kbps(price(&built.reframed(intent, *f))) as u64 * 1000,
                req.bit_depth,
                terms.client_hdr(),
                req.wire_seq_base,
                open_video,
            )
            .context("open video encoder")?;
            let geometry = built.reframed(intent, reframe);
            Ok(Pipeline {
                capturer: Box::new(source),
                enc,
                frame,
                geometry,
                node_id: 0,
                display_gen: None,
                bitrate_kbps: price(&geometry),
                lease: None,
            })
        }

        /// The loop took the frame the driver stamped `pts_ns`: hold its render pose for its AUs.
        pub(in crate::native::stream) fn on_frame(&mut self, pts_ns: u64) {
            self.held = self
                .control
                .frame(pts_ns)
                .and_then(|m| trailer(&m, &self.clock));
        }

        /// The held frame was submitted under `key`.
        pub(in crate::native::stream) fn submitted(&mut self, key: u64) {
            if self.sent.len() == SENT_KEPT {
                self.sent.pop_front();
            }
            self.sent.push_back((key, self.held));
        }

        /// End `au`, submitted under `key`, in its frame's trailer ([`seal`]).
        pub(in crate::native::stream) fn seal(&mut self, au: &mut Vec<u8>, key: u64) {
            seal(&mut self.sent, au, key);
        }
    }

    /// End `au` in the trailer `sent` holds for `key`, or in one that reads as no pose: zeros,
    /// whose mark and CRC fail. That entry and every older one leave `sent`.
    fn seal(sent: &mut VecDeque<(u64, Option<FrameTrailer>)>, au: &mut Vec<u8>, key: u64) {
        let found = sent.iter().position(|(k, _)| *k == key);
        match found
            .and_then(|i| sent.drain(..=i).next_back())
            .and_then(|(_, t)| t)
        {
            Some(t) => append_trailer(au, &t),
            None => au.extend_from_slice(&[0; TRAILER_LEN]),
        }
    }

    /// The trailer of a frame the driver reported, its target time on the session clock. A range
    /// or a pose the wire cannot carry is no pose.
    fn trailer(m: &VrFrameMeta, clock: &SessionClock) -> Option<FrameTrailer> {
        let range = match m.range {
            range::SDR => DynamicRange::Sdr,
            range::PQ => DynamicRange::Pq,
            _ => return None,
        };
        m.pose.is_finite().then(|| FrameTrailer {
            position: m.pose.position,
            orientation: m.pose.orientation,
            predicted_ns: mono_to_wire(clock, m.target_ns),
            range,
        })
    }

    /// `t` moved by how far `to` is from `from`, saturating at the ends of `u64`.
    fn shift(t: u64, to: u64, from: u64) -> u64 {
        (i128::from(t) + i128::from(to) - i128::from(from)).clamp(0, i128::from(u64::MAX)) as u64
    }

    /// Host `CLOCK_MONOTONIC` ns on the session clock, through the stamp route every other
    /// host stamp takes ([`SessionClock::to_wire`]).
    fn mono_to_wire(clock: &SessionClock, mono_ns: u64) -> u64 {
        let wire_now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
        shift(wire_now, mono_ns, pf_vr::proto::monotonic_ns())
    }

    impl StreamState {
        /// The VR source died, most often with its driver: count the loss, end its session on
        /// the driver, then swap in a new source once a driver starts one ([`VrSession::reopen`]).
        /// `Err` ends the session.
        pub(in crate::native::stream) fn on_vr_lost(&mut self, e: anyhow::Error) -> Result<()> {
            let plane = self.facts.conn.plane();
            super::super::rebuild::count_capture_loss(
                plane,
                &mut self.capture_rebuilds,
                e,
                &mut *self.live.capturer,
            )?;
            let t0 = Instant::now();
            // The dead source goes first: its session holds the driver's one slot until it drops.
            self.live.capturer = Box::new(crate::capture::SyntheticCapturer::new(1, 1, 1));
            let req = self.build_request(self.live.geometry.intent(), self.live.bitrate_kbps);
            let life = self.facts.life.clone();
            let vr = self.vr.as_mut().context("a vr session's source")?;
            let pipe = vr.reopen(&req, || life.stopping())?;
            self.close_open_frame();
            self.swap_pipeline(Next::Pipeline(pipe), SwapReason::CaptureLost);
            self.next = Instant::now();
            super::super::state::announce_gap_since(&self.ends.gap_tx, t0);
            tracing::info!("vr source lost: a new one runs, stream resumes");
            Ok(())
        }
    }

    #[cfg(test)]
    pub(super) mod tests {
        use super::*;
        use crate::encode::{EncodedFrame, Encoder, OpenParams, Resolved};

        /// Bytes before the trailer in each of [`FrameNumbers`]' AUs.
        const AU_LEN: usize = 32;

        /// An encoder with no GPU: each AU is the frame number the fake driver wrote into the
        /// first eight bytes of its memfd buffer, padded to [`AU_LEN`].
        #[derive(Default)]
        struct FrameNumbers(VecDeque<EncodedFrame>);

        pub(in crate::native::stream) fn open_video(
            _: &Resolved,
            _: OpenParams,
        ) -> Result<Box<dyn Encoder>> {
            Ok(Box::new(FrameNumbers::default()))
        }

        impl Encoder for FrameNumbers {
            fn submit(&mut self, frame: &crate::capture::CapturedFrame) -> Result<()> {
                use std::os::unix::fs::FileExt;
                let pf_frame::FramePayload::Dmabuf(d) = &frame.payload else {
                    anyhow::bail!("a vr frame is a buffer");
                };
                let mut data = vec![0u8; AU_LEN];
                std::fs::File::from(d.fd.try_clone()?)
                    .read_exact_at(&mut data[..8], u64::from(d.offset))?;
                self.0.push_back(EncodedFrame {
                    data,
                    pts_ns: frame.pts_ns,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                });
                Ok(())
            }

            fn poll(&mut self) -> Result<Option<EncodedFrame>> {
                Ok(self.0.pop_front())
            }

            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }

        /// A driver's target time lands on the session clock as far ahead as it was on the host's.
        #[test]
        fn a_target_time_keeps_its_lead_on_the_session_clock() {
            let clock = SessionClock::new();
            let lead = 22_000_000;
            let wire = mono_to_wire(&clock, pf_vr::proto::monotonic_ns() + lead);
            let now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
            assert!(
                wire.abs_diff(now + lead) < 2_000_000,
                "{wire} against {now}"
            );
        }

        /// Each AU ends in the trailer of the frame it was submitted as, and an AU whose frame had
        /// no pose, or was never recorded, ends in a trailer that reads as no pose.
        #[test]
        fn each_au_carries_its_own_frames_trailer() {
            use punktfunk_core::quic::v2::vr::split_trailer;
            let t = |x: f32| FrameTrailer {
                position: [x, 0.0, 0.0],
                orientation: [1.0, 0.0, 0.0, 0.0],
                predicted_ns: 7,
                range: DynamicRange::Sdr,
            };
            let mut sent: VecDeque<(u64, Option<FrameTrailer>)> =
                [(10, Some(t(1.0))), (11, None), (12, Some(t(3.0)))].into();
            let mut seal = |key: u64| {
                let mut au = vec![5u8; 20];
                super::seal(&mut sent, &mut au, key);
                let (body, pose) = split_trailer(&au);
                assert_eq!(body, &[5u8; 20][..]);
                pose
            };
            assert_eq!(seal(12), Some(t(3.0)));
            assert_eq!(
                seal(10),
                None,
                "an older frame's trailer is gone with the newer AU"
            );
            assert_eq!(seal(11), None);
            assert_eq!(seal(99), None);
        }

        /// An encoder whose every AU is the same seven bytes.
        struct Sevens;

        impl Encoder for Sevens {
            fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
                Ok(())
            }

            fn poll(&mut self) -> Result<Option<EncodedFrame>> {
                Ok(Some(EncodedFrame {
                    data: vec![7; 7],
                    pts_ns: 1,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }

            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }

        /// The AU of a stream that is not VR leaves exactly as its encoder wrote it.
        #[test]
        fn a_plain_streams_au_leaves_as_encoded() {
            use super::super::super::send::{SendMsg, SendThread};
            let mut f = super::super::super::swap::tests::fake();
            let (tx, rx) = std::sync::mpsc::sync_channel(8);
            f.st.send = SendThread::new(Arc::new(tx), std::thread::spawn(|| {}));
            f.st.live.enc = Box::new(Sevens);
            f.st.clock.inflight.clear();
            let tick = super::super::super::state::Tick {
                t_cap: Instant::now(),
                cap_us: 0,
                repeat: false,
                measure: false,
            };
            let _ = f.st.encode_and_send(tick);
            let Ok(SendMsg::Frame(au)) = rx.try_recv() else {
                panic!("no AU left");
            };
            assert_eq!(au.data, vec![7; 7]);
        }
    }
}

/// No VR driver off Linux: nothing here can be made.
#[cfg(not(target_os = "linux"))]
mod none {
    use super::*;
    use std::sync::Arc;

    pub(crate) enum VrHost {}
    pub(in crate::native) enum VrSession {}

    impl VrHost {
        pub(in crate::native) fn start(_gate: bool) -> Option<Arc<VrHost>> {
            None
        }

        pub(in crate::native) fn open(
            self: &Arc<Self>,
            _first: &punktfunk_core::quic::v2::hello::ClientHello,
            _mode: punktfunk_core::Mode,
            _clock: &Arc<punktfunk_core::quic::v2::clock::SessionClock>,
        ) -> Option<(punktfunk_core::quic::v2::vr::VrAnswer, VrSession)> {
            match **self {}
        }
    }

    impl VrSession {
        pub(in crate::native::stream) fn first_pipeline(
            &mut self,
            _req: &BuildRequest,
        ) -> anyhow::Result<Pipeline> {
            match *self {}
        }

        pub(in crate::native::stream) fn on_frame(&mut self, _pts_ns: u64) {
            match *self {}
        }

        pub(in crate::native::stream) fn submitted(&mut self, _key: u64) {
            match *self {}
        }

        pub(in crate::native::stream) fn seal(&mut self, _au: &mut Vec<u8>, _key: u64) {
            match *self {}
        }
    }

    impl super::super::state::StreamState {
        pub(in crate::native::stream) fn on_vr_lost(
            &mut self,
            _e: anyhow::Error,
        ) -> anyhow::Result<()> {
            anyhow::bail!("no vr source off linux")
        }
    }
}
