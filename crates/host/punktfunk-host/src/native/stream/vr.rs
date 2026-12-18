//! A VR session's side of the native plane: the driver socket the host holds while
//! `PUNKTFUNK_VR=1`, the answer to a client's headset, and the stream that sends what the VR
//! driver draws.
//!
//! A VR session's first video stream is the driver's frames ([`pf_vr::VrCapturer`]). It opens no
//! display: the stream loop runs on [`NoDisplay`], and every rebuild but a rate change is
//! refused. Each AU of that stream ends in a frame trailer with the render pose of its frame,
//! looked up by the frame's stamp before any restamp, or a trailer with no pose. The client's
//! poses go straight into the pose plane on the thread that reads datagrams, and the driver's
//! haptics go back as haptic pulses beside rumble.
//!
//! Off Linux there is no VR driver: every type here is empty and no session gets one.

use super::pipeline::{BuildRequest, Pipeline};
use crate::vdisplay::{Compositor, DisplayKind, VirtualDisplay, VirtualOutput};

#[cfg(target_os = "linux")]
pub(in crate::native) use imp::*;
#[cfg(not(target_os = "linux"))]
pub(in crate::native) use none::*;

/// The compositor the stream loop is told a VR session runs on. The loop reads it to decide
/// whether to park the seat pointer on the streamed output and whether to composite a pointer
/// from cursor metadata. gamescope has a pointer seat of its own and puts no pointer metadata
/// on its frames, so both stay off, as fits the driver's frames, which carry no pointer.
pub(super) const STAND_IN: Compositor = Compositor::Gamescope;

/// Who holds the driver's slot: what a reconnect from the same client stops. Off Linux no
/// session holds it, and nothing reads one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(in crate::native) struct VrHolder {
    /// The client's certificate fingerprint; `None` is anonymous.
    pub(in crate::native) identity: Option<[u8; 32]>,
    /// The `punktfunk/2` session id a `resume` names.
    pub(in crate::native) session: [u8; 16],
    /// The session's stop flag.
    pub(in crate::native) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// The display of a VR session, which has none: every create is refused.
pub(super) struct NoDisplay;

