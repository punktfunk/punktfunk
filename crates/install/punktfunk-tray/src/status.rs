//! Host status model and the poller that feeds the platform trays.
//!
//! Service-manager state is first: SCM (Windows) / systemd user unit (Linux)
//! decides stopped-vs-running. A listener on the mgmt port while the service is
//! down cannot make the tray say Running. After Running, the poller reads
//! loopback `GET /api/v1/local/summary` for streaming detail, with the bearer
//! the host leaves in `<config_dir>/tray-token` for every local account. A
//! denied read means this account is not the host's: the tray exits.
//!
//! Linux pins the mgmt agent to the host identity cert when the same-user file
//! is readable. Windows cannot: the cert is SYSTEM/Admins-DACL'd. Platform
//! trays: `linux.rs`, `win.rs`.

use pf_l10n::tools;
use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum ServiceState {
    NotInstalled,
    Stopped,
    StartPending,
    StopPending,
    Running,
    /// systemd `ActiveState=failed` (SubState in the string), or a Windows stop with a non-clean exit.
    Failed(String),
}

/// `GET /api/v1/local/summary` (`LocalSummary` in mgmt/host.rs). Unknown fields are ignored.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Summary {
    pub version: String,
    pub video_streaming: bool,
    pub audio_streaming: bool,
    pub session: Option<SessionInfo>,
    /// Display name for the connect toast. Absent when idle or nameless.
    #[serde(default)]
    pub client_name: Option<String>,
    pub paired_clients: u32,
    pub native_paired_clients: u32,
    pub pin_pending: bool,
    pub pending_approvals: u32,
    /// Devices that ask to join through an invite; 0 from an older host. The Windows tray's
    /// only word of them.
    #[serde(default)]
    pub invite_knocks: u32,
    /// Lingering/pinned virtual displays; 0 when omitted.
    #[serde(default)]
    pub kept_displays: u32,
    /// A newer host this install can update to. Absent when current or from an older host.
    #[serde(default)]
    pub update_version: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
pub struct SessionInfo {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// `GET /api/v1/invites`: each open invite with the devices that ask to join through it.
#[derive(serde::Deserialize)]
struct InviteList {
    invites: Vec<Invite>,
}

#[derive(serde::Deserialize)]
struct Invite {
    knocks: Vec<Knock>,
}

/// A device that asks to join. The name is the device's own claim; the code is its fingerprint's.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Knock {
    name: String,
    code: String,
    /// `waiting` for the operator, or `approved` and connecting.
    state: String,
}

impl Knock {
    /// Longest name a notification shows, so the code after it stays in view.
    const NAME_MAX: usize = 32;

    /// The notification's text. `markup` escapes the name for a service that renders markup.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn text(&self, markup: bool) -> String {
        let mut name: String = self.name.chars().take(Self::NAME_MAX).collect();
        if name.len() < self.name.len() {
            name.push('…');
        }
        if markup {
            name = name.replace('&', "&amp;").replace('<', "&lt;");
            name = name.replace('>', "&gt;");
        }
        tools::tray_toast_knock(&name, &self.code)
    }
}

/// The devices the last poll listed, by code: each asks once for as long as it stays listed.
#[derive(Default)]
struct Asked(HashSet<String>);

impl Asked {
    /// The devices to notify of.
    fn fresh(&mut self, list: InviteList) -> Vec<Knock> {
        let before = std::mem::take(&mut self.0);
        let mut knocks: Vec<Knock> = list.invites.into_iter().flat_map(|i| i.knocks).collect();
        knocks.retain(|k| {
            let first = self.0.insert(k.code.clone()) && !before.contains(&k.code);
            first && k.state == "waiting"
        });
        knocks
    }
}

/// Whether systemd starts the host at log-in, and whose unit folder decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum AtLogin {
    Off,
    /// Enabled in the user's own unit folder: `systemctl --user disable` undoes it.
    User,
    /// Enabled for every user in a system unit folder (the NixOS module does this). A user's
    /// `disable` leaves that link, so the host still starts.
    System,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrayStatus {
    NotInstalled,
    Stopped,
    /// StartPending, or Running with no summary yet (within [`START_GRACE`]).
    Starting,
    Running(Summary),
    /// Running, summary unreachable past [`START_GRACE`]. Not a service failure:
    /// a custom `PUNKTFUNK_HOST_CMD` or relocated `--mgmt-bind` is legitimate.
    Degraded,
    Error(String),
}

