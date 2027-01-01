//! Management REST API — control-plane surface for a console or CLI.
//!
//! Host identity and capabilities, runtime status, paired-client management,
//! pairing PIN, and session control. `tokio`/`axum` live here; the per-frame
//! pipeline never enters this module.
//!
//! Versioned under `/api/v1`. `utoipa` generates OpenAPI 3.1 at compile time:
//! `punktfunk-host openapi` prints it, the server serves `/api/v1/openapi.json`
//! and `/api/docs`, and `api/openapi.json` is the checked-in copy (a test fails
//! on drift).
//!
//! HTTPS on the host identity cert. Auth is [`auth`]: paired-cert (LAN) or
//! bearer (loopback). `/health` is open; OpenAPI and `/api/docs` are
//! unauthenticated (the spec is in-tree). Default bind is all interfaces;
//! `--mgmt-bind 127.0.0.1:47990` restores loopback-only.

use crate::host::AppState;
use crate::https::serve_https_with_plain;
use crate::plugin_host::PluginTokens;
use crate::seats::hosts::{LiveSeats, Seats};
use anyhow::{Context, Result};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::{middleware, routing::get, Json, Router};
pub(crate) use library::path_segment;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use utoipa::{Modify, OpenApi};
use utoipa_axum::{router::OpenApiRouter, routes};
use utoipa_scalar::{Scalar, Servable};

mod actions;
pub(crate) mod auth;
mod client_logs;
mod clients;
mod cors;
mod device_auth;
mod diagnostics;
mod display;
mod downloads;
mod emulators;
mod events;
mod gpu;
mod hooks;
mod host;
mod invites;
mod library;
mod library_changes;
mod locks;
mod native;
mod own_account;
pub(crate) mod owner;
mod pads;
pub(crate) mod person;
mod person_session;
#[cfg(windows)]
mod pipes;
mod plugin_access;
mod plugin_channel;
mod plugin_net;
mod plugins;
mod profiles;
mod scope;
mod seat_proxy;
mod seating;
mod session;
mod settings;
pub(crate) mod shared;
mod stats;
mod steam;
mod store;
#[cfg(test)]
mod tests;
mod theme;
mod update;
#[cfg(target_os = "linux")]
pub(crate) mod vr;
mod webtransport;

// The Windows uninstall path names the made accounts as the console does.
#[cfg(windows)]
pub(crate) use profiles::seat_account;

/// Default management port — next to the GameStream block (47984…48010).
///
/// Sunshine's web UI is also 47990, so a Sunshine fork and a GameStream-off
/// host collide here. Move it via `--mgmt-bind` / `PUNKTFUNK_MGMT_BIND`; consumers read
/// the port [`publish_endpoint`] wrote rather than assuming this constant.
pub const DEFAULT_PORT: u16 = pf_host_config::listen::MGMT_PORT;

/// Filename [`publish_endpoint`] writes next to `mgmt-token`.
const ENDPOINT_FILE: &str = "mgmt-endpoint";

/// Write the bound loopback URL to `<config-dir>/mgmt-endpoint`. `true` when the file named
/// another port before, so a reader that kept the old one dials the wrong listener.
///
/// `KEY=VALUE` so the console can `EnvironmentFile` it (Windows:
/// `read_env_file_value`). The host is the source of truth for the port;
/// consumers keep a 47990 fallback for an older host. Always loopback —
/// a `0.0.0.0` bind must not become a LAN URL (bearer admin is loopback-only).
/// Best-effort: a write failure must not stop the host from serving.
pub fn publish_endpoint(bind: SocketAddr) -> bool {
    let dir = pf_paths::config_dir();
    if let Err(e) = pf_paths::create_private_dir(&dir) {
        tracing::warn!(error = %e, "config dir for the mgmt endpoint not created");
        return false;
    }
    let before = published_port(&dir);
    match write_endpoint(&dir, bind.port()) {
        Ok(path) => {
            tracing::debug!(path = %path.display(), port = bind.port(), "published mgmt endpoint");
            before != bind.port()
        }
        Err(e) => {
            tracing::warn!(
                dir = %dir.display(),
                error = %e,
                "mgmt endpoint not published — a console on another port will fall back to 47990"
            );
            false
        }
    }
}

