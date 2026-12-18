//! The refresh rate a Windows monitor shows, off its active display path.
//!
//! Windows states a monitor's rate twice. Its display mode (`EnumDisplaySettingsW`, which SDL
//! reads) gives whole hertz. Its display path gives the exact rate, so 59.94 Hz is not 59. With
//! Dynamic refresh rate (DRR) on, the path holds two rates: `targetInfo.refreshRate` is the lower
//! rate Windows shows apps, 60 Hz on a 120 Hz panel, and the target mode's `vSyncFreq` is the
//! rate the panel is driven at. `DISPLAYCONFIG_PATH_BOOST_REFRESH_RATE` on the path marks DRR.
//! The display mode states the lower rate there too.

/// The rates a monitor's active display path states, in millihertz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PathRates {
    /// `targetInfo.refreshRate`: under DRR, the lower rate apps are shown.
    path: Option<u32>,
    /// The target mode's `vSyncFreq`, read only when the path is under DRR.
    boosted: Option<u32>,
}

/// The rate a monitor shows, in millihertz, from `stated`, the rate its display mode states, and
/// its display path's rates. Under DRR the boosted rate. Else the path's rate where it is within
/// a hertz of `stated`, or where `stated` is 0 or 1 Hz, Windows' "hardware default". Else
/// `stated`.
fn shown(stated: u32, path: Option<PathRates>) -> u32 {
    let Some(path) = path else {
        return stated;
    };
    if let Some(boosted) = path.boosted {
        return boosted;
    }
    match path.path {
        Some(p) if stated <= 1000 || p.abs_diff(stated) < 1000 => p,
        _ => stated,
    }
}

/// Whether a stream at `mhz` needs DRR's boosted rate: the path is under DRR and `mhz` is more
/// than a hertz above the lower rate.
fn boosts_past(path: Option<PathRates>, mhz: u32) -> bool {
    matches!(path, Some(PathRates { path: Some(lower), boosted: Some(_) })
        if mhz.saturating_sub(lower) > 1000)
}

/// A rational rate in millihertz. `None` for a zero denominator, and for 1 Hz or less, which
/// Windows reports where it does not know the rate.
fn mhz(numerator: u32, denominator: u32) -> Option<u32> {
    let den = u64::from(denominator);
    let mhz = (den > 0).then(|| (u64::from(numerator) * 1000 + den / 2) / den)?;
    u32::try_from(mhz).ok().filter(|&m| m > 1000)
}

/// The rate `monitor` (an `HMONITOR`) shows, in millihertz: [`shown`], given `stated`, the rate
/// its display mode states, or 0 for none.
#[cfg(all(desktop, windows))]
pub fn monitor_shown_mhz(monitor: isize, stated: u32) -> u32 {
    shown(stated, win::path_rates(monitor))
}

/// Whether a stream at `mhz` on `monitor` (an `HMONITOR`) needs the compositor clock boosted:
/// [`boosts_past`].
#[cfg(all(desktop, windows))]
pub fn monitor_boosts_past(monitor: isize, mhz: u32) -> bool {
    boosts_past(win::path_rates(monitor), mhz)
}