impl TrayStatus {
    pub fn headline(&self) -> String {
        match self {
            TrayStatus::NotInstalled => tools::tray_status_not_installed().into(),
            TrayStatus::Stopped => tools::tray_status_stopped().into(),
            TrayStatus::Starting => tools::tray_status_starting().into(),
            TrayStatus::Degraded => tools::tray_status_degraded().into(),
            TrayStatus::Error(_) => tools::tray_status_failed().into(),
            TrayStatus::Running(s) => match (&s.session, self.is_streaming()) {
                (Some(sess), true) => {
                    tools::tray_status_streaming_mode(&s.version, sess.width, sess.height, sess.fps)
                }
                (_, true) => tools::tray_status_streaming(&s.version),
                // A kept display can hold physical monitors dark (exclusive topology).
                _ if s.kept_displays > 0 => {
                    tools::tray_status_idle_kept(&s.version, u64::from(s.kept_displays))
                }
                _ => tools::tray_status_idle(&s.version),
            },
        }
    }

    /// A live `session` counts even when `video_streaming` is false.
    pub fn is_streaming(&self) -> bool {
        matches!(self, TrayStatus::Running(s) if s.video_streaming || s.session.is_some())
    }

    /// Lingering/pinned virtual displays (0 unless Running). Holding one can keep physical monitors dark.
    pub fn kept_displays(&self) -> u32 {
        match self {
            TrayStatus::Running(s) => s.kept_displays,
            _ => 0,
        }
    }

    /// A PIN, a pairing request or a friend waits for the operator; the tray adds a menu entry.
    pub fn pairing_attention(&self) -> bool {
        matches!(self, TrayStatus::Running(s)
            if s.pin_pending || s.pending_approvals > 0 || s.invite_knocks > 0)
    }

    /// The service is up or coming up, so Stop applies.
    pub fn is_running(&self) -> bool {
        matches!(
            self,
            TrayStatus::Running(_) | TrayStatus::Starting | TrayStatus::Degraded
        )
    }

    /// The service is installed and down, so Start applies.
    pub fn can_start(&self) -> bool {
        matches!(self, TrayStatus::Stopped | TrayStatus::Error(_))
    }

    /// Running, or stopped unexpectedly.
    pub fn can_restart(&self) -> bool {
        self.is_running() || matches!(self, TrayStatus::Error(_))
    }

    /// The release-kept-displays menu entry, `None` when nothing is kept.
    pub fn release_label(&self) -> Option<String> {
        match self.kept_displays() {
            0 => None,
            n => Some(tools::tray_release_displays(u64::from(n))),
        }
    }

    /// The update menu entry, `None` when the host offers none. It opens [`UPDATE_PAGE`].
    pub fn update_label(&self) -> Option<String> {
        match self {
            TrayStatus::Running(s) => s.update_version.as_deref().map(tools::tray_update_to),
            _ => None,
        }
    }
}

/// The console page whose Updates card applies an update.
pub const UPDATE_PAGE: &str = "host";

/// The console page that lists the devices that ask to join.
pub const DEVICES_PAGE: &str = "devices";

/// The console page that opens the friend invite dialog.
pub const INVITE_PAGE: &str = "devices?invite";

/// Always shown: a dead console changes the label, never hides the row.
pub fn console_label(responding: bool) -> &'static str {
    if responding {
        tools::tray_open_console()
    } else {
        tools::tray_open_console_down()
    }
}

/// The service restart. Clients' host-power "Restart host" reboots the machine
/// (`design/host-actions.md`), so one phrase must not mean both.
#[cfg(windows)]
pub fn restart_label() -> &'static str {
    pf_l10n::host::host_power_restart_service()
}

/// Unreachable-summary window before Starting becomes Degraded. Re-armed while
/// Running so a child restart shows Starting, not Degraded.
pub const START_GRACE: Duration = Duration::from_secs(15);

pub fn map_status(svc: &ServiceState, summary: Option<Summary>, grace_expired: bool) -> TrayStatus {
    match svc {
        ServiceState::NotInstalled => TrayStatus::NotInstalled,
        ServiceState::Stopped | ServiceState::StopPending => TrayStatus::Stopped,
        ServiceState::StartPending => TrayStatus::Starting,
        ServiceState::Failed(e) => TrayStatus::Error(e.clone()),
        ServiceState::Running => match summary {
            Some(s) => TrayStatus::Running(s),
            None if !grace_expired => TrayStatus::Starting,
            None => TrayStatus::Degraded,
        },
    }
}

pub struct Poller {
    shared: Arc<Shared>,
}

struct Shared {
    poked: Mutex<bool>,
    cv: Condvar,
}