/// The port `dir`'s endpoint file names: what a consumer dials. A missing or unreadable file
/// is [`DEFAULT_PORT`], their fallback.
fn published_port(dir: &std::path::Path) -> u16 {
    std::fs::read_to_string(dir.join(ENDPOINT_FILE))
        .ok()
        .and_then(|s| s.trim().rsplit_once(':')?.1.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// IO half of [`publish_endpoint`]. Directory is injected so tests skip
/// `PUNKTFUNK_CONFIG_DIR`.
///
/// Readable by every local account: the port is already in mDNS TXT, and the
/// per-user tray and runner follow it. The config dir itself admits only
/// SYSTEM/Administrators on Windows, so the file carries its own ACE.
fn write_endpoint(dir: &std::path::Path, port: u16) -> std::io::Result<std::path::PathBuf> {
    let path = dir.join(ENDPOINT_FILE);
    // Replace, not write: systemd may source this mid-rewrite. A torn read
    // yields empty `PUNKTFUNK_MGMT_URL`; a set-but-blank var is not the
    // built-in default.
    pf_paths::replace_users_readable_file(&path, endpoint_line(port).as_bytes())?;
    Ok(path)
}

/// One `KEY=VALUE` line: systemd `EnvironmentFile` and
/// `windows::service::web::read_env_file_value`. No quoting; a URL has no `=`.
fn endpoint_line(port: u16) -> String {
    format!("PUNKTFUNK_MGMT_URL=https://127.0.0.1:{port}\n")
}

#[derive(Clone, Debug)]
pub struct Options {
    pub bind: SocketAddr,
    /// Bearer on `/api/v1` except `/health`. [`run`] refuses `None`.
    pub token: Option<String>,
    /// Scripting-runner bearer: [`auth::plugin_may_access`] only. `None` disables the lane.
    pub plugin_token: Option<String>,
    /// Per-plugin bearers by plugin id — the same route set, plus an identity the handlers use
    /// to refuse a plugin writing another plugin's registration.
    pub plugin_tokens: std::collections::BTreeMap<String, String>,
    /// The tray's bearer for `/local/summary` (`mgmt_token::mint_tray_token`). `None` serves
    /// no summary: a seat host, or a token file that did not land.
    pub tray_token: Option<String>,
    /// This start's person token (`crate::person_token`): a seat host of its own whose token
    /// landed. `None` opens no person session.
    pub person_token: Option<String>,
    /// This start minted [`Self::plugin_token`] or moved the published endpoint. A runner
    /// already up predates the token, the TLS pin or the port, so it restarts once the API serves.
    pub restart_runner: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            bind: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            token: None,
            plugin_token: None,
            plugin_tokens: std::collections::BTreeMap::new(),
            tray_token: None,
            person_token: None,
            restart_runner: false,
        }
    }
}

pub(crate) struct MgmtState {
    app: Arc<AppState>,
    /// Native pairing, shared with the QUIC host. `None` ⇒ GameStream-only
    /// (`enabled: false` on the native endpoints).
    native: Option<Arc<crate::native_pairing::NativePairing>>,
    /// Same recorder the streaming loops emit into.
    stats: Arc<crate::stats_recorder::StatsRecorder>,
    /// Uploaded log bundles. Mgmt-only; nothing streams in.
    client_logs: Arc<crate::client_logs::ClientLogStore>,
    /// `--gamestream`. [`HostInfo`] hides Moonlight pairing when this is off.
    gamestream_enabled: bool,
    token: Option<String>,
    /// Plugin-lane token ([`Options::plugin_token`]). Checked after the admin
    /// token misses; gated per route by `auth::plugin_may_access`.
    plugin_token: Option<String>,
    /// Per-plugin tokens by id ([`Options::plugin_tokens`]). A match also stamps
    /// [`auth::PluginIdentity`], which is what the id-scoped routes check.
    pub(crate) plugin_tokens: PluginTokens,
    /// [`Options::tray_token`]: `/local/summary` and nothing else.
    tray_token: Option<String>,
    /// Folder grants, denials, and pending requests — the `/plugin-access` routes' store.
    access: Arc<crate::plugins::access::AccessStore>,
    /// Where `plugin-run/` lives: auth re-reads the token file there on a miss.
    config_dir: std::path::PathBuf,
    /// Bound port, echoed in [`PortMap`].
    port: u16,
    /// Live device challenges and the tokens they became. See [`mgmt::device_auth`].
    device_auth: device_auth::DeviceAuth,
    /// SHA-256 of this host's own leaf certificate — the channel binding a device signs, and the
    /// fingerprint a paired browser stored. `None` only if the identity could not be parsed, in
    /// which case the device lane refuses rather than binding to nothing.
    identity_fingerprint: Option<[u8; 32]>,
    /// SHA-256 of this host's ML-DSA-87 certificate, which people compare. `None` as above.
    pq_fingerprint: Option<[u8; 32]>,
    /// On a door, the seats it passes calls to ([`owner::pass_on`]). `None` on every other host.
    door: Option<Arc<dyn Seats>>,
    /// The seats of a box whose own host streams too, as on Windows: a device's call about its
    /// play on a seat goes there. `None` on a door, on a seat host and off Windows.
    box_seats: Option<Arc<dyn Seats>>,
    /// Whether this door has taken over (or explicitly written) `clipboard` in
    /// `seat-defaults.json`. Always `true` off a door.
    clipboard_adopted: std::sync::atomic::AtomicBool,
    /// A seat host's person token and the sessions it opened. `None` on every other host.
    person: Option<person_session::PersonAuth>,
    /// On the owner's host behind a door, how many devices wait at the door's friend invites, and
    /// when the door last said so ([`events::knocks_at_door`]).
    knocks_at_door: std::sync::Mutex<Option<(std::time::Instant, u32)>>,
}

