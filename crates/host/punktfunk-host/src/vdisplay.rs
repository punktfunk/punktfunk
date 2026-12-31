//! `pf-vdisplay` under this crate's name, plus what needs the host's session table: the
//! screen a device gets, checked against the monitors other sessions stream.
//!
//! One live mirror per monitor (`screen-pick.md` D9): absolute input aims at one head per
//! host process, so a second device set to a monitor another one streams gets its own screen.

pub(crate) use pf_vdisplay::*;

use pf_vdisplay::monitors::PhysicalMonitor;
use pf_vdisplay::policy::{DisplayTarget, ScreenPick, ScreenReason};
use punktfunk_core::quic::v2::hello::Role;
use std::time::{Duration, Instant};

/// How long a connect waits for its monitor to light again, the release included. The native
/// handshake ends after 10 s, and stopping the device's earlier session takes up to 1.5 of them.
const RELIGHT_WAIT: Duration = Duration::from_secs(4);

/// The screen `client` gets at a connect: `wanted`, else what the operator set it to
/// ([`screen_target`] without its own pick), or its own screen when that monitor is off,
/// missing, or streamed by another device. A monitor that only the displays kept for `client`
/// keep off is lit again first ([`light_again`]). Blocking.
pub(crate) fn resolve_screen(
    client: Option<[u8; 32]>,
    wanted: Option<DisplayTarget>,
) -> ScreenPick {
    let relight = |want: &str| {
        let connector = want.to_owned();
        let lit = || heads(None).is_ok_and(|h| unavailable(want, Some(&h), &[], None).is_none());
        light_again(
            want,
            mirrors(&DisplayTarget::Monitor(want.into())),
            move || registry::relight(&connector, client),
            lit,
            RELIGHT_WAIT,
        )
    };
    pick(None, policy::fp_hex(client).as_deref(), wanted, relight)
}

