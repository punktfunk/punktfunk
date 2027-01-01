//! The state the management API acts on ([`AppState`]), and [`serve`], which brings the planes
//! up. GameStream's session is [`AppState::gs`], owned by that plane.

use crate::identity::Host;
use anyhow::{Context, Result};
use std::sync::Arc;

/// Host-lifetime state the management API reads. Built by [`serve`].
pub struct AppState {
    pub host: Host,
    /// The people on this box. Set once by [`serve`] with the owner ensured.
    pub profiles: std::sync::OnceLock<Arc<crate::profiles::Profiles>>,
    /// The native port clients dial, for the profile list's `seat.port`. Set once by [`serve`].
    pub native_port: std::sync::OnceLock<u16>,
    /// The friend invites this host made. Set once by [`serve`].
    pub invites: std::sync::OnceLock<Arc<crate::invites::Invites>>,
    /// The Moonlight plane's session. A native-only build keeps its pairing list and idle flags.
    pub gs: Arc<crate::gamestream::GsState>,
}

impl AppState {
    pub fn new(host: Host, gs: Arc<crate::gamestream::GsState>) -> AppState {
        AppState {
            host,
            profiles: std::sync::OnceLock::new(),
            native_port: std::sync::OnceLock::new(),
            invites: std::sync::OnceLock::new(),
            gs,
        }
    }
}

/// Why a host of `role` makes, registers and answers no friend invite. The host on the box's port
/// does, a door or a box with seats included: it lets the device in, then sends it to its seat. A
/// seat's host leaves that to it. A host that lets devices in without pairing has no use for one.
fn invites_refused(
    role: pf_paths::seat::HostRole,
    require_pairing: bool,
) -> Option<crate::mgmt::shared::Code> {
    use crate::mgmt::shared::Code;
    match role.is_seat_host() {
        true => Some(Code("invite_seats")),
        false => (!require_pairing).then_some(Code("invite_pairing_off")),
    }
}

/// This host's friend invites, of which some hosts make none ([`invites_refused`]).
fn open_invites(
    np: Arc<crate::native_pairing::NativePairing>,
    identity: &crate::identity::NativeIdentity,
    host_name: &str,
    require_pairing: bool,
) -> Result<crate::invites::Invites> {
    let pq = punktfunk_core::quic::endpoint::fingerprint_of_pem(&identity.mldsa_cert_pem)
        .map(hex::encode)
        .map_err(|e| anyhow::anyhow!("host certificate fingerprint: {e}"))?;
    Ok(crate::invites::Invites::open(
        pf_paths::config_dir().join("invites.json"),
        || {
            let row = pf_host_config::snapshot().get("invite_server");
            let chosen = row.and_then(|r| r.value.as_str());
            chosen.unwrap_or_default().to_string()
        },
        move || invites_refused(pf_paths::seat::role(), require_pairing),
        crate::invites::LinkHost {
            pq: &pq,
            name: host_name,
        },
        np,
        crate::vdisplay::policy::prefs(),
    ))
}