/// `native` is the shared native pairing handle when the unified host
/// runs the native QUIC server. On macOS the web console and the plugin runner start
/// beside the API ([`crate::hostsys::companions`]).
pub async fn run(
    state: Arc<AppState>,
    opts: Options,
    native: Option<Arc<crate::native_pairing::NativePairing>>,
    stats: Arc<crate::stats_recorder::StatsRecorder>,
    gamestream_enabled: bool,
    // Same identity as native QUIC — paired clients pin one fingerprint for
    // both. The caller resolves once and hands it to both.
    identity: crate::identity::NativeIdentity,
    // Whether the browser plane is running, which is the only reason to answer
    // a cross-origin call at all. See `mgmt::cors`.
    browser_plane: bool,
) -> Result<()> {
    // Close a leftover apply-intent from the previous boot (`update/jobs.rs`).
    // Once per process, before serving.
    crate::update::reconcile_at_boot();
    crate::plugin_host::channel::remember_runtime();
    let config_dir = pf_paths::config_dir();
    let door_seats: Option<Arc<dyn Seats>> = pf_paths::seat::role()
        .is_door()
        .then(|| Arc::new(LiveSeats) as Arc<dyn Seats>);
    let box_seats = (cfg!(windows) && !pf_paths::seat::role().is_seat_host())
        .then(|| Arc::new(LiveSeats) as Arc<dyn Seats>);
    let clipboard_adopted =
        door_seats.is_none() || pf_host_config::seat_defaults::has_clipboard(&config_dir);
    settings::write_seat_defaults_with(&config_dir, clipboard_adopted);
    if let Some(door) = door_seats.clone().filter(|_| !clipboard_adopted) {
        tokio::spawn(settings::adopt_clipboard_on_boot(door, config_dir.clone()));
    }
    #[cfg(target_os = "windows")]
    crate::windows::background_input::start();
    // HKLM `Run` starts the tray only at sign-in, so without this watch an installer's stop or
    // a crash leaves no icon until the next logon.
    #[cfg(target_os = "windows")]
    crate::tray::supervise();

    // HTTPS + token always, including loopback. `prepare_serve` always supplies
    // one. Blank is none — fail rather than serve unauthenticated.
    let token = opts
        .token
        .filter(|t| !t.trim().is_empty())
        .context("management API has no token — internal error: prepare_serve must provide one")?;
    // Native identities, picked per client as on the QUIC plane. Client cert optional:
    // a paired client presents a fingerprint; a browser presents none and
    // uses the bearer. See `require_auth`.
    let tls = crate::https::server_config_optional_client(identity.certs()?)
        .context("management API TLS config")?;
    tracing::info!(
        addr = %opts.bind,
        auth = "mTLS (paired cert) or bearer (required)",
        "management API listening over HTTPS (docs at /api/docs, spec at /api/v1/openapi.json)"
    );
    // The first is the channel binding a device signs: this host's own leaf, which is the
    // fingerprint a browser stored when it paired. Parsed once here rather than per request.
    use punktfunk_core::quic::endpoint;
    let fingerprints = endpoint::fingerprint_of_pem(&identity.cert_pem)
        .and_then(|name| {
            Ok([
                name,
                endpoint::fingerprint_of_pem(&identity.mldsa_cert_pem)?,
            ])
        })
        .ok();
    if fingerprints.is_none() {
        tracing::warn!("the host identity did not parse — browsers cannot use the device lane");
    }
    let plugin_tokens: PluginTokens = Arc::new(RwLock::new(opts.plugin_tokens));
    let app = app(
        state,
        Some(token),
        opts.plugin_token.filter(|t| !t.trim().is_empty()),
        plugin_tokens.clone(),
        opts.tray_token,
        opts.bind.port(),
        native,
        stats,
        crate::client_logs::default_dir(),
        config_dir,
        gamestream_enabled,
        fingerprints,
        browser_plane,
        pf_paths::seat::box_library_dir().is_some(),
        door_seats,
        box_seats,
        opts.person_token.map(|token| {
            person_session::PersonAuth::new(token, || {
                crate::library::View::here().layer().map(str::to_string)
            })
        }),
    );
    // The plane's `/mgmt` tunnel dispatches into this very router. A second `app()` would mint
    // its own `DeviceAuth`, and a token earned on one would be refused by the other.
    crate::webtransport::mgmt::publish_router(app.clone());
    // Each Windows plugin reaches this same router over a pipe of its own (`mgmt::pipes`).
    #[cfg(windows)]
    tokio::spawn(pipes::serve(
        app.clone(),
        plugin_tokens,
        pf_paths::config_dir(),
    ));
    #[cfg(not(windows))]
    drop(plugin_tokens);
    // Plain HTTP answers only while the plane runs; a host serving no browsers drops plaintext
    // peers.
    let plain = browser_plane.then(bootstrap_app);
    // A macOS runner is this host's own child, started fresh below.
    if opts.restart_runner && !cfg!(target_os = "macos") {
        crate::plugins::restart_stale_runtime();
    }
    #[cfg(target_os = "macos")]
    crate::hostsys::companions::start();
    serve_https_with_plain(opts.bind, app, tls, plain).await
}

