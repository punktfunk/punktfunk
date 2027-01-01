//! Stream a physical head the compositor already has, not a virtual output.
//! See `design/per-monitor-portal-capture.md`; Windows: `design/windows-wgc-capture.md` §4.6.
//!
//! Implements [`VirtualDisplay`] so it drops into the session machinery, but
//! creates nothing. [`DisplayOwnership::External`] is the contract: no keep-alive,
//! no topology, no reuse — the registry must not disable, re-position, or restore
//! a monitor the user is sitting in front of.
//!
//! `create()` ignores the [`Screen`](crate::Screen) it is handed. A panel runs at the mode
//! the user set; the client scales. Which head a session mirrors is the device's screen
//! (`policy::DisplayTarget`); [`streamed`] lists the heads live mirrors hold, so a
//! second device is not handed a head another one streams.

use super::backend::{DisplayOwnership, VirtualDisplay, VirtualOutput};
use super::monitors;
use crate::Compositor;
use anyhow::{bail, Context, Result};

/// An existing-head recording: PipeWire node plus optional remote fd.
///
/// `remote_fd` is `None` when KWin/Mutter publish on the user's daemon. Portal
/// backends (sway/xdpw, Hyprland/xdph) defer their cast, whose start returns the
/// sandboxed fd — the same split their virtual-output paths already make.
#[cfg(target_os = "linux")]
pub(crate) struct MirrorStream {
    pub node_id: u32,
    pub remote_fd: Option<std::os::fd::OwnedFd>,
    /// Portal-negotiated cursor mode. Compositor-protocol backends (KWin/Mutter/gamescope)
    /// get what they ask for, so they leave this `None`.
    pub cursor_mode: Option<crate::portal_cursor::Mode>,
    /// Dropping this ends the recording. Does not own the monitor.
    pub keepalive: Box<dyn Send>,
    /// The portal cast the capture starts when it cannot read the head directly (Hyprland,
    /// sway). The node and fd above are then empty.
    pub deferred: Option<super::backend::DeferredCast>,
}

#[cfg(target_os = "linux")]
impl MirrorStream {
    /// This stream as a session cast ([`VirtualDisplay::join_cast`]).
    pub(crate) fn into_cast(self) -> super::backend::SessionCast {
        match self.deferred {
            Some(start) => super::backend::SessionCast::Deferred(start),
            None => {
                super::backend::SessionCast::Live((self.node_id, self.remote_fd, self.keepalive))
            }
        }
    }
}

/// Streams an existing monitor, named by connector.
pub struct MirrorDisplay {
    compositor: Compositor,
    connector: String,
    /// The device this mirror streams to (fingerprint hex), for [`streamed`].
    device: Option<String>,
    hw_cursor: bool,
    last_cursor_mode: Option<crate::portal_cursor::Mode>,
}

impl MirrorDisplay {
    pub fn new(compositor: Compositor, connector: String) -> Result<Self> {
        Ok(MirrorDisplay {
            compositor,
            connector,
            device: None,
            hw_cursor: false,
            last_cursor_mode: None,
        })
    }
}

/// A head a live mirror streams, and the device it streams to.
struct Streamed {
    claim: u64,
    connector: String,
    description: String,
    device: Option<String>,
}

/// Heads live mirrors stream, oldest first.
static STREAMED: std::sync::Mutex<Vec<Streamed>> = std::sync::Mutex::new(Vec::new());

/// A head in [`STREAMED`] for as long as the output's keepalive holds this.
struct Streaming(u64);

impl Streaming {
    fn claim(head: &monitors::PhysicalMonitor, device: Option<String>) -> Streaming {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let claim = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut live = STREAMED.lock().unwrap_or_else(|e| e.into_inner());
        live.push(Streamed {
            claim,
            connector: head.connector.clone(),
            description: head.description.clone(),
            device,
        });
        Streaming(claim)
    }
}

impl Drop for Streaming {
    fn drop(&mut self) {
        let mut live = STREAMED.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|s| s.claim != self.0);
    }
}

/// Every head a live mirror streams, with the device it streams to.
pub(crate) fn streamed() -> Vec<(String, Option<String>)> {
    let live = STREAMED.lock().unwrap_or_else(|e| e.into_inner());
    live.iter()
        .map(|s| (s.connector.clone(), s.device.clone()))
        .collect()
}

/// The description of the head `device` streams. The newest mirror answers while the device's
/// earlier one still ends.
pub(crate) fn streamed_to(device: Option<&str>) -> Option<String> {
    let live = STREAMED.lock().unwrap_or_else(|e| e.into_inner());
    let own = live.iter().rev().find(|s| s.device.as_deref() == device);
    own.map(|s| s.description.clone())
}