impl Poller {
    /// `on_change(status, console_up, companions, at_login)` from the poll thread.
    /// `console_up` is a loopback probe of `web_port`; it annotates "Open web console" rather
    /// than hiding the entry. `companions` follow the host in `UNITS` order. Windows has no
    /// companions and passes `AtLogin::Off`: its service starts at boot.
    /// `on_knock` hears of each device that asks to join through an invite. The list takes the
    /// admin token, which only the host's own account can read: Windows passes `None`.
    pub fn spawn(
        mgmt_addr: String,
        mgmt_port: Option<u16>,
        web_port: u16,
        on_change: Box<dyn Fn(TrayStatus, bool, Vec<TrayStatus>, AtLogin) + Send>,
        on_knock: Option<Box<dyn Fn(Knock) + Send>>,
    ) -> Poller {
        let shared = Arc::new(Shared {
            poked: Mutex::new(false),
            cv: Condvar::new(),
        });
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("status-poll".into())
            .spawn(move || {
                let addr = &mgmt_addr;
                poll_loop(
                    &thread_shared,
                    addr,
                    mgmt_port,
                    web_port,
                    on_change,
                    on_knock,
                )
            })
            .expect("spawn status-poll thread");
        Poller { shared }
    }

    /// Wake the poller after a start/stop/restart menu action.
    pub fn poke(&self) {
        *self.shared.poked.lock().unwrap() = true;
        self.shared.cv.notify_one();
    }
}

fn poll_loop(
    shared: &Shared,
    mgmt_addr: &str,
    mgmt_port: Option<u16>,
    web_port: u16,
    on_change: Box<dyn Fn(TrayStatus, bool, Vec<TrayStatus>, AtLogin) + Send>,
    on_knock: Option<Box<dyn Fn(Knock) + Send>>,
) {
    // Per tick, not once: a captured port misses a republished
    // `PUNKTFUNK_MGMT_BIND` after restart.
    let url = |route: &str| {
        let port = mgmt_port
            .or_else(pf_paths::published_mgmt_port)
            .unwrap_or(47990);
        // IPv6 literals must be bracketed.
        if mgmt_addr.contains(':') {
            format!("https://[{mgmt_addr}]:{port}/api/v1/{route}")
        } else {
            format!("https://{mgmt_addr}:{port}/api/v1/{route}")
        }
    };
    // A static public file: any answer proves the console is up, and it costs no server render.
    let console_url = format!("https://127.0.0.1:{web_port}/manifest.webmanifest");
    // Not `agent`: that name shadows the fn and the next call would bind this value.
    let mut pin = load_pin();
    let mut mgmt_agent = agent(pin);
    // Unpinned: the console is a different server and may present a different cert.
    let console_agent = agent(None);
    let mut last: Option<(TrayStatus, bool, Vec<TrayStatus>, AtLogin)> = None;
    // Grace timer for an unreachable summary while Running.
    let mut unreachable_since: Option<Instant> = None;
    // One miss is not down: a cold SSR can outrun the 2 s timeout.
    let mut console_misses = 0u32;
    let mut asked = Asked::default();
    loop {
        // The host can switch certificates under a running tray: a legacy-cert migration, an
        // identity reset. A stale pin would fail every fetch until the next login.
        let fresh = load_pin();
        if fresh != pin {
            pin = fresh;
            mgmt_agent = agent(pin);
        }
        let (svc, companions, at_login) = probe_services();
        let summary = if svc == ServiceState::Running {
            let s = fetch(&mgmt_agent, &url("local/summary"), tray_token().as_deref());
            match s {
                Some(_) => unreachable_since = None,
                None if unreachable_since.is_none() => unreachable_since = Some(Instant::now()),
                None => {}
            }
            s
        } else {
            unreachable_since = None;
            None
        };
        // The admin token goes to a server that proved the host's certificate, and to no other.
        if let (Some(on_knock), Some(_), Some(_)) = (&on_knock, &summary, pin) {
            let token = token("mgmt-token", "PUNKTFUNK_MGMT_TOKEN").ok().flatten();
            let list = token.and_then(|t| fetch(&mgmt_agent, &url("invites"), Some(&t)));
            for knock in list.map(|l| asked.fresh(l)).unwrap_or_default() {
                on_knock(knock);
            }
        }
        let grace_expired = unreachable_since.is_some_and(|t| t.elapsed() >= START_GRACE);
        let status = map_status(&svc, summary, grace_expired);
        let console_up = if probe_console(&console_agent, &console_url) {
            console_misses = 0;
            true
        } else {
            console_misses += 1;
            console_misses < 2
        };
        // A companion serves no summary, so a running one maps to Degraded: running, no detail.
        let companions = companions
            .iter()
            .map(|c| map_status(c, None, true))
            .collect();
        let snapshot = (status, console_up, companions, at_login);
        if last.as_ref() != Some(&snapshot) {
            let (status, console_up, companions, at_login) = snapshot.clone();
            on_change(status, console_up, companions, at_login);
            last = Some(snapshot);
        }
        let cadence = match last.as_ref().map(|(s, _, _, _)| s) {
            Some(TrayStatus::Stopped) | Some(TrayStatus::NotInstalled) => Duration::from_secs(10),
            _ => Duration::from_secs(3),
        };
        let mut poked = shared.poked.lock().unwrap();
        if !*poked {
            (poked, _) = shared.cv.wait_timeout(poked, cadence).unwrap();
        }
        *poked = false;
    }
}

