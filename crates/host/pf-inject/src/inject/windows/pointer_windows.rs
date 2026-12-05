//! Windows synthetic-pointer injection (`design/pen-tablet-input.md`): a `PT_PEN` device that
//! sessions take in turn, with the pen plane's full fidelity — pressure (Windows 0..1024),
//! polar tilt → tiltX/tiltY, barrel roll on `rotation` (0..359), barrel button, eraser
//! (`PEN_FLAG_INVERTED`/`ERASER`), hover — plus a `PT_TOUCH` device for wire touches
//! (`SendInput` touch is a no-op).
//!
//! Windows cancels a synthetic pointer interaction that is not refreshed (Apollo sees that
//! within about a second), so each device re-asserts the last frame every [`REFRESH_MS`]
//! while in range / held, and sleeps otherwise.
//! `CreateSyntheticPointerDevice` needs Win10 1809+; [`crate::pen_supported`] probes it until
//! one probe succeeds.
//!
//! [`crate::pointer_plan`] groups the pen's transitions into frames.

use crate::pointer_plan::{plan_batch, Edge, PenState};
use anyhow::{Context, Result};
use punktfunk_core::input::{InputEvent, InputKind};
use punktfunk_core::quic::{tilt_xy_deg, PenTransition, PEN_ANGLE_UNKNOWN};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, OpenInputDesktop, SetThreadDesktop, DESKTOP_ACCESS_FLAGS,
    DESKTOP_CONTROL_FLAGS, HDESK,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
    POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::Pointer::{
    InjectSyntheticPointerInput, POINTER_FLAGS, POINTER_FLAG_DOWN, POINTER_FLAG_FIRSTBUTTON,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_NEW, POINTER_FLAG_SECONDBUTTON,
    POINTER_FLAG_UP, POINTER_FLAG_UPDATE, POINTER_INFO, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PEN_FLAG_NONE, PEN_MASK_PRESSURE,
    PEN_MASK_ROTATION, PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN, PT_TOUCH, TOUCH_FLAG_NONE,
    TOUCH_MASK_NONE,
};

/// Re-inject cadence while state is held (in-range pen / touching contacts). Apollo uses
/// 50 ms; 40 ms stays under it.
const REFRESH_MS: u64 = 40;
const REFRESH: std::time::Duration = std::time::Duration::from_millis(REFRESH_MS);

/// `GENERIC_ALL` for the desktop open — the `windows` crate models desktop rights as their own
/// flag type and doesn't re-export the generic ones (same constant `sendinput.rs` uses).
const DESKTOP_GENERIC_ALL: u32 = 0x1000_0000;

/// This thread's binding to the input desktop, restored on drop.
///
/// `SendInput` binds a dedicated injector thread once. Here `inject_pen` /
/// `inject_touch_frame` run on the batch caller *and* the refresh threads; the
/// batch thread must not stay parked on a `Winlogon` desktop that vanishes when
/// the prompt dismisses. Scope the bind to the retry: `GetThreadDesktop` is
/// borrowed (never closed); only the `OpenInputDesktop` handle is closed after
/// the thread moves back off it.
struct InputDesktopBinding {
    previous: HDESK,
    input: HDESK,
}

impl InputDesktopBinding {
    fn bind() -> Option<Self> {
        // SAFETY: FFI calls taking by-value args only. `OpenInputDesktop` yields an owned `HDESK`
        // solely on `Ok`; it is either installed by `SetThreadDesktop` (then owned by this guard,
        // closed exactly once in `Drop`) or closed here on failure — closed once on every path,
        // never used after. `SetThreadDesktop` rebinds only the calling thread, which owns no
        // windows or hooks, so it cannot fail on that account.
        unsafe {
            let previous = GetThreadDesktop(GetCurrentThreadId()).ok()?;
            let input = OpenInputDesktop(
                DESKTOP_CONTROL_FLAGS(0),
                false,
                DESKTOP_ACCESS_FLAGS(DESKTOP_GENERIC_ALL),
            )
            .ok()?;
            if SetThreadDesktop(input).is_err() {
                let _ = CloseDesktop(input);
                return None;
            }
            Some(Self { previous, input })
        }
    }
}

