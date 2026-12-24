//! macOS displays through CoreGraphics: the online heads a mirror streams, and [`OwnScreen`],
//! a session's own screen. That is a virtual display at the client's mode where this macOS
//! has one (`macos_virtual`, a private API behind a presence check), else a mirror of the main
//! display. A virtual display of ours lists as `managed`.
//!
//! A head's connector is its `CGDirectDisplayID` in decimal: what a pin names and what capture
//! opens. Geometry follows [`PhysicalMonitor`]: origin in global points, size in the current
//! mode's pixels, `scale` the ratio between them.
//!
//! Topology uses the public display configuration, scoped to this process
//! (`kCGConfigureForAppOnly`), so macOS takes it back if the host dies. `extend` leaves the
//! arrangement as macOS made it. `primary` moves the virtual display to the origin, the main
//! display's place, shifting every display by the same offset. `exclusive` makes every other
//! lit head a mirror of the virtual display, since no public call turns a panel off: those
//! panels show the stream's picture. Only the first live virtual display arranges; the rest
//! extend. Teardown puts the arrangement back before it removes the display.
//!
//! After its first display configuration, a process sees a display made later only while an
//! AppKit loop runs on its main thread; `punktfunk-host` runs one.

use crate::backend::{VirtualDisplay, VirtualOutput};
use crate::macos_sizes::{Size, Sizes};
use crate::macos_virtual::{Display, Spec};
use crate::monitors::PhysicalMonitor;
use crate::policy::Topology;
use crate::{Compositor, Mode};
use anyhow::{bail, Context, Result};
use objc2_core_foundation::{
    kCFBooleanTrue, CFBoolean, CFDictionary, CFRetained, CFString, CGRect,
};
use objc2_core_graphics::{
    kCGDisplayShowDuplicateLowResolutionModes, kCGNullDirectDisplay, CGBeginDisplayConfiguration,
    CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration,
    CGConfigureDisplayMirrorOfDisplay, CGConfigureDisplayOrigin, CGConfigureDisplayWithDisplayMode,
    CGConfigureOption, CGDisplayBounds, CGDisplayConfigRef, CGDisplayCopyAllDisplayModes,
    CGDisplayCopyDisplayMode, CGDisplayIsActive, CGDisplayIsAsleep, CGDisplayIsBuiltin,
    CGDisplayMirrorsDisplay, CGDisplayMode, CGDisplayModelNumber, CGDisplayPixelsHigh,
    CGDisplayPixelsWide, CGDisplayVendorNumber, CGError, CGGetActiveDisplayList,
    CGGetOnlineDisplayList, CGMainDisplayID,
};
use objc2_io_kit::{
    kIOMainPortDefault, kIOReturnSuccess, IOObjectRelease, IOPMAssertionDeclareUserActivity,
    IOPMAssertionID, IOPMUserActiveType, IORegistryEntryCreateCFProperty,
    IOServiceGetMatchingService, IOServiceMatching,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// More heads than a Mac drives.
const MAX_DISPLAYS: usize = 32;
/// Vendor and product a virtual display of ours carries. `0x7fff` spells no EDID maker, so no
/// real panel reads as ours.
const VENDOR: u32 = 0x7fff;
const PRODUCT: u32 = 0x5046;
/// How long macOS gets to bring a display online or take it away.
const SETTLE: Duration = Duration::from_secs(3);
/// How long a closed panel gets to leave. macOS 27.2 took one away 720 ms after a virtual
/// display came up.
const CLAMSHELL_SETTLE: Duration = Duration::from_secs(1);
/// How long a released display may stay listed before [`Screen::retire`] unpins it. An
/// unconfigured one goes in about 100 ms.
const UNPINNED: Duration = Duration::from_millis(500);

/// Every online display, sorted by `(x, y, connector)`. One asleep or mirroring another is
/// listed disabled: it shows nothing of its own to capture.
pub(crate) fn list_monitors() -> Result<Vec<PhysicalMonitor>> {
    let main = CGMainDisplayID();
    let mut heads: Vec<_> = online()?.into_iter().map(|id| read(id, main)).collect();
    heads.sort_by(|a, b| (a.x, a.y, &a.connector).cmp(&(b.x, b.y, &b.connector)));
    Ok(heads)
}

/// The main display's connector: what a session mirrors where it gets no display of its own.
pub fn main_display() -> String {
    CGMainDisplayID().to_string()
}

/// Whether a session's own screen is a virtual display here: this macOS has the classes.
pub fn creates_displays() -> bool {
    crate::macos_virtual::available()
}

/// Whether a session's own screen can be HDR: a virtual display needs an HDR mode. Without
/// virtual displays the screen is a mirror, which [`display_hdr`] answers.
pub fn hdr_displays() -> bool {
    !creates_displays() || crate::macos_virtual::hdr_modes()
}

/// Whether display `connector` has HDR headroom now: an HDR panel with HDR on, or an HDR
/// virtual display. AppKit answers on the main thread: a process whose main thread runs no
/// loop reads `false` after [`MAIN_ANSWER`].
pub fn display_hdr(connector: &str) -> bool {
    let Ok(id) = connector.parse::<u32>() else {
        return false;
    };
    let (answer, heard) = std::sync::mpsc::channel();
    dispatch2::DispatchQueue::main().exec_async(move || {
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            return;
        };
        let number = objc2_foundation::ns_string!("NSScreenNumber");
        let hdr = objc2_app_kit::NSScreen::screens(mtm).iter().any(|screen| {
            let named = screen.deviceDescription().objectForKey(number);
            let named = named.and_then(|n| n.downcast::<objc2_foundation::NSNumber>().ok());
            named.is_some_and(|n| n.unsignedIntValue() == id)
                && screen.maximumPotentialExtendedDynamicRangeColorComponentValue() > 1.0
        });
        let _ = answer.send(hdr);
    });
    heard.recv_timeout(MAIN_ANSWER).unwrap_or(false)
}

/// How long [`display_hdr`] waits for the main thread: a loop that runs answers in under a
/// millisecond.
const MAIN_ANSWER: Duration = Duration::from_millis(250);

fn online() -> Result<Vec<u32>> {
    list(|max, ids, count| {
        // SAFETY: `ids` has room for `max` entries and `count` is a live local; the call
        // keeps neither pointer.
        unsafe { CGGetOnlineDisplayList(max, ids, count) }
    })
}

fn active() -> Result<Vec<u32>> {
    list(|max, ids, count| {
        // SAFETY: as in `online`.
        unsafe { CGGetActiveDisplayList(max, ids, count) }
    })
}