/// Any HTTP status (302, 401 included) is up; only a transport failure is down.
fn probe_console(agent: &ureq::Agent, url: &str) -> bool {
    match agent.get(url).call() {
        Ok(_) => true,
        Err(ureq::Error::StatusCode(..)) => true,
        Err(_) => false,
    }
}

/// Per poll, like the endpoint: the host mints a new token at every start. `None` is a host
/// that has not written one yet, or one older than the token; the request then goes bare.
/// A denied read is another account's host, so the tray has nothing to show and exits.
fn tray_token() -> Option<String> {
    match token("tray-token", "PUNKTFUNK_TRAY_TOKEN") {
        Ok(token) => token,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => std::process::exit(0),
        Err(_) => None,
    }
}

/// The bearer the host left as `key` in `file`.
fn token(file: &str, key: &str) -> std::io::Result<Option<String>> {
    let text = std::fs::read_to_string(pf_paths::config_dir().join(file))?;
    Ok(pf_paths::env_file::get(&text, key).map(str::to_owned))
}

fn fetch<T>(agent: &ureq::Agent, url: &str, token: Option<&str>) -> Option<T>
where
    T: serde::de::DeserializeOwned,
{
    let mut req = agent.get(url);
    if let Some(token) = token {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    const MAX: u64 = 10 << 20;
    let mut resp = req.call().ok()?;
    // `limit` counts bytes received, `take` what gzip inflates them to. A cut body fails to parse.
    let body = resp.body_mut().with_config().limit(MAX).reader();
    serde_json::from_reader(std::io::Read::take(body, MAX)).ok()
}

/// SHA-256 of the host identity cert when readable (Linux, same-user file).
/// Windows: `None` — the cert file is SYSTEM/Administrators-DACL'd.
fn load_pin() -> Option<[u8; 32]> {
    use rustls::pki_types::pem::PemObject;
    let dir = punktfunk_config_dir()?;
    // Prefer `native-cert.pem`; `cert.pem` is the GameStream identity still served when native is absent.
    let pem = std::fs::read(dir.join("native-cert.pem"))
        .or_else(|_| std::fs::read(dir.join("cert.pem")))
        .ok()?;
    let der = rustls::pki_types::CertificateDer::from_pem_slice(&pem).ok()?;
    Some(punktfunk_core::tls::cert_fingerprint(der.as_ref()))
}

/// The host's [`pf_paths::config_dir`] where the tray may read it: on Linux, or wherever
/// `PUNKTFUNK_CONFIG_DIR` points. `None` otherwise: Windows' files are SYSTEM/Admins-DACL'd.
pub fn punktfunk_config_dir() -> Option<std::path::PathBuf> {
    let overridden = std::env::var_os("PUNKTFUNK_CONFIG_DIR").is_some_and(|d| !d.is_empty());
    (cfg!(target_os = "linux") || overridden).then(pf_paths::config_dir)
}

/// Sync HTTPS agent over [`punktfunk_core::tls::pinned_builder`]; `None` accepts any cert.
fn agent(pin: Option<[u8; 32]>) -> ureq::Agent {
    let cfg = punktfunk_core::tls::pinned_builder(punktfunk_core::tls::PinVerify::new(pin))
        .expect("rustls default protocol versions")
        .with_no_client_auth();
    // ureq `TlsConfig` cannot install a custom verifier; wrap `ClientConfig` via punktfunk-core.
    punktfunk_core::tls::ureq_agent::agent(
        Arc::new(cfg),
        ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(2)))
            .timeout_global(Some(Duration::from_secs(2)))
            // No redirects: the summary is a terminal JSON route; the console probe treats any HTTP answer as up.
            .max_redirects(0)
            .build(),
    )
}

/// SCM name written by `punktfunk-host service install` (`windows/service/mod.rs`).
#[cfg(windows)]
pub const SERVICE_NAME: &str = "PunktfunkHost";

/// The host's state, its companions' and its log-in start. Windows has no companions (the
/// service runs the console itself) and no log-in start (the service starts at boot).
#[cfg(windows)]
fn probe_services() -> (ServiceState, Vec<ServiceState>, AtLogin) {
    (probe_service(), Vec::new(), AtLogin::Off)
}