impl Drop for InputDesktopBinding {
    fn drop(&mut self) {
        // SAFETY: `previous` is the borrowed desktop this thread started on, `input` the handle
        // this guard uniquely owns. The thread moves back FIRST, so the handle is not the thread's
        // desktop when closed — closed exactly once, never used after.
        unsafe {
            let _ = SetThreadDesktop(self.previous);
            let _ = CloseDesktop(self.input);
        }
    }
}

/// Inject one synthetic-pointer frame. A frame that fails is injected once more with this
/// thread on the input desktop, whatever the error: a UAC, lock or logon desktop refuses
/// injection from `WinSta0\Default`, and touch injection documents `ERROR_NOT_READY`, to be
/// retried, for a frame under 0.1 ms after the last. The device is not desktop-affine, so
/// rebinding the thread is enough; recreating it would drop held contacts and pen range.
fn inject_following_desktop(
    dev: &Device,
    frame: &[POINTER_TYPE_INFO],
) -> windows::core::Result<()> {
    // SAFETY: `dev` owns a live synthetic-pointer device for the borrow; the call only reads
    // `frame`. Best-effort, exactly as the direct call was.
    match unsafe { InjectSyntheticPointerInput(dev.0, frame) } {
        Ok(()) => Ok(()),
        Err(first) => {
            let Some(_binding) = InputDesktopBinding::bind() else {
                return Err(first);
            };
            // SAFETY: same live `dev`/`frame`, re-issued with this thread on the input desktop.
            unsafe { InjectSyntheticPointerInput(dev.0, frame) }
        }
    }
}

/// Windows pen pressure is 0..1024 (vs the wire's full-scale u16).
const WIN_PEN_PRESSURE_MAX: u32 = 1024;

/// Map a normalized [0,1] pair onto the STREAMED output's rect ([`crate::stream_target`]),
/// as a synthetic pointer's `ptPixelLocation`: counted from the virtual screen's top-left,
/// not the primary's origin. Both are the same until a monitor sits left of or above the
/// primary.
fn to_screen(screen: u8, x: f32, y: f32) -> POINT {
    let desktop = crate::stream_target::map_normalized(screen, x as f64, y as f64);
    let (px, py) = crate::stream_target::desktop_px_to_virtual_screen(desktop);
    POINT { x: px, y: py }
}

/// An owned `HSYNTHETICPOINTERDEVICE` (destroyed exactly once on drop).
struct Device(HSYNTHETICPOINTERDEVICE);

// SAFETY: the handle is a plain kernel object identifier with no thread affinity —
// `InjectSyntheticPointerInput`/`DestroySyntheticPointerDevice` are documented callable from
// any thread; ownership transfer/sharing does not alias memory.
unsafe impl Send for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the device this wrapper uniquely owns; destroyed once here.
        unsafe { DestroySyntheticPointerDevice(self.0) };
    }
}

/// Whether this process can create a synthetic pen device. The probe makes and destroys a real
/// `PT_PEN`, which apps see arrive and go, so a success holds for the process. A failure makes
/// no device, warns with its error, and is probed again at the next call.
pub fn synthetic_pen_available() -> bool {
    static AVAILABLE: AtomicBool = AtomicBool::new(false);
    if AVAILABLE.load(Ordering::Relaxed) {
        return true;
    }
    // SAFETY: FFI create with by-value args; on success the returned handle is destroyed
    // immediately by the `Device` wrapper, exactly once.
    match unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) } {
        Ok(h) => {
            drop(Device(h));
            AVAILABLE.store(true, Ordering::Relaxed);
            true
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                "synthetic pen device not created, so pen and touch are not offered"
            );
            false
        }
    }
}