/// Whether the laptop lid is closed. Desktops have no clamshell property.
fn clamshell_closed() -> bool {
    // SAFETY: the name is a static C string.
    let Some(matching) = (unsafe { IOServiceMatching(c"IOPMrootDomain".as_ptr()) }) else {
        return false;
    };
    let matching = CFRetained::from(&*matching);
    // SAFETY: the matching dictionary is retained for the call, which consumes that reference.
    let service = unsafe { IOServiceGetMatchingService(kIOMainPortDefault, Some(matching)) };
    if service == 0 {
        return false;
    }
    let key = CFString::from_static_str("AppleClamshellState");
    // SAFETY: service is retained until the property is copied with the default allocator.
    let property = unsafe { IORegistryEntryCreateCFProperty(service, Some(&key), None, 0) };
    IOObjectRelease(service);
    property
        .and_then(|value| value.downcast::<CFBoolean>().ok())
        .is_some_and(|value| value.value())
}

fn list(call: impl FnOnce(u32, *mut u32, &mut u32) -> CGError) -> Result<Vec<u32>> {
    let mut ids = [0u32; MAX_DISPLAYS];
    let mut count = 0u32;
    let err = call(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count);
    if err != CGError::Success {
        bail!("list displays: CGError {}", err.0);
    }
    Ok(ids[..(count as usize).min(MAX_DISPLAYS)].to_vec())
}

fn read(id: u32, main: u32) -> PhysicalMonitor {
    let origin = CGDisplayBounds(id).origin;
    let mode = CGDisplayCopyDisplayMode(id);
    // Without the AppKit loop, a process reads no mode for a display that came online after its
    // first display read. Its size still reads, as points.
    let (pixels, points_wide) = match mode.as_deref() {
        Some(m) => (
            (
                CGDisplayMode::pixel_width(Some(m)),
                CGDisplayMode::pixel_height(Some(m)),
            ),
            CGDisplayMode::width(Some(m)),
        ),
        None => (
            (CGDisplayPixelsWide(id), CGDisplayPixelsHigh(id)),
            CGDisplayPixelsWide(id),
        ),
    };
    let mut head = head(
        id,
        (origin.x, origin.y),
        pixels,
        points_wide,
        CGDisplayMode::refresh_rate(mode.as_deref()),
        id == main,
        CGDisplayIsActive(id),
    );
    head.managed = CGDisplayVendorNumber(id) == VENDOR && CGDisplayModelNumber(id) == PRODUCT;
    head
}

/// One head from its CoreGraphics reads. A display with no mode reads zero pixels and scale 1;
/// a panel that reports no rate reads 0 mHz.
fn head(
    id: u32,
    origin: (f64, f64),
    pixels: (usize, usize),
    points_wide: usize,
    refresh_hz: f64,
    primary: bool,
    enabled: bool,
) -> PhysicalMonitor {
    let connector = id.to_string();
    PhysicalMonitor {
        description: connector.clone(),
        connector,
        width: pixels.0 as u32,
        height: pixels.1 as u32,
        refresh_mhz: (refresh_hz * 1000.0).round() as u32,
        x: origin.0 as i32,
        y: origin.1 as i32,
        scale: if points_wide > 0 {
            pixels.0 as f64 / points_wide as f64
        } else {
            1.0
        },
        primary,
        enabled,
        extent: None,
        managed: false,
    }
}

/// A session's own screen: a virtual display at the asked mode. A rebuild at the same mode keeps
/// the display it made; another mode changes it in place, or replaces it when the display
/// refuses the mode. A `join` session shares the oldest live one. A display that can't be made
/// falls back to a mirror of another display ([`mirror_instead`]), framed at the asked size;
/// with none, the session fails. A sleeping display is woken before a new display is made,
/// never for a kept one.
#[derive(Default)]
pub(crate) struct OwnScreen {
    topology: Option<Topology>,
    client: Option<[u8; 32]>,
    slot: Option<u32>,
    join: bool,
    hdr: bool,
    live: Weak<Screen>,
}

impl VirtualDisplay for OwnScreen {
    fn kind(&self) -> crate::DisplayKind {
        crate::DisplayKind::Own(crate::Compositor::MacOs)
    }

    fn set_hdr(&mut self, on: bool) {
        self.hdr = on;
    }

    fn hdr(&self) -> bool {
        self.hdr
    }

    fn set_client_identity(&mut self, fingerprint: Option<[u8; 32]>) {
        self.client = fingerprint;
    }

    fn set_topology(&mut self, topology: Option<Topology>) {
        self.topology = topology;
    }

    fn topology(&self) -> Option<Topology> {
        self.topology
    }

    fn last_identity_slot(&self) -> Option<u32> {
        self.slot
    }

    fn set_join_live(&mut self, on: bool) {
        self.join = on;
    }

    fn join_live(&self) -> bool {
        self.join
    }

    fn create(&mut self, asked: &crate::Screen) -> Result<VirtualOutput> {
        let mode = asked.mode();
        let made = (mode.width, mode.height);
        let live_screen = self.live.upgrade();
        if let Some(screen) = &live_screen {
            screen.remember();
        }
        let sizes = sizes(asked);
        if let Some(screen) = live_screen {
            let want = (mode.width, mode.height, mode.refresh_hz);
            // An SDR display takes no HDR mode, nor the reverse: that one is made again.
            let same_range = screen.hdr() == (self.hdr && crate::macos_virtual::hdr_modes());
            if let Some(l) = (live().into_iter()).find(|l| l.entry == screen.entry && same_range) {
                if l.mode == want {
                    return Ok(output(screen, l.id, made, mode.millihz()));
                }
                let start = Instant::now();
                match screen.change(asked, sizes.clone().in_place()) {
                    Ok(()) => {
                        tracing::info!(
                            display_id = l.id,
                            mode = ?want,
                            ms = start.elapsed().as_millis() as u64,
                            "virtual display changed mode in place"
                        );
                        return Ok(output(screen, l.id, made, mode.millihz()));
                    }
                    Err(e) => tracing::info!(
                        mode = ?want,
                        error = %format!("{e:#}"),
                        "making the virtual display again at the new mode"
                    ),
                }
            }
            // macOS refuses a second display with the same identity: the old one goes first.
            screen.retire();
        }
        if self.join
            && let Some((screen, l)) =
                (live().into_iter()).find_map(|l| Some((l.screen.upgrade()?, l)))
        {
            tracing::info!(display_id = l.id, "sharing the live virtual display");
            let made = (l.mode.0, l.mode.1);
            return Ok(output(screen, l.id, made, l.mode.2.saturating_mul(1000)));
        }
        clear_leftovers();
        wake_displays();
        match self.make(asked, sizes) {
            Ok(out) => Ok(out),
            Err(e) => {
                let Some(head) = list_monitors().ok().and_then(|h| mirror_instead(&h)) else {
                    return Err(e.context("no display to mirror in place of the virtual display"));
                };
                tracing::warn!(
                    error = %format!("{e:#}"),
                    display = %head,
                    "virtual display not created: mirroring another display instead"
                );
                let mut mirror = crate::mirror::MirrorDisplay::new(Compositor::MacOs, head)?;
                mirror.set_client_identity(self.client);
                let mut out = mirror.create(asked)?;
                // ScreenCaptureKit fits the display into the asked size, as a virtual display
                // would have delivered it.
                if let Some((_, _, hz)) = out.preferred_mode {
                    out.preferred_mode = Some((mode.width, mode.height, hz));
                }
                Ok(out)
            }
        }
    }
}

