//! PRIVATE API. Virtual displays through undocumented SkyLight and CoreGraphics classes, and
//! this is the only file that touches them. Each class is looked up through the Objective-C
//! runtime at run time and messaged through `objc2`; no private symbol is linked, so the host
//! still loads on a macOS that drops them. [`available`] is the presence check: it also
//! verifies every selector's types, and nothing here runs until it has answered `true`.
//!
//! Two routes, the first one present wins. SkyLight's `SLVirtualDisplay` takes a strict mode
//! list ([`STRICT_MODES`]): WindowServer offers only the sizes given and brings the display up at
//! the preferred one, never at one it saved for the display's identity. CoreGraphics'
//! `CGVirtualDisplay` wraps the same server without that option.
//!
//! The SkyLight selectors, types and option bits are read off the runtime and WindowServer of
//! macOS 27.2. The CoreGraphics names follow Chromium's `virtual_display_mac_util.mm` and
//! DeskPad's headers; its mode initializer that takes a transfer function is in neither, and
//! [`hdr_modes`] checks it.

use crate::macos_sizes::{Size, Sizes};
use anyhow::{anyhow, bail, Context, Result};
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
use objc2::{msg_send, sel, Encode, Encoding};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSArray, NSError, NSString};
use std::ffi::CStr;
use std::sync::OnceLock;

const SKY_DISPLAY: &CStr = c"SLVirtualDisplay";
const SKY_CONFIG: &CStr = c"SLVirtualDisplayConfiguration";
const SKY_SETTINGS: &CStr = c"SLVirtualDisplaySettings";
const SKY_MODE: &CStr = c"SLVirtualDisplayMode";
const DISPLAY: &CStr = c"CGVirtualDisplay";
const DESCRIPTOR: &CStr = c"CGVirtualDisplayDescriptor";
const SETTINGS: &CStr = c"CGVirtualDisplaySettings";
const MODE: &CStr = c"CGVirtualDisplayMode";

/// `SLVirtualDisplayConfiguration` option: WindowServer lists only the modes the settings give
/// and adds no scaled ones. Without it a mode it saved for the identity wins at create, and the
/// largest listed one becomes the default.
const STRICT_MODES: u64 = 0x200;
/// `SLVirtualDisplayConfiguration` option: WindowServer extends the desktop onto the new display
/// before the host applies its topology.
const DEFAULT_EXTEND: u64 = 0x4;

/// What a new display is: its pixel size, rate and the identity macOS keys its arrangement on.
pub(crate) struct Spec<'a> {
    pub name: &'a str,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: f64,
    pub vendor: u32,
    pub product: u32,
    pub serial: u32,
    /// Its modes are HDR: macOS gives the display headroom above white. Needs [`hdr_modes`].
    pub hdr: bool,
    /// The size the picture has on the client's glass, the panel this display declares. With
    /// none, the mode sized at [`DPI`].
    pub picture: Option<(u16, u16)>,
    /// The sizes it offers at first ([`Display::apply`]).
    pub sizes: &'a Sizes,
    /// Extend the desktop onto it at create ([`DEFAULT_EXTEND`]). Only SkyLight takes it.
    pub extend: bool,
}

/// Which classes make the displays.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    SkyLight,
    CoreGraphics,
}

/// The route this macOS offers: SkyLight when every class and method it sends is there, else
/// CoreGraphics. Read once; logs once what is missing.
fn route() -> Option<Route> {
    static ROUTE: OnceLock<Option<Route>> = OnceLock::new();
    *ROUTE.get_or_init(|| {
        let Some(sky) = missing(&skylight_checks()) else {
            return Some(Route::SkyLight);
        };
        match missing(&coregraphics_checks()) {
            None => {
                tracing::info!(
                    missing = %sky,
                    "virtual displays through CoreGraphics: macOS may bring one up at a mode it saved"
                );
                Some(Route::CoreGraphics)
            }
            Some(what) => {
                tracing::warn!(
                    missing = %what,
                    "this macOS offers no virtual displays: every session mirrors an existing display"
                );
                None
            }
        }
    })
}

/// Whether this macOS makes virtual displays, with each method this file sends at the types
/// it sends.
pub(crate) fn available() -> bool {
    route().is_some()
}

/// Whether this route takes [`Spec::extend`]: SkyLight has the option, CoreGraphics does not.
pub(crate) fn extends_at_create() -> bool {
    route() == Some(Route::SkyLight)
}