impl PenState {
    /// The pointer flags of a frame carrying this state: `edge`, `NEW` if it brings the pointer
    /// in, `INRANGE` from the state. A pen in contact is the first button, or the second when
    /// the barrel was held at DOWN, as `POINTER_FLAGS` documents for a barrel-held pen.
    fn flags(&self, edge: Edge, is_new: bool) -> POINTER_FLAGS {
        let mut flags = match edge {
            Edge::Down => POINTER_FLAG_DOWN,
            Edge::Up => POINTER_FLAG_UP,
            Edge::Update => POINTER_FLAG_UPDATE,
        };
        if self.in_range {
            flags |= POINTER_FLAG_INRANGE;
        }
        if self.touching {
            let button = if self.second_button {
                POINTER_FLAG_SECONDBUTTON
            } else {
                POINTER_FLAG_FIRSTBUTTON
            };
            flags |= POINTER_FLAG_INCONTACT | button;
        }
        if is_new {
            flags |= POINTER_FLAG_NEW;
        }
        flags
    }
}

struct PenShared {
    dev: Device,
    state: PenState,
    /// First injection failure logs at WARN; repeats stay at trace.
    fail_warned: bool,
}

/// Pens whose session ended with the pen out of range, for the next session to take. Windows
/// names each new device by a rising instance number, and GTK apps such as GIMP key a pen's
/// settings on that name, so a new device per session reads as a new pen. Windows removes them
/// at process exit.
static IDLE_PENS: Mutex<Vec<Arc<Mutex<PenShared>>>> = Mutex::new(Vec::new());

/// A session's virtual pen (Linux uinput tablet sibling — same [`PenTransition`] API).
/// Wire barrel button 2 has no Windows equivalent (one barrel + eraser) and is ignored.
pub struct VirtualPen {
    shared: Arc<Mutex<PenShared>>,
    stop: Arc<AtomicBool>,
    refresher: Option<std::thread::JoinHandle<()>>,
}

impl VirtualPen {
    /// Takes the pen an earlier session returned, else creates one.
    pub fn create() -> Result<VirtualPen> {
        let idle = IDLE_PENS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let reused = idle.is_some();
        let shared = match idle {
            Some(shared) => shared,
            None => {
                // SAFETY: FFI create with by-value args; the handle's sole owner becomes `Device`.
                let dev =
                    unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) }
                        .context("CreateSyntheticPointerDevice(PT_PEN) — needs Windows 10 1809+")?;
                Arc::new(Mutex::new(PenShared {
                    dev: Device(dev),
                    state: PenState::default(),
                    fail_warned: false,
                }))
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        // Re-assert the last frame while in range so a still pen never hovers out. Out of range
        // the thread sleeps until a batch brings the pen in. It writes only after a full period,
        // never under 0.1 ms behind that batch's frame.
        let refresher = {
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("pf-pen-refresh".into())
                .spawn(move || loop {
                    let in_range = shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .state
                        .in_range;
                    let parked = std::time::Instant::now();
                    if in_range {
                        std::thread::park_timeout(REFRESH);
                    } else {
                        std::thread::park();
                    }
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    // A batch's wake can cut the timed wait short: that wake writes nothing.
                    if !in_range || parked.elapsed() < REFRESH {
                        continue;
                    }
                    let mut guard = shared.lock().unwrap_or_else(PoisonError::into_inner);
                    let PenShared {
                        dev,
                        state,
                        fail_warned,
                    } = &mut *guard;
                    if state.in_range {
                        let flags = state.flags(Edge::Update, false);
                        inject_pen(dev, fail_warned, state, flags);
                    }
                })
                .context("spawn pen refresh thread")?
        };
        tracing::info!(
            reused,
            "virtual pen created (Windows synthetic pointer, PT_PEN)"
        );
        Ok(VirtualPen {
            shared,
            stop,
            refresher: Some(refresher),
        })
    }

    /// Applies one batch of tracker transitions ([`plan_batch`]) under one lock, so the
    /// refresher never re-asserts a state half applied. A batch that brings the pen into range
    /// wakes the refresher.
    pub fn apply_batch(&mut self, transitions: &[PenTransition]) {
        let mut guard = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let PenShared {
            dev,
            state,
            fail_warned,
        } = &mut *guard;
        let entered = plan_batch(state, transitions, |st, edge, is_new| {
            inject_pen(dev, fail_warned, st, st.flags(edge, is_new))
        });
        if entered && let Some(h) = &self.refresher {
            h.thread().unpark();
        }
    }
}