impl OwnScreen {
    /// Make a display for the client's picture that offers `sizes`, or its own size alone where
    /// macOS brings none of them up. Once it is live, arrange the displays around a client's
    /// screen ([`arrange_live`]).
    fn make(&mut self, asked: &crate::Screen, mut sizes: Sizes) -> Result<VirtualOutput> {
        let (mode, picture) = (asked.mode(), asked.glass().picture);
        let (width, height) = (mode.width, mode.height);
        self.slot = crate::identity::resolve_slot(
            self.client,
            (width, height),
            crate::policy::Identity::Shared,
        );
        let taken: Vec<u32> = live().iter().map(|l| l.serial).collect();
        let extend = starts_extended(mode, picture);
        let serial = serial(self.slot, mode, self.hdr, extend, &taken);
        let display = Display::create(&Spec {
            name: "Punktfunk",
            width,
            height,
            refresh_hz: f64::from(mode.millihz()) / 1000.0,
            vendor: VENDOR,
            product: PRODUCT,
            serial,
            hdr: self.hdr,
            picture,
            sizes: &sizes,
            extend,
        })?;
        let id = display.id();
        if let Err(e) = come_online(id, &mut sizes) {
            if sizes.others.is_empty() {
                return Err(e);
            }
            tracing::warn!(
                display_id = id,
                error = %format!("{e:#}"),
                "virtual display not up with its sizes: offering its own alone"
            );
            sizes = Sizes::one((width, height), asked.backing());
            display.apply(&sizes, f64::from(mode.millihz()) / 1000.0)?;
            come_online(id, &mut sizes)?;
        }
        let topology = crate::resolve_topology(crate::create_topology(self.topology, self.client));
        let restore = if live().is_empty() {
            arrange(topology, id)
        } else {
            tracing::info!(
                display_id = id,
                ?topology,
                "another virtual display arranged the desktop: this one extends"
            );
            None
        };
        let hdr = display.hdr();
        let offer = (asked.clone(), sizes);
        let screen = Screen::new(display, restore, offer, (self.client, self.slot), serial);
        let label = format!("{width}x{height}@{}", mode.refresh_hz);
        tracing::info!(display_id = id, mode = %label, ?topology, hdr, "virtual display created");
        crate::emit_display_event(crate::DisplayEvent::Created {
            backend: self.name().into(),
            width,
            height,
            refresh_hz: mode.refresh_hz,
        });
        self.live = Arc::downgrade(&screen);
        if self.client.is_some() {
            arrange_live(Some(screen.entry));
        }
        Ok(output(screen, id, (width, height), mode.millihz()))
    }
}

/// The sizes a display for `asked` offers, starting at the scale remembered for its device.
fn sizes(asked: &crate::Screen) -> Sizes {
    let made = (asked.mode().width, asked.mode().height);
    if !crate::macos_virtual::offers_sizes() {
        return Sizes::one(made, 1);
    }
    let backing = asked.backing();
    let scale = asked.scale(&crate::screen::Live::new(made, None));
    Sizes::offered(made, backing, scale.unwrap_or(f64::from(backing)))
}

/// The size display `id` is at now.
fn size(id: u32) -> Size {
    let head = read(id, 0);
    let points = |px: u32| (f64::from(px) / head.scale).round() as u32;
    Size {
        pixels: (head.width, head.height),
        points: (points(head.width), points(head.height)),
    }
}

/// Wait for a new display `id` to come up at its preferred size, then put it at its first one.
fn come_online(id: u32, sizes: &mut Sizes) -> Result<()> {
    settle(SETTLE, "come online", || {
        CGDisplayIsActive(id) && size(id) == sizes.preferred
    })
    .with_context(|| {
        let (now, want, active) = (size(id), sizes.preferred, CGDisplayIsActive(id));
        let listed = online().unwrap_or_default();
        format!("display {id} reads {now:?}, not {want:?}, active={active} listed={listed:?}")
    })?;
    start(id, sizes);
    Ok(())
}

/// Put display `id` at the size it starts at, as System Settings would. One that refuses starts
/// at the preferred size, which streams the same picture at another scale.
fn start(id: u32, sizes: &mut Sizes) {
    let want = sizes.start;
    if want == sizes.preferred {
        return;
    }
    let put = || -> Result<()> {
        let mode = listed_mode(id, want).context("macOS does not list it")?;
        configure(|cfg| {
            // SAFETY: `cfg` is the open configuration `configure` passes in, and the mode is
            // one this display lists.
            check(unsafe { CGConfigureDisplayWithDisplayMode(cfg, id, Some(&mode), None) })
        })?;
        settle(SETTLE, "take the size", || size(id) == want)
    };
    if let Err(e) = put() {
        let error = format!("{e:#}");
        tracing::warn!(display_id = id, ?want, %error, "virtual display not put at its size");
        sizes.start = sizes.preferred;
    }
}

/// The mode of `size` display `id` lists. macOS lists a sharp one only to a caller that asks
/// for duplicates.
fn listed_mode(id: u32, size: Size) -> Option<CFRetained<CGDisplayMode>> {
    // SAFETY: both are immutable constants, defined before any code runs.
    let (all, yes) = unsafe { (kCGDisplayShowDuplicateLowResolutionModes, kCFBooleanTrue) };
    let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[all], &[yes?]);
    // SAFETY: the options map a CFString to a CFBoolean, as the call documents.
    let modes = unsafe { CGDisplayCopyAllDisplayModes(id, Some(options.as_opaque())) }?;
    // SAFETY: the call answers an array of CGDisplayMode.
    let modes = unsafe { modes.cast_unchecked::<CGDisplayMode>() };
    let is = |m: &CGDisplayMode| {
        let pixels = (
            CGDisplayMode::pixel_width(Some(m)),
            CGDisplayMode::pixel_height(Some(m)),
        );
        let points = (
            CGDisplayMode::width(Some(m)),
            CGDisplayMode::height(Some(m)),
        );
        let same = |a: (usize, usize), b: (u32, u32)| a == (b.0 as usize, b.1 as usize);
        same(pixels, size.pixels) && same(points, size.points)
    };
    modes.iter().find(|m| is(m))
}