#[cfg(all(desktop, windows))]
mod win {
    use super::{mhz, PathRates};
    use windows::Win32::windef::HMONITOR;
    use windows::Win32::wingdi::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_PATH_BOOST_REFRESH_RATE,
        DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
        QDC_VIRTUAL_REFRESH_RATE_AWARE,
    };
    use windows::Win32::winuser::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, GetMonitorInfoW,
        QueryDisplayConfig, MONITORINFO, MONITORINFOEXW,
    };

    /// The rates of the active display path whose source is `monitor`. `None` when Windows
    /// names none.
    pub(super) fn path_rates(monitor: isize) -> Option<PathRates> {
        let mut info = MONITORINFOEXW::default();
        info.base.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `monitor` is a handle Windows gave out; a stale one fails the call. `info` is a
        // local whose `cbSize` names the EX form, which starts with the MONITORINFO the call is
        // typed for.
        let named =
            unsafe { GetMonitorInfoW(monitor as HMONITOR, (&raw mut info).cast::<MONITORINFO>()) };
        if !named.as_bool() {
            return None;
        }
        // Windows 10 refuses the DRR flag, and has no DRR.
        let aware = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_REFRESH_RATE_AWARE;
        let (paths, modes) = [aware, QDC_ONLY_ACTIVE_PATHS]
            .into_iter()
            .find_map(|flags| query(flags as u32))?;
        let path = paths
            .iter()
            .find(|p| source_name(p) == Some(info.szDevice))?;
        let boosted = (path.flags & DISPLAYCONFIG_PATH_BOOST_REFRESH_RATE as u32 != 0)
            .then(|| {
                modes.iter().find(|m| {
                    m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
                        && m.id == path.targetInfo.id
                        && m.adapterId == path.targetInfo.adapterId
                })
            })
            .flatten()
            .and_then(|m| {
                // SAFETY: a mode whose `infoType` is TARGET holds the union's `targetMode` arm.
                let v = unsafe { m.Anonymous.targetMode }
                    .targetVideoSignalInfo
                    .vSyncFreq;
                mhz(v.Numerator, v.Denominator)
            });
        let rate = path.targetInfo.refreshRate;
        Some(PathRates {
            path: mhz(rate.Numerator, rate.Denominator),
            boosted,
        })
    }

    /// The active paths and modes, queried with `flags`. `None` when Windows refuses them.
    fn query(flags: u32) -> Option<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
        let (mut np, mut nm) = (0u32, 0u32);
        // SAFETY: both counts are live locals the call fills.
        if unsafe { GetDisplayConfigBufferSizes(flags, &mut np, &mut nm) } != 0 || np == 0 {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        // SAFETY: each array holds the count passed beside it, and the call writes no more. The
        // topology id is only written under `QDC_DATABASE_CURRENT`, so null is allowed here.
        let rc = unsafe {
            QueryDisplayConfig(
                flags,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return None;
        }
        paths.truncate(np as usize);
        modes.truncate(nm as usize);
        Some((paths, modes))
    }

    /// The GDI device name (`\\.\DISPLAY2`) of `path`'s source.
    fn source_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<[u16; 32]> {
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        name.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        name.header.adapterId = path.sourceInfo.adapterId;
        name.header.id = path.sourceInfo.id;
        // SAFETY: the header states the packet's own type and size, and `name` outlives the call.
        let found = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } == 0;
        found.then_some(name.viewGdiDeviceName)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HZ: u32 = 1000;

    fn path(path: u32, boosted: Option<u32>) -> Option<PathRates> {
        Some(PathRates {
            path: Some(path),
            boosted,
        })
    }

    #[test]
    fn drr_shows_the_boosted_rate() {
        assert_eq!(shown(60 * HZ, path(60 * HZ, Some(120 * HZ))), 120 * HZ);
    }

    #[test]
    fn the_path_refines_a_whole_rate() {
        assert_eq!(shown(59 * HZ, path(59_940, None)), 59_940);
        assert_eq!(shown(60 * HZ, path(59_940, None)), 59_940);
    }

    #[test]
    fn the_path_stands_in_for_the_hardware_default() {
        assert_eq!(shown(0, path(144 * HZ, None)), 144 * HZ);
        assert_eq!(shown(HZ, path(144 * HZ, None)), 144 * HZ);
    }

    #[test]
    fn a_far_path_rate_leaves_the_stated_one() {
        assert_eq!(shown(120 * HZ, path(60 * HZ, None)), 120 * HZ);
        assert_eq!(shown(120 * HZ, None), 120 * HZ);
        let unknown = Some(PathRates {
            path: None,
            boosted: None,
        });
        assert_eq!(shown(120 * HZ, unknown), 120 * HZ);
    }

    #[test]
    fn only_a_rate_past_the_lower_one_boosts() {
        let drr = path(60 * HZ, Some(120 * HZ));
        assert!(boosts_past(drr, 120 * HZ));
        assert!(!boosts_past(drr, 60 * HZ));
        assert!(!boosts_past(drr, 59_940));
        assert!(!boosts_past(path(120 * HZ, None), 120 * HZ));
        assert!(!boosts_past(None, 120 * HZ));
    }

    #[test]
    fn rational_rates() {
        assert_eq!(mhz(60_000, 1001), Some(59_940));
        assert_eq!(mhz(120, 1), Some(120 * HZ));
        assert_eq!(mhz(1, 1), None);
        assert_eq!(mhz(60, 0), None);
    }
}