/// The kind of a display that shows one of `compositor`'s own outputs.
pub(crate) fn kind(compositor: Compositor) -> crate::DisplayKind {
    crate::DisplayKind::Mirror(compositor)
}

impl VirtualDisplay for MirrorDisplay {
    fn kind(&self) -> crate::DisplayKind {
        kind(self.compositor)
    }

    fn set_hw_cursor(&mut self, on: bool) {
        self.hw_cursor = on;
    }

    fn hw_cursor(&self) -> bool {
        self.hw_cursor
    }

    fn last_portal_cursor_mode(&self) -> Option<crate::PortalCursorMode> {
        self.last_cursor_mode
    }

    fn set_client_identity(&mut self, fingerprint: Option<[u8; 32]>) {
        self.device = crate::policy::fp_hex(fingerprint);
    }

    fn ownership(&self) -> DisplayOwnership {
        // Asked before `create` can declare `External`. The default `Owned` would claim
        // a head we did not make and must not pool.
        DisplayOwnership::External
    }

    fn create(&mut self, _screen: &crate::Screen) -> Result<VirtualOutput> {
        #[cfg(target_os = "windows")]
        return self.create_windows();
        #[cfg(target_os = "macos")]
        return self.create_macos();
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        self.create_cast()
    }
}

impl MirrorDisplay {
    /// Windows: the monitor itself is the output. Nothing is created; the keepalive holds only
    /// the head's [`Streaming`] claim. The capture worker opens the monitor by the name resolved
    /// here, and the target carries no driver process because no driver is involved.
    #[cfg(target_os = "windows")]
    fn create_windows(&mut self) -> Result<VirtualOutput> {
        let inventory = pf_win_display::display_events::snapshot_or_query()
            .targets
            .to_vec();
        let monitors = monitors::from_inventory(inventory.clone());
        let target = monitors::resolve(&monitors, &self.connector)?;
        check_mirrorable(target, self.compositor)?;
        let head = inventory
            .iter()
            .find(|t| t.gdi_name == target.connector)
            .with_context(|| {
                format!("monitor {:?} left the display inventory", target.connector)
            })?;
        tracing::info!(
            connector = %target.connector,
            mode = %target.mode_label(),
            at = %format!("+{}+{}", target.x, target.y),
            target_id = head.target_id,
            "mirroring an existing monitor (no virtual display created)"
        );
        let dims = (target.width, target.height, refresh_hz(target.refresh_mhz));
        let claim = Streaming::claim(target, self.device.clone());
        let mut out = VirtualOutput::owned(0, Some(dims), Box::new(claim));
        out.refresh_mhz = Some(target.refresh_mhz);
        out.win_capture = Some(pf_frame::dxgi::WinCaptureTarget {
            adapter_luid: head.key.adapter_luid,
            gdi_name: head.gdi_name.clone(),
            target_id: head.target_id,
            wudf_pid: 0,
            cursor_excluded: false,
        });
        out.ownership = DisplayOwnership::External;
        Ok(out)
    }

    /// macOS: the display itself is the output, as on Windows. It carries the display's
    /// `CGDirectDisplayID`, which ScreenCaptureKit opens; the keepalive holds the claim only.
    /// A sleeping display is woken first: it lists disabled and paints nothing to capture.
    #[cfg(target_os = "macos")]
    fn create_macos(&mut self) -> Result<VirtualOutput> {
        crate::macos::wake_displays();
        let monitors = monitors::list(self.compositor)?;
        let target = monitors::resolve(&monitors, &self.connector)?;
        check_mirrorable(target, self.compositor)?;
        let display_id: u32 = target
            .connector
            .parse()
            .with_context(|| format!("read display id {:?}", target.connector))?;
        tracing::info!(
            display_id,
            mode = %target.mode_label(),
            at = %format!("+{}+{}", target.x, target.y),
            "mirroring an existing display (no virtual display created)"
        );
        let dims = (target.width, target.height, refresh_hz(target.refresh_mhz));
        let claim = Streaming::claim(target, self.device.clone());
        let mut out = VirtualOutput::owned(0, Some(dims), Box::new(claim));
        out.refresh_mhz = Some(target.refresh_mhz).filter(|&mhz| mhz > 0);
        out.cg_display = Some(display_id);
        out.ownership = DisplayOwnership::External;
        Ok(out)
    }