/// Whether a display offers more than one size, and two pixels to a point. A CoreGraphics list
/// of two aborted the WindowServer, ending the desktop session (macOS 27.2).
pub(crate) fn offers_sizes() -> bool {
    route() == Some(Route::SkyLight)
}

/// Whether this macOS makes HDR displays: a mode that takes a transfer function, with the
/// types [`Display::apply`] sends.
pub(crate) fn hdr_modes() -> bool {
    static YES: OnceLock<bool> = OnceLock::new();
    *YES.get_or_init(|| match route() {
        // `skylight_checks` verified `setEotf:`.
        Some(Route::SkyLight) => true,
        Some(Route::CoreGraphics) => {
            let sel = sel!(initWithWidth:height:refreshRate:transferFunction:);
            AnyClass::get(MODE).is_some_and(|c| {
                (c.verify_sel::<(u32, u32, f64, u32), *mut AnyObject>(sel)).is_ok()
            })
        }
        None => false,
    })
}

/// Two `f32`s: SkyLight's `{?=ff}`, a size in millimetres or a chromaticity.
#[repr(C)]
#[derive(Clone, Copy)]
struct PairF(f32, f32);

// SAFETY: two `f32`s in order, the anonymous struct the SkyLight selectors take.
unsafe impl Encode for PairF {
    const ENCODING: Encoding = Encoding::Struct("?", &[f32::ENCODING, f32::ENCODING]);
}

/// Two `u32`s: SkyLight's `{?=II}`, a size in pixels or points.
#[repr(C)]
#[derive(Clone, Copy)]
struct PairU(u32, u32);

// SAFETY: two `u32`s in order, the anonymous struct the SkyLight selectors take.
unsafe impl Encode for PairU {
    const ENCODING: Encoding = Encoding::Struct("?", &[u32::ENCODING, u32::ENCODING]);
}

/// Red, green and blue primaries and the white point, as SkyLight takes them.
#[repr(C)]
#[derive(Clone, Copy)]
struct Chroma([PairF; 4]);

// SAFETY: four `PairF`s in order, the anonymous struct SkyLight's configuration takes.
unsafe impl Encode for Chroma {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[
            PairF::ENCODING,
            PairF::ENCODING,
            PairF::ENCODING,
            PairF::ENCODING,
        ],
    );
}

