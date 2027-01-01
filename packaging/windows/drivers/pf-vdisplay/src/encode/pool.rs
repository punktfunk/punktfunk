//! The pool: three slots per monitor in the opened backend's input format, filled by the drain
//! worker's fused pass ([`Pool::offer`]) inside the acquire window and drained by the encode
//! thread. The monitor owns it, not the session: between sessions the newest frame keeps
//! landing in it, so a new `SET_ENCODE` on an idle desktop encodes the retained slot as its
//! first IDR and needs no compose. A pool built for another device epoch, size, framing or
//! format is replaced by the next session; nothing rebuilds in place. A surface no pool can
//! take is kept as the monitor's [`Seed`], which the next pool opens on — the compose at
//! swap-chain assign is a monitor's first picture, and it arrives before any `SET_ENCODE`.
//!
//! Which slot, which frame and whether a hold ended is [`Slots`], tested in `pf-driver-proto`;
//! each verb here asks it, then does the GPU pass or the event its answer names. A bypass pool
//! ([`wire::zero_copy`]) hands a session the acquired surface itself ([`DIRECT`]) while no
//! pointer is blended, and the drain worker holds its next acquire until the AU is out.
//!
//! [`Attached`] is the drain worker's cached view of the monitor's pool and session, re-read
//! only when `Monitor::encode_gen` moved, so the steady state takes no lock.

use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use pf_driver_proto::drain::Surface;
use pf_driver_proto::encode as wire;
use pf_driver_proto::encode::Framing;
use pf_driver_proto::encode::au::{AuHeader, ENCODER_WEDGED};
use pf_encode_session::drive::{FrameSource, Slot};
use pf_frame::CapturedFrame;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::Win32::System::Threading::{ResetEvent, SetEvent, WaitForSingleObject};
use windows62::Win32::Graphics::Direct3D11 as d3d;
use wire::slots::{DIRECT, Place, Slots};

pub use super::cadence::Acquired;
use super::cadence::Cadence;
use super::convert::{Fail, InputKind, Targets, bridge, source_format};
use super::section::EncodeSession;
use super::thread::qpc_now;
use crate::cursor_cell::CursorCell;
use crate::direct_3d_device::Direct3DDevice;
use crate::monitor::Monitor;
use crate::registry::lock;
use crate::worker::OwnedHandle;

/// Three slots: the encoder holds up to two in flight while the drain worker fills one.
pub const SLOTS: usize = 3;

/// How long the bypass drain worker holds its next acquire for the encoder. A wedged encoder
/// must cost the stream, never the head: 100 ms is twelve frame periods at 120 Hz, past any
/// real access unit, and the timeout drops the frame rather than starving the swap-chain.
const BYPASS_HOLD_MS: u32 = 100;

/// What [`Pool::offer`] did with a surface.
pub enum Offer {
    /// In a slot; the frame's source sequence, the new drop total when the slot was recycled
    /// from under a live consumer, and whether a pointer that shows later can be drawn on it.
    Taken(u64, Option<u64>, bool),
    /// The surface is the encoder's input; its source sequence. The caller owes the hold.
    Direct(u64),
    /// Counted; the new drop total.
    Dropped(u64),
    /// Not this pool's surface, nothing counted: what arrived against what the pool was built
    /// for, since a stuck session shows only this line.
    Refused {
        got: (u32, u32, u32),
        want: (u32, u32, u32),
    },
}

struct State {
    slots: Slots,
    targets: Targets,
    /// Bypass only: the acquired surface the encoder reads, set exactly while [`Slots`] holds.
    /// This reference is what keeps DWM's frame alive past the acquire's own.
    held: Option<d3d::ID3D11Texture2D>,
}

impl State {
    /// One GPU pass from `tex` into `slot`, keeping the clean plate when `plate`.
    fn pass(&mut self, tex: &ID3D11Texture2D, slot: usize, plate: bool) -> Result<(), Fail> {
        bridge::<d3d::ID3D11Texture2D>(tex).and_then(|src| self.targets.pass(&src, slot, plate))
    }
}

/// The newest composed frame no pool took: before the monitor's first `SET_ENCODE`, or while
/// its pool no longer fits the surface. The next pool opens on it ([`Pool::first_frame`]), so
/// a session's first IDR needs no compose. One texture, on the drain worker's device.
pub struct Seed(Mutex<Option<Kept>>);

struct Kept {
    epoch: u32,
    size: (u32, u32),
    format: DXGI_FORMAT,
    tex: ID3D11Texture2D,
}