/// The output streaming display `id` for a picture of `made` pixels, at the rate it reads back,
/// else `asked_mhz`, the rate it was set to. The display may be drawn larger or smaller than
/// `made`: capture scales it. Its generation is the live entry, the row [`snapshot`] lists it
/// under.
fn output(screen: Arc<Screen>, id: u32, made: (u32, u32), asked_mhz: u32) -> VirtualOutput {
    let head = read(id, 0);
    let mhz = Some(head.refresh_mhz)
        .filter(|&m| m > 0)
        .unwrap_or(asked_mhz);
    let refresh_hz = mhz.saturating_add(500) / 1000;
    let entry = screen.entry;
    let mut out = VirtualOutput::owned(0, Some((made.0, made.1, refresh_hz)), Box::new(screen));
    out.refresh_mhz = Some(mhz).filter(|&m| m > 0);
    out.cg_display = Some(id);
    out.pool_gen = Some(entry);
    out
}

/// Whether a display of `mode`, `picture` millimetres large, asks WindowServer to extend the
/// desktop onto it at create, under a serial of its own ([`serial`]). Only SkyLight takes it.
///
/// - 3840 pixels or more on the long side: macOS can restore an off or mirror state saved under
///   such a display's old serial and leave the display offline.
/// - A handheld's panel: macOS 27.2 leaves a 16:9 one inactive otherwise.
fn starts_extended(mode: Mode, picture: Option<(u16, u16)>) -> bool {
    (is_uhd(mode) || is_handheld(picture)) && crate::macos_virtual::extends_at_create()
}

/// No longer than 6.5 inches: macOS reads a panel this small as one with no size.
fn is_handheld(picture: Option<(u16, u16)>) -> bool {
    picture.is_some_and(|(w, h)| w.max(h) <= 165)
}

/// At least 3840 pixels on the long side, in either orientation.
fn is_uhd(mode: Mode) -> bool {
    mode.width.max(mode.height) >= 3840
}