/// What the management port says to a peer that speaks plain HTTP: where the browser plane is,
/// and nothing else.
///
/// A packaged TV page runs from `file://`, and nothing there completes a TLS connection to a
/// self-signed certificate — so it cannot read the plane's certificate hash over HTTPS, and
/// without the hash it cannot dial. This one route carries exactly what HTTPS already serves
/// to anyone (`mgmt::webtransport`): a hash any peer learns by connecting, and an attestation
/// a paired page verifies against the identity it pinned, so an on-path substitution is caught
/// there. Every other path answers 404; no state, no credential, no `require_auth` to bypass.
/// Behind the CORS layer, because a browser page served over `http://` reads it cross-origin.
fn bootstrap_app() -> Router {
    Router::new()
        .route("/api/v1/webtransport", get(webtransport::get_webtransport))
        .fallback(|| async {
            shared::api_error(
                StatusCode::NOT_FOUND,
                "only GET /api/v1/webtransport answers over plain HTTP",
            )
        })
        .layer(middleware::from_fn(cors::cors))
}

/// Handler tests call this directly (not only [`run`]).
#[allow(clippy::too_many_arguments)] // composition root: `MgmtState` fields, CORS, library guard
fn app(
    state: Arc<AppState>,
    token: Option<String>,
    plugin_token: Option<String>,
    plugin_tokens: PluginTokens,
    tray_token: Option<String>,
    port: u16,
    native: Option<Arc<crate::native_pairing::NativePairing>>,
    stats: Arc<crate::stats_recorder::StatsRecorder>,
    // Injected so handler tests use a temp dir, not the real config dir.
    client_logs_dir: std::path::PathBuf,
    // Root for `plugin-run/` and `plugin-access-pending.json`; test-injected.
    config_dir: std::path::PathBuf,
    gamestream_enabled: bool,
    // SHA-256 of the host's P-256 certificate and of its ML-DSA-87 one.
    fingerprints: Option<[[u8; 32]; 2]>,
    // Whether the WebTransport plane is running. State only for `cors::enabled`, so it is not
    // on `MgmtState` — no handler asks.
    browser_plane: bool,
    // A seat host reading the box's library, which answers every library write 409. Passed in
    // rather than read per request, so a test's environment never reaches another test's app.
    box_library: bool,
    // The seats a door passes calls to; `None` on any other host. Passed in so a test can be
    // a door with seats of its choosing.
    door: Option<Arc<dyn Seats>>,
    // The seats of a box that streams itself; `None` on any other host.
    box_seats: Option<Arc<dyn Seats>>,
    // A seat host's person sessions; `None` on any other host.
    person: Option<person_session::PersonAuth>,
) -> Router {
    let shared = Arc::new(MgmtState {
        app: state,
        native,
        stats,
        client_logs: crate::client_logs::ClientLogStore::new(client_logs_dir),
        gamestream_enabled,
        token,
        plugin_token,
        plugin_tokens,
        tray_token,
        port,
        device_auth: device_auth::DeviceAuth::default(),
        identity_fingerprint: fingerprints.map(|[name, _]| name),
        pq_fingerprint: fingerprints.map(|[_, pq]| pq),
        access: Arc::new(crate::plugins::access::AccessStore::open(
            config_dir.clone(),
        )),
        clipboard_adopted: std::sync::atomic::AtomicBool::new(
            door.is_none() || pf_host_config::seat_defaults::has_clipboard(&pf_paths::config_dir()),
        ),
        config_dir,
        door,
        box_seats,
        person,
        knocks_at_door: std::sync::Mutex::default(),
    });
    let person_lane = shared.person.is_some();
    let (api_routes, api) = api_router_parts();
    // Auth, then the door's pass-on, then the library guard and a person's own account: a
    // caller without a credential gets 401, only the lane auth stamped is passed on, and a
    // library write a door passes to the owner never meets the 409 of the box copy.
    let routed = api_routes
        .route_layer(middleware::from_fn_with_state(
            shared.clone(),
            own_account::gate,
        ))
        .route_layer(middleware::from_fn(move |req: Request, next: Next| {
            library::box_library_is_read_only(box_library, person_lane, req, next)
        }))
        .route_layer(middleware::from_fn_with_state(
            shared.clone(),
            owner::pass_on,
        ))
        .route_layer(middleware::from_fn_with_state(
            shared.clone(),
            auth::require_auth,
        ));
    // Outside the auth gate, because a CORS preflight carries no credential and must be
    // answered rather than refused. Absent entirely on a host that serves no browsers, so a
    // plane nobody enabled cannot widen what a page may read. See `mgmt::cors`.
    let routed = if cors::enabled(
        browser_plane,
        &pf_host_config::config().webtransport_origins,
    ) {
        routed.layer(middleware::from_fn(cors::cors))
    } else {
        routed
    };
    routed
        .with_state(shared)
        .merge(Scalar::with_url("/api/docs", api.clone()))
        .route(
            "/api/v1/openapi.json",
            get(move || {
                let spec = api.clone();
                async move { Json(spec) }
            }),
        )
}