impl Drop for VirtualPen {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.refresher.take() {
            h.thread().unpark();
            let _ = h.join();
        }
        // The session's pen sink lifts the pen first. A pen out of range whose last frame landed
        // goes back for the next session; any other dies with `shared`.
        let mut guard = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.state.in_range || guard.fail_warned {
            return;
        }
        guard.state = PenState::default();
        drop(guard);
        IDLE_PENS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&self.shared));
    }
}

/// Builds and injects one pen frame with `flags` from `st`, tilt from [`tilt_xy_deg`]. The
/// first failure warns; repeats stay at trace until a frame lands.
fn inject_pen(dev: &Device, fail_warned: &mut bool, st: &PenState, flags: POINTER_FLAGS) {
    let mut pen_flags = PEN_FLAG_NONE;
    if st.barrel {
        pen_flags |= PEN_FLAG_BARREL;
    }
    if st.eraser {
        pen_flags |= PEN_FLAG_INVERTED;
        if st.touching {
            pen_flags |= PEN_FLAG_ERASER;
        }
    }
    let mut pen_mask = PEN_MASK_PRESSURE;
    // Contact needs a nonzero pressure to ink; hover reports 0 (Windows convention).
    let pressure = if st.touching {
        ((st.pressure as u32 * WIN_PEN_PRESSURE_MAX) / u16::MAX as u32).max(1)
    } else {
        0
    };
    let (mut tilt_x, mut tilt_y) = (0i32, 0i32);
    if let Some((x, y)) = tilt_xy_deg(st.tilt_deg, st.azimuth_deg) {
        (tilt_x, tilt_y) = (x.round() as i32, y.round() as i32);
        pen_mask |= PEN_MASK_TILT_X | PEN_MASK_TILT_Y;
    }
    let mut rotation = 0u32;
    if st.roll_deg != PEN_ANGLE_UNKNOWN {
        rotation = (st.roll_deg % 360) as u32;
        pen_mask |= PEN_MASK_ROTATION;
    }
    let pt = to_screen(0, st.x, st.y);
    let info = POINTER_TYPE_INFO {
        r#type: PT_PEN,
        Anonymous: POINTER_TYPE_INFO_0 {
            penInfo: POINTER_PEN_INFO {
                pointerInfo: POINTER_INFO {
                    pointerType: PT_PEN,
                    pointerId: 0,
                    pointerFlags: flags,
                    ptPixelLocation: pt,
                    ptPixelLocationRaw: pt,
                    ..Default::default()
                },
                penFlags: pen_flags,
                penMask: pen_mask,
                pressure,
                rotation,
                tiltX: tilt_x,
                tiltY: tilt_y,
            },
        },
    };
    // Best-effort like every injector write — a transient failure (desktop switch) is healed
    // by the next refresh tick re-asserting state.
    if let Err(e) = inject_following_desktop(dev, &[info]) {
        if !*fail_warned {
            *fail_warned = true;
            tracing::warn!(
                error = %e,
                flags = format!("{:#x}", flags.0),
                pen_flags = format!("{pen_flags:#x}"),
                pen_mask = format!("{pen_mask:#x}"),
                pressure,
                rotation,
                tilt_x,
                tilt_y,
                x = pt.x,
                y = pt.y,
                "pen inject failed"
            );
        } else {
            tracing::trace!(error = %e, "pen inject failed (transient)");
        }
    } else {
        *fail_warned = false;
    }
}

/// One live wire-touch contact. `slot` is the SMALL, DENSE pointer id handed to Windows —
/// synthetic-pointer injection rejects arbitrary large ids, and clients (Moonlight's
/// `pointerId` especially) send exactly those, so wire ids compact into the lowest free slot
/// for the contact's lifetime.
#[derive(Clone, Copy)]
struct Contact {
    id: u32,
    slot: u32,
    x: f32,
    y: f32,
    /// The screen of the session the finger is on ([`InputEvent::screen`]).
    screen: u8,
}