/// Run `release` and wait until `lit`, both within `bound`. `false` when `release` released
/// nothing, or the monitor `want` is not lit in time: a release that is still running then goes
/// on, and the session's own display waits its turn behind it. A desktop that is not
/// `capturable` shows a prompt or the lock screen, which the device answers on the virtual
/// display it has, so nothing is released.
fn light_again(
    want: &str,
    capturable: bool,
    release: impl FnOnce() -> bool + Send + 'static,
    lit: impl Fn() -> bool,
    bound: Duration,
) -> bool {
    if !capturable {
        return false;
    }
    let asked = Instant::now();
    let (done, released) = std::sync::mpsc::channel();
    let releasing = std::thread::Builder::new()
        .name("vdisplay-relight".into())
        .spawn(move || done.send(release()));
    if releasing.is_err() || released.recv_timeout(bound) == Ok(false) {
        return false;
    }
    while !lit() {
        if asked.elapsed() >= bound {
            tracing::warn!(connector = %want, waited_ms = bound.as_millis() as u64,
                "monitor did not light again after its virtual display was released");
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    tracing::info!(connector = %want, took_ms = asked.elapsed().as_millis() as u64,
        "monitor lit again for the device set to stream it");
    true
}

/// Whether the monitor a session mirrors, `mirrored` by its connector, can show HDR now. macOS
/// composes PQ from any display, so an SDR panel would stream SDR content as HDR. Elsewhere, and
/// for a session's own screen (`None`), the capture's answer already covers it.
pub(crate) fn mirror_has_hdr(mirrored: Option<&str>) -> bool {
    #[cfg(target_os = "macos")]
    return mirrored.is_none_or(display_hdr);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = mirrored;
        true
    }
}

/// Open the display `client` gets on `compositor` now, by the rules of [`resolve_screen`], and
/// anchor absolute input at it: the monitor it mirrors, or no monitor for its own screen. A
/// running session opens here too, so this lights no monitor again.
pub(crate) fn open_for(
    compositor: Compositor,
    client: Option<[u8; 32]>,
    wanted: Option<DisplayTarget>,
) -> anyhow::Result<Box<dyn VirtualDisplay>> {
    let fp = policy::fp_hex(client);
    let pick = pick(Some(compositor), fp.as_deref(), wanted, |_| false);
    let vd = pf_vdisplay::open_for(compositor, pick.target.clone())?;
    #[cfg(target_os = "linux")]
    crate::aim_capture_anchor(pick.target.into_monitor(), "session open");
    Ok(vd)
}

/// Open the monitor `to` for a stream of `client` that mirrors `from` on `compositor`, and
/// anchor absolute input at it. Never a virtual display: a monitor that is off, missing or
/// streamed by another device is an error, as is a desktop that can't be captured now. On
/// Windows so is a monitor on another GPU, which the session's encoder does not run on.
pub(crate) fn open_monitor(
    compositor: Compositor,
    client: Option<[u8; 32]>,
    from: &str,
    to: &str,
) -> anyhow::Result<Box<dyn VirtualDisplay>> {
    let fp = policy::fp_hex(client);
    let wanted = DisplayTarget::Monitor(to.to_owned());
    let pick = pick(Some(compositor), fp.as_deref(), Some(wanted), |_| false);
    if let Some(reason) = pick.reason {
        anyhow::bail!("open monitor {to:?}: {reason:?}");
    }
    #[cfg(target_os = "windows")]
    {
        let displays = pf_win_display::display_events::snapshot_or_query();
        let gpu = |connector| monitors::gpu_of(&displays.targets, connector);
        if gpu(from) != gpu(to) {
            anyhow::bail!("open monitor {to:?}: it is on another GPU than {from:?}");
        }
    }
    let _ = from;
    let vd = pf_vdisplay::open_for(compositor, pick.target)?;
    if !vd.kind().mirrors() {
        anyhow::bail!("open monitor {to:?}: the desktop can't be mirrored now");
    }
    #[cfg(target_os = "linux")]
    crate::aim_capture_anchor(Some(to.to_owned()), "monitor switch");
    Ok(vd)
}

/// Aim the first screen's absolute input at the monitor `connector` of `compositor`, as the
/// open of its capture does. Blocking: one read of the monitors.
pub(crate) fn aim_input_at(compositor: Compositor, connector: &str) {
    #[cfg(target_os = "linux")]
    {
        crate::aim_capture_anchor(Some(connector.to_owned()), "monitor switch undone");
        let heads = heads(Some(compositor)).unwrap_or_default();
        let mode = monitors::resolve(&heads, connector)
            .ok()
            .map(|m| (m.width, m.height, m.refresh_mhz / 1000));
        crate::inject::aim_at_head(0, Some(connector.to_owned()), mode);
    }
    #[cfg(target_os = "windows")]
    {
        let _ = compositor;
        let displays = pf_win_display::display_events::snapshot_or_query();
        let heads = monitors::list_windows().unwrap_or_default();
        let Ok(head) = monitors::resolve(&heads, connector) else {
            return;
        };
        let target = (displays.targets.iter()).find(|t| t.gdi_name == head.connector);
        if let Some(target) = target {
            let mode = (head.width, head.height, head.refresh_mhz / 1000);
            crate::inject::aim_at_target(0, target.key, Some(mode));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = compositor;
        if let Ok(display) = connector.parse() {
            crate::inject::set_stream_display(Some(display));
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    let _ = (compositor, connector);
}

/// What a live mirror follows after its connect: the screen policy gives its device
/// ([`screen_target`]), and the monitor of the stream it joined. Read again when
/// [`screen_news`] moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Followed {
    policy: DisplayTarget,
    owner: Option<String>,
}

impl Followed {
    /// What the device `client` follows now. `own` is its session's stop flag.
    pub(crate) fn now(
        client: Option<[u8; 32]>,
        may_choose: bool,
        own: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Followed {
        let fp = policy::fp_hex(client);
        let owner = admission::join_target(own).and_then(|(_, display)| display.monitor);
        Followed {
            policy: own_or_main(screen_target(fp.as_deref(), may_choose).0),
            owner,
        }
    }

    /// The monitor a stream of `mirrored` moves to when what it follows went from `self` to
    /// `now`: the one policy names since, or for a device that `shares` its monitor the one its
    /// owner moved to off `mirrored`. `None` keeps the stream where it is: nothing moved, or
    /// policy names the device's own screen, which a connect opens.
    pub(crate) fn moved(&self, now: &Followed, shares: bool, mirrored: &str) -> Option<String> {
        let with_owner = shares
            && now.owner != self.owner
            && (self.owner.as_deref()).is_some_and(|was| was.eq_ignore_ascii_case(mirrored));
        let to = match () {
            _ if with_owner => now.owner.clone(),
            _ if now.policy != self.policy => now.policy.clone().into_monitor(),
            _ => None,
        };
        to.filter(|to| !to.eq_ignore_ascii_case(mirrored))
    }
}

/// The topology the own screen of a session of `client` opens under on `compositor`: `wanted`,
/// then the first-session rule against every other device's screen here, and whether that rule
/// changed it. `None` leaves the backend its own read. Logs when an earlier device decided it.
pub(crate) fn session_topology(
    client: Option<[u8; 32]>,
    wanted: Option<policy::Topology>,
    compositor: Compositor,
) -> (Option<policy::Topology>, bool) {
    let Some(wanted) = wanted else {
        return (None, false);
    };
    let me = policy::fp_hex(client);
    let holders = screen_holders();
    let rule =
        policy::first_session_rule(wanted, me.as_deref(), &holders, compositor.has_primary());
    let Some((kept, first)) = rule else {
        return (Some(wanted), false);
    };
    let first = first
        .as_deref()
        .map_or_else(|| "unknown".into(), device_label);
    tracing::info!(%first, ?wanted, topology = ?kept,
        "monitors stay as the first session left them");
    (Some(kept), true)
}

/// Whether a session on `compositor` plays on the desk, the desktop that holds the box's
/// monitors, where a device's own screen takes a role: not a `seat`'s
/// ([`pf_paths::seat::HostRole::never_a_monitor`]), not a compositor the host starts itself
/// (gamescope), not a macOS without virtual displays (its own screen is the main display), and
/// heads that read (`physical`) list a physical monitor. Heads that cannot be read keep it.
pub(crate) fn on_the_desk(
    seat: bool,
    compositor: Option<Compositor>,
    physical: Option<bool>,
) -> bool {
    #[cfg(target_os = "macos")]
    if compositor == Some(Compositor::MacOs) && !creates_displays() {
        return false;
    }
    let nested = compositor.is_some_and(|c| c.session().is_nested());
    !seat && !nested && physical != Some(false)
}

/// [`on_the_desk`] for a session on `compositor` now. Only on Linux, Windows and macOS hosts.
/// With `read_heads` it asks the compositor for its monitors: blocking, one read. Without, a
/// desktop that may have none still counts, as one whose heads cannot be read does.
pub(crate) fn desk(compositor: Option<Compositor>, read_heads: bool) -> bool {
    let physical = read_heads
        .then(|| heads(compositor).ok())
        .flatten()
        .map(|h| h.iter().any(|m| !m.managed));
    cfg!(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos"
    )) && on_the_desk(
        pf_paths::seat::role().never_a_monitor(),
        compositor,
        physical,
    )
}

/// What a device that joins the desk streams while nobody does: the desk's main monitor while it
/// is on, else the first that is, else the main one a game stream has `off`. Its own screen off
/// the desk ([`on_the_desk`]) and with every monitor off.
fn desk_target(
    seat: bool,
    compositor: Option<Compositor>,
    heads: &[PhysicalMonitor],
    off: Option<&str>,
) -> DisplayTarget {
    let on = || heads.iter().filter(|m| m.enabled && !m.managed);
    let held = || heads.iter().find(|m| Some(m.connector.as_str()) == off);
    let main = (on().find(|m| m.primary))
        .or_else(|| on().next())
        .or_else(held);
    match main.filter(|_| on_the_desk(seat, compositor, Some(true))) {
        Some(m) => DisplayTarget::Monitor(m.connector.clone()),
        None => DisplayTarget::Own,
    }
}

/// [`screen_target`] for a session on `compositor` that joins no stream. A device that joins the
/// desk ([`policy::ClientOverlay::joins_desk`]) gets the desk's monitor when nothing names a
/// screen for it. Blocking for that device: one read of the monitors.
pub(crate) fn set_screen(
    compositor: Option<Compositor>,
    fp: Option<&str>,
    may_choose: bool,
) -> (DisplayTarget, bool) {
    if !policy::prefs().get().joins_desk(fp) || !names_no_screen(fp, may_choose) {
        return screen_target(fp, may_choose);
    }
    let seat = pf_paths::seat::role().never_a_monitor();
    let heads = heads(compositor).unwrap_or_default();
    let off = registry::main_monitor_off();
    (desk_target(seat, compositor, &heads, off.as_deref()), false)
}

/// The mirrors in `streamed` that keep their monitor from the device `me`. A device that shares a
/// monitor ([`DisplayPolicy::shares_monitor`]) is kept off none, and keeps nobody off its own.
fn holding(
    policy: &policy::DisplayPolicy,
    me: Option<&str>,
    mut streamed: Vec<(String, Option<String>)>,
) -> Vec<(String, Option<String>)> {
    let shares = policy.shares_monitor(me);
    streamed.retain(|(_, by)| !shares && !policy.shares_monitor(by.as_deref()));
    streamed
}

/// The monitor the newest live mirror of the device `fp` (hex) streams, and the monitors that
/// other devices keep from it ([`holding`]).
pub(crate) fn streamed_by(fp: &str) -> (Option<String>, Vec<String>) {
    let streamed = streamed_monitors();
    let own = |by: &Option<String>| by.as_deref().is_some_and(|by| by.eq_ignore_ascii_case(fp));
    let mirrored = streamed.iter().rev().find(|(_, by)| own(by));
    let mirrored = mirrored.map(|(connector, _)| connector.clone());
    let kept = holding(&policy::prefs().get(), Some(fp), streamed);
    let anothers = kept.into_iter().filter(|(_, by)| by.is_some() && !own(by));
    (mirrored, anothers.map(|(connector, _)| connector).collect())
}

/// What a device invited to share the screen gets if it connects now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SharedScreen {
    /// The stream that is live, with the name of the device it belongs to.
    Stream(Option<String>),
    /// This monitor, by its description.
    Monitor(String),
    /// A new screen of its own.
    New,
}

/// [`SharedScreen`] now. Blocking: a compositor read while nobody streams.
pub(crate) fn shared_screen() -> SharedScreen {
    if let Some(owner) = admission::streaming() {
        return SharedScreen::Stream(stream_label(owner));
    }
    let compositor = live_compositor();
    let heads = heads(compositor).unwrap_or_default();
    let target = if names_no_screen(None, false) {
        let seat = pf_paths::seat::role().never_a_monitor();
        desk_target(seat, compositor, &heads, None)
    } else {
        screen_target(None, false).0
    };
    let target = own_or_main(target);
    match &target {
        DisplayTarget::Monitor(c)
            if mirrors(&target) && unavailable(c, Some(&heads), &[], None).is_none() =>
        {
            let named = monitors::resolve(&heads, c).map(|m| m.description.clone());
            SharedScreen::Monitor(named.unwrap_or_else(|_| c.clone()))
        }
        _ => SharedScreen::New,
    }
}

/// The name of the device whose stream another one joins, `owner` by its certificate. A Moonlight
/// stream's row has no certificate, so the live sessions name that one.
fn stream_label(owner: Option<[u8; 32]>) -> Option<String> {
    if let Some(fp) = policy::fp_hex(owner) {
        return Some(device_label(&fp));
    }
    let mut live = crate::session_status::snapshot().into_iter();
    live.find(|s| s.plane == crate::events::Plane::Gamestream)?
        .client_name
}

/// The role an own screen takes under `topology`. Without a main screen (`primary` false)
/// `primary` extends, so it is the second screen.
pub(crate) fn role_of(topology: policy::Topology, primary: bool) -> Role {
    match topology {
        policy::Topology::Exclusive => Role::Only,
        policy::Topology::Primary if primary => Role::Main,
        policy::Topology::Primary | policy::Topology::Extend | policy::Topology::Auto => {
            Role::Second
        }
    }
}

/// Whether `seat`'s gamescope shows HDR content now. One that is not up shows none.
/// Blocking: X round trips.
pub(crate) fn hdr_content_now(seat: Option<&str>) -> bool {
    #[cfg(target_os = "linux")]
    {
        GamescopeHdrContent::default().poll(seat).unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = seat;
        false
    }
}

/// The heads of `compositor`, else of the live session's. Blocking: one compositor IPC.
pub(crate) fn heads(compositor: Option<Compositor>) -> anyhow::Result<Vec<PhysicalMonitor>> {
    #[cfg(windows)]
    {
        let _ = compositor;
        monitors::list_windows()
    }
    #[cfg(not(windows))]
    {
        compositor.map_or_else(detect, Ok).and_then(monitors::list)
    }
}

/// The pairing label of the device `fp` (hex) as its live session shows it, else its prefix.
pub(crate) fn device_label(fp: &str) -> String {
    crate::session_status::snapshot()
        .into_iter()
        .find(|s| crate::session_status::is_client(&s.client, fp))
        .and_then(|s| s.client_name)
        .unwrap_or_else(|| fp.chars().take(12).collect())
}

/// [`resolve_screen`] for the device `fp`, against the heads of `compositor`. `relight` gets the
/// name of a wanted monitor that is off, and says whether it lit it. The pick names what an own
/// screen is here ([`own_or_main`]).
fn pick(
    compositor: Option<Compositor>,
    fp: Option<&str>,
    wanted: Option<DisplayTarget>,
    relight: impl FnOnce(&str) -> bool,
) -> ScreenPick {
    let picked = pick_target(compositor, fp, wanted, relight);
    ScreenPick {
        target: own_or_main(picked.target),
        ..picked
    }
}

/// `target`, with the main display for an own screen on a macOS without virtual displays.
fn own_or_main(target: DisplayTarget) -> DisplayTarget {
    #[cfg(target_os = "macos")]
    if matches!(target, DisplayTarget::Own) && !creates_displays() {
        return DisplayTarget::Monitor(monitors::main_display());
    }
    target
}

/// [`pick`] before [`own_or_main`].
fn pick_target(
    compositor: Option<Compositor>,
    fp: Option<&str>,
    wanted: Option<DisplayTarget>,
    relight: impl FnOnce(&str) -> bool,
) -> ScreenPick {
    let (target, locked) = match wanted {
        Some(t) => (t, pf_host_config::config().capture_monitor.is_some()),
        None => screen_target(fp, false),
    };
    let DisplayTarget::Monitor(want) = &target else {
        return ScreenPick {
            target,
            locked,
            reason: None,
        };
    };
    let listed = || {
        if cfg!(any(
            target_os = "linux",
            target_os = "windows",
            target_os = "macos"
        )) {
            heads(compositor).ok()
        } else {
            Some(Vec::new())
        }
    };
    let held = holding(&policy::prefs().get(), fp, streamed_monitors());
    let reason = unavailable_now(want, listed, &held, fp, relight);
    let Some(reason) = reason else {
        return ScreenPick {
            target,
            locked,
            reason: None,
        };
    };
    let device = fp.map_or("anonymous".into(), |f| {
        f.chars().take(12).collect::<String>()
    });
    match &reason {
        ScreenReason::Taken(by) => tracing::info!(connector = %want, by = %by, device = %device,
            "screen is streamed by another device; this device gets its own screen"),
        _ => tracing::warn!(connector = %want, reason = ?reason, device = %device,
            "screen is off or missing; this device gets its own screen"),
    }
    ScreenPick {
        target: DisplayTarget::Own,
        locked,
        reason: Some(reason),
    }
}

/// [`unavailable`] among the heads `read` lists, read again when `relight` lit a monitor that
/// is off.
fn unavailable_now(
    want: &str,
    read: impl Fn() -> Option<Vec<PhysicalMonitor>>,
    streamed: &[(String, Option<String>)],
    me: Option<&str>,
    relight: impl FnOnce(&str) -> bool,
) -> Option<ScreenReason> {
    match unavailable(want, read().as_deref(), streamed, me) {
        Some(ScreenReason::Off) if relight(want) => {
            unavailable(want, read().as_deref(), streamed, me)
        }
        reason => reason,
    }
}

/// Why the monitor `want` cannot stream to the device `me`: off or missing among `heads`, or
/// in `streamed` to another named device. Unreadable `heads` leave the verdict to the mirror.
/// A mirror that names no device holds nothing: it cannot be told from `me` itself.
fn unavailable(
    want: &str,
    heads: Option<&[PhysicalMonitor]>,
    streamed: &[(String, Option<String>)],
    me: Option<&str>,
) -> Option<ScreenReason> {
    if let Some(heads) = heads {
        // Only our own outputs, or none: a nested or headless session has no desk to mirror.
        if heads.iter().all(|h| h.managed) {
            return Some(ScreenReason::Missing);
        }
        match monitors::resolve(heads, want) {
            Err(_) => return Some(ScreenReason::Missing),
            Ok(m) if !m.enabled => return Some(ScreenReason::Off),
            Ok(_) => {}
        }
    }
    let by = streamed.iter().find_map(|(connector, owner)| {
        let owner = owner.as_deref()?;
        (connector.eq_ignore_ascii_case(want) && Some(owner) != me).then_some(owner)
    })?;
    Some(ScreenReason::Taken(device_label(by)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(connector: &str, enabled: bool) -> PhysicalMonitor {
        PhysicalMonitor {
            connector: connector.into(),
            description: "ACME 27".into(),
            width: 2560,
            height: 1440,
            refresh_mhz: 60_000,
            x: 0,
            y: 0,
            scale: 1.0,
            primary: false,
            enabled,
            extent: None,
            managed: false,
        }
    }

    /// Off and missing heads fall back; a head another named device streams is taken, the
    /// device's own mirror and an unnamed one are not.
    #[test]
    fn a_monitor_falls_back_when_off_missing_or_taken() {
        let heads = [head("DP-1", true), head("HDMI-A-1", false)];
        let none: &[(String, Option<String>)] = &[];
        assert_eq!(unavailable("DP-1", Some(&heads), none, Some("aa")), None);
        assert_eq!(
            unavailable("HDMI-A-1", Some(&heads), none, Some("aa")),
            Some(ScreenReason::Off)
        );
        assert_eq!(
            unavailable("DP-9", Some(&heads), none, Some("aa")),
            Some(ScreenReason::Missing)
        );
        assert_eq!(unavailable("DP-9", None, none, Some("aa")), None, "unread");

        let tv = "bb22".repeat(16);
        let streamed = [("dp-1".to_string(), Some(tv.clone()))];
        assert_eq!(
            unavailable("DP-1", Some(&heads), &streamed, Some("aa")),
            Some(ScreenReason::Taken(tv[..12].to_string()))
        );
        assert_eq!(
            unavailable("DP-1", Some(&heads), &streamed, Some(&tv)),
            None
        );
        let unnamed = [("DP-1".to_string(), None)];
        assert_eq!(
            unavailable("DP-1", Some(&heads), &unnamed, Some("aa")),
            None
        );
    }

    /// A mirror moves when policy names another monitor for its device, and a device that
    /// shares a monitor moves with the stream it watched. Policy that names the device's own
    /// screen, the monitor it streams already, or nothing new moves nothing.
    #[test]
    fn a_mirror_follows_its_policy_and_the_stream_it_shares() {
        let follows = |policy: &str, owner: Option<&str>| Followed {
            policy: match policy {
                "own" => DisplayTarget::Own,
                monitor => DisplayTarget::Monitor(monitor.into()),
            },
            owner: owner.map(str::to_owned),
        };
        // (followed before, followed now, shares its monitor, streams, moves to)
        for (was, now, shares, mirrored, want) in [
            (
                follows("DP-1", None),
                follows("DP-2", None),
                false,
                "DP-1",
                Some("DP-2"),
            ),
            (
                follows("DP-1", None),
                follows("dp-1", None),
                false,
                "DP-1",
                None,
            ),
            (
                follows("DP-1", None),
                follows("DP-1", None),
                false,
                "DP-1",
                None,
            ),
            (
                follows("DP-1", None),
                follows("own", None),
                false,
                "DP-1",
                None,
            ),
            // A connect's wish outranked policy: the stream moves once policy does.
            (
                follows("own", None),
                follows("DP-2", None),
                false,
                "DP-3",
                Some("DP-2"),
            ),
            (
                follows("own", None),
                follows("DP-3", None),
                false,
                "DP-3",
                None,
            ),
            // Another device's stream is no reason to move.
            (
                follows("own", Some("DP-1")),
                follows("own", Some("DP-2")),
                false,
                "DP-1",
                None,
            ),
            (
                follows("own", Some("DP-1")),
                follows("own", Some("DP-2")),
                true,
                "DP-1",
                Some("DP-2"),
            ),
            // The stream it shares moved, and it was not watching that one.
            (
                follows("own", Some("DP-1")),
                follows("own", Some("DP-2")),
                true,
                "DP-3",
                None,
            ),
            (
                follows("own", Some("DP-1")),
                follows("own", None),
                true,
                "DP-1",
                None,
            ),
        ] {
            let to = was.moved(&now, shares, mirrored);
            assert_eq!(to.as_deref(), want, "{was:?} -> {now:?}, shares {shares}");
        }
    }

    /// The desk's main monitor while it is on, else the first that is. A seat, a compositor the
    /// host starts itself, a screen of ours and a desk with every monitor off give none.
    #[test]
    fn the_desk_s_monitor_is_the_main_one_that_is_on() {
        let main = |connector: &str, enabled| PhysicalMonitor {
            primary: true,
            ..head(connector, enabled)
        };
        let ours = PhysicalMonitor {
            managed: true,
            ..main("Virtual-1", true)
        };
        let desk = [head("DP-1", true), main("DP-2", true)];
        let dark = [ours.clone(), main("DP-2", false), head("DP-3", true)];
        let off = [ours, main("DP-2", false)];
        let monitor = |c: &str| DisplayTarget::Monitor(c.into());
        for (heads, seat, held, want) in [
            (&desk[..], false, None, monitor("DP-2")),
            (&dark[..], false, Some("DP-2"), monitor("DP-3")),
            (&off[..], false, None, DisplayTarget::Own),
            (&off[..], false, Some("DP-2"), monitor("DP-2")),
            (&off[..], false, Some("DP-9"), DisplayTarget::Own),
            (&[][..], false, None, DisplayTarget::Own),
            (&desk[..], true, None, DisplayTarget::Own),
        ] {
            assert_eq!(desk_target(seat, None, heads, held), want, "{heads:?}");
        }
        #[cfg(target_os = "linux")]
        for (compositor, want) in [
            (Compositor::Kwin, monitor("DP-2")),
            (Compositor::Gamescope, DisplayTarget::Own),
        ] {
            assert_eq!(desk_target(false, Some(compositor), &desk, None), want);
        }
    }

    /// A second device set to a streamed monitor gets its own screen, also where every device
    /// joins streams. One invited to the shared screen streams the monitor too, and leaves it to
    /// the device it belongs to.
    #[test]
    fn only_an_invited_device_shares_a_streamed_monitor() {
        use policy::{ClientOverlay, DisplayPolicy, ModeConflict};
        let mut p = DisplayPolicy::default();
        let mut row = ClientOverlay::default();
        row.mode_conflict = Some(ModeConflict::Join);
        p.clients.insert("joins".into(), row.clone());
        row.joins_desk = Some(true);
        p.clients.insert("friend".into(), row.clone());
        p.clients.insert("another friend".into(), row);
        let heads = [head("DP-1", true)];
        let taken = |by: &str, me: &str| {
            let streamed = vec![("DP-1".to_string(), Some(by.to_string()))];
            let held = holding(&p, Some(me), streamed);
            unavailable("DP-1", Some(&heads), &held, Some(me)).is_some()
        };
        assert!(taken("owner", "second") && taken("owner", "joins"));
        assert!(taken("joins", "owner"));
        assert!(!taken("owner", "friend") && !taken("friend", "another friend"));
        assert!(!taken("friend", "owner"), "the friend left it to the owner");
    }

    /// The desk's monitor is for a device that joins the desk while nothing names a screen for
    /// it. One that only joins streams gets its own.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_named_screen_comes_before_the_desk_s_monitor() {
        const TEST: &str = "a_named_screen_comes_before_the_desk_s_monitor";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let set = |host: Option<DisplayTarget>, own: Option<DisplayTarget>| {
            let stored = policy::prefs().update(|p| {
                p.screen = host.clone();
                for device in ["friend", "second"] {
                    let row = p.clients.entry(device.into()).or_default();
                    row.mode_conflict = Some(policy::ModeConflict::Join);
                    row.joins_desk = (device == "friend").then_some(true);
                    row.screen = own.clone();
                }
                true
            });
            assert!(stored.unwrap());
        };
        let target = |device| set_screen(None, Some(device), false).0;
        let tv = DisplayTarget::Monitor("HDMI-A-9".into());
        set(None, None);
        // A Linux test reads no monitors; macOS lists the ones it has.
        let desk = desk_target(false, None, &heads(None).unwrap_or_default(), None);
        assert_eq!(
            (target("friend"), target("second")),
            (desk, DisplayTarget::Own)
        );
        set(Some(tv.clone()), None);
        assert_eq!(
            (target("friend"), target("second")),
            (tv.clone(), tv.clone())
        );
        set(Some(tv), Some(DisplayTarget::Own));
        assert_eq!(target("friend"), DisplayTarget::Own);
    }

    /// How long [`connect`] waits for the monitor.
    const BOUND: Duration = Duration::from_millis(600);

    /// A desk whose monitor `DP-1` is off, at one connect: `capturable`, what the release does
    /// (`releases`, `None` never returns in time) and whether the monitor then lights. Answers
    /// why the device does not get it, whether a release was asked for, and the wait.
    fn connect(
        capturable: bool,
        releases: Option<bool>,
        lights: bool,
    ) -> (Option<ScreenReason>, bool, Duration) {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::sync::Arc;
        let (lit, asked) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let (light, ask): (_, Arc<AtomicBool>) = (lit.clone(), Arc::clone(&asked));
        let release = move || {
            ask.store(true, SeqCst);
            if releases.is_none() {
                std::thread::sleep(BOUND * 10);
            }
            light.store(releases == Some(true) && lights, SeqCst);
            releases == Some(true)
        };
        let began = Instant::now();
        let reason = unavailable_now(
            "DP-1",
            || Some(vec![head("DP-1", lit.load(SeqCst))]),
            &[],
            Some("aa"),
            |want| light_again(want, capturable, release, || lit.load(SeqCst), BOUND),
        );
        (reason, asked.load(SeqCst), began.elapsed())
    }

    /// The prompt is gone: the kept display is released and the device gets its monitor.
    #[test]
    fn a_reconnect_returns_to_the_monitor_the_host_turned_off() {
        let (reason, asked, _) = connect(true, Some(true), true);
        assert_eq!((reason, asked), (None, true));
    }

    /// Otherwise the device gets its own screen, as off: at a prompt with the kept display left
    /// alone, at once where the release is refused (a session uses the display, or the operator
    /// turned the monitor off), and after the wait where the monitor or the release is late.
    #[test]
    fn a_monitor_that_does_not_light_leaves_the_device_its_own_screen() {
        let off = Some(ScreenReason::Off);
        let (reason, asked, _) = connect(false, Some(true), true);
        assert_eq!((&reason, asked), (&off, false), "prompt still up");
        let (reason, asked, took) = connect(true, Some(false), true);
        assert_eq!((&reason, asked), (&off, true), "release refused");
        assert!(took < BOUND, "waited {took:?}");
        for releases in [Some(true), None] {
            let (reason, _, took) = connect(true, releases, false);
            assert_eq!(reason, off, "{releases:?}");
            assert!(took < BOUND * 3, "waited {took:?}");
        }
    }

    /// A macOS session's own screen is a virtual display with a role on the desk, or without
    /// the classes the main display, which it mirrors. A monitor mirrors either way.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_macos_own_screen_is_virtual_where_macos_makes_one() {
        let pick = resolve_screen(None, Some(DisplayTarget::Own));
        let desk = on_the_desk(false, Some(Compositor::MacOs), Some(true));
        if creates_displays() {
            assert_eq!(pick.target, DisplayTarget::Own);
            assert!(!mirrors(&pick.target) && desk);
        } else {
            let main = DisplayTarget::Monitor(monitors::main_display());
            assert_eq!(pick.target, main);
            assert!(mirrors(&pick.target) && !desk);
        }
        assert!(mirrors(&DisplayTarget::Monitor("5".into())));
    }
}