/// The serial a display of `mode` for identity `slot` carries. macOS brings a display back at
/// the mode it last ran under its identity whenever the new mode list holds it, so the mode and
/// its range are part of the identity. A display that starts extended (`extend`) adds one byte,
/// so every other display keeps its serial and its saved arrangement. Live displays hold the
/// `taken` ones: macOS refuses a repeat, so of two sessions making the same serial at once, one
/// falls back to the mirror.
fn serial(slot: Option<u32>, mode: Mode, hdr: bool, extend: bool, taken: &[u32]) -> u32 {
    let (slot, hdr) = (slot.unwrap_or(0), u32::from(hdr));
    let key = [slot, mode.width, mode.height, mode.millihz(), hdr];
    // FNV-1a: the same serial for the same key on every host build.
    let hash = key
        .iter()
        .flat_map(|k| k.to_le_bytes())
        .chain(extend.then_some(1))
        .fold(0x811c_9dc5u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
    let mut serial = hash.max(1);
    while taken.contains(&serial) {
        serial = serial.wrapping_add(1).max(1);
    }
    serial
}

/// Declare user activity before a session builds a display, and wait for a sleeping one to
/// light: a sleeping display lists disabled and paints nothing to capture. An awake display
/// needs the declaration too, for the lock screen ([`declare_user_activity`]). A display still
/// asleep after [`SETTLE`] is logged once, and the build goes on to its own errors.
pub(crate) fn wake_displays() {
    // Set while a display has not lit after a full wait, so builds after it skip the wait.
    static GAVE_UP: AtomicBool = AtomicBool::new(false);
    let start = Instant::now();
    let warned = GAVE_UP.load(Ordering::Relaxed);
    declare_user_activity();
    match wake(SETTLE, &GAVE_UP, any_asleep, || {}) {
        Ok(true) => tracing::info!(
            wake_ms = start.elapsed().as_millis() as u64,
            "sleeping display woken for the session"
        ),
        Ok(false) => {}
        Err(e) if !warned => {
            tracing::warn!(error = %format!("{e:#}"), "display still asleep after the wake");
        }
        Err(_) => {}
    }
}

/// Wait out the displays a host that died left: WindowServer destroys them when their owner
/// goes, but holds the removal until the displays wake, and a leftover's serial refuses a new
/// display of its mode. Declaring user activity lets the removal through. Runs before
/// [`wake_displays`], whose wake would start the same removal.
fn clear_leftovers() {
    static GAVE_UP: AtomicBool = AtomicBool::new(false);
    match wake(SETTLE, &GAVE_UP, leftover, declare_user_activity) {
        Ok(true) => {
            // The removal's pass runs about 0.1 s past the list change (macOS 27.2), and a
            // display made inside it crashed WindowServer.
            std::thread::sleep(REMOVAL_PASS);
            tracing::info!("displays a previous host left are gone");
        }
        Ok(false) => {}
        Err(e) => {
            let error = format!("{e:#}");
            tracing::warn!(%error, "displays a previous host left are still listed");
        }
    }
}

/// How long [`clear_leftovers`] waits after a leftover leaves the list: about ten times the
/// pass WindowServer runs after it.
const REMOVAL_PASS: Duration = Duration::from_secs(1);

/// Whether a display of ours is online that no live screen of this process holds.
fn leftover() -> bool {
    let held: Vec<u32> = live().iter().map(|l| l.id).collect();
    (online().unwrap_or_default().into_iter()).any(|id| !held.contains(&id) && read(id, 0).managed)
}

/// `declare` once when `asleep` reads a sleeping display, then wait up to `limit` for every
/// display to light: `Ok(true)` when they do, `Ok(false)` when none slept, an error when one
/// still sleeps. After an error `gave_up` is set and the next call declares without waiting,
/// so a display that never lights costs one wait. A call that finds none asleep clears it.
fn wake(
    limit: Duration,
    gave_up: &AtomicBool,
    asleep: impl Fn() -> bool,
    declare: impl FnOnce(),
) -> Result<bool> {
    if !asleep() {
        gave_up.store(false, Ordering::Relaxed);
        return Ok(false);
    }
    declare();
    let limit = if gave_up.load(Ordering::Relaxed) {
        Duration::ZERO
    } else {
        limit
    };
    let lit = settle(limit, "wake", || !asleep());
    gave_up.store(lit.is_err(), Ordering::Relaxed);
    lit.map(|()| true)
}

/// Whether any online display sleeps. Not the main display alone: a session may mirror another
/// display, and the `primary` arrangement makes a virtual display the main one.
fn any_asleep() -> bool {
    online()
        .unwrap_or_default()
        .into_iter()
        .any(|id| CGDisplayIsAsleep(id))
}

/// Report a user at this Mac, which lights a sleeping display until the display-sleep timer
/// runs out. The lock screen needs it as well: on a Mac that went idle while locked, macOS
/// refuses the correct password until a user is active. The process keeps one assertion id and
/// passes it back, so a call renews that assertion instead of adding one.
pub fn declare_user_activity() {
    static ID: Mutex<IOPMAssertionID> = Mutex::new(0);
    let mut id = ID.lock().unwrap_or_else(|e| e.into_inner());
    let name = CFString::from_static_str("Punktfunk user activity");
    // SAFETY: `name` is a live CFString for the call, which copies what it keeps, and `id`
    // points at the locked static, which the call reads and writes before it returns.
    let rc = unsafe {
        IOPMAssertionDeclareUserActivity(Some(&name), IOPMUserActiveType::Local, &mut *id)
    };
    if rc != kIOReturnSuccess {
        tracing::warn!(code = rc, "user activity not declared");
    }
}

/// Poll `done` until it holds, for at most `limit`.
fn settle(limit: Duration, what: &str, done: impl Fn() -> bool) -> Result<()> {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            bail!("the display did not {what} within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn listed(id: u32) -> bool {
    online().is_ok_and(|ids| ids.contains(&id))
}

/// Give a closed built-in panel time to leave before reading the arrangement. A panel that
/// stays online, for example with a keep-awake utility, still belongs to the desktop.
fn settle_clamshell(
    limit: Duration,
    closed: bool,
    builtins: impl FnOnce() -> Vec<u32>,
    listed: impl Fn(u32) -> bool,
) {
    if !closed {
        return;
    }
    let panels = builtins();
    if panels.is_empty() {
        return;
    }
    let start = Instant::now();
    let left = settle(limit, "leave", || !panels.iter().copied().any(&listed)).is_ok();
    tracing::info!(
        ?panels,
        left,
        ms = start.elapsed().as_millis() as u64,
        "closed-lid panel settled"
    );
}

/// One live virtual display, held by every output that streams it.
struct Screen {
    display: Mutex<Option<Display>>,
    restore: Mutex<Option<Restore>>,
    /// What it was last made or changed for, and the sizes it offers since.
    offer: Mutex<(crate::Screen, Sizes)>,
    entry: u64,
}

impl Screen {
    /// The display, listed live until its last holder drops it.
    fn new(
        display: Display,
        restore: Option<Restore>,
        offer: (crate::Screen, Sizes),
        (client, slot): (Option<[u8; 32]>, Option<u32>),
        serial: u32,
    ) -> Arc<Screen> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let entry = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (id, mode) = (display.id(), offer.0.mode());
        let screen = Arc::new(Screen {
            display: Mutex::new(Some(display)),
            restore: Mutex::new(restore),
            offer: Mutex::new(offer),
            entry,
        });
        lock_live().push(Live {
            entry,
            id,
            mode: (mode.width, mode.height, mode.refresh_hz),
            client,
            slot,
            serial,
            screen: Arc::downgrade(&screen),
        });
        screen
    }

    /// Remember the scale of a display that is about to change or leave, when System Settings
    /// put it at another of its sizes than the host did.
    fn remember(&self) {
        let display = self.display.lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = display.as_ref().map(Display::id) else {
            return;
        };
        let mut offer = self.offer.lock().unwrap_or_else(|e| e.into_inner());
        let (asked, sizes) = &mut *offer;
        let now = size(id);
        if now.points == sizes.start.points || !sizes.offers(now.points) {
            return;
        }
        sizes.start = now;
        let made = (asked.mode().width, asked.mode().height);
        let scale = f64::from(made.0) / f64::from(now.points.0);
        asked.note(&crate::screen::Live::new(made, Some(scale)));
        tracing::info!(scale, "display scale remembered for its device");
    }

    /// Change the display where it stands to what `asked` asks, offering `sizes`, then mirror
    /// again each head the change let go.
    fn change(&self, asked: &crate::Screen, mut sizes: Sizes) -> Result<()> {
        let mode = asked.mode();
        let display = self.display.lock().unwrap_or_else(|e| e.into_inner());
        let display = display.as_ref().context("the display is gone")?;
        let (id, width, height) = (display.id(), mode.width, mode.height);
        if !display.apply(&sizes, f64::from(mode.millihz()) / 1000.0)? {
            bail!("the display refused {width}x{height}");
        }
        settle(SETTLE, "take the mode", || size(id) == sizes.preferred)?;
        start(id, &mut sizes);
        *self.offer.lock().unwrap_or_else(|e| e.into_inner()) = (asked.clone(), sizes);
        if let Some(restore) = self
            .restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            restore.hold(id);
        }
        for l in lock_live().iter_mut().filter(|l| l.entry == self.entry) {
            l.mode = (width, height, mode.refresh_hz);
        }
        Ok(())
    }

    /// Whether the display's modes are HDR. A retired screen is neither.
    fn hdr(&self) -> bool {
        let display = self.display.lock().unwrap_or_else(|e| e.into_inner());
        display.as_ref().is_some_and(Display::hdr)
    }

    /// Put the arrangement back and remove the display now, while outputs may still hold the
    /// screen. Once only; the last drop calls it too.
    fn retire(&self) {
        self.remember();
        let restore = self
            .restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(restore) = restore {
            restore.run();
        }
        let display = self
            .display
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some(display) = display else {
            return;
        };
        let id = display.id();
        drop(display);
        lock_live().retain(|l| l.entry != self.entry);
        // A configuration that named the display keeps it online after its release, until a
        // later one names it again. Sleeping displays hold the removal ([`clear_leftovers`]).
        let held = settle(UNPINNED, "go away", || !listed(id)).is_err();
        if held {
            let _ = configure(|cfg| {
                // SAFETY: `cfg` is the open configuration `configure` passes in.
                let _ = unsafe { CGConfigureDisplayMirrorOfDisplay(cfg, id, kCGNullDirectDisplay) };
                Ok(())
            });
            declare_user_activity();
        }
        match settle(SETTLE, "go away", || !listed(id)) {
            Ok(()) => {
                if held {
                    std::thread::sleep(REMOVAL_PASS);
                }
                tracing::info!(display_id = id, "virtual display removed");
            }
            Err(e) => {
                let error = format!("{e:#}");
                tracing::warn!(display_id = id, %error, "virtual display still listed after release");
            }
        }
        crate::emit_display_event(crate::DisplayEvent::Released { count: 1 });
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.retire();
    }
}