    /// A compositor cast of the head: every backend but Windows and macOS. A powered-off head
    /// is lit first (`panel_dpms::wake_head`): it paints nothing to capture. So is one a game
    /// stream has disabled on KWin, which is listed without a mode until it is back, and one kept
    /// dark on GNOME for an unlock (`mutter::dark::light`).
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    fn create_cast(&mut self) -> Result<VirtualOutput> {
        #[cfg(target_os = "linux")]
        crate::mutter::dark::light();
        // Resolve first: geometry for the input anchor, and "that monitor is gone"
        // before any compositor call. `resolve` never substitutes another head.
        let list = || {
            monitors::list(self.compositor)
                .with_context(|| format!("enumerate monitors to mirror {:?}", self.connector))
        };
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut monitors = list()?;
        #[cfg(target_os = "linux")]
        {
            let target = monitors::resolve(&monitors, &self.connector)?;
            if !target.enabled && crate::panel_dpms::enable_held(&target.connector)? {
                monitors = list()?;
            }
        }
        let target = monitors::resolve(&monitors, &self.connector)?;
        check_mirrorable(target, self.compositor)?;
        #[cfg(target_os = "linux")]
        if crate::panel_dpms::wake_head(self.compositor, &target.connector)
            .with_context(|| format!("wake the powered-off monitor {:?}", target.connector))?
        {
            tracing::info!(
                connector = %target.connector,
                "powered-off monitor woken for the mirror stream"
            );
        }
        let (mut out, cursor_mode) = attach(self.compositor, target, self.hw_cursor)?;
        self.last_cursor_mode = cursor_mode;
        tracing::info!(
            connector = %target.connector,
            mode = %target.mode_label(),
            at = %format!("+{}+{}", target.x, target.y),
            node_id = out.node_id,
            "mirroring an existing monitor (no virtual display created)"
        );

        // Dropping the keepalive stops the cast and frees the head; we created nothing to restore.
        let claim = Streaming::claim(target, self.device.clone());
        let cast = std::mem::replace(&mut out.keepalive, Box::new(()));
        out.keepalive = Box::new((cast, claim));
        Ok(out)
    }
}

/// The head `target` as an output, and the cursor mode of its cast. Changes nothing on the
/// desktop and makes no [`Streaming`] claim: the caller lights a powered-off head first.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(crate) fn attach(
    compositor: Compositor,
    target: &monitors::PhysicalMonitor,
    hw_cursor: bool,
) -> Result<(VirtualOutput, Option<crate::portal_cursor::Mode>)> {
    let dims = (target.width, target.height, refresh_hz(target.refresh_mhz));
    let stream = cast_output(compositor, &target.connector, hw_cursor)?;
    let mut out = VirtualOutput::owned(stream.node_id, Some(dims), stream.keepalive);
    out.refresh_mhz = Some(target.refresh_mhz);
    out.remote_fd = stream.remote_fd;
    out.deferred_cast = stream.deferred;
    out.ownership = DisplayOwnership::External;
    // Host aims input; this crate must not depend on pf-inject. Connector equals
    // `wl_output.name` on wlroots/Hyprland; libei selects by region and cannot use it.
    out.output_name = Some(target.connector.clone());
    Ok((out, stream.cursor_mode))
}

/// A cast of the output `connector` that `compositor` already has, a monitor or one of ours. With
/// `hw_cursor` the pointer comes beside the picture, where the compositor can do that.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(crate) fn cast_output(
    compositor: Compositor,
    connector: &str,
    hw_cursor: bool,
) -> Result<MirrorStream> {
    Ok(match compositor {
        #[cfg(target_os = "linux")]
        Compositor::Kwin => crate::kwin::stream_existing_output(connector, hw_cursor)?,
        #[cfg(target_os = "linux")]
        Compositor::Mutter => crate::mutter::stream_existing_output(connector, hw_cursor)?,
        #[cfg(target_os = "linux")]
        Compositor::Wlroots => {
            crate::portal_cast::stream_existing_output(&crate::wlroots::SELECTOR, connector)
        }
        #[cfg(target_os = "linux")]
        Compositor::Niri => crate::niri::stream_existing_output(connector, hw_cursor)?,
        #[cfg(target_os = "linux")]
        Compositor::Umbriel => crate::umbriel::stream_existing_output(connector),
        #[cfg(target_os = "linux")]
        Compositor::Mango => crate::mango::stream_existing_output(connector),
        Compositor::Aqueous => crate::aqueous::stream_existing_output(connector),
        #[cfg(target_os = "linux")]
        Compositor::Hyprland => {
            crate::portal_cast::stream_existing_output(&crate::hyprland::SELECTOR, connector)
        }
        // A gamescope that drives a real head. Nested and headless ones list no monitor.
        #[cfg(target_os = "linux")]
        Compositor::Gamescope => crate::gamescope::stream_existing_output(connector, hw_cursor)?,
        #[cfg(target_os = "linux")]
        Compositor::Windows => bail!("mirroring needs a Linux backend"),
        // The Linux match is exhaustive: a new `Compositor` is a compile error here.
        #[cfg(not(target_os = "linux"))]
        other => bail!(
            "mirroring an existing monitor is not supported on the {} backend",
            other.id()
        ),
    })
}