impl Seed {
    pub fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Copy `tex` over the kept frame; a new device, size or format gets a new texture.
    fn keep(&self, device: &Direct3DDevice, tex: &ID3D11Texture2D) {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `tex` is the live acquired surface; `desc` is a valid local out-param.
        unsafe { tex.GetDesc(&mut desc) };
        let key = (device.epoch(), (desc.Width, desc.Height), desc.Format);
        let mut kept = lock(&self.0);
        if kept
            .as_ref()
            .is_none_or(|k| (k.epoch, k.size, k.format) != key)
        {
            let seed_desc = D3D11_TEXTURE2D_DESC {
                MipLevels: 1,
                ArraySize: 1,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                ..desc
            };
            let mut t = None;
            // SAFETY: `seed_desc` is a fully-initialized local; `t` a valid out-param.
            let made = unsafe {
                device
                    .device
                    .CreateTexture2D(&seed_desc, None, Some(&mut t))
            };
            *kept = made.ok().and(t).map(|tex| Kept {
                epoch: key.0,
                size: key.1,
                format: key.2,
                tex,
            });
        }
        if let Some(k) = kept.as_ref() {
            // SAFETY: same device, size and format; both textures are alive for the call.
            unsafe { device.device_context.CopyResource(&k.tex, tex) };
        }
    }

    /// The kept frame, handed over, if it was composed on `epoch` at `size` in `format`.
    fn take(&self, epoch: u32, size: (u32, u32), format: DXGI_FORMAT) -> Option<ID3D11Texture2D> {
        let mut kept = lock(&self.0);
        let fits = kept
            .as_ref()
            .is_some_and(|k| (k.epoch, k.size, k.format) == (epoch, size, format));
        fits.then(|| kept.take()).flatten().map(|k| k.tex)
    }
}

impl Drop for Seed {
    /// Free the kept frame with its monitor: the pooled device is idle by then, and D3D11
    /// frees a released texture only at a flush.
    fn drop(&mut self) {
        let Some(kept) = lock(&self.0).take() else {
            return;
        };
        // SAFETY: plain accessors on the live texture's own device.
        let ctx = unsafe { kept.tex.GetDevice().and_then(|d| d.GetImmediateContext()) };
        drop(kept);
        if let Ok(ctx) = ctx {
            // SAFETY: a single call on the pooled device's multithread-protected context.
            unsafe { ctx.Flush() };
        }
    }
}

/// One monitor's pool. See the module docs.
pub struct Pool {
    device_epoch: u32,
    /// The surfaces it takes (`source`) and what its targets encode of them.
    framing: Framing,
    kind: InputKind,
    /// The range the targets' video-engine converter writes.
    full_range: bool,
    source_format: DXGI_FORMAT,
    state: Mutex<State>,
    /// Auto-reset, signalled once per filled slot.
    event: OwnedHandle,
    /// The monitor's source sequence, advanced per frame handed to the pool.
    source_seq: Arc<AtomicU64>,
    /// The monitor's cursor: the blend decision at every pass, the shape at every frame.
    cursor: Arc<CursorCell>,
    bypass: bool,
    /// Bypass only: auto-reset, signalled when the encoder gives the held surface back.
    release_event: Option<OwnedHandle>,
    /// Auto-reset, signalled when a pointer shows over a stash that has no pointer-free copy:
    /// the drain worker, holding that surface, passes it to [`Self::retain`].
    ask_event: OwnedHandle,
}

impl Pool {
    /// Build the targets for `kind` on `device`: `framing`'s source surfaces in, its encode size
    /// out, converting at `full_range`. `bypass` is [`wire::zero_copy`], which a framing that
    /// scales never is.
    pub fn build(
        device: &Direct3DDevice,
        kind: InputKind,
        framing: Framing,
        full_range: bool,
        source_seq: Arc<AtomicU64>,
        cursor: Arc<CursorCell>,
        bypass: bool,
    ) -> Result<Arc<Self>, Fail> {
        let dev62: d3d::ID3D11Device = bridge(&device.device)?;
        let ctx62: d3d::ID3D11DeviceContext = bridge(&device.device_context)?;
        let targets = Targets::new(kind, &dev62, &ctx62, framing.encode, SLOTS, full_range)?
            .framed(&framing)?;
        let event = OwnedHandle::event(false).ok_or((-2, "event"))?;
        let ask_event = OwnedHandle::event(false).ok_or((-2, "event"))?;
        // Without a release event there is nothing to wait on, so the pool copies every frame.
        let release_event = bypass.then(|| OwnedHandle::event(false)).flatten();
        let bypass = release_event.is_some();
        let pool = Arc::new(Self {
            device_epoch: device.epoch(),
            framing,
            kind,
            full_range,
            source_format: DXGI_FORMAT(source_format(kind).0),
            state: Mutex::new(State {
                slots: Slots::new(SLOTS),
                targets,
                held: None,
            }),
            event,
            source_seq,
            cursor,
            bypass,
            release_event,
            ask_event,
        });
        // The cursor worker wakes this pool's encode thread when a blended pointer moves over a
        // desktop that composed nothing. `Weak`, so the cell never keeps a retired pool alive.
        pool.cursor.set_waker(Arc::downgrade(&pool));
        Ok(pool)
    }