/// Shared by the live server and the `openapi` subcommand.
fn api_router_parts() -> (Router<Arc<MgmtState>>, utoipa::openapi::OpenApi) {
    let api_v1 = OpenApiRouter::new()
        .routes(routes!(host::get_health))
        .routes(routes!(host::get_host_info))
        .routes(routes!(host::list_compositors))
        .routes(routes!(theme::get_host_theme))
        .routes(routes!(
            settings::get_host_settings,
            settings::patch_host_settings
        ))
        .routes(routes!(settings::get_playing_apps))
        .routes(routes!(gpu::list_gpus))
        .routes(routes!(gpu::set_gpu_preference))
        .routes(routes!(display::get_display_settings))
        .routes(routes!(display::set_display_settings))
        .routes(routes!(display::get_display_state))
        .routes(routes!(display::get_display_monitors))
        .routes(routes!(display::get_display_targets))
        .routes(routes!(display::release_display))
        .routes(routes!(display::set_display_layout))
        .routes(routes!(
            display::list_custom_presets,
            display::create_custom_preset
        ))
        .routes(routes!(
            display::update_custom_preset,
            display::delete_custom_preset
        ))
        // Three methods, one path — one `routes!` (same-path merge).
        .routes(routes!(
            display::get_display_client,
            display::set_display_client,
            display::delete_display_client
        ))
        .routes(routes!(host::get_status))
        .routes(routes!(host::get_local_summary))
        // Two paths → two `routes!`. The macro merges METHODS of one path;
        // two calls that name the same path collide.
        .routes(routes!(diagnostics::get_diagnostics))
        .routes(routes!(diagnostics::refresh_diagnostics))
        .routes(routes!(diagnostics::export_diagnostics))
        // GET and DELETE share `/clients` — one `routes!` (same-path merge).
        .routes(routes!(
            clients::list_paired_clients,
            clients::unpair_all_clients
        ))
        // DELETE and PATCH share `/clients/{fingerprint}` — one `routes!`.
        .routes(routes!(clients::unpair_client, clients::rename_client));
    // GameStream PIN routes exist only with the compat planes — a native-only
    // build's API (and OpenAPI) has no such endpoints.
    #[cfg(feature = "gamestream")]
    let api_v1 = api_v1
        .routes(routes!(clients::get_pairing_status))
        .routes(routes!(clients::submit_pairing_pin));
    let api_v1 = api_v1
        .routes(routes!(webtransport::get_webtransport))
        .routes(routes!(device_auth::post_device_challenge))
        .routes(routes!(device_auth::post_device_token))
        .routes(routes!(
            person_session::open_person_session,
            person_session::close_person_session
        ))
        .routes(routes!(person_session::verify_person_session))
        .routes(routes!(person_session::get_person_profile))
        .routes(routes!(person_session::get_person_avatar))
        .routes(routes!(native::get_native_pairing))
        .routes(routes!(native::arm_native_pairing))
        .routes(routes!(native::disarm_native_pairing))
        // Same-path pair as `/clients` — one `routes!` for both methods.
        .routes(routes!(
            native::list_native_clients,
            native::unpair_all_native_clients
        ))
        // DELETE and PATCH share `/native/clients/{fingerprint}` — one `routes!`.
        .routes(routes!(
            native::unpair_native_client,
            native::update_native_client_access
        ))
        .routes(routes!(native::list_pending_devices))
        .routes(routes!(native::approve_pending_device))
        .routes(routes!(native::deny_pending_device))
        .routes(routes!(invites::list_invites, invites::create_invite))
        .routes(routes!(invites::close_invite))
        .routes(routes!(invites::approve_knock))
        .routes(routes!(invites::deny_knock))
        .routes(routes!(invites::open_invite_path))
        .routes(routes!(session::stop_session))
        .routes(routes!(session::request_idr))
        // Per-session forms of stop and IDR; the id-less ones above stay host-wide.
        .routes(routes!(session::stop_one_session))
        .routes(routes!(session::request_session_idr))
        .routes(routes!(session::set_session_audio))
        .routes(routes!(session::set_session_access))
        .routes(routes!(session::set_session_player))
        // The registry's other side: what finished sessions came to.
        .routes(routes!(session::get_recent_sessions))
        .routes(routes!(session::stream_session_pads))
        .routes(routes!(
            session::get_session_settings,
            session::set_session_settings,
            session::clear_session_settings
        ))
        .routes(routes!(session::end_game))
        .routes(routes!(session::launch_game))
        .routes(routes!(session::release_game_hold))
        .routes(routes!(session::hand_off_game))
        .routes(routes!(session::report_handoff))
        .routes(routes!(steam::list_steam_entries, steam::set_steam_entries))
        .routes(routes!(library::get_library))
        .routes(routes!(library::get_library_page))
        .routes(routes!(library_changes::stream_library_changes))
        .routes(routes!(library::list_library_scanners))
        .routes(routes!(library::set_library_scanner))
        .routes(routes!(library::set_library_entry_hidden))
        .routes(routes!(library::get_age_limit, library::set_age_limit))
        .routes(routes!(library::set_age_allowed))
        .routes(routes!(library::get_library_accounts))
        .routes(routes!(library::choose_library_accounts))
        .routes(routes!(library::create_custom_game))
        .routes(routes!(
            library::get_custom_game,
            library::update_custom_game,
            library::delete_custom_game
        ))
        .routes(routes!(library::list_own_titles, library::store_own_titles))
        // A plugin sends its whole set in one PUT, and a 413 fails the entire sync.
        .merge(
            OpenApiRouter::new()
                .routes(routes!(
                    library::reconcile_provider_entries,
                    library::delete_provider_entries
                ))
                .routes(routes!(
                    library::put_library_metadata,
                    library::delete_library_metadata
                ))
                .layer(axum::extract::DefaultBodyLimit::max(
                    library::PLUGIN_SET_MAX,
                )),
        )
        .routes(routes!(
            library::list_library_metadata,
            library::set_library_metadata
        ))
        .routes(routes!(library::set_library_art_pick))
        .routes(routes!(library::get_library_overrides))
        .routes(routes!(library::create_override_set))
        .routes(routes!(
            library::update_override_set,
            library::delete_override_set
        ))
        .routes(routes!(library::set_game_overrides))
        .routes(routes!(library::set_source_overrides))
        .routes(routes!(library::report_provider_running))
        .routes(routes!(library::report_provider_accounts))
        .routes(routes!(downloads::report_provider_downloads))
        .routes(routes!(downloads::get_downloads))
        .routes(routes!(downloads::install_library_entry))
        .routes(routes!(downloads::uninstall_library_entry))
        .routes(routes!(downloads::pause_library_install))
        .routes(routes!(downloads::cancel_library_install))
        .routes(routes!(library::get_library_art))
        .routes(routes!(stats::stats_capture_start))
        .routes(routes!(stats::stats_capture_stop))
        .routes(routes!(stats::stats_capture_status))
        .routes(routes!(stats::stats_capture_live))
        .routes(routes!(stats::stats_recordings_list))
        .routes(routes!(
            stats::stats_recording_get,
            stats::stats_recording_delete
        ))
        .routes(routes!(stats::logs_get))
        .routes(routes!(
            client_logs::client_logs_upload,
            client_logs::client_logs_list
        ))
        .routes(routes!(
            client_logs::client_logs_get,
            client_logs::client_logs_delete
        ))
        .routes(routes!(events::stream_events))
        .routes(routes!(events::relay_event))
        .routes(routes!(hooks::get_hooks, hooks::set_hooks))
        .routes(routes!(plugins::list_plugins))
        .routes(routes!(plugins::register_plugin, plugins::delete_plugin))
        .routes(routes!(plugins::get_ui_credential))
        .routes(routes!(plugin_channel::attach))
        .routes(routes!(plugins::ingest_plugin_logs))
        // GET and POST share the path — one `routes!` (same-path merge). The plugin lane
        // reaches these two and `net/*`; the overview and the decision stay admin by allowlist.
        .routes(routes!(
            plugin_access::get_plugin_access_requests,
            plugin_access::request_plugin_access
        ))
        .routes(routes!(plugin_access::get_plugin_access))
        .routes(routes!(plugin_access::decide_plugin_access))
        .routes(routes!(plugin_access::release_plugin_access))
        .routes(routes!(plugin_net::get_net_tree))
        .routes(routes!(plugin_net::change_net))
        // A chunk is up to 8 MiB, past axum's 2 MB default. Each plugin's pipe serves this same
        // router, so the limit holds there too.
        .merge(
            OpenApiRouter::new()
                .routes(routes!(
                    plugin_net::read_net_file,
                    plugin_net::write_net_file
                ))
                .layer(axum::extract::DefaultBodyLimit::max(
                    crate::plugins::netfs::MAX_CHUNK,
                )),
        )
        .routes(routes!(emulators::get_emulators))
        .routes(routes!(emulators::get_emulator_registry))
        .routes(routes!(emulators::install_emulator))
        .routes(routes!(emulators::prepare_emulator))
        .routes(routes!(emulators::remove_emulator))
        .routes(routes!(emulators::adopt_emulator))
        .routes(routes!(emulators::get_emulator_firmware))
        .routes(routes!(emulators::get_emulator_saves))
        .routes(routes!(emulators::export_emulator_saves))
        .routes(routes!(emulators::import_emulator_saves))
        .routes(routes!(emulators::install_emulator_content))
        .routes(routes!(store::get_catalog))
        .routes(routes!(store::refresh_catalog))
        .routes(routes!(store::list_installed))
        .routes(routes!(store::install_plugin))
        .routes(routes!(store::uninstall_plugin))
        .routes(routes!(store::list_jobs))
        .routes(routes!(store::get_job))
        .routes(routes!(store::list_sources))
        .routes(routes!(store::put_source, store::delete_source))
        .routes(routes!(store::get_runtime, store::set_runtime))
        .routes(routes!(profiles::enumerate_profiles))
        .routes(routes!(seating::get_seating, seating::put_seating))
        .routes(routes!(seating::get_seats_doctor))
        .routes(routes!(seating::put_door))
        .routes(routes!(pads::list_desk_pads))
        .routes(routes!(pads::set_desk_pad_holder))
        .routes(routes!(pads::set_desk_pad_label))
        .routes(routes!(profiles::list_profiles, profiles::create_profile))
        .routes(routes!(profiles::list_windows_accounts))
        .routes(routes!(profiles::set_default_profile))
        .routes(routes!(profiles::update_profile, profiles::delete_profile))
        .routes(routes!(
            profiles::get_profile_avatar,
            profiles::set_profile_avatar,
            profiles::delete_profile_avatar
        ))
        .routes(routes!(profiles::wake_profile))
        .routes(routes!(profiles::start_profile_seat))
        .routes(routes!(profiles::stop_profile_seat))
        .routes(routes!(profiles::end_profile_session))
        .routes(routes!(profiles::unlock_challenge))
        .routes(routes!(
            profiles::list_profile_devices,
            locks::add_profile_device,
            profiles::sign_out_profile_devices
        ))
        .routes(routes!(profiles::sign_out_profile_device))
        .routes(routes!(
            locks::get_profile_lock,
            locks::lock_profile,
            locks::unlock_profile
        ))
        .routes(routes!(locks::set_profile_pin, locks::clear_profile_pin))
        .routes(routes!(update::get_update_status))
        .routes(routes!(update::force_update_check))
        .routes(routes!(update::apply_update))
        .routes(routes!(actions::list_actions))
        .routes(routes!(actions::invoke_action));
    let (router, mut api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .nest("/api/v1", api_v1)
        .split_for_parts();
    scope::stamp(&mut api);
    // Any method passes through to the seat's host, so the spec has no one shape to document.
    let router = router.route(
        "/api/v1/profiles/{id}/proxy/{*rest}",
        axum::routing::any(seat_proxy::proxy_profile_seat),
    );
    // A plugin page's root and paths, any method: the channel proxy (a wildcard never matches an
    // empty rest). Not an API, so not in the document; admin-lane, as no plugin allowlist names it.
    let router = router
        .route(
            "/api/v1/plugins/{id}/ui/",
            axum::routing::any(plugin_channel::proxy),
        )
        .route(
            "/api/v1/plugins/{id}/ui/{*rest}",
            axum::routing::any(plugin_channel::proxy),
        );
    // A development command's way in, not an API, so not in the document. The admin lane's, as
    // no allowlist names it.
    #[cfg(target_os = "linux")]
    let router = router.route(
        "/api/v1/vr/output",
        axum::routing::post(vr::play_vr_output)
            .layer(axum::extract::DefaultBodyLimit::max(vr::BODY_MAX)),
    );
    (router, api)
}

/// `punktfunk-host openapi`; checked in at `api/openapi.json`.
pub fn openapi_json() -> String {
    let (_, api) = api_router_parts();
    let mut json = api.to_pretty_json().expect("serialize OpenAPI document");
    json.push('\n');
    json
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "punktfunk management API",
        description = "Control-plane API for managing a punktfunk streaming host: host \
                       capabilities, runtime status, paired clients, the pairing PIN flow, \
                       and session control. Authentication: HTTP bearer token, enforced on \
                       every route except `/api/v1/health` when the host is started with a \
                       management token (mandatory for non-loopback binds)."
    ),
    modifiers(&SecurityAddon),
    tags(
        (name = "host", description = "Host identity, capabilities, and liveness"),
        (name = "diagnostics", description = "Host health checks: what is wrong, what it breaks, and how to fix it (admin lane only)"),
        (name = "gpu", description = "GPU inventory and selection: list the host's GPUs, choose automatic or a preferred GPU, see the one in use"),
        (name = "display", description = "Virtual-display management policy: lifecycle (keep-alive), topology (primary/exclusive), conflict handling, identity, and layout"),
        (name = "clients", description = "Paired Moonlight client management"),
        (name = "pairing", description = "Pairing PIN delivery (the out-of-band half of the GameStream pairing handshake)"),
        (name = "native", description = "Native pairing: arm a window, display the host PIN, manage paired devices"),
        (name = "invites", description = "Friend invites: links that let a friend's device ask to be let in from anywhere, held at the invite server the operator chose"),
        (name = "session", description = "Active streaming session control"),
        (name = "library", description = "Game library: the titles each installed library plugin syncs, plus user-curated custom entries"),
        (name = "profiles", description = "The people on this box: the list a client's picker shows, their pictures, and the console's edits"),
        (name = "stats", description = "Streaming performance-stats capture: arm/stop a recording, read the live + saved time-series for graphing"),
        (name = "logs", description = "Host log stream: the newest in-memory log entries, cursor-paged for live following"),
        (name = "events", description = "Host lifecycle events: an SSE stream (client/session/stream lifecycle, pairing, displays, library, host) with Last-Event-ID resume and server-side kind filters"),
        (name = "hooks", description = "Operator hooks: commands and webhooks fired on lifecycle events (fire-and-forget — hooks observe, never veto)"),
        (name = "plugins", description = "Plugin directory: running `punktfunk-plugin-*` processes register a lease and, optionally, a loopback UI the web console proxies and adds to its nav"),
        (name = "plugin-access", description = "Plugin folder access: a plugin requests a directory (its own token), the operator grants or denies it (admin lane only)"),
        (name = "emulators", description = "Managed emulators (hermir): the catalog, what is installed or detected, install and remove (admin lane only)"),
        (name = "store", description = "Plugin store: browse signed catalogs (verified first-party entries, attributed third-party sources), install/uninstall as tracked jobs, and switch the plugin runner on"),
        (name = "update", description = "Host update check: install kind + channel, the last verified release manifest, and whether a newer host exists (admin lane only)"),
        (name = "actions", description = "Host actions: discover what this host offers (per-caller availability + permission) and invoke one by id — v1: sleep, restart, shut down the machine, gated per device by the Host power grant"),
    )
)]
struct ApiDoc;

/// Registers `bearerAuth` globally (utoipa has no "all operations" shorthand).
struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{Http, HttpAuthScheme, SecurityScheme};
        openapi
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "bearerAuth",
                SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
            );
        openapi.security = Some(vec![utoipa::openapi::security::SecurityRequirement::new(
            "bearerAuth",
            Vec::<String>::new(),
        )]);
    }
}