#[cfg(windows)]
pub fn probe_service() -> ServiceState {
    use windows_service::service::{ServiceAccess, ServiceExitCode, ServiceState as Scm};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    // CONNECT + QUERY_STATUS are unprivileged. Re-open every poll: a reinstall invalidates old handles.
    let Ok(manager) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
    else {
        return ServiceState::NotInstalled;
    };
    let Ok(svc) = manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) else {
        return ServiceState::NotInstalled; // ERROR_SERVICE_DOES_NOT_EXIST and other open failures.
    };
    let Ok(status) = svc.query_status() else {
        return ServiceState::NotInstalled;
    };
    match status.current_state {
        Scm::StartPending => ServiceState::StartPending,
        Scm::StopPending => ServiceState::StopPending,
        Scm::Running | Scm::ContinuePending | Scm::PausePending | Scm::Paused => {
            ServiceState::Running
        }
        Scm::Stopped => match status.exit_code {
            // 0 = clean stop; 1077 = never started since boot. Both are Stopped, not Failed.
            ServiceExitCode::Win32(0) | ServiceExitCode::Win32(1077) => ServiceState::Stopped,
            ServiceExitCode::Win32(code) => ServiceState::Failed(format!("exit code {code}")),
            ServiceExitCode::ServiceSpecific(code) => {
                ServiceState::Failed(format!("service error {code}"))
            }
        },
    }
}

/// A service the Linux tray watches. The id picks the menu text; `UNITS` holds the systemd name.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Host,
    Web,
    Runner,
}

#[cfg(target_os = "linux")]
impl Unit {
    /// "<service> — <state>": one whole message per service and state.
    pub fn label(self, st: &TrayStatus) -> &'static str {
        match (self, st) {
            (Unit::Host, TrayStatus::NotInstalled) => tools::tray_unit_host_not_installed(),
            (Unit::Host, TrayStatus::Stopped) => tools::tray_unit_host_stopped(),
            (Unit::Host, TrayStatus::Starting) => tools::tray_unit_host_starting(),
            (Unit::Host, TrayStatus::Running(_) | TrayStatus::Degraded) => {
                tools::tray_unit_host_running()
            }
            (Unit::Host, TrayStatus::Error(_)) => tools::tray_unit_host_failed(),
            (Unit::Web, TrayStatus::NotInstalled) => tools::tray_unit_web_not_installed(),
            (Unit::Web, TrayStatus::Stopped) => tools::tray_unit_web_stopped(),
            (Unit::Web, TrayStatus::Starting) => tools::tray_unit_web_starting(),
            (Unit::Web, TrayStatus::Running(_) | TrayStatus::Degraded) => {
                tools::tray_unit_web_running()
            }
            (Unit::Web, TrayStatus::Error(_)) => tools::tray_unit_web_failed(),
            (Unit::Runner, TrayStatus::NotInstalled) => tools::tray_unit_runner_not_installed(),
            (Unit::Runner, TrayStatus::Stopped) => tools::tray_unit_runner_stopped(),
            (Unit::Runner, TrayStatus::Starting) => tools::tray_unit_runner_starting(),
            (Unit::Runner, TrayStatus::Running(_) | TrayStatus::Degraded) => {
                tools::tray_unit_runner_running()
            }
            (Unit::Runner, TrayStatus::Error(_)) => tools::tray_unit_runner_failed(),
        }
    }
}

/// "Host service — <state>" as systemd reports the host unit now. No summary is read, so a
/// running unit reads as running.
#[cfg(target_os = "linux")]
pub fn host_unit_label() -> &'static str {
    let (host, ..) = probe_services();
    Unit::Host.label(&map_status(&host, None, true))
}

/// Systemd user units the Linux packages install (`scripts/punktfunk-*.service`): the host,
/// then its companions.
#[cfg(target_os = "linux")]
pub const UNITS: [(&str, Unit); 3] = [
    ("punktfunk-host.service", Unit::Host),
    ("punktfunk-web.service", Unit::Web),
    ("punktfunk-scripting.service", Unit::Runner),
];

/// The web console of a host reachable without login: a system unit that serves the port
/// while the user's own console stands down.
#[cfg(target_os = "linux")]
pub const WEB_DOOR: &str = "punktfunk-web-door.service";