fn free_slot(contacts: &[Contact]) -> u32 {
    let mut slot = 0u32;
    while contacts.iter().any(|c| c.slot == slot) {
        slot += 1;
    }
    slot
}

/// Most simultaneous touch contacts: the `maxCount` the device is created with.
const MAX_CONTACTS: usize = 10;

struct TouchShared {
    dev: Device,
    contacts: Vec<Contact>,
    /// First injection failure logs at WARN; repeats stay at trace.
    fail_warned: bool,
}

/// `PT_TOUCH` for wire `TouchDown/Move/Up` — `SendInput` touch is a no-op. Contacts
/// keyed by wire finger id; every frame re-injects the FULL active set, and a refresh
/// thread re-asserts held contacts before Windows cancels them and sleeps while none is held.
pub struct SyntheticTouch {
    shared: Arc<Mutex<TouchShared>>,
    stop: Arc<AtomicBool>,
    refresher: Option<std::thread::JoinHandle<()>>,
}

impl SyntheticTouch {
    pub fn create() -> Result<SyntheticTouch> {
        // SAFETY: FFI create with by-value args; the handle's sole owner becomes `Device`.
        let dev = unsafe {
            CreateSyntheticPointerDevice(PT_TOUCH, MAX_CONTACTS as u32, POINTER_FEEDBACK_DEFAULT)
        }
        .context("CreateSyntheticPointerDevice(PT_TOUCH) — needs Windows 10 1809+")?;
        let shared = Arc::new(Mutex::new(TouchShared {
            dev: Device(dev),
            contacts: Vec::new(),
            fail_warned: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let refresher = {
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("pf-touch-refresh".into())
                // Writes only after a full period, as the pen's refresher does.
                .spawn(move || loop {
                    let held = !shared.lock().unwrap().contacts.is_empty();
                    let parked = std::time::Instant::now();
                    if held {
                        std::thread::park_timeout(REFRESH);
                    } else {
                        std::thread::park();
                    }
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if !held || parked.elapsed() < REFRESH {
                        continue;
                    }
                    let s = &mut *shared.lock().unwrap();
                    if !s.contacts.is_empty() {
                        inject_touch_frame(s, None);
                    }
                })
                .context("spawn touch refresh thread")?
        };
        tracing::info!("virtual touchscreen created (Windows synthetic pointer, PT_TOUCH)");
        Ok(SyntheticTouch {
            shared,
            stop,
            refresher: Some(refresher),
        })
    }

    /// Apply one wire touch event (`code` = finger id, pixel x/y against the
    /// `flags = (w << 16) | h` reference extent, exactly like `MouseMoveAbs`). A first contact
    /// wakes the refresher.
    pub fn apply(&mut self, ev: &InputEvent) {
        let (w, h) = ((ev.flags >> 16) as f32, (ev.flags & 0xFFFF) as f32);
        if (w < 1.0 || h < 1.0) && ev.kind != InputKind::TouchUp {
            return; // the documented zero-extent drop, as for MouseMoveAbs
        }
        let (x, y) = (ev.x as f32 / w.max(1.0), ev.y as f32 / h.max(1.0));
        let s = &mut *self.shared.lock().unwrap();
        let was_empty = s.contacts.is_empty();
        match ev.kind {
            InputKind::TouchDown => {
                match s.contacts.iter().position(|c| c.id == ev.code) {
                    Some(i) => {
                        (s.contacts[i].x, s.contacts[i].y, s.contacts[i].screen) =
                            (x, y, ev.screen())
                    }
                    None if s.contacts.len() < MAX_CONTACTS => {
                        let slot = free_slot(&s.contacts);
                        s.contacts.push(Contact {
                            id: ev.code,
                            slot,
                            x,
                            y,
                            screen: ev.screen(),
                        })
                    }
                    None => return, // beyond the platform max — drop, never evict a live finger
                }
                inject_touch_frame(s, Some((ev.code, POINTER_FLAG_DOWN)));
            }
            InputKind::TouchMove => {
                match s.contacts.iter().position(|c| c.id == ev.code) {
                    Some(i) => {
                        (s.contacts[i].x, s.contacts[i].y, s.contacts[i].screen) =
                            (x, y, ev.screen());
                        inject_touch_frame(s, None);
                    }
                    // A move for an unknown id (its DOWN was dropped/lost): synthesize the
                    // contact so the stroke self-heals, like the pen plane does.
                    None if s.contacts.len() < MAX_CONTACTS => {
                        let slot = free_slot(&s.contacts);
                        s.contacts.push(Contact {
                            id: ev.code,
                            slot,
                            x,
                            y,
                            screen: ev.screen(),
                        });
                        inject_touch_frame(s, Some((ev.code, POINTER_FLAG_DOWN)));
                    }
                    None => {}
                }
            }
            InputKind::TouchUp => {
                let Some(idx) = s.contacts.iter().position(|c| c.id == ev.code) else {
                    return;
                };
                // The UP frame still carries the lifting contact (with UP flags), then it
                // leaves the active set.
                inject_touch_frame(s, Some((ev.code, POINTER_FLAG_UP)));
                s.contacts.remove(idx);
            }
            _ => {}
        }
        if was_empty
            && !s.contacts.is_empty()
            && let Some(refresher) = &self.refresher
        {
            refresher.thread().unpark();
        }
    }
}

impl Drop for SyntheticTouch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.refresher.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

/// Inject the full active-contact frame; `edge` marks one contact's DOWN/UP transition (by
/// WIRE id — everyone else is a held UPDATE). Windows sees the compacted `slot` ids only.
fn inject_touch_frame(sh: &mut TouchShared, edge: Option<(u32, POINTER_FLAGS)>) {
    let contacts = &sh.contacts;
    if contacts.is_empty() {
        return;
    }
    let mut frame: Vec<POINTER_TYPE_INFO> = Vec::with_capacity(contacts.len());
    for c in contacts {
        let mut flags = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE;
        if let Some((id, e)) = edge {
            if id == c.id {
                if e == POINTER_FLAG_DOWN {
                    flags = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN;
                } else if e == POINTER_FLAG_UP {
                    flags = POINTER_FLAG_UP; // contact + range end together
                }
            }
        }
        let pt = to_screen(c.screen, c.x, c.y);
        frame.push(POINTER_TYPE_INFO {
            r#type: PT_TOUCH,
            Anonymous: POINTER_TYPE_INFO_0 {
                touchInfo: POINTER_TOUCH_INFO {
                    pointerInfo: POINTER_INFO {
                        pointerType: PT_TOUCH,
                        pointerId: c.slot,
                        pointerFlags: flags,
                        ptPixelLocation: pt,
                        ptPixelLocationRaw: pt,
                        ..Default::default()
                    },
                    touchFlags: TOUCH_FLAG_NONE,
                    touchMask: TOUCH_MASK_NONE,
                    ..Default::default()
                },
            },
        });
    }
    // Best-effort — a transient failure heals on the next event/refresh re-assertion.
    if let Err(e) = inject_following_desktop(&sh.dev, &frame) {
        if !sh.fail_warned {
            sh.fail_warned = true;
            tracing::warn!(error = %e, contacts = frame.len(), "touch inject failed");
        } else {
            tracing::trace!(error = %e, "touch inject failed (transient)");
        }
    } else {
        sh.fail_warned = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session that ends out of range hands its device to the next one; a pen left in range
    /// is not reused. One test, because the pool is shared across the process.
    #[test]
    #[ignore = "needs an interactive desktop (CreateSyntheticPointerDevice)"]
    fn a_finished_sessions_pen_is_the_next_sessions_pen() {
        let first = VirtualPen::create().expect("create");
        let kept = Arc::clone(&first.shared);
        drop(first);
        let second = VirtualPen::create().expect("create");
        assert!(Arc::ptr_eq(&kept, &second.shared), "the idle pen is taken");
        second.shared.lock().unwrap().state.in_range = true;
        let held = Arc::clone(&second.shared);
        drop(second);
        let third = VirtualPen::create().expect("create");
        assert!(
            !Arc::ptr_eq(&held, &third.shared),
            "a pen left in range is not reused"
        );
    }
}