/// A live virtual display, as `/display/state` lists it.
#[derive(Clone)]
struct Live {
    entry: u64,
    id: u32,
    mode: (u32, u32, u32),
    /// The identity the display was made for: a further screen's own, not its device's.
    client: Option<[u8; 32]>,
    slot: Option<u32>,
    serial: u32,
    screen: Weak<Screen>,
}

static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());

fn lock_live() -> std::sync::MutexGuard<'static, Vec<Live>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

fn live() -> Vec<Live> {
    lock_live().clone()
}

/// The live virtual displays for `/display/state`: active, each its session's alone.
pub(crate) fn snapshot() -> Vec<crate::registry::DisplayInfo> {
    let topology = crate::registry::topology_str();
    live()
        .into_iter()
        .enumerate()
        .map(|(idx, l)| {
            let CGRect { origin, size } = CGDisplayBounds(l.id);
            crate::registry::DisplayInfo {
                slot: l.entry,
                backend: "macos".into(),
                mode: l.mode,
                state: "active".into(),
                expires_in_ms: None,
                sessions: 1,
                client: None,
                group: 1,
                display_index: idx as u32,
                position: (origin.x as i32, origin.y as i32),
                scale: match size.width {
                    0.0 => 1.0,
                    points => f64::from(l.mode.0) / points,
                },
                identity_slot: l.slot,
                topology: topology.clone(),
            }
        })
        .collect()
}

/// What [`arrange`] changed: every active display's origin before it, and the heads it made
/// mirrors.
struct Restore {
    origins: Vec<(u32, i32, i32)>,
    mirrors: Vec<u32>,
}

impl Restore {
    /// Mirror `ours` again on each listed head that no longer does. macOS ends the mirror when
    /// ours takes the mode a head runs (macOS 27.2).
    fn hold(&self, ours: u32) {
        let listed = online().unwrap_or_default();
        let lapsed: Vec<u32> = (self.mirrors.iter().copied())
            .filter(|head| listed.contains(head))
            .filter(|&head| CGDisplayMirrorsDisplay(head) != ours)
            .collect();
        if lapsed.is_empty() {
            return;
        }
        let result = configure(|cfg| {
            for &head in &lapsed {
                // SAFETY: `cfg` is the open configuration `configure` passes in.
                check(unsafe { CGConfigureDisplayMirrorOfDisplay(cfg, head, ours) })?;
            }
            Ok(())
        });
        match result {
            Ok(()) => {
                tracing::info!(display_id = ours, mirrors = ?lapsed, "display arrangement held")
            }
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "display arrangement not held"),
        }
    }

    /// Unmirror the heads still mirroring and put every display still listed back where it was.
    fn run(self) {
        let listed = online().unwrap_or_default();
        let result = configure(|cfg| {
            let mirroring = |h: &&u32| CGDisplayMirrorsDisplay(**h) != kCGNullDirectDisplay;
            for &head in self
                .mirrors
                .iter()
                .filter(|h| listed.contains(h))
                .filter(mirroring)
            {
                // SAFETY: `cfg` is the open configuration `configure` passes in.
                check(unsafe {
                    CGConfigureDisplayMirrorOfDisplay(cfg, head, kCGNullDirectDisplay)
                })?;
            }
            for &(id, x, y) in self.origins.iter().filter(|o| listed.contains(&o.0)) {
                // SAFETY: as above.
                check(unsafe { CGConfigureDisplayOrigin(cfg, id, x, y) })?;
            }
            Ok(())
        });
        match result {
            Ok(()) => tracing::info!(mirrors = ?self.mirrors, "display arrangement restored"),
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "display arrangement not restored"),
        }
    }
}

/// Arrange every live virtual display through the shared pass ([`crate::registry::pass`]):
/// after a create, which made the display of live entry `made`, and after a client moved a
/// screen. A device's first screen is handed as placed, never as new: macOS picks its place,
/// and the pass places the further screens around it. No display carries a console pin.
pub(crate) fn arrange_live(made: Option<u64>) {
    use crate::registry::pass;
    // Lock order: the pass's own lock, then `LIVE`, which `live()` lets go at once. No display
    // configuration is open while either is taken.
    let one = pass::Arranging::take();
    let seen: Vec<pass::Seen> = (live().into_iter())
        .filter(|l| l.screen.strong_count() > 0)
        .map(|l| {
            let screen = crate::identity::screen_of(l.client.map(hex::encode));
            let further = screen.as_ref().is_some_and(|&(_, index)| index != 0);
            pass::Seen {
                name: Some(l.id.to_string()),
                pin: None,
                active: true,
                screen,
                place: None,
                made: further && made == Some(l.entry),
            }
        })
        .collect();
    let group = pass::Group {
        name: "macos",
        seen: &seen,
        left: None,
        left_place: None,
        was: None,
        placing: Compositor::MacOs.placing(),
        fresh: false,
        restore: false,
        // A display of ours outside the live set, being made or let go, stays in the way.
        ours_off_desk: &|| false,
    };
    pass::pass(&one, &mut MacDesk, &group);
}

/// The Mac's desktop as the arrangement pass asks it: every online head, and one display
/// configuration that carries every move.
struct MacDesk;

impl crate::registry::pass::Desk for MacDesk {
    fn heads(&mut self) -> Result<Vec<PhysicalMonitor>> {
        list_monitors()
    }

    fn place_heads(&mut self, moves: &[(String, i32, i32)]) -> Result<()> {
        let moves: Vec<(u32, i32, i32)> = (moves.iter())
            .filter_map(|(head, x, y)| Some((head.parse().ok()?, *x, *y)))
            .collect();
        configure(|cfg| {
            for &(id, x, y) in &moves {
                // SAFETY: `cfg` is the open configuration `configure` passes in.
                check(unsafe { CGConfigureDisplayOrigin(cfg, id, x, y) })?;
            }
            Ok(())
        })
    }

    fn note_places(&mut self, _places: &[(String, i32, i32)]) {}

    fn unbuilt(&self, a: &crate::client_screens::ScreenAsk) -> (i32, i32) {
        let mac = Compositor::MacOs;
        crate::registry::pass::unbuilt(mac.placing(), crate::DisplayKind::Own(mac), a)
    }
}