/// Refuse heads a compositor would otherwise answer with silence or a black stream.
fn check_mirrorable(target: &monitors::PhysicalMonitor, compositor: Compositor) -> Result<()> {
    if !target.enabled {
        bail!(
            "monitor {:?} is disabled — enable it before streaming it",
            target.connector
        );
    }
    if target.managed {
        // Which names are ours by construction is per compositor: `names_ours_conclusively`.
        // Sway names every headless output `HEADLESS-N`, so a refuse would block a real pin.
        if names_ours_conclusively(compositor) {
            bail!(
                "monitor {:?} is one of punktfunk's own virtual displays, not a physical head — \
                 clear the streamed-screen setting to use the normal virtual-display path",
                target.connector
            );
        }
        tracing::warn!(
            connector = %target.connector,
            "the pinned monitor looks like a headless output — on this compositor that name is \
             ambiguous (it may be one of punktfunk's own virtual displays), mirroring it anyway"
        );
    }
    if target.width == 0 || target.height == 0 {
        bail!(
            "monitor {:?} reports no current mode ({}x{}) — it is not driving a signal",
            target.connector,
            target.width,
            target.height
        );
    }
    Ok(())
}

/// Whether `managed` means "ours, for certain".
///
/// Exhaustive: warn-and-proceed is the wrong default — on KWin/Hyprland it
/// streams our own virtual display. A new `Compositor` must fail to compile here.
pub(crate) fn names_ours_conclusively(compositor: Compositor) -> bool {
    match compositor {
        // `Virtual-punktfunk-<id>` and `PF-N` / `PF-<pid>-<n>` are minted only by us.
        Compositor::Kwin
        | Compositor::Hyprland
        | Compositor::Niri
        | Compositor::Umbriel
        | Compositor::Mango
        | Compositor::Aqueous => true,
        // Sway's `HEADLESS-N` includes its own; Mutter has no distinguishing name;
        // gamescope only reports the real DRM head. A hint at most.
        Compositor::Wlroots | Compositor::Mutter | Compositor::Gamescope => false,
        // The inventory reads our EDID manufacturer id, which nothing else carries.
        Compositor::Windows => true,
        // Ours carry a vendor and product no panel reports (`vdisplay/macos.rs`).
        #[cfg(target_os = "macos")]
        Compositor::MacOs => true,
    }
}

/// Whether a capture of the desktop can start now. Windows Graphics Capture shows no lock
/// screen, sign-in screen or admin prompt, and nobody signed in means no user to capture as, so
/// a pinned session that starts on one of them opens the ordinary virtual display instead.
#[cfg(target_os = "windows")]
pub(crate) fn desktop_capturable() -> bool {
    pf_win_display::refresh_secure_desktop();
    !pf_win_display::secure_desktop()
}

