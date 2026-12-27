//! [`VrCapturer`]: a VR session as the stream loop's source, and [`VrControl`], the session's
//! handle beside it.
//!
//! Frames arrive through a one-deep mailbox: a newer frame drops an older one the loop never
//! took, which hands its buffer back to the driver. The loop paces on arrivals ([`Feed`]). A
//! frame's render pose and target time stay out of [`CapturedFrame`]: the session looks them up
//! by the frame's `pts_ns` through [`VrControl::frame`], which a repeat keeps.

use crate::server::{self, Hub, Session, State};
use anyhow::{anyhow, bail, Result};
use pf_capture::{Capturer, ColourFacts, Feed, FirstFrame, Paced, PoolUse};
use pf_frame::{CapturedFrame, PixelFormat};
use pf_vr_proto::pose::Pose;
use pf_vr_proto::shape::Shape;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

/// How long a first frame may take: SteamVR starting, the driver connecting, its first frame.
const FIRST_FRAME: Duration = Duration::from_secs(30);

/// What the driver said about one delivered frame, keyed by the frame's `pts_ns`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VrFrameMeta {
    pub pts_ns: u64,
    /// The driver's frame counter.
    pub frame: u64,
    /// The head pose the game rendered for.
    pub pose: Pose,
    /// When the frame is meant to be seen, host `CLOCK_MONOTONIC` ns.
    pub target_ns: u64,
    /// A [`pf_vr_proto::msg::range`] code.
    pub range: u32,
    /// An HDR game runs ([`pf_vr_proto::msg::FrameReady::hdr_game`]).
    pub hdr_game: bool,
    /// SteamVR's dashboard, a [`pf_vr_proto::msg::dashboard`] code.
    pub dashboard: u16,
    /// The process of the VR game that draws, 0 for none
    /// ([`pf_vr_proto::msg::FrameReady::vr_pid`]).
    pub vr_pid: u32,
    pub generation: u32,
    /// How the driver squeezed the frame. Neither number is over the session's strongest shape.
    pub shape: Shape,
}

/// The source of one VR session. Dropping it ends the session on the driver.
pub struct VrCapturer {
    hub: Arc<Hub>,
    id: u32,
}

/// The session's handle beside its capturer, which the stream loop owns.
#[derive(Clone)]
pub struct VrControl {
    hub: Arc<Hub>,
    id: u32,
}

impl VrControl {
    /// The pose and target time of the frame stamped `pts_ns`, while it is among the newest 64.
    pub fn frame(&self, pts_ns: u64) -> Option<VrFrameMeta> {
        let mut st = self.hub.lock();
        let s = st.session_mut(self.id)?;
        s.log.iter().rev().find(|m| m.pts_ns == pts_ns).copied()
    }

    /// Lend the driver a new pool in `fourcc`, a new generation: what an 8-bit to 10-bit switch
    /// needs. Readies for the old pool are dropped from now on. On an error the old pool stays and
    /// keeps delivering.
    pub fn replace_pool(&self, fourcc: u32) -> Result<()> {
        if fourcc != pf_vr_proto::XB24 && fourcc != pf_vr_proto::XB30 {
            bail!("vr pool fourcc {fourcc:#010x} is neither XB24 nor XB30");
        }
        let mut st = self.hub.lock();
        let s = st
            .session_mut(self.id)
            .ok_or_else(|| anyhow!("the vr session ended"))?;
        if let Some(why) = &s.ended {
            bail!("{why}");
        }
        server::lend(&mut st, fourcc)
    }

    /// The loop holds another frame than the one it took last, in `format`:
    /// [`Capturer::colour`] describes the one it holds.
    pub fn holds(&self, format: PixelFormat) {
        if let Some(s) = self.hub.lock().session_mut(self.id) {
            s.holds = Some(format);
        }
    }

    /// Whether the session's source can still deliver: [`Capturer::is_alive`].
    pub fn is_alive(&self) -> bool {
        dead(&mut self.hub.lock(), self.id).is_none()
    }
}

/// Why the source of session `id` can't deliver, if it can't.
fn dead(st: &mut State, id: u32) -> Option<String> {
    let Some(s) = st.session_mut(id) else {
        return Some("the vr session ended".into());
    };
    if let Some(why) = &s.ended {
        return Some(why.clone());
    }
    s.rebuild
        .load(Ordering::Relaxed)
        .then(|| "an encoder refused the vr frames".into())
}