type Check = (&'static CStr, Sel, fn(&AnyClass, Sel) -> bool);
/// An `NSError **` out parameter.
type ErrorOut = *mut *mut AnyObject;

fn skylight_checks() -> [Check; 9] {
    [
        (
            SKY_CONFIG,
            sel!(initWithName:vendorID:productID:serialNumber:sizeInMillimeters:maximumSizeInPixels:chromaticities:error:),
            |c, s| {
                c.verify_sel::<(&AnyObject, u64, u64, u64, PairF, PairU, Chroma, ErrorOut), *mut AnyObject>(s).is_ok()
            },
        ),
        (SKY_CONFIG, sel!(setOptions:), |c, s| {
            c.verify_sel::<(u64,), ()>(s).is_ok()
        }),
        (SKY_DISPLAY, sel!(initWithConfiguration:error:), |c, s| {
            c.verify_sel::<(&AnyObject, ErrorOut), *mut AnyObject>(s)
                .is_ok()
        }),
        (SKY_DISPLAY, sel!(applySettings:error:), |c, s| {
            c.verify_sel::<(&AnyObject, ErrorOut), Bool>(s).is_ok()
        }),
        (SKY_DISPLAY, sel!(displayID), |c, s| {
            c.verify_sel::<(), u32>(s).is_ok()
        }),
        (SKY_DISPLAY, sel!(destroy), |c, s| {
            c.verify_sel::<(), ()>(s).is_ok()
        }),
        (
            SKY_SETTINGS,
            sel!(initWithNativeMode:preferredMode:optionalModes:rotations:error:),
            |c, s| {
                c.verify_sel::<(&AnyObject, &AnyObject, &AnyObject, u64, ErrorOut), *mut AnyObject>(
                    s,
                )
                .is_ok()
            },
        ),
        (
            SKY_MODE,
            sel!(initWithSizeInPixels:sizeInPoints:refreshRate:error:),
            |c, s| {
                c.verify_sel::<(PairU, PairU, f32, ErrorOut), *mut AnyObject>(s)
                    .is_ok()
            },
        ),
        (SKY_MODE, sel!(setEotf:), |c, s| {
            c.verify_sel::<(u64,), ()>(s).is_ok()
        }),
    ]
}

fn coregraphics_checks() -> [Check; 20] {
    [
        (DESCRIPTOR, sel!(init), |c, s| {
            c.verify_sel::<(), *mut AnyObject>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setName:), |c, s| {
            c.verify_sel::<(&AnyObject,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setMaxPixelsWide:), |c, s| {
            c.verify_sel::<(u32,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setMaxPixelsHigh:), |c, s| {
            c.verify_sel::<(u32,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setSizeInMillimeters:), |c, s| {
            c.verify_sel::<(CGSize,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setVendorID:), |c, s| {
            c.verify_sel::<(u32,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setProductID:), |c, s| {
            c.verify_sel::<(u32,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setSerialNum:), |c, s| {
            c.verify_sel::<(u32,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setQueue:), |c, s| {
            c.verify_sel::<(&AnyObject,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setRedPrimary:), |c, s| {
            c.verify_sel::<(CGPoint,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setGreenPrimary:), |c, s| {
            c.verify_sel::<(CGPoint,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setBluePrimary:), |c, s| {
            c.verify_sel::<(CGPoint,), ()>(s).is_ok()
        }),
        (DESCRIPTOR, sel!(setWhitePoint:), |c, s| {
            c.verify_sel::<(CGPoint,), ()>(s).is_ok()
        }),
        (DISPLAY, sel!(initWithDescriptor:), |c, s| {
            c.verify_sel::<(&AnyObject,), *mut AnyObject>(s).is_ok()
        }),
        (DISPLAY, sel!(applySettings:), |c, s| {
            c.verify_sel::<(&AnyObject,), Bool>(s).is_ok()
        }),
        (DISPLAY, sel!(displayID), |c, s| {
            c.verify_sel::<(), u32>(s).is_ok()
        }),
        (SETTINGS, sel!(init), |c, s| {
            c.verify_sel::<(), *mut AnyObject>(s).is_ok()
        }),
        (SETTINGS, sel!(setHiDPI:), |c, s| {
            c.verify_sel::<(u32,), ()>(s).is_ok()
        }),
        (SETTINGS, sel!(setModes:), |c, s| {
            c.verify_sel::<(&AnyObject,), ()>(s).is_ok()
        }),
        (MODE, sel!(initWithWidth:height:refreshRate:), |c, s| {
            c.verify_sel::<(u32, u32, f64), *mut AnyObject>(s).is_ok()
        }),
    ]
}

/// The first class or method of `checks` this macOS lacks, or `None`.
fn missing(checks: &[Check]) -> Option<String> {
    for &(class, sel, ok) in checks {
        let Some(cls) = AnyClass::get(class) else {
            return Some(class.to_string_lossy().into_owned());
        };
        if !ok(cls, sel) {
            let (class, sel) = (class.to_string_lossy(), sel.name().to_string_lossy());
            return Some(format!("{class} {sel}"));
        }
    }
    None
}

/// One virtual display. Dropping it removes the display.
pub(crate) struct Display {
    object: Option<Retained<AnyObject>>,
    route: Route,
    id: u32,
    /// The size it was made at, the largest it takes.
    max: (u32, u32),
    /// Every mode it takes is HDR.
    hdr: bool,
}

// SAFETY: `Display` owns its object alone and reaches it only through borrows the caller
// serializes (the backend keeps it under a `Mutex`). The object keeps no thread-bound state: a
// CoreGraphics display's callbacks run on the dispatch queue its descriptor names.
unsafe impl Send for Display {}

impl Display {
    /// Make a display at `spec`'s mode. The caller checked [`available`]. macOS brings it online
    /// beside the others a moment after this returns.
    pub(crate) fn create(spec: &Spec) -> Result<Display> {
        let route = route().context("this macOS offers no virtual displays")?;
        autoreleasepool(|_| {
            let (object, id) = match route {
                Route::SkyLight => make_skylight(spec)?,
                Route::CoreGraphics => make_coregraphics(spec)?,
            };
            let display = Display {
                object: Some(object),
                route,
                id,
                max: (spec.width, spec.height),
                hdr: spec.hdr && hdr_modes(),
            };
            if id == 0 {
                bail!("the virtual display has no display id");
            }
            if !display.apply(spec.sizes, spec.refresh_hz)? {
                bail!("the virtual display refused its first mode");
            }
            Ok(display)
        })
    }

    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    pub(crate) fn hdr(&self) -> bool {
        self.hdr
    }

    /// Set the sizes the display offers, HDR on an HDR display, and bring it to the preferred
    /// one: `false` when CoreGraphics refuses, or when the display's own pixels are past `max`,
    /// which macOS refuses by dropping the display to 1x1. CoreGraphics takes those pixels alone.
    pub(crate) fn apply(&self, sizes: &Sizes, refresh_hz: f64) -> Result<bool> {
        let (width, height) = sizes.native.pixels;
        let object = self.object.as_deref().context("the display is gone")?;
        if width > self.max.0 || height > self.max.1 {
            return Ok(false);
        }
        autoreleasepool(|_| match self.route {
            Route::SkyLight => apply_skylight(object, sizes, refresh_hz, self.hdr),
            Route::CoreGraphics => apply_coregraphics(object, width, height, refresh_hz, self.hdr),
        })
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        // The last release removes a CoreGraphics display; a SkyLight one goes at `destroy`.
        // What either autoreleases drains here, not at thread exit.
        autoreleasepool(|_| {
            let Some(object) = self.object.take() else {
                return;
            };
            if self.route == Route::SkyLight {
                // SAFETY: `destroy` on a live display, verified to take and return nothing.
                let () = unsafe { msg_send![&object, destroy] };
            }
        });
    }
}

/// A SkyLight display for `spec`, with strict modes, extended where `spec` asks, and its id.
/// No mode yet.
fn make_skylight(spec: &Spec) -> Result<(Retained<AnyObject>, u32)> {
    let config_class = AnyClass::get(SKY_CONFIG).context("find SLVirtualDisplayConfiguration")?;
    let display_class = AnyClass::get(SKY_DISPLAY).context("find SLVirtualDisplay")?;
    let name: &NSString = &NSString::from_str(spec.name);
    let (w, h) = panel_mm(spec.width, spec.height, spec.picture);
    let chroma = Chroma(SRGB.map(|(x, y)| PairF(x as f32, y as f32)));
    // A sharp size is drawn larger than the picture, and a display changed in place may stand
    // on its other side. WindowServer drops a size past this one from the list.
    let drawn = (spec.width.max(spec.height).saturating_mul(2)).min(MOST_DRAWN);
    // SAFETY: `alloc` on a class `available` found; the initializer takes the allocation and
    // the types `skylight_checks` verified, and answers nil with an error on failure. The
    // configuration copies what it keeps.
    let config: Retained<AnyObject> = unsafe {
        let raw: Allocated<AnyObject> = msg_send![config_class, alloc];
        msg_send![
            raw,
            initWithName: name,
            vendorID: u64::from(spec.vendor),
            productID: u64::from(spec.product),
            serialNumber: u64::from(spec.serial),
            sizeInMillimeters: PairF(w as f32, h as f32),
            maximumSizeInPixels: PairU(drawn, drawn),
            chromaticities: chroma,
            error: _
        ]
    }
    .map_err(|e| failed("describe the virtual display", &e))?;
    let options = STRICT_MODES | if spec.extend { DEFAULT_EXTEND } else { 0 };
    // SAFETY: a verified setter on a configuration this function owns.
    let () = unsafe { msg_send![&config, setOptions: options] };
    let config: &AnyObject = &config;
    // SAFETY: as for the configuration: a verified initializer on a fresh allocation.
    let object: Retained<AnyObject> = unsafe {
        let raw: Allocated<AnyObject> = msg_send![display_class, alloc];
        msg_send![raw, initWithConfiguration: config, error: _]
    }
    .map_err(|e| failed("the window server refused the virtual display", &e))?;
    // SAFETY: a plain getter on a live display, verified to answer a `u32`.
    let id: u32 = unsafe { msg_send![&object, displayID] };
    Ok((object, id))
}

/// A SkyLight mode of `size`.
fn skylight_mode(size: Size, refresh_hz: f64, hdr: bool) -> Result<Retained<AnyObject>> {
    let mode_class = AnyClass::get(SKY_MODE).context("find SLVirtualDisplayMode")?;
    // SAFETY: `alloc` on a class `available` found; the initializer takes the allocation and
    // the types `skylight_checks` verified, and answers nil with an error on failure.
    let mode: Retained<AnyObject> = unsafe {
        let raw: Allocated<AnyObject> = msg_send![mode_class, alloc];
        msg_send![
            raw,
            initWithSizeInPixels: PairU(size.pixels.0, size.pixels.1),
            sizeInPoints: PairU(size.points.0, size.points.1),
            refreshRate: refresh_hz as f32,
            error: _
        ]
    }
    .map_err(|e| failed("make the display mode", &e))?;
    if hdr {
        // SAFETY: a verified setter on a mode this function owns.
        let () = unsafe { msg_send![&mode, setEotf: u64::from(HDR_TRANSFER)] };
    }
    Ok(mode)
}

/// Give SkyLight display `object` the sizes it offers, its preferred one first on screen.
fn apply_skylight(object: &AnyObject, sizes: &Sizes, refresh_hz: f64, hdr: bool) -> Result<bool> {
    let settings_class = AnyClass::get(SKY_SETTINGS).context("find SLVirtualDisplaySettings")?;
    let native: &AnyObject = &*skylight_mode(sizes.native, refresh_hz, hdr)?;
    let preferred: &AnyObject = &*skylight_mode(sizes.preferred, refresh_hz, hdr)?;
    let others: Vec<_> = (sizes.others.iter())
        .map(|size| skylight_mode(*size, refresh_hz, hdr))
        .collect::<Result<_>>()?;
    let others: &NSArray<AnyObject> = &NSArray::from_retained_slice(&others);
    // SAFETY: as for a mode; the settings retain the modes and the array.
    let settings: Retained<AnyObject> = unsafe {
        let raw: Allocated<AnyObject> = msg_send![settings_class, alloc];
        msg_send![
            raw,
            initWithNativeMode: native,
            preferredMode: preferred,
            optionalModes: others,
            rotations: 0u64,
            error: _
        ]
    }
    .map_err(|e| failed("make the display settings", &e))?;
    let settings: &AnyObject = &settings;
    // SAFETY: `applySettings:error:` on a live display, verified to take the settings and an
    // error out parameter and answer a BOOL.
    let applied: Result<(), Retained<NSError>> =
        unsafe { msg_send![object, applySettings: settings, error: _] };
    applied.map_err(|e| failed("apply the display mode", &e))?;
    Ok(true)
}

/// A CoreGraphics display for `spec` and its id. No mode yet.
fn make_coregraphics(spec: &Spec) -> Result<(Retained<AnyObject>, u32)> {
    let descriptor = new(DESCRIPTOR).context("make the display descriptor")?;
    let name: &NSString = &NSString::from_str(spec.name);
    let queue: &dispatch2::DispatchQueue = &dispatch2::DispatchQueue::global_queue(
        dispatch2::GlobalQueueIdentifier::QualityOfService(dispatch2::DispatchQoS::UserInitiated),
    );
    let (w, h) = panel_mm(spec.width, spec.height, spec.picture);
    let size = CGSize::new(w, h);
    let [red, green, blue, white] = SRGB.map(|(x, y)| CGPoint::new(x, y));
    let d = &*descriptor;
    // SAFETY: setters on a descriptor this function owns, each verified by `available` to take
    // exactly the type passed. The setters retain the name and the queue.
    unsafe {
        let _: () = msg_send![d, setName: name];
        let _: () = msg_send![d, setMaxPixelsWide: spec.width];
        let _: () = msg_send![d, setMaxPixelsHigh: spec.height];
        let _: () = msg_send![d, setSizeInMillimeters: size];
        let _: () = msg_send![d, setVendorID: spec.vendor];
        let _: () = msg_send![d, setProductID: spec.product];
        let _: () = msg_send![d, setSerialNum: spec.serial];
        let _: () = msg_send![d, setQueue: queue];
        let _: () = msg_send![d, setRedPrimary: red];
        let _: () = msg_send![d, setGreenPrimary: green];
        let _: () = msg_send![d, setBluePrimary: blue];
        let _: () = msg_send![d, setWhitePoint: white];
    }
    let class = AnyClass::get(DISPLAY).context("find CGVirtualDisplay")?;
    // SAFETY: `alloc` on a class `available` found; `initWithDescriptor:` takes the allocation
    // and a live descriptor, as verified, and answers nil on failure.
    let object: Option<Retained<AnyObject>> = unsafe {
        let raw: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![raw, initWithDescriptor: d]
    };
    let object = object.context("the window server refused the virtual display")?;
    // SAFETY: a plain getter on a live display, verified to answer a `u32`.
    let id: u32 = unsafe { msg_send![&object, displayID] };
    Ok((object, id))
}

/// Give CoreGraphics display `object` one mode: `false` when it refuses it.
fn apply_coregraphics(
    object: &AnyObject,
    width: u32,
    height: u32,
    refresh_hz: f64,
    hdr: bool,
) -> Result<bool> {
    let mode_class = AnyClass::get(MODE).context("find CGVirtualDisplayMode")?;
    // SAFETY: `alloc` on a class `available` found; each initializer takes the allocation and
    // its verified types (`hdr` is set only where `hdr_modes` checked the longer one), and
    // answers nil on failure.
    let mode: Option<Retained<AnyObject>> = unsafe {
        let raw: Allocated<AnyObject> = msg_send![mode_class, alloc];
        if hdr {
            msg_send![
                raw,
                initWithWidth: width,
                height: height,
                refreshRate: refresh_hz,
                transferFunction: HDR_TRANSFER
            ]
        } else {
            msg_send![raw, initWithWidth: width, height: height, refreshRate: refresh_hz]
        }
    };
    let mode = mode.context("make the display mode")?;
    let settings = new(SETTINGS).context("make the display settings")?;
    let settings: &AnyObject = &settings;
    let modes: &NSArray<AnyObject> = &NSArray::from_retained_slice(&[mode]);
    // SAFETY: setters on settings this function owns and `applySettings:` on a live display,
    // each verified to take the type passed. The setter retains `modes`.
    let applied: bool = unsafe {
        let _: () = msg_send![settings, setHiDPI: 0u32];
        let _: () = msg_send![settings, setModes: modes];
        msg_send![object, applySettings: settings]
    };
    Ok(applied)
}

/// `what`, with the window server's reason.
fn failed(what: &str, error: &NSError) -> anyhow::Error {
    anyhow!("{what}: {}", error.localizedDescription())
}

/// The most pixels a SkyLight display may draw on a side: the widest surface WindowServer
/// scales (macOS 27.2).
const MOST_DRAWN: u32 = 16384;

/// A desktop-size display reads as an ordinary monitor, not a high-density panel.
const DPI: f64 = 96.0;

/// The panel a `width`x`height` display declares, in millimetres: the client's `mm`, else
/// the mode at [`DPI`].
fn panel_mm(width: u32, height: u32, mm: Option<(u16, u16)>) -> (f64, f64) {
    let at_dpi = |px: u32| f64::from(px) * 25.4 / DPI;
    mm.map_or((at_dpi(width), at_dpi(height)), |(w, h)| {
        (w.into(), h.into())
    })
}

/// The transfer function of an HDR mode: the screen then reports headroom of 5 above white.
/// 0 and 2 to 6 make an SDR mode (macOS 27.2).
const HDR_TRANSFER: u32 = 1;

/// BT.709 primaries and D65 white, as (x, y): the colour an SDR capture of it converts to. An
/// HDR capture carries colour past them.
const SRGB: [(f64, f64); 4] = [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06), (0.3127, 0.3290)];

/// `[[class alloc] init]` for a class [`available`] checked.
fn new(class: &CStr) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(class)?;
    // SAFETY: `alloc` then the verified `init` on a fresh allocation, which answers nil on
    // failure.
    unsafe {
        let raw: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![raw, init]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client's size is the panel at every mode; an unknown one sizes the mode at 96 DPI.
    #[test]
    fn the_panel_size_is_the_clients() {
        assert_eq!(panel_mm(3840, 2160, Some((598, 336))), (598.0, 336.0));
        assert_eq!(panel_mm(1920, 1080, Some((598, 336))), (598.0, 336.0));
        assert_eq!(panel_mm(3840, 2160, None).0.round(), 1016.0);
    }

    /// The presence check reads the runtime alone and creates nothing.
    #[test]
    fn the_presence_check_agrees_with_what_is_missing() {
        let any =
            missing(&skylight_checks()).is_none() || missing(&coregraphics_checks()).is_none();
        assert_eq!(any, available());
    }

    /// The structs SkyLight takes encode as its selectors spell them.
    #[test]
    fn the_skylight_structs_encode_as_the_runtime_spells_them() {
        assert!(PairF::ENCODING.equivalent_to_str("{?=ff}"));
        assert!(PairU::ENCODING.equivalent_to_str("{?=II}"));
        assert!(Chroma::ENCODING.equivalent_to_str("{?={?=ff}{?=ff}{?=ff}{?=ff}}"));
    }
}