impl VirtualDisplay for NoDisplay {
    fn kind(&self) -> DisplayKind {
        STAND_IN.into()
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
    use crate::native::link::SessionLink;
    use anyhow::{Context, Result};
    use pf_capture::{Capturer, FirstFrame};
    use pf_vr::proto::msg::{device, range, Haptic, SessionStart};
    use pf_vr::proto::pose as plane;
    use pf_vr::{PoolKind, SessionSpec, VrCapturer, VrControl, VrFrameMeta, VrServer};
    use punktfunk_core::quic::v2::clock::SessionClock;
    use punktfunk_core::quic::v2::vr::{
        append_trailer, DynamicRange, FrameTrailer, Hand, HapticPulse, Pose, PoseGate, VrAnswer,
        VrHeadset, TRAILER_LEN,
    };
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// Buffers in a session's pool: one the driver renders into, one the encoder reads, one spare.
    const POOL_DEPTH: u32 = 3;
    /// Submitted frames whose trailer is kept until their AU leaves.
    const SENT_KEPT: usize = 16;
    /// How long a session waits for a driver to start its source: the first one, or a new one
    /// once its driver left.
    #[cfg(not(test))]
    const RETURN_WITHIN: Duration = Duration::from_secs(20);
    #[cfg(test)]
    const RETURN_WITHIN: Duration = Duration::from_secs(3);

    #[cfg(not(test))]
    use crate::encode::open_video;
    #[cfg(test)]
    use tests::open_video;
    #[cfg(test)]
    pub(in crate::native) use tests::{driver_connected, listening, opened, AU_LEN};

    /// The host's end of the VR driver socket, for as long as the host runs with the gate on.
    pub(crate) struct VrHost {
        server: VrServer,
        /// The session that holds the driver's one slot, until its source has dropped.
        holder: Mutex<Option<VrHolder>>,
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
                    let host = Arc::new(VrHost {
                        server,
                        holder: Mutex::default(),
                    });
                    #[cfg(test)]
                    tests::started(&host);
                    Some(host)
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "vr driver socket not bound");
                    None
                }
            }
        }

        /// The VR session for `headset` at `mode`, both eyes side by side: answered, opened on
        /// the driver and held by `holder`. `None` is a plain session: an eye size the wire
        /// cannot carry, no driver connected now, or another VR session live. Haptics the driver
        /// sent before the session opened are dropped.
        pub(in crate::native) fn open(
            self: &Arc<Self>,
            headset: &VrHeadset,
            mode: punktfunk_core::Mode,
            clock: &Arc<SessionClock>,
            holder: VrHolder,
        ) -> Option<(VrAnswer, VrSession)> {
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
                    #[cfg(test)]
                    tests::OPENED.fetch_add(1, Ordering::Relaxed);
                    drop(self.server.drain_haptics());
                    let control = source.control();
                    let stop = holder.stop.clone();
                    *self.holder.lock().unwrap_or_else(|e| e.into_inner()) = Some(holder);
                    let session = VrSession {
                        host: self.clone(),
                        stop,
                        clock: clock.clone(),
                        spec,
                        source: Some(source),
                        control,
                        held: None,
                        sent: VecDeque::with_capacity(SENT_KEPT),
                        unmatched: false,
                    };
                    Some((answer, session))
                }
                Err(e) => {
                    tracing::info!(error = %format!("{e:#}"), "vr session not opened: plain session");
                    None
                }
            }
        }

        /// Stop the session holding the slot when it is `identity`'s, or the one `resume` names
        /// under the same identity, and return its stop flag. The rules of
        /// [`preempt_same_identity`](crate::vdisplay::admission::preempt_same_identity) and
        /// [`preempt_resumed`](crate::vdisplay::admission::preempt_resumed): an anonymous
        /// client stops only the session it resumes.
        pub(in crate::native) fn preempt(
            &self,
            identity: Option<[u8; 32]>,
            resume: Option<[u8; 16]>,
        ) -> Option<Arc<AtomicBool>> {
            let holder = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            let h = holder.as_ref().filter(|h| {
                h.identity == identity && (identity.is_some() || resume == Some(h.session))
            })?;
            h.stop.store(true, Ordering::SeqCst);
            Some(h.stop.clone())
        }

        /// Whether the session with `stop` still holds the slot.
        pub(in crate::native) fn holds(&self, stop: &Arc<AtomicBool>) -> bool {
            let holder = self.holder.lock().unwrap_or_else(|e| e.into_inner());
            holder.as_ref().is_some_and(|h| Arc::ptr_eq(&h.stop, stop))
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

    /// GBM buffers on the GPU a session on the box's compositor encodes on. A test has no GPU:
    /// its driver renders into memfds.
    #[cfg(not(test))]
    fn pool_kind() -> PoolKind {
        let gpu = pf_gpu::session::session_gpu(false);
        PoolKind::Gbm {
            node: gpu.map_or_else(|| "/dev/dri/renderD128".into(), |g| g.node().to_path_buf()),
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
        /// The stop flag the host's holder record keys this session by.
        stop: Arc<AtomicBool>,
        /// The session's media clock: the trailer's target time and the poses' sample time.
        clock: Arc<SessionClock>,
        spec: SessionSpec,
        source: Option<VrCapturer>,
        control: VrControl,
        /// The trailer of the frame the loop holds; `None` is a trailer with no pose.
        held: Option<FrameTrailer>,
        /// Submitted frames' trailers by the frame's stamp, which the encoder echoes on its AUs,
        /// oldest first.
        sent: VecDeque<(u64, Option<FrameTrailer>)>,
        /// An AU came back with a stamp no submitted frame has: warned once.
        unmatched: bool,
    }

    impl Drop for VrSession {
        /// The source drops first, which frees the driver's slot; only then does the holder
        /// record clear, so a reconnect that waits on it finds the slot free.
        fn drop(&mut self) {
            drop(self.source.take());
            let mut holder = self.host.holder.lock().unwrap_or_else(|e| e.into_inner());
            if holder
                .as_ref()
                .is_some_and(|h| Arc::ptr_eq(&h.stop, &self.stop))
            {
                *holder = None;
            }
        }
    }

    impl VrSession {
        /// What the datagram reader writes this session's poses with.
        pub(in crate::native) fn poses(&self) -> VrPoses {
            VrPoses {
                host: self.host.clone(),
                clock: self.clock.clone(),
                gate: PoseGate::default(),
            }
        }

        /// A pipeline on the source's first frame: the source opened at the handshake, then a
        /// new one each time the last one died. Waits up to [`RETURN_WITHIN`] for a driver to
        /// start it, in one-second slices that check `stopping`. A dead source was dropped
        /// first, which ended its session on the driver.
        pub(in crate::native::stream) fn start(
            &mut self,
            req: &BuildRequest,
            stopping: impl Fn() -> bool,
        ) -> Result<Pipeline> {
            let deadline = Instant::now() + RETURN_WITHIN;
            loop {
                let mut source = match self.source.take() {
                    Some(source) => source,
                    None => self.host.server.open(self.spec.clone())?,
                };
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

        /// The held frame, stamped `pts_ns`, was submitted. The driver's haptic pulses leave
        /// beside it.
        pub(in crate::native::stream) fn submitted(&mut self, pts_ns: u64, conn: &SessionLink) {
            if self.sent.len() == SENT_KEPT {
                self.sent.pop_front();
            }
            self.sent.push_back((pts_ns, self.held));
            for pulse in self.host.server.drain_haptics().iter().filter_map(pulse) {
                let _ = conn.send_datagram(pulse.encode().to_vec());
            }
        }

        /// End `au`, whose encoder echoed the stamp `pts_ns`, in its frame's trailer ([`seal`]).
        pub(in crate::native::stream) fn seal(&mut self, au: &mut Vec<u8>, pts_ns: u64) {
            if !seal(&mut self.sent, au, pts_ns) && !std::mem::replace(&mut self.unmatched, true) {
                tracing::warn!(
                    pts_ns,
                    "vr AU stamp of no submitted frame: the AU leaves with no pose"
                );
            }
        }
    }

    /// End `au` in the trailer `sent` holds for the frame stamped `pts_ns`, or in one that reads
    /// as no pose: zeros, whose mark and CRC fail. Every older entry leaves `sent`; the matched
    /// one stays for the frame's next AU. `false` when no entry has the stamp.
    fn seal(
        sent: &mut VecDeque<(u64, Option<FrameTrailer>)>,
        au: &mut Vec<u8>,
        pts_ns: u64,
    ) -> bool {
        let found = sent.iter().position(|(k, _)| *k == pts_ns);
        if let Some(i) = found {
            sent.drain(..i);
        }
        match found.and_then(|_| sent.front()).and_then(|(_, t)| *t) {
            Some(t) => append_trailer(au, &t),
            None => au.extend_from_slice(&[0; TRAILER_LEN]),
        }
        found.is_some()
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

    /// A driver haptic as the client's pulse; `None` for a device that is no hand.
    fn pulse(h: &Haptic) -> Option<HapticPulse> {
        let hand = match h.device {
            device::LEFT => Hand::Left,
            device::RIGHT => Hand::Right,
            _ => return None,
        };
        Some(HapticPulse {
            hand,
            frequency_hz: h.frequency_hz,
            amplitude: h.amplitude,
            duration_s: h.duration_s,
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

    /// A client's session-clock stamp in host `CLOCK_MONOTONIC` ns, held to [now − 1 s, now +
    /// 100 ms]. The stamp is the instant the pose describes, which a client's prediction puts up
    /// to about 25 ms ahead; one older than a second tells the driver nothing.
    fn wire_to_mono(clock: &SessionClock, wire_ns: u64) -> u64 {
        let mono_now = pf_vr::proto::monotonic_ns();
        let wire_now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
        shift(mono_now, wire_ns, wire_now).clamp(
            mono_now.saturating_sub(1_000_000_000),
            mono_now.saturating_add(LEAD_MAX_NS),
        )
    }

    /// How far a pose's stamp may lead the host's now: a client's prediction, with room.
    const LEAD_MAX_NS: u64 = 100_000_000;

    /// The client's poses into the pose plane, newest first: one per connection, on the thread
    /// that reads its datagrams.
    pub(in crate::native) struct VrPoses {
        host: Arc<VrHost>,
        clock: Arc<SessionClock>,
        gate: PoseGate,
    }

    impl VrPoses {
        /// Write `p` to the plane unless a newer pose was written. The head and the eyes always
        /// go in; the controllers only with `hands`, the session's gamepad grant.
        pub(in crate::native) fn take(&mut self, p: &Pose, hands: bool) {
            if self.gate.take(p.seq) {
                self.host.server.write_pose(&sample(p, &self.clock, hands));
            }
        }
    }

    /// A pose datagram as the plane holds it, its controllers only with `hands`. The fields
    /// match one for one; the sample time moves from the session clock to the host's
    /// monotonic clock.
    fn sample(p: &Pose, clock: &SessionClock, hands: bool) -> plane::PoseSample {
        use punktfunk_core::quic::v2::vr as wire;
        let body = |b: &wire::BodyPose| plane::BodyPose {
            position: b.position,
            orientation: b.orientation,
            linear_velocity: b.linear_velocity,
            angular_velocity: b.angular_velocity,
            tracking: b.tracking as u32,
        };
        let hand = |c: &wire::Controller| plane::Controller {
            pose: body(&c.pose),
            buttons: c.buttons,
            touches: c.touches,
            stick: c.stick,
            trigger: c.trigger,
            grip: c.grip,
            trigger_proximity: c.trigger_proximity,
            grip_proximity: c.grip_proximity,
            battery: c.battery.map_or(plane::BATTERY_UNKNOWN, u32::from),
            charging: u32::from(c.charging),
        };
        let eyes = |e: &wire::Eyes| {
            let mut out = plane::Eyes::default();
            for (i, eye) in e.0.iter().enumerate() {
                out.eyes[i] = plane::Eye {
                    gaze: eye.gaze.unwrap_or_default(),
                    openness: eye.openness.unwrap_or_default(),
                };
                out.valid |= u32::from(eye.gaze.is_some()) << i;
                out.valid |= u32::from(eye.openness.is_some()) << (i + 2);
            }
            out
        };
        let bit = |on: bool, b: u32| if on { b } else { 0 };
        let (left, right) = (
            p.left.as_ref().filter(|_| hands),
            p.right.as_ref().filter(|_| hands),
        );
        plane::PoseSample {
            sample_ns: wire_to_mono(clock, p.sample_ns),
            photon_latency_us: p.photon_latency_us,
            lens_distance_m: p.lens_distance_m,
            present: bit(p.head.is_some(), plane::present::HEAD)
                | bit(left.is_some(), plane::present::LEFT)
                | bit(right.is_some(), plane::present::RIGHT)
                | bit(p.eyes.is_some(), plane::present::EYES),
            reserved: 0,
            head: p.head.as_ref().map(body).unwrap_or_default(),
            left: left.map(hand).unwrap_or_default(),
            right: right.map(hand).unwrap_or_default(),
            eyes: p.eyes.as_ref().map(eyes).unwrap_or_default(),
        }
    }

    impl StreamState {
        /// The VR source died, most often with its driver: count the loss, end its session on
        /// the driver, then swap in a new source once a driver starts one ([`VrSession::start`]).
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
            let pipe = vr.start(&req, || life.stopping())?;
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
        use punktfunk_core::quic::v2::vr::{BodyPose, Controller, Eye, Eyes, Tracking};

        /// Bytes before the trailer in each of [`FrameNumbers`]' AUs.
        pub(in crate::native) const AU_LEN: usize = 32;

        /// The VR host this test process started.
        static STARTED: std::sync::Mutex<std::sync::Weak<VrHost>> =
            std::sync::Mutex::new(std::sync::Weak::new());

        pub(super) fn started(host: &Arc<VrHost>) {
            *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(host);
        }

        fn started_host() -> Option<Arc<VrHost>> {
            STARTED.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
        }

        /// Whether the VR host this test process started listens on its socket.
        pub(in crate::native) fn listening() -> bool {
            started_host().is_some()
        }

        /// Sessions this test process opened on its driver socket.
        pub(super) static OPENED: std::sync::atomic::AtomicU32 =
            std::sync::atomic::AtomicU32::new(0);

        pub(in crate::native) fn opened() -> u32 {
            OPENED.load(Ordering::Relaxed)
        }

        /// Whether the VR host this test process started holds a driver now.
        pub(in crate::native) fn driver_connected() -> bool {
            started_host().is_some_and(|h| h.server.driver_connected())
        }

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

        fn body(seed: f32) -> BodyPose {
            BodyPose {
                position: [seed, seed + 0.1, seed + 0.2],
                orientation: [seed + 0.3, seed + 0.4, seed + 0.5, seed + 0.6],
                linear_velocity: [seed + 0.7, seed + 0.8, seed + 0.9],
                angular_velocity: [seed + 1.0, seed + 1.1, seed + 1.2],
                tracking: Tracking::OutOfRange,
            }
        }

        fn hand(seed: f32, battery: Option<u8>) -> Controller {
            Controller {
                pose: body(seed),
                buttons: 0b101 << (seed as u32),
                touches: 0b11 << (seed as u32),
                stick: [seed + 0.01, seed + 0.02],
                trigger: seed + 0.03,
                grip: seed + 0.04,
                trigger_proximity: seed + 0.05,
                grip_proximity: seed + 0.06,
                battery,
                charging: battery.is_some(),
            }
        }

        /// Every field of a pose datagram lands in its own place in the plane's sample, and the
        /// sample time moves onto the host's monotonic clock.
        #[test]
        fn a_pose_lands_in_the_plane_field_for_field() {
            let clock = SessionClock::new();
            let at = clock.to_wire(punktfunk_core::quic::wall_clock_ns()) - 5_000_000;
            let pose = Pose {
                seq: 9,
                sample_ns: at,
                photon_latency_us: 17_000,
                lens_distance_m: 0.063,
                head: Some(body(1.0)),
                left: Some(hand(2.0, Some(40))),
                right: Some(hand(3.0, None)),
                eyes: Some(Eyes([
                    Eye {
                        gaze: Some([0.1, 0.2, -0.9]),
                        openness: None,
                    },
                    Eye {
                        gaze: None,
                        openness: Some(0.7),
                    },
                ])),
            };
            let s = sample(&pose, &clock, true);
            let ago = pf_vr::proto::monotonic_ns() - s.sample_ns;
            assert!((4_000_000..50_000_000).contains(&ago), "{ago} ns ago");
            assert_eq!((s.photon_latency_us, s.lens_distance_m), (17_000, 0.063));
            assert_eq!(s.present, 0b1111);
            let head = s.head;
            assert_eq!(head.position, [1.0, 1.1, 1.2]);
            assert_eq!(head.orientation, [1.3, 1.4, 1.5, 1.6]);
            assert_eq!(head.linear_velocity, [1.7, 1.8, 1.9]);
            assert_eq!(head.angular_velocity, [2.0, 2.1, 2.2]);
            assert_eq!(head.tracking, plane::tracking::OUT_OF_RANGE);
            let (l, r) = (s.left, s.right);
            assert_eq!(l.pose.position, [2.0, 2.1, 2.2]);
            assert_eq!((l.buttons, l.touches), (0b10100, 0b1100));
            assert_eq!(l.stick, [2.01, 2.02]);
            assert_eq!(
                [l.trigger, l.grip, l.trigger_proximity, l.grip_proximity],
                [2.03, 2.04, 2.05, 2.06]
            );
            assert_eq!((l.battery, l.charging), (40, 1));
            assert_eq!(r.pose.tracking, plane::tracking::OUT_OF_RANGE);
            assert_eq!(
                (r.buttons, r.battery, r.charging),
                (0b101000, plane::BATTERY_UNKNOWN, 0)
            );
            assert_eq!(s.eyes.eyes[0].gaze, [0.1, 0.2, -0.9]);
            assert_eq!(s.eyes.eyes[1].openness, 0.7);
            let valid = plane::eye_valid::LEFT_GAZE | plane::eye_valid::RIGHT_OPENNESS;
            assert_eq!(s.eyes.valid, valid);
            let bare = sample(&Pose::default(), &clock, true);
            assert_eq!(
                (bare.present, bare.head, bare.eyes.valid),
                (0, Default::default(), 0)
            );
        }

        /// A driver's target time lands on the session clock as far ahead as it was on the host's.
        #[test]
        fn a_target_time_keeps_its_lead_on_the_session_clock() {
            let clock = SessionClock::new();
            let lead = 22_000_000;
            let wire = mono_to_wire(&clock, pf_vr::proto::monotonic_ns() + lead);
            let now = clock.to_wire(punktfunk_core::quic::wall_clock_ns());
            assert!(
                wire.abs_diff(now + lead) < 50_000_000,
                "{wire} against {now}"
            );
        }

        /// A client's sample time lands on the host's clock where it is, held to [now − 1 s,
        /// now + 100 ms]: a predicted pose 20 ms ahead passes unchanged, one further ahead reads
        /// as 100 ms ahead, one older than a second as a second ago.
        #[test]
        fn a_sample_time_stays_within_its_window() {
            let clock = SessionClock::new();
            let now = || clock.to_wire(punktfunk_core::quic::wall_clock_ns());
            // Signed offset of the sample from the host's now, in ms: positive leads.
            let lead_ms = |wire: u64| {
                let at = wire_to_mono(&clock, wire) as i64;
                (at - pf_vr::proto::monotonic_ns() as i64) / 1_000_000
            };
            assert!((-50..=-4).contains(&lead_ms(now() - 5_000_000)), "5 ms ago");
            assert!(
                (10..=20).contains(&lead_ms(now() + 20_000_000)),
                "20 ms ahead"
            );
            for far in [3_000_000_000, u64::MAX / 2] {
                assert!((50..=100).contains(&lead_ms(now() + far)), "{far} ahead");
            }
            assert!(
                (-1_050..=-1_000).contains(&lead_ms(now() - 5_000_000_000)),
                "5 s ago"
            );
            assert!((-1_050..=-1_000).contains(&lead_ms(0)), "at the epoch");
        }

        /// The trailer of frame `n` in these tests.
        fn pose_of(n: u64) -> FrameTrailer {
            FrameTrailer {
                position: [n as f32, 0.0, 0.0],
                orientation: [1.0, 0.0, 0.0, 0.0],
                predicted_ns: 7,
                range: DynamicRange::Sdr,
            }
        }

        /// Each AU ends in the trailer of the frame whose stamp it echoes, and one whose frame
        /// had no pose, or whose stamp no frame has, ends in a trailer that reads as no pose.
        #[test]
        fn each_au_carries_its_own_frames_trailer() {
            use punktfunk_core::quic::v2::vr::split_trailer;
            let mut sent: VecDeque<(u64, Option<FrameTrailer>)> =
                [(10, Some(pose_of(1))), (11, None), (12, Some(pose_of(3)))].into();
            // Longer than a trailer: a missing one would leave the body's tail as the pose.
            let body = [5u8; 80];
            let mut seal = |pts_ns: u64| {
                let mut au = body.to_vec();
                let matched = super::seal(&mut sent, &mut au, pts_ns);
                let (rest, pose) = split_trailer(&au);
                assert_eq!(rest, &body[..], "frame {pts_ns}");
                (matched, pose)
            };
            assert_eq!(seal(12), (true, Some(pose_of(3))));
            assert_eq!(
                seal(12),
                (true, Some(pose_of(3))),
                "a second AU of one frame"
            );
            assert_eq!(seal(10), (false, None), "an older frame is gone");
            assert_eq!(seal(11), (false, None));
            assert_eq!(seal(99), (false, None));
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

        /// A pose numbered behind the last one written never reaches the plane.
        #[test]
        fn an_older_pose_never_overwrites_a_newer_one() {
            use pf_vr::proto::driver::DriverLink;
            use pf_vr::proto::msg::FormatModifier;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            let server = VrServer::bind(&path).expect("bind the vr socket");
            let link = DriverLink::connect(&path, &[FormatModifier::new(pf_vr::proto::XB24, 0)])
                .expect("a driver connects");
            let mut poses = VrPoses {
                host: host(server),
                clock: Arc::new(SessionClock::new()),
                gate: PoseGate::default(),
            };
            let at = |seq: u32, x: f32| Pose {
                seq,
                head: Some(BodyPose {
                    position: [x, 0.0, 0.0],
                    orientation: [1.0, 0.0, 0.0, 0.0],
                    ..Default::default()
                }),
                ..Default::default()
            };
            poses.take(&at(5, 5.0), true);
            poses.take(&at(4, 4.0), true);
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.head.position[0], 5.0);
        }

        /// Without the gamepad grant the head still moves, and the controllers stay out of the
        /// plane.
        #[test]
        fn a_pose_without_the_grant_moves_the_head_alone() {
            use pf_vr::proto::driver::DriverLink;
            use pf_vr::proto::msg::FormatModifier;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let path = dir.path().join("vr.sock");
            let server = VrServer::bind(&path).expect("bind the vr socket");
            let link = DriverLink::connect(&path, &[FormatModifier::new(pf_vr::proto::XB24, 0)])
                .expect("a driver connects");
            let mut poses = VrPoses {
                host: host(server),
                clock: Arc::new(SessionClock::new()),
                gate: PoseGate::default(),
            };
            let pose = Pose {
                seq: 1,
                head: Some(body(1.0)),
                left: Some(hand(2.0, None)),
                right: Some(hand(3.0, None)),
                ..Default::default()
            };
            poses.take(&pose, false);
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.head.position, [1.0, 1.1, 1.2]);
            assert_eq!(plane.present, plane::present::HEAD);
            assert_eq!((plane.left, plane.right), Default::default());
            poses.take(&Pose { seq: 2, ..pose }, true);
            let plane = link.pose_reader().read().expect("the plane holds a pose");
            assert_eq!(plane.left.pose.position, [2.0, 2.1, 2.2]);
            let both = plane::present::LEFT | plane::present::RIGHT;
            assert_eq!(plane.present, plane::present::HEAD | both);
        }

        fn host(server: VrServer) -> Arc<VrHost> {
            Arc::new(VrHost {
                server,
                holder: Mutex::default(),
            })
        }

        /// A VR session on a driver socket in `dir`, with no driver: its source waits.
        fn session(dir: &std::path::Path) -> VrSession {
            let host = host(VrServer::bind(&dir.join("vr.sock")).expect("bind the vr socket"));
            let spec = SessionSpec {
                headset: SessionStart {
                    session: 0,
                    eye_width: 64,
                    eye_height: 64,
                    refresh_mhz: 90_000,
                    flags: 0,
                    vsync_to_photons_ns: 0,
                    ipd_m: 0.064,
                    projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
                },
                fourcc: pf_vr::proto::XB24,
                pool: PoolKind::Memfd,
                depth: POOL_DEPTH,
                encoder_modifiers: None,
            };
            let source = host.server.open(spec.clone()).expect("a session opens");
            VrSession {
                host,
                stop: Arc::default(),
                clock: Arc::new(SessionClock::new()),
                spec,
                control: source.control(),
                source: Some(source),
                held: None,
                sent: VecDeque::new(),
                unmatched: false,
            }
        }

        /// An encoder whose AUs echo the stamp of the frame they encode: `per` AUs of 80 bytes
        /// a frame, each byte the frame's stamp, in two chunks when `chunked`. The frame stamped
        /// `swallow` gives none.
        #[derive(Default)]
        struct Echo {
            out: VecDeque<crate::encode::AuChunk>,
            per: usize,
            chunked: bool,
            swallow: Option<u64>,
        }

        impl Echo {
            fn au(&mut self, pts_ns: u64) {
                let chunk = |first: bool, last: bool, len: usize| crate::encode::AuChunk {
                    data: vec![pts_ns as u8; len],
                    pts_ns,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                    first,
                    last,
                };
                if self.chunked {
                    self.out
                        .extend([chunk(true, false, 40), chunk(false, true, 40)]);
                } else {
                    self.out.push_back(chunk(true, true, 80));
                }
            }
        }

        impl Encoder for Echo {
            fn submit(&mut self, frame: &crate::capture::CapturedFrame) -> Result<()> {
                if self.swallow != Some(frame.pts_ns) {
                    for _ in 0..self.per.max(1) {
                        self.au(frame.pts_ns);
                    }
                }
                Ok(())
            }

            fn poll(&mut self) -> Result<Option<EncodedFrame>> {
                Ok(self.out.pop_front().map(|c| EncodedFrame {
                    data: c.data,
                    pts_ns: c.pts_ns,
                    keyframe: true,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
            }

            fn supports_chunked_poll(&self) -> bool {
                self.chunked
            }

            fn poll_chunk(&mut self) -> Result<Option<crate::encode::AuChunk>> {
                Ok(self.out.pop_front())
            }

            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }

        /// The stream loop of a VR session over `enc`, fed the frames stamped `frames`, each
        /// with its own pose, then drained as a clean end does. What it sent, in order.
        fn stream(enc: Echo, frames: &[u64]) -> Vec<super::super::super::send::SendMsg> {
            use super::super::super::send::SendThread;
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut f = super::super::super::swap::tests::fake();
            let (tx, rx) = std::sync::mpsc::sync_channel(256);
            f.st.send = SendThread::new(Arc::new(tx), std::thread::spawn(|| {}));
            f.st.facts.streamed_wire = enc.chunked;
            f.st.live.enc = Box::new(enc);
            f.st.clock.inflight.clear();
            f.st.vr = Some(session(dir.path()));
            for &n in frames {
                f.st.live.frame.pts_ns = n;
                f.st.vr.as_mut().expect("the vr session").held = Some(pose_of(n));
                let tick = super::super::super::state::Tick {
                    t_cap: Instant::now(),
                    cap_us: 0,
                    repeat: false,
                    measure: false,
                };
                let _ = f.st.encode_and_send(tick);
            }
            f.st.drain();
            rx.try_iter().collect()
        }

        /// Every whole AU `msgs` holds, as the frame its bytes name and the pose its trailer
        /// carries.
        fn whole_aus(
            msgs: &[super::super::super::send::SendMsg],
        ) -> Vec<(u64, Option<FrameTrailer>)> {
            use super::super::super::send::SendMsg;
            msgs.iter()
                .filter_map(|m| match m {
                    SendMsg::Frame(f) => Some(&f.data),
                    _ => None,
                })
                .map(|data| {
                    let (body, pose) = punktfunk_core::quic::v2::vr::split_trailer(data);
                    assert_eq!(body.len(), 80, "an AU's body is whole");
                    (u64::from(body[0]), pose)
                })
                .collect()
        }

        /// An encoder that swallows a frame never moves a later frame onto a neighbour's pose.
        #[test]
        fn a_swallowed_frame_moves_no_pose() {
            let enc = Echo {
                swallow: Some(5),
                ..Echo::default()
            };
            let aus = whole_aus(&stream(enc, &[1, 2, 3, 4, 5, 6, 7, 8]));
            let frames: Vec<u64> = aus.iter().map(|(n, _)| *n).collect();
            assert_eq!(frames, [1, 2, 3, 4, 6, 7, 8]);
            for (n, pose) in aus {
                assert_eq!(pose, Some(pose_of(n)), "frame {n}");
            }
        }

        /// Both AUs of one submitted frame carry that frame's pose.
        #[test]
        fn every_au_of_one_frame_carries_its_pose() {
            let enc = Echo {
                per: 2,
                ..Echo::default()
            };
            let aus = whole_aus(&stream(enc, &[1, 2, 3, 4]));
            assert!(aus.iter().filter(|(n, _)| *n == 1).count() == 2, "{aus:?}");
            for (n, pose) in aus {
                assert_eq!(pose, Some(pose_of(n)), "frame {n}");
            }
        }

        /// A streamed AU's trailer rides its last chunk alone: the first chunk leaves as
        /// encoded, and the body is whole once the trailer is cut off.
        #[test]
        fn a_streamed_au_ends_its_last_chunk_in_the_trailer() {
            use super::super::super::send::SendMsg;
            let enc = Echo {
                chunked: true,
                ..Echo::default()
            };
            let msgs = stream(enc, &[1, 2, 3]);
            let chunks: Vec<_> = msgs
                .iter()
                .map(|m| match m {
                    SendMsg::Chunk(c) => c,
                    _ => panic!("a streamed AU leaves in chunks"),
                })
                .collect();
            assert_eq!(chunks.len(), 6);
            for pair in chunks.chunks(2) {
                let (first, last) = (pair[0], pair[1]);
                assert!(first.first && !first.last && last.last);
                let n = u64::from(first.data[0]);
                assert_eq!(first.data, vec![n as u8; 40], "the first chunk as encoded");
                let au = [&first.data[..], &last.data[..]].concat();
                let (body, pose) = punktfunk_core::quic::v2::vr::split_trailer(&au);
                assert_eq!((body, pose), (&[n as u8; 80][..], Some(pose_of(n))));
            }
        }

        /// The AUs a clean end drains carry their frames' poses too.
        #[test]
        fn a_drained_au_carries_its_pose() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut f = super::super::super::swap::tests::fake();
            let (tx, rx) = std::sync::mpsc::sync_channel(8);
            f.st.send =
                super::super::super::send::SendThread::new(Arc::new(tx), std::thread::spawn(|| {}));
            let mut enc = Echo::default();
            enc.au(9);
            f.st.live.enc = Box::new(enc);
            f.st.clock.inflight = [(0, 0)].into();
            let mut vr = session(dir.path());
            vr.held = Some(pose_of(9));
            vr.submitted(9, &f.st.facts.conn);
            f.st.vr = Some(vr);
            f.st.drain();
            let msgs: Vec<_> = rx.try_iter().collect();
            assert_eq!(whole_aus(&msgs), [(9, Some(pose_of(9)))]);
        }

        /// A reconnect from the session's own client stops it and waits for the slot; another
        /// client, or an anonymous one, stops nothing.
        #[test]
        fn only_the_holders_own_client_preempts_it() {
            let dir = tempfile::tempdir().expect("a runtime dir");
            let mut vr = session(dir.path());
            let (me, session_id) = (Some([7; 32]), [3; 16]);
            *vr.host.holder.lock().unwrap() = Some(VrHolder {
                identity: me,
                session: session_id,
                stop: vr.stop.clone(),
            });
            let host = vr.host.clone();
            assert!(host.preempt(Some([8; 32]), Some(session_id)).is_none());
            assert!(host.preempt(None, None).is_none());
            let stop = host.preempt(me, None).expect("its own client");
            assert!(stop.load(Ordering::SeqCst) && host.holds(&stop));
            drop(vr.source.take());
            assert!(
                host.holds(&stop),
                "the record outlives its source until the session drops"
            );
            drop(vr);
            assert!(!host.holds(&stop));
        }
    }
}

/// No VR driver off Linux: nothing here can be made.
#[cfg(not(target_os = "linux"))]
mod none {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    pub(crate) enum VrHost {}
    pub(in crate::native) enum VrSession {}
    pub(in crate::native) enum VrPoses {}

    impl VrHost {
        pub(in crate::native) fn start(_gate: bool) -> Option<Arc<VrHost>> {
            None
        }

        pub(in crate::native) fn open(
            self: &Arc<Self>,
            _headset: &punktfunk_core::quic::v2::vr::VrHeadset,
            _mode: punktfunk_core::Mode,
            _clock: &Arc<punktfunk_core::quic::v2::clock::SessionClock>,
            _holder: VrHolder,
        ) -> Option<(punktfunk_core::quic::v2::vr::VrAnswer, VrSession)> {
            match **self {}
        }

        pub(in crate::native) fn preempt(
            &self,
            _identity: Option<[u8; 32]>,
            _resume: Option<[u8; 16]>,
        ) -> Option<Arc<AtomicBool>> {
            match *self {}
        }

        pub(in crate::native) fn holds(&self, _stop: &Arc<AtomicBool>) -> bool {
            match *self {}
        }
    }

    impl VrSession {
        pub(in crate::native) fn poses(&self) -> VrPoses {
            match *self {}
        }

        pub(in crate::native::stream) fn start(
            &mut self,
            _req: &BuildRequest,
            _stopping: impl Fn() -> bool,
        ) -> anyhow::Result<Pipeline> {
            match *self {}
        }

        pub(in crate::native::stream) fn on_frame(&mut self, _pts_ns: u64) {
            match *self {}
        }

        pub(in crate::native::stream) fn submitted(
            &mut self,
            _pts_ns: u64,
            _conn: &crate::native::link::SessionLink,
        ) {
            match *self {}
        }

        pub(in crate::native::stream) fn seal(&mut self, _au: &mut Vec<u8>, _pts_ns: u64) {
            match *self {}
        }
    }

    impl VrPoses {
        pub(in crate::native) fn take(
            &mut self,
            _p: &punktfunk_core::quic::v2::vr::Pose,
            _hands: bool,
        ) {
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