impl VrCapturer {
    pub(crate) fn new(hub: Arc<Hub>, id: u32) -> Self {
        VrCapturer { hub, id }
    }

    pub fn control(&self) -> VrControl {
        VrControl {
            hub: self.hub.clone(),
            id: self.id,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.hub.lock()
    }

    fn nudge(&self, encoded: bool) -> Arc<dyn Fn() + Send + Sync> {
        let (hub, id) = (self.hub.clone(), self.id);
        Arc::new(move || {
            if let Some(s) = hub.lock().session_mut(id) {
                if encoded {
                    s.encoded = true;
                } else {
                    s.poked = true;
                }
            }
            hub.cond.notify_all();
        })
    }
}

impl Capturer for VrCapturer {
    fn next_frame(&mut self, budget: FirstFrame) -> Result<CapturedFrame> {
        let budget = match budget {
            FirstFrame::Default => FIRST_FRAME,
            FirstFrame::Within(b) | FirstFrame::Provisional(b) => b,
        };
        let deadline = Instant::now() + budget;
        let mut st = self.lock();
        loop {
            if let Some(why) = dead(&mut st, self.id) {
                bail!("{why}");
            }
            if let Some(f) = st.session_mut(self.id).and_then(Session::take_frame) {
                return Ok(f);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                bail!(
                    "no frame from the vr driver within {}s",
                    budget.as_secs_f32()
                );
            };
            st = self
                .hub
                .cond
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn try_latest(&mut self) -> Result<Option<CapturedFrame>> {
        let mut st = self.lock();
        if let Some(why) = dead(&mut st, self.id) {
            bail!("{why}");
        }
        Ok(st.session_mut(self.id).and_then(Session::take_frame))
    }

    fn is_alive(&self) -> bool {
        dead(&mut self.lock(), self.id).is_none()
    }

    fn colour(&self) -> ColourFacts {
        // The pool only takes PQ in XB30 and SDR in XB24 (`on_ready`), so the format says which.
        let pq = self
            .lock()
            .session_mut(self.id)
            .is_some_and(|s| match s.holds {
                Some(format) => format == PixelFormat::X2Bgr10,
                None => s.fourcc() == pf_vr_proto::XB30,
            });
        ColourFacts {
            hdr_meta: pq.then(pf_frame::hdr::generic_hdr10),
            sdr_fp16: false,
        }
    }

    fn feed(&mut self) -> Option<&mut dyn Feed> {
        Some(self)
    }
}

impl Feed for VrCapturer {
    fn wait_arrival(&mut self, deadline: Instant) {
        self.wait_paced(Instant::now(), deadline);
    }

    /// A nudge ends the wait at once. Otherwise a frame or a dead session ends it once
    /// `not_before` passed, and `deadline` ends it regardless.
    fn wait_paced(&mut self, not_before: Instant, deadline: Instant) -> Paced {
        let mut st = self.lock();
        loop {
            let dead = dead(&mut st, self.id).is_some();
            let Some(s) = st.session_mut(self.id) else {
                return Paced::Due;
            };
            if std::mem::take(&mut s.encoded) {
                return Paced::Encoded;
            }
            if std::mem::take(&mut s.poked) {
                return Paced::Poked;
            }
            let now = Instant::now();
            let until = if now < not_before {
                not_before
            } else if dead || s.mailbox.is_some() {
                return Paced::Due;
            } else {
                deadline
            };
            let Some(left) = until.checked_duration_since(now) else {
                return Paced::Due;
            };
            st = self
                .hub
                .cond
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn arrival_poke(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        Some(self.nudge(false))
    }

    fn au_wake(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        Some(self.nudge(true))
    }

    /// Inactive, the driver's frames go straight back to it.
    fn set_active(&mut self, active: bool) {
        if let Some(s) = self.lock().session_mut(self.id) {
            s.active = active;
            if !active {
                s.mailbox = None;
            }
        }
    }

    fn pool_use(&self) -> Option<PoolUse> {
        let pool = self.lock().session_mut(self.id)?.pool.clone()?;
        Some(PoolUse {
            depth: pool.record.count,
            withheld_peak: pool.take_peak(),
        })
    }
}

impl Drop for VrCapturer {
    fn drop(&mut self) {
        server::end(&self.hub, self.id);
    }
}