/// `systemctl show` over `units`, in the user manager with `--user` in `scope`. Empty without
/// systemctl: nothing to watch.
#[cfg(target_os = "linux")]
fn show(scope: &[&str], units: &[&str]) -> String {
    std::process::Command::new("systemctl")
        .args(scope)
        .args([
            "show",
            "--property=LoadState,ActiveState,SubState,UnitFileState",
        ])
        .args(units)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// [`WEB_DOOR`]'s state while it stands in for the user's own console, else `None`.
#[cfg(target_os = "linux")]
pub fn web_door() -> Option<ServiceState> {
    // The seat supervisor writes this file for the owner, and `punktfunk-web.service` refuses
    // to start while it exists. A stopped door still holds the user's own console back then.
    let held = std::env::var("USER").is_ok_and(|user| {
        std::path::Path::new("/run/punktfunk/seats")
            .join(user + ".env")
            .exists()
    });
    door_in_charge(parse_show(&show(&[], &[WEB_DOOR])).swap_remove(0), held)
}

#[cfg(target_os = "linux")]
fn door_in_charge(door: ServiceState, held: bool) -> Option<ServiceState> {
    let serves = matches!(door, ServiceState::Running | ServiceState::StartPending);
    (serves || (held && door != ServiceState::NotInstalled)).then_some(door)
}

/// The host's state, its companions' and its log-in start, from one `systemctl show` over
/// [`UNITS`] and the system unit folders. [`WEB_DOOR`]'s state replaces the user's own console's
/// while it is in charge.
#[cfg(target_os = "linux")]
fn probe_services() -> (ServiceState, Vec<ServiceState>, AtLogin) {
    let text = show(&["--user"], &UNITS.map(|(unit, _)| unit));
    let mut states = parse_show(&text);
    let host = states.remove(0);
    if let Some(door) = web_door() {
        states[0] = door;
    }
    let at_login = if wanted_system_wide(&SYSTEM_UNIT_DIRS.map(std::path::Path::new)) {
        AtLogin::System
    } else if starts_at_login(&text) {
        AtLogin::User
    } else {
        AtLogin::Off
    };
    (host, states, at_login)
}

/// The user manager's system-wide unit folders, where `systemctl --global enable` and the NixOS
/// module put their `.wants` links.
#[cfg(target_os = "linux")]
const SYSTEM_UNIT_DIRS: [&str; 4] = [
    "/etc/systemd/user",
    "/run/systemd/user",
    "/usr/local/lib/systemd/user",
    "/usr/lib/systemd/user",
];

/// A `<target>.wants/` link to the host in any of `dirs`.
#[cfg(target_os = "linux")]
fn wanted_system_wide(dirs: &[&std::path::Path]) -> bool {
    dirs.iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .any(|e| {
            e.file_name().to_string_lossy().ends_with(".wants")
                && e.path().join(UNITS[0].0).exists()
        })
}

/// The first block is the host. `enabled-runtime` lasts until reboot but still starts it.
#[cfg(target_os = "linux")]
fn starts_at_login(text: &str) -> bool {
    let host = text.split("\n\n").next().unwrap_or("");
    host.lines().any(|l| {
        matches!(
            l.strip_prefix("UnitFileState="),
            Some("enabled" | "enabled-runtime")
        )
    })
}

/// One blank-line-separated block per unit, in argument order. `systemctl show` exits 0 for
/// unknown units (`LoadState=not-found`), so the text decides, not the exit code.
#[cfg(target_os = "linux")]
fn parse_show(text: &str) -> Vec<ServiceState> {
    let mut states: Vec<ServiceState> = text
        .split("\n\n")
        .map(|block| {
            let prop = |key: &str| {
                block
                    .lines()
                    .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                    .unwrap_or("")
            };
            match (prop("LoadState"), prop("ActiveState")) {
                // `systemctl --user mask` is how a user opts out of a unit.
                ("" | "not-found" | "masked", _) => ServiceState::NotInstalled,
                (_, "active" | "reloading") => ServiceState::Running,
                (_, "activating") => ServiceState::StartPending,
                (_, "deactivating") => ServiceState::StopPending,
                (_, "failed") => ServiceState::Failed(prop("SubState").into()),
                _ => ServiceState::Stopped, // "inactive" and anything new
            }
        })
        .collect();
    states.resize(UNITS.len(), ServiceState::NotInstalled);
    states
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(streaming: bool) -> Summary {
        Summary {
            version: "0.5.1".into(),
            video_streaming: streaming,
            audio_streaming: streaming,
            session: streaming.then_some(SessionInfo {
                width: 2560,
                height: 1440,
                fps: 120,
            }),
            client_name: streaming.then(|| "studio-deck".into()),
            paired_clients: 1,
            native_paired_clients: 2,
            pin_pending: false,
            pending_approvals: 0,
            invite_knocks: 0,
            kept_displays: 0,
            update_version: None,
        }
    }

    #[test]
    fn status_mapping_table() {
        use ServiceState as S;
        use TrayStatus as T;
        let cases: Vec<(S, Option<Summary>, bool, T)> = vec![
            (S::NotInstalled, None, false, T::NotInstalled),
            (S::Stopped, None, false, T::Stopped),
            (S::StopPending, None, false, T::Stopped),
            (S::StartPending, None, false, T::Starting),
            (
                S::Failed("code 3".into()),
                None,
                false,
                T::Error("code 3".into()),
            ),
            (
                S::Running,
                Some(summary(false)),
                true,
                T::Running(summary(false)),
            ),
            (S::Running, None, false, T::Starting),
            (S::Running, None, true, T::Degraded),
            // Stopped + a summary cannot happen in the poller; the mapping still trusts the service manager.
            (S::Stopped, Some(summary(true)), false, T::Stopped),
        ];
        for (svc, sum, grace, want) in cases {
            assert_eq!(
                map_status(&svc, sum.clone(), grace),
                want,
                "{svc:?} {sum:?} grace={grace}"
            );
        }
    }

    /// `conflicts` is host-side; the tray ignores it and must still deserialize.
    #[test]
    fn a_summary_carrying_conflicts_still_deserializes_and_is_ignored() {
        let json = r#"{"version":"0.5.1","video_streaming":false,"audio_streaming":false,
            "session":null,"paired_clients":1,"native_paired_clients":2,"pin_pending":false,
            "pending_approvals":0,"kept_displays":0,"conflicts":["Sunshine (installed)"]}"#;
        let s: Summary = serde_json::from_str(json).expect("unknown fields are ignored");
        assert_eq!(
            TrayStatus::Running(s).headline(),
            "Punktfunk host 0.5.1 — idle"
        );
    }

    #[test]
    fn a_knock_names_the_device_and_its_code() {
        let text = |name: &str, markup| {
            let (name, code) = (name.into(), "4F2A 91C3".into());
            let state = "waiting".into();
            Knock { name, code, state }.text(markup)
        };
        assert_eq!(
            text("Tom & <b>Jo</b>", true),
            "Tom &amp; &lt;b&gt;Jo&lt;/b&gt; asks to join. Device code: 4F2A 91C3"
        );
        assert!(text("Tom & <b>Jo</b>", false).starts_with("Tom & <b>Jo</b> asks"));
        assert!(text(&"é".repeat(32), true).starts_with(&format!("{} asks", "é".repeat(32))));
        assert!(text(&"&".repeat(33), true).starts_with(&format!("{}… asks", "&amp;".repeat(32))));
    }

    #[test]
    fn a_device_asks_once_while_it_stays_listed() {
        let mut asked = Asked::default();
        let mut fresh = |invites: &[&[(&str, &str)]]| {
            let knock = |(code, state): &(&str, &str)| serde_json::json!({ "id": "01", "name": "deck", "code": code, "state": state });
            let knocks = |k: &&[(&str, &str)]| k.iter().map(knock).collect::<Vec<_>>();
            let invite = |k| serde_json::json!({ "id": "5f0c9a1e", "knocks": knocks(k) });
            let list =
                serde_json::json!({ "invites": invites.iter().map(invite).collect::<Vec<_>>() });
            let fresh = asked.fresh(serde_json::from_value(list).unwrap());
            fresh.into_iter().map(|k| k.code).collect::<Vec<_>>()
        };
        let (a, b) = (("a", "waiting"), ("b", "waiting"));
        assert_eq!(fresh(&[&[a], &[a]]), ["a"], "one device at two invites");
        assert_eq!(fresh(&[&[a, b]]), ["b"]);
        assert!(fresh(&[&[b, a]]).is_empty());
        assert!(fresh(&[&[("a", "approved"), ("c", "approved")]]).is_empty());
        assert!(fresh(&[&[a]]).is_empty(), "nobody used the approval");
        assert_eq!(fresh(&[&[b]]), ["b"], "it left and asks again");
    }

    #[test]
    fn headline_shows_session_and_reason() {
        assert_eq!(
            TrayStatus::Running(summary(true)).headline(),
            "Punktfunk host 0.5.1 — streaming 2560×1440@120"
        );
        assert_eq!(
            TrayStatus::Running(summary(false)).headline(),
            "Punktfunk host 0.5.1 — idle"
        );
        assert!(TrayStatus::Error("exit code 3".into())
            .headline()
            .contains("stopped unexpectedly"));
        assert!(TrayStatus::Degraded
            .headline()
            .contains("status unavailable"));
    }

    /// A live session is streaming even when `video_streaming` is false.
    #[test]
    fn a_live_session_reads_as_streaming_without_the_flag() {
        let mut s = summary(true);
        s.video_streaming = false;
        let st = TrayStatus::Running(s);
        assert!(st.is_streaming());
        assert_eq!(
            st.headline(),
            "Punktfunk host 0.5.1 — streaming 2560×1440@120"
        );
        assert!(!TrayStatus::Running(summary(false)).is_streaming());
    }

    #[test]
    fn kept_displays_are_reported_for_the_release_action() {
        assert_eq!(TrayStatus::Running(summary(false)).kept_displays(), 0);
        let mut s = summary(false);
        s.kept_displays = 2;
        assert_eq!(TrayStatus::Running(s).kept_displays(), 2);
        assert_eq!(TrayStatus::Degraded.kept_displays(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn systemctl_show_blocks_map_in_unit_order() {
        use ServiceState as S;
        let text = "LoadState=loaded\nActiveState=active\nSubState=running\n\n\
                    ActiveState=inactive\nLoadState=masked\nSubState=dead\n\n\
                    LoadState=loaded\nActiveState=failed\nSubState=exit-code\n";
        assert_eq!(
            parse_show(text),
            [S::Running, S::NotInstalled, S::Failed("exit-code".into())]
        );
        // No systemctl, or a short answer: whatever is missing is not installed.
        assert_eq!(
            parse_show(""),
            [S::NotInstalled, S::NotInstalled, S::NotInstalled]
        );
        assert_eq!(
            parse_show("LoadState=loaded\nActiveState=activating\n"),
            [S::StartPending, S::NotInstalled, S::NotInstalled]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_door_console_is_in_charge_while_it_serves_or_holds_the_users_own_back() {
        use ServiceState as S;
        for (door, held, in_charge) in [
            (S::Running, false, true),
            (S::StartPending, false, true),
            // Packages install the unit on every host: stopped, it means nothing by itself.
            (S::Stopped, false, false),
            (S::Stopped, true, true),
            (S::NotInstalled, true, false),
        ] {
            let got = door_in_charge(door.clone(), held);
            assert_eq!(got, in_charge.then_some(door.clone()), "{door:?} {held}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_host_block_decides_the_log_in_start() {
        let block = |state: &str| format!("LoadState=loaded\nUnitFileState={state}\n\n");
        for (host, on) in [
            ("enabled", true),
            ("enabled-runtime", true),
            ("disabled", false),
            ("masked", false),
            ("", false),
        ] {
            assert_eq!(
                starts_at_login(&(block(host) + &block("enabled"))),
                on,
                "{host}"
            );
        }
        assert!(!starts_at_login(""));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_wants_link_in_a_system_folder_is_system_wide() {
        let root = std::env::temp_dir().join(format!("pf-tray-wants-{}", std::process::id()));
        let wants = root.join("graphical-session.target.wants");
        std::fs::create_dir_all(&wants).unwrap();
        assert!(!wanted_system_wide(&[&root]));
        std::fs::write(wants.join(UNITS[0].0), "").unwrap();
        assert!(wanted_system_wide(&[
            &root,
            std::path::Path::new("/nonexistent")
        ]));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn menu_rules_per_status() {
        use TrayStatus as T;
        // (status, running, start, restart)
        for (st, running, start, restart) in [
            (T::NotInstalled, false, false, false),
            (T::Stopped, false, true, false),
            (T::Starting, true, false, true),
            (T::Running(summary(false)), true, false, true),
            (T::Degraded, true, false, true),
            (T::Error("exit code 3".into()), false, true, true),
        ] {
            assert_eq!(st.is_running(), running, "{st:?}");
            assert_eq!(st.can_start(), start, "{st:?}");
            assert_eq!(st.can_restart(), restart, "{st:?}");
        }
    }

    #[test]
    fn release_label_counts_the_kept_displays() {
        let with = |n| {
            let mut s = summary(false);
            s.kept_displays = n;
            TrayStatus::Running(s).release_label()
        };
        assert_eq!(with(0), None);
        assert_eq!(with(1).as_deref(), Some("Release kept display…"));
        assert_eq!(with(3).as_deref(), Some("Release 3 kept displays…"));
        assert_eq!(TrayStatus::Stopped.release_label(), None);
    }

    /// A host that predates the field offers nothing; so does a tray with no summary.
    #[test]
    fn update_label_names_the_offered_version() {
        assert_eq!(TrayStatus::Running(summary(false)).update_label(), None);
        let mut s = summary(true);
        s.update_version = Some("0.49.0".into());
        assert_eq!(
            TrayStatus::Running(s).update_label().as_deref(),
            Some("Update to 0.49.0…")
        );
        assert_eq!(TrayStatus::Degraded.update_label(), None);
    }

    #[test]
    fn pairing_attention_flags() {
        let mut s = summary(false);
        assert!(!TrayStatus::Running(s.clone()).pairing_attention());
        s.pending_approvals = 1;
        assert!(TrayStatus::Running(s.clone()).pairing_attention());
        s.pending_approvals = 0;
        s.pin_pending = true;
        assert!(TrayStatus::Running(s.clone()).pairing_attention());
        s.pin_pending = false;
        s.invite_knocks = 1;
        assert!(TrayStatus::Running(s).pairing_attention());
        assert!(!TrayStatus::Degraded.pairing_attention());
    }
}