/// mHz → whole Hz for [`VirtualOutput::preferred_mode`]. Negotiation treats 0 as
/// "unset", so an unreported refresh becomes 60 — the same default KWin virtual
/// outputs are born with.
fn refresh_hz(mhz: u32) -> u32 {
    let hz = (mhz as f64 / 1000.0).round() as u32;
    if hz == 0 {
        60
    } else {
        hz
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirror_names_the_compositor_that_produces_its_stream() {
        let kwin = MirrorDisplay::new(Compositor::Kwin, "DP-1".into()).unwrap();
        let producer = kwin.kind().compositor().id();
        assert_eq!((kwin.name(), producer), ("mirror", "kwin"));
    }

    fn head(connector: &str) -> monitors::PhysicalMonitor {
        monitors::PhysicalMonitor {
            connector: connector.into(),
            description: "ACME 27".into(),
            width: 2560,
            height: 1440,
            refresh_mhz: 144_000,
            x: 1920,
            y: 0,
            scale: 1.0,
            primary: false,
            enabled: true,
            extent: None,
            managed: false,
        }
    }

    #[test]
    fn a_real_enabled_head_is_mirrorable() {
        assert!(check_mirrorable(&head("DP-2"), Compositor::Kwin).is_ok());
    }

    #[test]
    fn a_disabled_head_is_refused_with_the_reason() {
        let mut m = head("DP-2");
        m.enabled = false;
        let err = check_mirrorable(&m, Compositor::Kwin)
            .unwrap_err()
            .to_string();
        assert!(err.contains("disabled"), "{err}");
    }

    #[test]
    fn one_of_our_own_virtual_displays_is_refused() {
        let mut m = head("Virtual-punktfunk-1");
        m.managed = true;
        let err = check_mirrorable(&m, Compositor::Kwin)
            .unwrap_err()
            .to_string();
        assert!(err.contains("virtual displays"), "{err}");
    }

    /// Sway's `HEADLESS-N` is not proof of ours; refusing would block a headless sway pin.
    #[test]
    fn a_headless_sway_output_is_mirrored_despite_the_ambiguous_name() {
        let mut m = head("HEADLESS-2");
        m.managed = true;
        assert!(check_mirrorable(&m, Compositor::Wlroots).is_ok());
        // Hyprland treats `managed` as conclusive, so the same row is refused there.
        assert!(check_mirrorable(&m, Compositor::Hyprland).is_err());
    }

    /// Missing a naming backend from the `true` arm streams our own virtual display.
    #[test]
    fn the_conclusive_naming_table_is_pinned_per_backend() {
        assert!(names_ours_conclusively(Compositor::Kwin));
        assert!(names_ours_conclusively(Compositor::Hyprland));
        assert!(names_ours_conclusively(Compositor::Niri));
        assert!(names_ours_conclusively(Compositor::Umbriel));
        assert!(names_ours_conclusively(Compositor::Mango));
        assert!(!names_ours_conclusively(Compositor::Wlroots));
        assert!(!names_ours_conclusively(Compositor::Mutter));
        assert!(!names_ours_conclusively(Compositor::Gamescope));
        assert!(names_ours_conclusively(Compositor::Windows));
    }

    /// A mirror is named `mirror` whichever compositor produces it, and its producer is that
    /// compositor's id.
    #[test]
    fn a_mirror_is_named_mirror_on_every_compositor() {
        for (compositor, producer) in [
            (Compositor::Kwin, "kwin"),
            (Compositor::Gamescope, "gamescope"),
            (Compositor::Mutter, "mutter"),
            (Compositor::Wlroots, "wlroots"),
            (Compositor::Hyprland, "hyprland"),
            (Compositor::Niri, "niri"),
            (Compositor::Umbriel, "umbriel"),
            (Compositor::Mango, "mango"),
            (Compositor::Aqueous, "aqueous"),
            (Compositor::Windows, "windows"),
        ] {
            let mirror = MirrorDisplay::new(compositor, "DP-1".into()).unwrap();
            let made_by = mirror.kind().compositor().id();
            assert_eq!((mirror.name(), made_by), ("mirror", producer));
        }
    }

    /// `ownership` is asked before `create` reports it; both must say External.
    #[test]
    fn a_mirrored_head_is_never_registry_poolable() {
        let vd = MirrorDisplay::new(Compositor::Kwin, "DP-2".into()).unwrap();
        assert_eq!(vd.ownership(), DisplayOwnership::External);
    }

    /// Two devices on one head are both listed, and each reads its own head's description.
    #[test]
    fn two_devices_stream_one_head() {
        let (a, b) = (
            Some("a-one-head".to_string()),
            Some("b-one-head".to_string()),
        );
        let first = Streaming::claim(&head("DP-77"), a.clone());
        let second = Streaming::claim(&head("DP-77"), b.clone());
        let on = || {
            let mut on = streamed();
            on.retain(|(connector, _)| connector == "DP-77");
            on
        };
        let row = |device: &Option<String>| ("DP-77".to_string(), device.clone());
        assert_eq!(on(), [row(&a), row(&b)]);
        assert_eq!(streamed_to(b.as_deref()).as_deref(), Some("ACME 27"));
        drop(first);
        assert_eq!((on(), streamed_to(a.as_deref())), (vec![row(&b)], None));
        drop(second);
        assert!(on().is_empty());
    }

    /// Enabled but modeless would negotiate a 0x0 stream.
    #[test]
    fn a_head_with_no_current_mode_is_refused() {
        let mut m = head("DP-2");
        m.width = 0;
        m.height = 0;
        let err = check_mirrorable(&m, Compositor::Kwin)
            .unwrap_err()
            .to_string();
        assert!(err.contains("no current mode"), "{err}");
    }

    #[test]
    fn refresh_rounds_and_never_reports_zero() {
        assert_eq!(refresh_hz(60000), 60);
        assert_eq!(refresh_hz(59940), 60);
        assert_eq!(refresh_hz(119_920), 120);
        assert_eq!(refresh_hz(0), 60);
    }
}