    /// Whether the encoder reads the acquired surface where it can ([`wire::zero_copy`]).
    pub fn bypass(&self) -> bool {
        self.bypass
    }

    /// Whether a session opening `kind` for `framing` and `full_range` on `device`, with or
    /// without `bypass`, can reuse this pool — and with it the retained slot.
    pub fn matches(
        &self,
        device: &Direct3DDevice,
        kind: InputKind,
        framing: Framing,
        full_range: bool,
        bypass: bool,
    ) -> bool {
        self.device_epoch == device.epoch()
            && self.kind == kind
            && self.framing == framing
            && self.full_range == full_range
            && self.bypass == bypass
    }

    /// Why `tex` on `device` is not a surface this pool was built for, or `None` when it is:
    /// the one test every pass runs first, since a pass over another epoch, size or format is
    /// not valid D3D11 use.
    fn refusal(&self, device: &Direct3DDevice, tex: &ID3D11Texture2D) -> Option<Offer> {
        let (width, height) = self.framing.source;
        if device.epoch() != self.device_epoch {
            return Some(Offer::Refused {
                got: (0, 0, device.epoch()),
                want: (width, height, self.device_epoch),
            });
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `tex` is the live acquired surface; `desc` is a valid local out-param.
        unsafe { tex.GetDesc(&mut desc) };
        let got = (desc.Width, desc.Height, desc.Format.0 as u32);
        let want = (width, height, self.source_format.0 as u32);
        (got != want).then_some(Offer::Refused { got, want })
    }

    /// The monitor's next source sequence number.
    fn next_seq(&self) -> u64 {
        self.source_seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The drain worker's pass: the surface goes where [`Slots::offer`] says, then the event.
    /// The state lock is taken blocking: every holder releases it before it calls the encoder,
    /// and the pass serialises on the D3D11 runtime lock anyway. A bypass surface becomes the
    /// encoder's input only with no pointer blended: a blend needs an image of ours.
    pub fn offer(&self, device: &Direct3DDevice, tex: &ID3D11Texture2D, qpc: u64) -> Offer {
        if let Some(refused) = self.refusal(device, tex) {
            return refused;
        }
        let mut st = lock(&self.state);
        // Only a visible pointer needs a copy to be drawn on: a game under a captured mouse keeps
        // the bypass, or the converter without that copy. One that shows later asks for it.
        let blend = self.cursor.to_blend().is_some();
        // SAFETY: our own auto-reset event, alive as long as `self`. An ask up to here was for
        // the picture this one replaces.
        let _ = unsafe { ResetEvent(self.ask_event.as_raw()) };
        let (slot, recycled) = match st.slots.offer(|| self.bypass && !blend) {
            Place::Drop(n) => return Offer::Dropped(n),
            Place::Direct => {
                let Ok(src) = bridge::<d3d::ID3D11Texture2D>(tex) else {
                    return Offer::Dropped(st.slots.drop_one());
                };
                st.held = Some(src);
                // Whatever is signalled now belongs to a surface already given back.
                if let Some(ev) = &self.release_event {
                    // SAFETY: our own auto-reset event, alive as long as `self`.
                    let _ = unsafe { ResetEvent(ev.as_raw()) };
                }
                (DIRECT, None)
            }
            Place::Slot {
                slot,
                recycled_drop,
            } => {
                if st.pass(tex, slot, blend).is_err() {
                    return Offer::Dropped(st.slots.pass_failed(slot));
                }
                (slot, recycled_drop)
            }
        };
        let seq = self.next_seq();
        st.slots.queue(slot, qpc, seq);
        let drawable = slot != DIRECT && (!self.may_blend() || st.targets.plated(slot));
        drop(st);
        self.wake();
        if slot == DIRECT {
            return Offer::Direct(seq);
        }
        Offer::Taken(seq, recycled, drawable)
    }

    /// Whether this monitor's pointer is the pool's to draw, now or after a change of render
    /// model: a still picture then keeps a pointer-free copy.
    fn may_blend(&self) -> bool {
        self.cursor.blends() || self.cursor.armed()
    }

    /// The drain worker's pass of `tex`, the last surface it acquired, once the desktop went
    /// still or a pointer asked for it. A picture the encoder never took is sent from the still
    /// slot; any other becomes the stash, which is what a keyframe request or a pointer change
    /// re-encodes. `false`: no slot was free for it yet.
    pub fn retain(&self, device: &Direct3DDevice, tex: &ID3D11Texture2D) -> bool {
        if self.refusal(device, tex).is_some() {
            return true;
        }
        let mut st = lock(&self.state);
        let Some(slot) = st.slots.still_slot() else {
            return false;
        };
        if st.pass(tex, slot, self.may_blend()).is_err() {
            return true;
        }
        let seq = self.source_seq.load(Ordering::Relaxed);
        st.slots.retained(slot, seq);
        drop(st);
        // The surface was taken with no pointer showing, so one that shows now is in no frame.
        if self.cursor.to_blend().is_some() {
            self.cursor.mark_dirty();
        }
        self.wake();
        true
    }

    /// The frame a new session opens on, as its source sequence: the newest queued one, else
    /// the monitor's seed passed into the still slot. `None` when neither exists.
    pub fn first_frame(&self, seed: &Seed) -> Option<u64> {
        let mut st = lock(&self.state);
        if let Some(seq) = st.slots.newest_seq() {
            return Some(seq);
        }
        let tex = seed.take(self.device_epoch, self.framing.source, self.source_format)?;
        let slot = st.slots.still_slot()?;
        st.pass(&tex, slot, self.may_blend()).ok()?;
        let seq = self.next_seq();
        // QPC 0: the drive stamps it with now, not a present that predates the session.
        st.slots.queue(slot, 0, seq);
        Some(seq)
    }

    /// Every slot a departed encoder still held, freed — after a detach, whose encoder may be
    /// mid-read on the GPU; a torn first frame is the price of not waiting for it. A held
    /// surface goes back the same way, so a detach cannot leave the drain worker waiting.
    pub fn reclaim(&self) {
        self.settle(Slots::reclaim);
    }

    /// Run a [`Slots`] verb that may end the hold. If it did, the held surface goes under the
    /// lock, then the drain worker's wait ([`Self::wait_release`]) is released.
    fn settle(&self, verb: impl FnOnce(&mut Slots) -> bool) {
        let mut st = lock(&self.state);
        if !verb(&mut st.slots) {
            return;
        }
        st.held = None;
        drop(st);
        if let Some(ev) = &self.release_event {
            // SAFETY: our own auto-reset event, alive as long as `self`.
            let _ = unsafe { SetEvent(ev.as_raw()) };
        }
    }

    /// The drain worker's hold, after [`Offer::Direct`]: block until the encoder gave the
    /// surface back, so the next acquire never hands DWM one still being read. Past
    /// [`BYPASS_HOLD_MS`] the surface is taken back as a drop (the new total) and the head runs.
    pub fn wait_release(&self) -> Option<u64> {
        let ev = self.release_event.as_ref()?;
        // SAFETY: our own auto-reset event, alive as long as `self`.
        let waited = unsafe { WaitForSingleObject(ev.as_raw(), BYPASS_HOLD_MS) };
        if waited == WAIT_OBJECT_0 {
            return None;
        }
        let mut st = lock(&self.state);
        let dropped = st.slots.hold_timed_out()?;
        st.held = None;
        drop(st);
        dbglog!("[pf-vd] encode: bypass hold timed out ({BYPASS_HOLD_MS} ms) — frame dropped");
        Some(dropped)
    }

    /// Wake the encode thread: a slot filled, or a control op landed in its mailbox.
    pub fn wake(&self) {
        // SAFETY: our own event, alive as long as `self`.
        let _ = unsafe { SetEvent(self.event.as_raw()) };
    }
}

/// The pool as the shared session loop drives it.
impl FrameSource for Pool {
    fn set_live(&self, live: bool) {
        self.settle(|slots| slots.set_live(live));
    }

    fn take_within(&self, budget: usize) -> (Option<Slot>, u64) {
        let mut taken = (None, 0);
        self.settle(|slots| {
            let (frame, shed, ended) = slots.take_within(budget);
            taken = (frame, shed);
            ended
        });
        taken
    }

    /// The last blend is lifted off the stash first: `frame` re-draws a visible pointer, and one
    /// the client took back must not ride the keyframe. A slot with nothing to restore has no
    /// pointer in it, so only a visible one waits for [`Self::retain`].
    fn republish(&self) -> Option<Slot> {
        let mut st = lock(&self.state);
        let stash = st.slots.republish()?;
        let restored = st.targets.restore_under(stash.0);
        if self.cursor.to_blend().is_some() {
            restored.ok()?;
        }
        st.slots.hand_out(stash.0);
        Some(stash)
    }

    /// A peek that leaves the mark, so the drive loop can rate-limit to the refresh. A stash
    /// whose AU is still owed is not pending: the loop parks on that AU instead of a timer. Over
    /// a stash with no pointer-free copy the mark is spent on asking the drain worker for one, and
    /// [`Self::retain`] sets it again.
    fn cursor_pending(&self) -> bool {
        if !self.cursor.is_dirty() {
            return false;
        }
        let st = lock(&self.state);
        if !st.slots.wants_plate(|slot| st.targets.plated(slot)) {
            return st.slots.republish().is_some();
        }
        // Spent before the read: a pointer that shows between the two marks and wakes again.
        let _ = self.cursor.take_dirty();
        if self.cursor.to_blend().is_some() {
            // SAFETY: our own auto-reset event, alive as long as `self`.
            let _ = unsafe { SetEvent(self.ask_event.as_raw()) };
        }
        false
    }

    /// DWM composes nothing for a cursor move, so the move itself is the frame: the stash's
    /// clean plate is re-blended and the source counter advances, so it reads as progress.
    fn cursor_republish(&self) -> Option<Slot> {
        if !self.cursor.is_dirty() {
            return None;
        }
        let mut st = lock(&self.state);
        let spend_mark = || self.cursor.take_dirty();
        let slot = st.slots.cursor_republish_slot(spend_mark)?;
        // `cursor_pending` let no slot without a pointer-free copy through.
        st.targets.restore_under(slot).ok()?;
        st.slots.hand_out(slot);
        let seq = self.next_seq();
        // The one per-frame `dbglog!`: an idle desktop under a moving pointer fires this at the
        // cursor poll rate, which would swamp the host's drain ring and `host.log` with it.
        if crate::log::file_log_enabled() {
            dbglog!("[pf-vd] cursor: re-encode on pointer move (no compose) slot={slot} seq={seq}");
        }
        Some((slot, qpc_now(), seq))
    }

    fn cursor_changed(&self) {
        self.cursor.mark_dirty();
    }

    /// The pointer is blended in when the client draws none (the planar pair signals its fence
    /// here). [`DIRECT`] is the held surface itself: no image of ours to draw one on, which is
    /// why [`Pool::offer`] holds only with no pointer to blend.
    fn frame(&self, slot: usize, pts_ns: u64) -> Result<CapturedFrame, Fail> {
        let mut st = lock(&self.state);
        if slot == DIRECT {
            let src = st.held.clone().ok_or((-2, "bypass"))?;
            return Ok(st.targets.direct_frame(&src, pts_ns));
        }
        // A blend draws the pointer where it is now, so it spends the move mark first: a move
        // landing between the two is re-encoded once more, never drawn now and forgotten. A slot
        // nothing can be drawn on leaves the mark for `cursor_pending`.
        let cursor = st.targets.plated(slot).then(|| {
            let _ = self.cursor.take_dirty();
            self.cursor.to_blend()
        });
        st.targets.frame(slot, pts_ns, cursor.flatten())
    }

    fn release(&self, slot: usize) {
        self.settle(|slots| slots.release(slot));
    }

    fn event(&self) -> std::os::windows::io::RawHandle {
        self.event.as_raw().0
    }

    fn queued(&self) -> usize {
        lock(&self.state).slots.queued()
    }

    fn drop_one(&self) -> u64 {
        lock(&self.state).slots.drop_one()
    }
}

/// The drain worker's view of its monitor's pool and session (see the module docs).
pub struct Attached {
    pool: Option<Arc<Pool>>,
    session: Option<Arc<EncodeSession>>,
    /// Where a surface no pool takes waits for the next one.
    seed: Option<Arc<Seed>>,
    seen_gen: u32,
    cadence: Cadence,
    /// One line per worker, not one per seeded surface.
    warned_no_pool: AtomicBool,
}

impl Attached {
    pub fn new() -> Self {
        Self {
            pool: None,
            session: None,
            seed: None,
            seen_gen: u32::MAX,
            cadence: Cadence::new(),
            warned_no_pool: AtomicBool::new(false),
        }
    }

    /// Re-read the monitor's slots when its encode generation moved since the last pass. The
    /// seat placeholder keeps no seed: no `SET_ENCODE` names its owner, so nothing would take it.
    pub fn refresh(&mut self, monitor: &Monitor) {
        let generation = monitor.encode_gen.load(Ordering::Acquire);
        if generation == self.seen_gen {
            return;
        }
        self.seen_gen = generation;
        self.pool = monitor.pool();
        self.session = monitor.encode();
        self.seed =
            (monitor.owner != crate::monitor::SEAT_PLACEHOLDER_OWNER).then(|| monitor.seed());
        // Which pool this worker now fills, so it can be matched against the one the encode
        // thread drains: a worker filling a pool nobody drains starves the encoder silently.
        let (pool, session) = (self.pool.as_ref().map(Arc::as_ptr), self.session.is_some());
        dbglog!("[pf-vd] pool attach: gen {generation} -> pool {pool:?} session {session}");
    }

    /// An encode session is attached: its heartbeat has a reader.
    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// The hook, per acquired surface (see [`Pool::offer`]). With no pool, or one that cannot
    /// take the surface, it becomes the seed the next pool opens on. A seat placeholder keeps no
    /// seed. A refusal is logged once per session, and one over a replaced device also marks the
    /// encoder wedged. [`Surface::Lent`] means the encoder reads the surface itself, so the
    /// caller owes [`Self::wait_release`] before its next acquire.
    pub fn offer(
        &self,
        device: &Direct3DDevice,
        tex: &ID3D11Texture2D,
        display_qpc: u64,
    ) -> Surface {
        let Some(pool) = &self.pool else {
            if let Some(seed) = &self.seed {
                seed.keep(device, tex);
                if !self.warned_no_pool.swap(true, Ordering::AcqRel) {
                    dbglog!(
                        "[pf-vd] pool attach: no pool yet - keeping the newest surface as the seed"
                    );
                }
            }
            return Surface::Done;
        };
        match pool.offer(device, tex, display_qpc) {
            Offer::Dropped(n) => {
                self.stamp(offset_of!(AuHeader, dropped_total), Some(n));
                // A pool with no free slot means the encode thread is not releasing them. Rate
                // limited: this fires per frame once the encoder stops draining.
                if n == 1 || n % 512 == 0 {
                    dbglog!(
                        "[pf-vd] pool: no free slot - dropped {n} surfaces (encoder not draining)"
                    );
                }
                // The newest picture, in no slot: the still picture if the desktop stops here.
                return Surface::Kept;
            }
            Offer::Direct(seq) => {
                self.stamp(offset_of!(AuHeader, source_seq), Some(seq));
                return Surface::Lent;
            }
            Offer::Taken(seq, recycled, drawable) => {
                self.stamp(offset_of!(AuHeader, source_seq), Some(seq));
                self.stamp(offset_of!(AuHeader, dropped_total), recycled);
                if !drawable {
                    return Surface::Kept;
                }
            }
            Offer::Refused {
                got: (gw, gh, gf),
                want: (ww, wh, wf),
            } => {
                if let Some(seed) = &self.seed {
                    seed.keep(device, tex);
                }
                let Some(s) = &self.session else {
                    return Surface::Done;
                };
                let (epoch, pool_epoch) = (device.epoch(), pool.device_epoch);
                // Only the host's reset builds a pool on the new device, and this word asks for
                // it. Stored per surface: a last unit off the old device overwrites it. Another
                // size or format is the host's own change, and its `SET_ENCODE` is on the way.
                if epoch != pool_epoch {
                    s.section
                        .store_u32(offset_of!(AuHeader, encoder_state), ENCODER_WEDGED);
                }
                if !s.stale.swap(true, Ordering::AcqRel) {
                    dbglog!(
                        "[pf-vd] encode: pool cannot take the surface - got {gw}x{gh} fmt {gf}, pool wants {ww}x{wh} fmt {wf} (epoch {epoch} vs {pool_epoch}) - session stale until the next SET_ENCODE"
                    );
                }
            }
        }
        Surface::Done
    }

    /// Store `v` into the session's header at `at`; nothing without a session or a value.
    fn stamp(&self, at: usize, v: Option<u64>) {
        if let (Some(s), Some(v)) = (&self.session, v) {
            s.section.store_u64(at, v);
        }
    }

    /// Wait out the hold ([`Pool::wait_release`]) and time it for the cadence line. Called after
    /// `FinishedProcessingFrame` and before the next acquire, nowhere else.
    pub fn wait_release(&mut self) {
        if let Some(pool) = &self.pool {
            let from = qpc_now();
            let dropped = pool.wait_release();
            self.cadence.note_hold(qpc_now().saturating_sub(from));
            self.stamp(offset_of!(AuHeader, dropped_total), dropped);
        }
    }

    /// Keep `tex` as the pool's still picture ([`Pool::retain`]); `false` to try again later.
    pub fn retain(&self, device: &Direct3DDevice, tex: &ID3D11Texture2D) -> bool {
        (self.pool.as_ref()).is_none_or(|pool| pool.retain(device, tex))
    }

    /// How long without a new surface makes the held one the still picture, in ms, when the
    /// encoder never took it. The stream's rate limit gives a surface up only while frames come
    /// faster than the stream, so one and a half stream periods without another is no gap
    /// between two frames of motion, which would cost a copy.
    pub fn unsent_wait_ms(&self) -> Option<u32> {
        let (pool, session) = (self.pool.as_ref()?, self.session.as_ref()?);
        let unsent = lock(&pool.state).slots.unsent();
        unsent.then(|| 1500 / session.request.fps.max(1))
    }

    /// Signalled when the pool wants the held surface now, alive as long as this pool is.
    pub fn ask_event(&self) -> Option<HANDLE> {
        self.pool.as_ref().map(|pool| pool.ask_event.as_raw())
    }

    /// The drain heartbeat, stamped after `FinishedProcessingFrame` — never inside the window.
    pub fn note_drain(&self) {
        if let Some(s) = &self.session {
            s.section
                .store_u64(offset_of!(AuHeader, drain_heartbeat_qpc), qpc_now());
        }
    }

    /// The heartbeat plus one compose-cadence sample, both after `FinishedProcessingFrame`.
    /// The frame's display stamp is the OS present stamp of the frame just handed back, so the
    /// deltas are DWM's own cadence on this head — the instrument S6 and gate §5-4 are judged
    /// on, stamped identically whichever mode the pool runs.
    pub fn note_frame(&mut self, frame: &Acquired) {
        self.note_drain();
        let fps = self.session.as_ref().map_or(0, |s| s.request.fps);
        let bypass = self.pool.as_ref().is_some_and(|p| p.bypass());
        self.cadence.note(frame, fps, bypass);
    }
}

#[cfg(test)]
mod tests {
    use pf_driver_proto::cursor::{CursorShm, ShapeRgba};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    use super::*;

    const SIZE: (u32, u32) = (64, 64);

    /// The first adapter's device; WARP on a box with no GPU.
    fn device() -> Direct3DDevice {
        // SAFETY: plain factory and adapter queries, each checked.
        let desc = unsafe {
            CreateDXGIFactory1::<IDXGIFactory1>()
                .and_then(|f| f.EnumAdapters1(0))
                .and_then(|a| a.GetDesc1())
        };
        Direct3DDevice::init(desc.expect("a DXGI adapter").AdapterLuid).expect("a D3D11 device")
    }

    /// What DWM composes for an HDR desktop.
    fn surface(device: &Direct3DDevice) -> ID3D11Texture2D {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: SIZE.0,
            Height: SIZE.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT(source_format(InputKind::Rgb10).0),
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        desc.SampleDesc.Count = 1;
        let mut tex = None;
        // SAFETY: `desc` is a fully-initialized local and `tex` a valid out-param.
        unsafe { device.device.CreateTexture2D(&desc, None, Some(&mut tex)) }.expect("texture");
        tex.expect("texture")
    }

    /// A pool that draws a 2×2 pointer, and a closure that shows, moves or hides it.
    fn blending(device: &Direct3DDevice, bypass: bool) -> (Arc<Pool>, impl FnMut(i32, bool)) {
        let cell = Arc::new(CursorCell::default());
        cell.set_blend(true);
        let framing = Framing {
            source: SIZE,
            crop: [0, 0, SIZE.0, SIZE.1],
            encode: SIZE,
        };
        let seq = Arc::new(AtomicU64::new(0));
        let kind = InputKind::Rgb10;
        let pool = Pool::build(device, kind, framing, true, seq, cell.clone(), bypass);
        let Ok(pool) = pool else { panic!("a pool") };
        let mut image = None;
        let point = move |x, visible| {
            let mut hdr: CursorShm = bytemuck::Zeroable::zeroed();
            (hdr.x, hdr.shape_id) = (x, 1);
            let shape = ShapeRgba {
                rgba: vec![255; 16],
                invert: Vec::new(),
                w: 2,
                h: 2,
                hot_x: 0,
                hot_y: 0,
            };
            cell.publish(&mut image, &hdr, Some(shape), visible);
        };
        (pool, point)
    }

    /// Whether the pool asked the drain worker for the held surface since the last look.
    fn asked(pool: &Pool) -> bool {
        // SAFETY: the pool's own event, alive for the call.
        unsafe { WaitForSingleObject(pool.ask_event.as_raw(), 0) == WAIT_OBJECT_0 }
    }

    fn encode(pool: &Pool) -> usize {
        let (slot, ..) = pool.take_within(1).0.expect("a queued frame");
        assert!(pool.frame(slot, 0).is_ok());
        slot
    }

    /// A hidden pointer costs no copy, and one that then shows over a still desktop is drawn
    /// from the surface the drain worker held, at once and only once.
    #[test]
    fn a_pointer_that_shows_over_a_still_desktop_asks_for_its_copy() {
        let device = device();
        let (tex, (pool, mut point)) = (surface(&device), blending(&device, false));
        pool.set_live(true);
        point(10, false);
        let taken = pool.offer(&device, &tex, 1);
        assert!(matches!(taken, Offer::Taken(1, None, false)), "kept");
        let first = encode(&pool);
        assert!(!pool.cursor_pending() && !asked(&pool), "nothing shows");

        point(10, true);
        assert!(!pool.cursor_pending(), "nothing to draw it on yet");
        assert!(asked(&pool));
        assert!(pool.retain(&device, &tex));
        assert!(pool.cursor_pending());
        let (second, ..) = pool.cursor_republish().expect("the pointer's frame");
        assert_ne!(second, first, "the encoder may still read the first");
        assert!(pool.frame(second, 0).is_ok());
        assert!(!pool.cursor_pending() && !asked(&pool), "drawn once");

        // Every later move finds the copy.
        pool.release(first);
        pool.release(second);
        point(11, true);
        assert!(pool.cursor_pending() && !asked(&pool));
    }

    /// The same over a frame the encoder read in place: the pointer's frame needs no idle wait,
    /// and a copied frame follows while the pointer shows.
    #[test]
    fn a_pointer_that_shows_over_a_surface_read_in_place_asks_for_a_copy() {
        let device = device();
        let (tex, (pool, mut point)) = (surface(&device), blending(&device, true));
        pool.set_live(true);
        point(10, false);
        assert!(matches!(pool.offer(&device, &tex, 1), Offer::Direct(1)));
        assert_eq!(encode(&pool), DIRECT);
        pool.release(DIRECT);
        assert!(pool.wait_release().is_none(), "given back");

        point(10, true);
        assert!(!pool.cursor_pending() && asked(&pool));
        assert!(pool.retain(&device, &tex));
        assert!(pool.cursor_pending());
        let (slot, ..) = pool.cursor_republish().expect("the pointer's frame");
        assert!(slot != DIRECT && pool.frame(slot, 0).is_ok());
        let taken = pool.offer(&device, &tex, 2);
        assert!(matches!(taken, Offer::Taken(_, None, true)));
    }

    /// The second compose of one keystroke finds no credit, and the desktop then stands still:
    /// the still copy of that surface is the next frame, once.
    #[test]
    fn a_surface_given_up_before_a_still_desktop_is_sent() {
        let device = device();
        let (tex, (pool, mut point)) = (surface(&device), blending(&device, true));
        pool.set_live(true);
        point(10, false);
        assert!(matches!(pool.offer(&device, &tex, 1), Offer::Direct(1)));
        assert_eq!(encode(&pool), DIRECT);
        pool.release(DIRECT);
        assert!(pool.wait_release().is_none(), "given back");

        assert!(matches!(pool.offer(&device, &tex, 2), Offer::Direct(2)));
        assert_eq!(pool.take_within(0), (None, 1), "no credit");
        assert!(pool.wait_release().is_none(), "not held for credit");
        assert_eq!(pool.queued(), 0);
        assert!(pool.retain(&device, &tex));
        assert_eq!(pool.queued(), 1, "the drive waits for credit");
        let (slot, qpc, seq) = pool.take_within(1).0.expect("the last picture");
        assert!(slot != DIRECT && pool.frame(slot, 0).is_ok());
        assert_eq!((qpc, seq), (0, 2));
        pool.release(slot);
        assert!(
            pool.queued() == 0 && pool.republish().is_some(),
            "sent once"
        );
    }

    /// A pointer that shows after the pass and before the encode is in neither: it stays owed.
    #[test]
    fn a_pointer_that_shows_before_the_encode_is_not_lost() {
        let device = device();
        let (tex, (pool, mut point)) = (surface(&device), blending(&device, false));
        pool.set_live(true);
        point(10, false);
        pool.offer(&device, &tex, 1);
        point(10, true);
        assert!(!pool.cursor_pending() && !asked(&pool), "a frame is queued");
        encode(&pool);
        assert!(!pool.cursor_pending() && asked(&pool));
        // A frame composed meanwhile carries the pointer, so the ask is over.
        let taken = pool.offer(&device, &tex, 2);
        assert!(matches!(taken, Offer::Taken(2, None, true)), "copied");
        encode(&pool);
        assert!(!pool.cursor_pending() && !asked(&pool));
    }

    /// A key frame over a still desktop needs no copy while no pointer shows.
    #[test]
    fn a_hidden_pointer_never_holds_back_a_key_frame() {
        let device = device();
        let (tex, (pool, mut point)) = (surface(&device), blending(&device, false));
        pool.set_live(true);
        point(10, false);
        pool.offer(&device, &tex, 1);
        let slot = encode(&pool);
        pool.release(slot);
        assert_eq!(pool.republish().map(|f| f.0), Some(slot));
    }
}