/// Apply `topology` around the virtual display `ours`, once a closed panel had its time to
/// leave. A failure logs and leaves it extended.
fn arrange(topology: Topology, ours: u32) -> Option<Restore> {
    let origins = || -> Result<Vec<(u32, i32, i32)>> {
        settle_clamshell(
            CLAMSHELL_SETTLE,
            clamshell_closed(),
            || {
                online()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|&id| CGDisplayIsBuiltin(id))
                    .collect()
            },
            listed,
        );
        Ok(active()?
            .into_iter()
            .map(|id| {
                let o = CGDisplayBounds(id).origin;
                (id, o.x as i32, o.y as i32)
            })
            .collect())
    };
    let applied = match topology {
        Topology::Extend | Topology::Auto => return None,
        Topology::Primary => origins().and_then(|before| {
            let after =
                primary_origins(&before, ours).context("the virtual display is not active")?;
            configure(|cfg| {
                for &(id, x, y) in &after {
                    // SAFETY: `cfg` is the open configuration `configure` passes in.
                    check(unsafe { CGConfigureDisplayOrigin(cfg, id, x, y) })?;
                }
                Ok(())
            })?;
            Ok(Restore {
                origins: before,
                mirrors: Vec::new(),
            })
        }),
        Topology::Exclusive => origins().and_then(|before| {
            let keep = crate::policy::prefs().get().keep_monitors;
            let mirrors = exclusive_mirrors(&list_monitors()?, ours, &keep);
            configure(|cfg| {
                for &head in &mirrors {
                    // SAFETY: `cfg` is the open configuration `configure` passes in.
                    check(unsafe { CGConfigureDisplayMirrorOfDisplay(cfg, head, ours) })?;
                }
                Ok(())
            })?;
            Ok(Restore {
                origins: before,
                mirrors,
            })
        }),
    };
    match applied {
        Ok(restore) => {
            let mirrors = &restore.mirrors;
            tracing::info!(
                display_id = ours,
                ?topology,
                ?mirrors,
                "display arrangement applied"
            );
            Some(restore)
        }
        Err(e) => {
            let error = format!("{e:#}");
            tracing::warn!(
                display_id = ours,
                ?topology,
                %error,
                "display arrangement not applied: extending"
            );
            None
        }
    }
}

/// Origins that put `ours` at (0, 0), the main display's place, every display keeping its
/// offset to the others. `None` when `ours` is not among them.
fn primary_origins(origins: &[(u32, i32, i32)], ours: u32) -> Option<Vec<(u32, i32, i32)>> {
    let &(_, ox, oy) = origins.iter().find(|o| o.0 == ours)?;
    Some(
        origins
            .iter()
            .map(|&(id, x, y)| (id, x - ox, y - oy))
            .collect(),
    )
}

/// The head a session mirrors when its own display can't be made: the main display, else the
/// first lit one. Never one of ours: a Mac with no monitor lists only the display that failed.
fn mirror_instead(heads: &[PhysicalMonitor]) -> Option<String> {
    (heads.iter().filter(|h| h.enabled && !h.managed))
        .min_by_key(|h| !h.primary)
        .map(|h| h.connector.clone())
}

/// The heads `exclusive` makes mirrors of `ours`: what it would darken elsewhere.
fn exclusive_mirrors(heads: &[PhysicalMonitor], ours: u32, keep: &[String]) -> Vec<u32> {
    crate::monitors::heads_to_darken(heads, &ours.to_string(), keep)
        .iter()
        .filter_map(|c| c.parse().ok())
        .collect()
}

/// One display configuration for this process: `apply` fills it, and it completes or cancels.
fn configure(apply: impl FnOnce(CGDisplayConfigRef) -> Result<()>) -> Result<()> {
    let mut cfg: CGDisplayConfigRef = std::ptr::null_mut();
    // SAFETY: `cfg` is a live local the call writes once.
    check(unsafe { CGBeginDisplayConfiguration(&mut cfg) })?;
    if let Err(e) = apply(cfg) {
        // SAFETY: `cfg` is the configuration begun above, not yet completed.
        unsafe { CGCancelDisplayConfiguration(cfg) };
        return Err(e);
    }
    // SAFETY: as above; completing it releases it.
    check(unsafe { CGCompleteDisplayConfiguration(cfg, CGConfigureOption::ForAppOnly) })
}