/// Run the host (blocks).
///
/// Native punktfunk/2 (QUIC on `native.port`) and the management API always run and
/// share one [`crate::native_pairing`] handle. `gamestream` additionally brings up
/// nvhttp pairing, RTSP, ENet control, and `_nvstream` mDNS. Those planes pair over
/// plain HTTP, so they are opt-in (the `gamestream` setting or `serve --gamestream`)
/// and for a trusted LAN only. A macOS host's console and runner end when it returns.
pub fn serve(
    mgmt: crate::mgmt::Options,
    native: crate::native::NativeServe,
    gamestream: bool,
) -> Result<()> {
    // GameStream asked for (setting or `--gamestream`) against a native-only binary is an ask
    // this build can't honor — refuse rather than quietly serve less than configured.
    #[cfg(not(feature = "gamestream"))]
    if gamestream {
        anyhow::bail!(
            "this punktfunk-host was built without the 'gamestream' feature, so Moonlight compat \
             is unavailable. Turn the GameStream setting off (and drop --gamestream), or install \
             a standard build"
        );
    }
    let host = Host::detect()?;
    let stats = crate::stats_recorder::StatsRecorder::new(crate::stats_recorder::default_dir());
    let np = Arc::new(
        crate::native_pairing::NativePairing::load_with(None, None, false)
            .context("native pairing store")?,
    );
    let native_ident = crate::identity::load_or_adopt(&np).context("native host identity")?;
    let gs = crate::gamestream::GsState::new(
        #[cfg(feature = "gamestream")]
        crate::gamestream::cert::ServerIdentity::load_or_create().context("host certificate")?,
        #[cfg(feature = "gamestream")]
        host.clone(),
        #[cfg(feature = "gamestream")]
        stats.clone(),
    );
    let state = Arc::new(AppState::new(host, Arc::new(gs)));
    crate::bringup::host_start_step("identity");
    // Hand GameStream the grants registry so nvhttp launch and ENet resolve a Moonlight
    // fingerprint against the same mask the native plane enforces.
    #[cfg(feature = "gamestream")]
    let _ = state.gs.access.set(np.clone());
    let profiles = match pf_paths::seat::trust_dir() {
        // A seat host reads the box's profiles; the box creates the owner and migrates.
        Some(dir) => {
            let seat = pf_paths::seat::seat_id().map_err(anyhow::Error::msg)?;
            crate::profiles::Profiles::load_box(dir.join("profiles.json"), seat)
        }
        None => {
            let profiles = crate::profiles::Profiles::load_with(None, None);
            if let Err(e) = profiles.ensure_owner(&state.host.hostname) {
                tracing::warn!(error = %format!("{e:#}"), "owner profile not created");
            }
            profiles.share_light_seats();
            profiles
        }
    };
    #[cfg(target_os = "linux")]
    {
        // The door keeps no seat homes of its own: they are the owner's host's, and move there.
        if pf_paths::seat::trust_dir().is_none() && !pf_paths::seat::role().is_door() {
            let paired: Vec<(String, String)> = np
                .list()
                .into_iter()
                .map(|c| (c.name, c.fingerprint))
                .collect();
            profiles.migrate_device_seats(&pf_paths::seats_dir(), &paired);
        }
    }
    // A seat host is pairing-required whatever its flags say, and never advertises: clients reach
    // it through the box's `Redirect`, so only the box shows up as a host.
    let native = crate::native::NativeServe {
        require_pairing: native.require_pairing || pf_paths::seat::role().is_seat_host(),
        mdns: native.mdns && !pf_paths::seat::role().is_seat_host(),
        ..native
    };
    let profiles = Arc::new(profiles);
    let _ = state.profiles.set(profiles.clone());
    #[cfg(feature = "gamestream")]
    let _ = state.gs.profiles.set(profiles.clone());
    let _ = state.native_port.set(native.port);
    let invites = Arc::new(open_invites(
        np.clone(),
        &native_ident,
        &state.host.hostname,
        native.require_pairing,
    )?);
    let _ = state.invites.set(invites.clone());
    tracing::info!(
        hostname = %state.host.hostname,
        uniqueid = %state.host.uniqueid,
        ip = %state.host.local_ip(),
        native_port = native.port,
        require_pairing = native.require_pairing,
        gamestream,
        door = pf_paths::seat::role().is_door(),
        "punktfunk host"
    );
    crate::net_health::log_addresses();
    crate::net_health::spawn_route_watch();
    // The door keeps the seats of recent players up and lets idle ones go, as the Windows service
    // does for its own.
    #[cfg(target_os = "linux")]
    if pf_paths::seat::role().is_door() {
        crate::seats::lifecycle::run_door();
    }
    // Scan once (cached for `/local/summary`). Warn only when a clash is active;
    // a dormant leftover logs at INFO so every boot is not a warning.
    crate::bringup::host_start_step("profiles");
    let conflicts = crate::detect::init();
    crate::bringup::host_start_step("scanned");
    if !conflicts.is_empty() {
        let report = crate::detect::render_report(conflicts);
        if crate::detect::any_active(conflicts) {
            tracing::warn!(
                target: "punktfunk::detect",
                count = conflicts.len(),
                "{report}"
            );
        } else {
            tracing::info!(
                target: "punktfunk::detect",
                count = conflicts.len(),
                "{report}"
            );
        }
    }
    if gamestream {
        tracing::warn!(
            "GameStream/Moonlight compat is on: its pairing runs over plain HTTP, so an on-path \
             attacker can intercept a Moonlight pairing. Keep it to a trusted LAN"
        );
    }
    if let Some(bind) = native
        .webtransport_bind
        .filter(|_| !pf_paths::seat::role().is_seat_host())
    {
        tracing::warn!(
            %bind,
            "browser streaming is on: a second network-reachable listener whose certificate hash \
             is published unauthenticated; PAKE pairing, not that hash, proves each browser"
        );
    }
    // Input, QUIC datagrams and control messages cross these threads on their way to the
    // session's own: they run a step above a game, as send does.
    #[cfg(target_os = "linux")]
    pf_inject::set_thread_boost(|| pf_frame::thread_qos::boost_thread_priority(false));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .on_thread_start(pf_frame::thread_qos::raise_pool_thread)
        .build()
        .context("build tokio runtime")?;
    rt.block_on(async move {
        // rustls needs a process-wide crypto provider before any TLS config is built.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let native_opts = crate::native::native_serve_opts(&native);
        let slots = crate::session_slots::pool(native_opts.max_concurrent);
        #[cfg(feature = "gamestream")]
        let _ = state.gs.slots.set(slots.clone());
        // Hook runner consumes the live event tail for the host's lifetime. Spawned
        // before `host.started` so operator hooks observe the full lifecycle. A door runs
        // none: its events reach the owner's host, whose hooks run in the owner's session,
        // and the seats' events reach the door's bus for the console.
        if pf_paths::seat::role().is_door() {
            crate::seats::events::fan_in("");
            tokio::spawn(crate::seats::events::relay_to_owner());
            tokio::spawn(crate::seats::events::tell_owner_who_waits(invites.clone()));
            #[cfg(target_os = "linux")]
            crate::door::publish_owner_key();
        } else {
            #[cfg(target_os = "linux")]
            if pf_paths::seat::role().is_seat_host() {
                crate::seats::restart_when_replaced();
            }
            #[cfg(target_os = "linux")]
            if pf_paths::seat::role().is_person_desk() {
                crate::hostsys::desk_lock::stop_when_left();
            }
            // The Windows box host runs its seats' plugins, so their games join its bus and it
            // downloads what a launch there waits for. It writes the library, so it hears what
            // each seat lists of its own.
            #[cfg(windows)]
            if !pf_paths::seat::role().is_seat_host() {
                crate::seats::events::fan_in("&kinds=game.*,library.changed,downloads.changed");
            }
            tokio::spawn(crate::hooks::runner());
            // The box sleeps once, so the host of the box announces it, never a seat's.
            if !pf_paths::seat::role().is_seat_host() {
                crate::sleep_watch::spawn();
            }
        }
        // A Linux seat answers "Return to Gaming Mode" itself, so the box's login is never asked.
        #[cfg(target_os = "linux")]
        crate::seats::session_switch::spawn();
        // The browser plane, when the operator asked for it. The native plane spawns it, because
        // a browser runs the native session on the native plane's state. The long-lived identity
        // signs the plane's throwaway certificate, so a paired browser can check it against the
        // fingerprint it pinned. Same pairing store and same flag as the native plane: a device
        // is paired with the host, not with a plane.
        let web = native
            .webtransport_bind
            .map(|bind| crate::webtransport::Plane {
                bind,
                sans: vec![
                    state.host.local_ip().to_string(),
                    "localhost".to_string(),
                    "127.0.0.1".to_string(),
                ],
                origins: pf_host_config::config().webtransport_origins.clone(),
                identity: native_ident.clone(),
                pairing: np.clone(),
                require_pairing: native.require_pairing,
            });
        // The management API answers a cross-origin call only where there is a browser to answer.
        // A seat host's plane follows the box, but its own API is the loopback door's alone.
        let browser_plane = pf_host_config::config().webtransport;
        // `host.started` as the planes come up; `host.stopping` on clean or error exit
        // so a consumer that reconnects still sees it.
        crate::events::emit(crate::events::EventKind::HostStarted {
            version: env!("CARGO_PKG_VERSION").to_string(),
            gamestream,
        });
        let served: anyhow::Result<()> = if gamestream {
            // `gamestream` is only true when the feature is compiled in; serve() bails otherwise.
            #[cfg(not(feature = "gamestream"))]
            {
                unreachable!("serve() refuses GameStream in a native-only build")
            }
            #[cfg(feature = "gamestream")]
            {
                let _advert = crate::gamestream::start(&state.gs, native.mdns)?;
                tracing::info!(
                    port = native.port,
                    "unified host: GameStream/Moonlight compat + native punktfunk/2 (QUIC)"
                );
                tokio::try_join!(
                    crate::gamestream::nvhttp::run(state.gs.clone()),
                    crate::mgmt::run(
                        state.clone(),
                        mgmt,
                        Some(np.clone()),
                        stats.clone(),
                        gamestream,
                        native_ident.clone(),
                        browser_plane,
                    ),
                    crate::native::serve(
                        native_opts,
                        slots,
                        native.mgmt_port,
                        np,
                        profiles.clone(),
                        stats.clone(),
                        native_ident,
                        web,
                        Some(invites),
                    ),
                )
                .map(|_| ())
            }
        } else {
            tracing::info!(
                port = native.port,
                "secure host: native punktfunk/2 (QUIC) + management API \
                 (GameStream off — the GameStream setting turns on stock-Moonlight compat)"
            );
            tokio::try_join!(
                crate::mgmt::run(
                    state.clone(),
                    mgmt,
                    Some(np.clone()),
                    stats.clone(),
                    gamestream,
                    native_ident.clone(),
                    browser_plane,
                ),
                crate::native::serve(
                    native_opts,
                    slots,
                    native.mgmt_port,
                    np,
                    profiles.clone(),
                    stats.clone(),
                    native_ident,
                    web,
                    Some(invites),
                ),
            )
            .map(|_| ())
        };
        crate::events::emit(crate::events::EventKind::HostStopping);
        #[cfg(target_os = "macos")]
        crate::hostsys::companions::stop();
        served
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_paths::seat::HostRole;

    #[test]
    fn the_host_on_the_box_s_port_makes_invites_and_a_seat_s_makes_none() {
        for role in HostRole::ALL {
            let refused = |pairing| invites_refused(role, pairing).map(|c| c.0);
            let expected = match role {
                HostRole::Plain | HostRole::Door => [None, Some("invite_pairing_off")],
                HostRole::Seat(_) => [Some("invite_seats"); 2],
            };
            assert_eq!([refused(true), refused(false)], expected, "{role:?}");
        }
    }
}