fn check(err: CGError) -> Result<()> {
    if err == CGError::Success {
        Ok(())
    } else {
        bail!("configure displays: CGError {}", err.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_lid_or_absent_panel_needs_no_wait() {
        settle_clamshell(
            CLAMSHELL_SETTLE,
            false,
            || panic!("a closed lid is required"),
            |_| panic!("no panel to poll"),
        );
        settle_clamshell(CLAMSHELL_SETTLE, true, Vec::new, |_| {
            panic!("no panel to poll")
        });
    }

    #[test]
    fn a_closing_panel_is_polled_until_it_leaves() {
        use std::cell::Cell;
        let polls = Cell::new(0);
        settle_clamshell(
            CLAMSHELL_SETTLE,
            true,
            || vec![1],
            |id| {
                assert_eq!(id, 1);
                polls.set(polls.get() + 1);
                polls.get() < 3
            },
        );
        assert_eq!(polls.get(), 3);
    }

    #[test]
    fn a_panel_that_stays_online_keeps_its_place_after_the_wait() {
        let limit = Duration::from_millis(40);
        let start = Instant::now();
        settle_clamshell(limit, true, || vec![1], |id| id == 1);
        assert!(start.elapsed() >= limit);
        let panel = head(1, (0.0, 0.0), (3024, 1964), 1512, 120.0, true, true);
        assert_eq!(exclusive_mirrors(std::slice::from_ref(&panel), 3, &[]), [1]);
        assert_eq!(mirror_instead(&[panel]).as_deref(), Some("1"));
    }

    #[test]
    fn a_head_keeps_points_for_its_origin_and_pixels_for_its_size() {
        let retina = head(1, (-1512.0, 0.0), (3024, 1964), 1512, 120.0, true, true);
        assert_eq!(retina.connector, "1");
        assert_eq!((retina.x, retina.y), (-1512, 0));
        assert_eq!((retina.width, retina.height), (3024, 1964));
        assert_eq!(retina.scale, 2.0);
        assert_eq!(retina.mode_label(), "3024x1964@120");
        assert!(retina.primary && retina.enabled && !retina.managed);

        let ntsc = head(
            722475312,
            (0.0, 0.0),
            (1920, 1080),
            1920,
            59.94,
            false,
            true,
        );
        assert_eq!(ntsc.refresh_mhz, 59_940);
        assert_eq!(ntsc.scale, 1.0);

        let modeless = head(3, (0.0, 0.0), (0, 0), 0, 0.0, false, false);
        assert_eq!((modeless.scale, modeless.refresh_mhz), (1.0, 0));
    }

    /// `primary` moves the virtual display to the origin and every other display by the same
    /// offset, so the arrangement keeps its shape.
    #[test]
    fn primary_moves_ours_to_the_origin_and_keeps_the_shape() {
        let before = [(3, 0, 0), (9, 5120, 0), (4, -1512, 200)];
        assert_eq!(
            primary_origins(&before, 9),
            Some(vec![(3, -5120, 0), (9, 0, 0), (4, -6632, 200)])
        );
        assert_eq!(primary_origins(&before, 7), None);
    }

    /// A serial is the same for the same device and mode, differs by mode, range or extend, and
    /// steps past one a live display holds. A UHD mode counts in either orientation.
    #[test]
    fn a_serial_names_the_device_and_the_mode() {
        let mode = |w, h, hz: u32| Mode {
            width: w,
            height: h,
            refresh_hz: hz,
            refresh_mhz: hz * 1000,
        };
        let hd_mode = mode(1920, 1080, 60);
        let hd = serial(Some(1), hd_mode, false, false, &[]);
        // A display that does not start extended keeps this serial: macOS keys its saved
        // arrangement on it.
        assert_eq!(hd, 0x485a_1d7f);
        assert_eq!(hd, serial(Some(1), hd_mode, false, false, &[]));
        assert_ne!(hd, serial(Some(1), mode(2560, 1440, 60), false, false, &[]));
        assert_ne!(hd, serial(Some(2), hd_mode, false, false, &[]));
        assert_ne!(hd, serial(None, hd_mode, false, false, &[]));
        assert_ne!(hd, serial(Some(1), hd_mode, true, false, &[]));
        assert!(is_uhd(mode(3840, 2160, 120)) && is_uhd(mode(2160, 3840, 60)));
        assert!(!is_uhd(mode(3456, 2234, 120)));
        assert!(is_handheld(Some((155, 87))) && is_handheld(Some((71, 155))));
        assert!(!is_handheld(Some((217, 136))) && !is_handheld(None));
        let uhd_mode = mode(3840, 2160, 120);
        let uhd = serial(Some(1), uhd_mode, false, true, &[]);
        assert_ne!(uhd, serial(Some(1), uhd_mode, false, false, &[]));
        assert_eq!(
            serial(Some(1), uhd_mode, false, true, &[uhd]),
            uhd.wrapping_add(1).max(1)
        );
        assert_ne!(hd, 0);
    }

    /// `exclusive` mirrors every lit head but ours, a kept one and one already dark.
    #[test]
    fn exclusive_mirrors_the_lit_heads_it_does_not_keep() {
        let mut heads = vec![
            head(3, (0.0, 0.0), (5120, 1440), 5120, 240.0, true, true),
            head(4, (-1512.0, 0.0), (3024, 1964), 1512, 120.0, false, true),
            head(5, (5120.0, 0.0), (1920, 1080), 1920, 60.0, false, false),
            head(9, (8000.0, 0.0), (1920, 1080), 1920, 60.0, false, true),
        ];
        heads[3].managed = true;
        assert_eq!(exclusive_mirrors(&heads, 9, &[]), [3, 4]);
        assert_eq!(exclusive_mirrors(&heads, 9, &["4".into()]), [3]);
    }

    /// The fallback mirrors the main display, else another lit one, and never ours: on a Mac
    /// with no monitor, the failed display is the main one and the only one listed.
    #[test]
    fn the_fallback_never_mirrors_our_own_display() {
        let mut ours = head(93, (0.0, 0.0), (1920, 810), 1920, 60.0, true, true);
        ours.managed = true;
        assert_eq!(mirror_instead(std::slice::from_ref(&ours)), None);
        let side = head(4, (1920.0, 0.0), (3024, 1964), 1512, 120.0, false, true);
        let dark = head(5, (-1920.0, 0.0), (1920, 1080), 1920, 60.0, false, false);
        let heads = [dark, ours, side.clone()];
        assert_eq!(mirror_instead(&heads).as_deref(), Some("4"));
        let main = head(3, (0.0, 0.0), (5120, 1440), 5120, 240.0, true, true);
        assert_eq!(mirror_instead(&[side, main]).as_deref(), Some("3"));
    }

    /// An awake display declares nothing. A sleeping one declares once, whether it lights or not.
    #[test]
    fn a_sleeping_display_is_woken_once() {
        use std::cell::Cell;
        let (limit, gave_up) = (Duration::from_millis(60), AtomicBool::new(false));
        let awake = wake(
            limit,
            &gave_up,
            || false,
            || panic!("declared for an awake display"),
        );
        assert!(!awake.unwrap());

        let (reads, declared) = (Cell::new(0), Cell::new(0));
        let lights = || {
            reads.set(reads.get() + 1);
            reads.get() <= 2
        };
        assert!(wake(limit, &gave_up, lights, || declared.set(declared.get() + 1)).unwrap());
        assert_eq!(declared.get(), 1);

        declared.set(0);
        assert!(wake(
            limit,
            &gave_up,
            || true,
            || declared.set(declared.get() + 1)
        )
        .is_err());
        assert_eq!(declared.get(), 1);
    }

    /// After one full wait runs out, a display that stays asleep costs no further wait until a
    /// call finds every display awake.
    #[test]
    fn a_display_that_never_lights_is_waited_for_once() {
        let (limit, gave_up) = (Duration::from_millis(200), AtomicBool::new(false));
        let start = Instant::now();
        assert!(wake(limit, &gave_up, || true, || {}).is_err());
        assert!(start.elapsed() >= limit);

        let start = Instant::now();
        assert!(wake(limit, &gave_up, || true, || {}).is_err());
        assert!(start.elapsed() < limit, "the second build waits again");

        assert!(!wake(limit, &gave_up, || false, || {}).unwrap());
        let start = Instant::now();
        assert!(wake(limit, &gave_up, || true, || {}).is_err());
        assert!(
            start.elapsed() >= limit,
            "a fresh sleep is waited for again"
        );
    }

    /// Reads this Mac's displays: no permission, no change to any of them.
    #[test]
    #[ignore = "needs a Mac with a display"]
    fn the_main_display_is_listed_once_and_primary() {
        let heads = list_monitors().expect("list displays");
        let main = main_display();
        let mains: Vec<_> = heads.iter().filter(|h| h.connector == main).collect();
        assert_eq!(mains.len(), 1, "{heads:?}");
        assert!(mains[0].primary);
    }
}
