//! Linux StatusNotifierItem tray (`ksni`/`zbus`), fed by the status poller.
//!
//! The host, its web console and its plugin runner are systemd **user** units
//! (`status::UNITS`). Each gets a submenu with its state and start/stop/restart via
//! `systemctl --user` — no polkit. "Start host", "Stop host" and `--start-host` (the launcher)
//! act on all three. A host reachable without login serves its console from a system unit
//! (`status::WEB_DOOR`): the console's submenu then shows and drives that one, and systemd asks
//! for an administrator. KDE renders SNI natively; GNOME needs the AppIndicator extension
//! or the icon is missing. `--autostart` then exits silently instead of failing every login,
//! and a launch by hand says so in a desktop notification.
//!
//! "Start at sign-in" enables or disables the host unit, without starting or stopping it. The
//! tray's own autostart entry follows the host's `tray_autostart` setting, set in the console.
//!
//! One instance per session (`flock` on `$XDG_RUNTIME_DIR/punktfunk-tray.lock`).
//! Status model and poller: `status.rs`. Service-vs-machine restart wording:
//! `design/host-actions.md`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, PoisonError};

use pf_l10n::tools;

use crate::status::{self, AtLogin, Knock, Poller, TrayStatus, Unit};

/// The poller writes the state fields through `Handle::update`, which re-emits SNI props.
struct HostTray {
    status: TrayStatus,
    /// The units after the host in `status::UNITS`; empty until the first poll.
    companions: Vec<TrayStatus>,
    /// The host's log-in start; `None` until the first poll.
    at_login: Option<AtLogin>,
    web_port: u16,
    /// Loopback probe of the console. Labels the always-present "Open web console" row; never hides it.
    web_console: bool,
    /// Set after `spawn` (the poller needs the tray handle first) so menu actions can `poke`.
    poller: Arc<OnceLock<Poller>>,
}

impl HostTray {
    /// Off the D-Bus thread: a console start waits on web-init, a runner stop on its
    /// finalizers. Polls again once systemd answers.
    fn systemctl(&self, verb: &'static str, units: &[&'static str]) {
        let units = units.to_vec();
        let poller = self.poller.clone();
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("systemctl");
            // The console's own row, while the door's console is the one it shows.
            if units == [status::UNITS[1].0] && status::web_door().is_some() {
                cmd.args([verb, status::WEB_DOOR]);
            } else {
                cmd.arg("--user").arg(verb).args(units);
            }
            let _ = cmd.status();
            if let Some(p) = poller.get() {
                p.poke();
            }
        });
    }

    fn open_console(&self, path: &str) {
        open_console(self.web_port, path);
    }
}

/// Empty `path` is the dashboard.
fn open_console(web_port: u16, path: &str) {
    let url = format!("https://127.0.0.1:{web_port}/{path}");
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

impl ksni::Tray for HostTray {
    fn id(&self) -> String {
        "punktfunk-tray".into()
    }

    fn title(&self) -> String {
        "punktfunk host".into()
    }

    fn status(&self) -> ksni::Status {
        match &self.status {
            TrayStatus::Error(_) => ksni::Status::NeedsAttention,
            s if s.pairing_attention() => ksni::Status::NeedsAttention,
            _ => ksni::Status::Active,
        }
    }

    /// `icon_pixmap` is the `cargo run` fallback when packaged hicolor names are missing.
    fn icon_name(&self) -> String {
        match &self.status {
            TrayStatus::Running(_) if self.status.is_streaming() => {
                "punktfunk-tray-streaming".into()
            }
            TrayStatus::Running(_) => "punktfunk-tray".into(),
            TrayStatus::Starting | TrayStatus::Degraded => "punktfunk-tray-degraded".into(),
            TrayStatus::Error(_) => "punktfunk-tray-error".into(),
            TrayStatus::Stopped | TrayStatus::NotInstalled => "punktfunk-tray-stopped".into(),
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        // Same dot palette as scripts/gen-tray-icons.py.
        let rgb = match &self.status {
            TrayStatus::Running(_) if self.status.is_streaming() => (0xb4, 0x4c, 0xf0), // violet
            TrayStatus::Running(_) => (0x2e, 0xcc, 0x71),                               // green
            TrayStatus::Starting | TrayStatus::Degraded => (0xf0, 0xa0, 0x30),          // amber
            TrayStatus::Error(_) => (0xe7, 0x4c, 0x3c),                                 // red
            TrayStatus::Stopped | TrayStatus::NotInstalled => (0x8a, 0x8a, 0x8a),       // gray
        };
        vec![dot_icon(22, rgb), dot_icon(48, rgb)]
    }

    // Bars that pin tray items key on this title (Noctalia 4.x), so it never changes;
    // the live status goes in the description, where the SNI spec puts detail.
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.title(),
            description: self.status.headline(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let release = self.status.release_label();
        let update = self.status.update_label();
        let mut items = vec![
            StandardItem {
                label: self.status.headline(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: status::console_label(self.web_console).into(),
                activate: Box::new(|t: &mut Self| t.open_console("")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: tools::tray_approve_pairing().into(),
                visible: self.status.pairing_attention(),
                activate: Box::new(|t: &mut Self| t.open_console(status::DEVICES_PAGE)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: tools::tray_invite_friend().into(),
                visible: self.status.is_running() && self.web_console,
                activate: Box::new(|t: &mut Self| t.open_console(status::INVITE_PAGE)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                visible: release.is_some(),
                label: release.unwrap_or_default(),
                activate: Box::new(|t: &mut Self| t.open_console("displays")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                visible: update.is_some(),
                label: update.unwrap_or_default(),
                activate: Box::new(|t: &mut Self| t.open_console(status::UPDATE_PAGE)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: tools::tray_start_host().into(),
                visible: self.status.can_start(),
                activate: Box::new(|t: &mut Self| {
                    t.systemctl("start", &status::UNITS.map(|(unit, _)| unit))
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: tools::tray_stop_host().into(),
                visible: self.status.is_running(),
                activate: Box::new(|t: &mut Self| {
                    t.systemctl("stop", &status::UNITS.map(|(unit, _)| unit))
                }),
                ..Default::default()
            }
            .into(),
        ];
        let states = std::iter::once(&self.status).chain(&self.companions);
        for ((unit, id), st) in status::UNITS.into_iter().zip(states) {
            items.push(service_menu(id, unit, st));
        }
        items.extend([
            MenuItem::Separator,
            CheckmarkItem {
                label: tools::tray_start_at_login().into(),
                checked: matches!(self.at_login, Some(AtLogin::User | AtLogin::System)),
                // Only the system's own configuration can undo a system-wide enable.
                enabled: self.at_login != Some(AtLogin::System),
                visible: self.at_login.is_some() && self.status != TrayStatus::NotInstalled,
                activate: Box::new(|t: &mut Self| {
                    let verb = match t.at_login {
                        Some(AtLogin::User) => "disable",
                        _ => "enable",
                    };
                    t.systemctl(verb, &[status::UNITS[0].0]);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: tools::tray_exit().into(),
                activate: Box::new(|_: &mut Self| std::process::exit(0)),
                ..Default::default()
            }
            .into(),
        ]);
        items
    }

    /// Stay registered across a watcher drop (plasmashell restart, GNOME reload).
    /// `--autostart` waits when SNI was never there (`assume_sni_available` below).
    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        true
    }
}

/// "<service> — <state>" with start / stop / restart for one unit; hidden when not installed.
fn service_menu(id: Unit, unit: &'static str, st: &TrayStatus) -> ksni::MenuItem<HostTray> {
    use ksni::menu::*;
    let action = move |label: &str, enabled: bool, verb: &'static str| -> MenuItem<HostTray> {
        StandardItem {
            label: label.into(),
            enabled,
            activate: Box::new(move |t: &mut HostTray| t.systemctl(verb, &[unit])),
            ..Default::default()
        }
        .into()
    };
    SubMenu {
        label: id.label(st).into(),
        visible: *st != TrayStatus::NotInstalled,
        submenu: vec![
            action(tools::tray_unit_start(), st.can_start(), "start"),
            action(tools::tray_unit_stop(), st.is_running(), "stop"),
            action(tools::tray_unit_restart(), st.can_restart(), "restart"),
        ],
        ..Default::default()
    }
    .into()
}

/// ARGB32 pixmap fallback (network byte order, SNI spec) when hicolor icons are missing.
fn dot_icon(size: i32, (r, g, b): (u8, u8, u8)) -> ksni::Icon {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    let center = (size as f32 - 1.0) / 2.0;
    let radius = size as f32 * 0.38;
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 - center).powi(2) + (y as f32 - center).powi(2)).sqrt();
            // 1 px antialiasing ramp at the rim.
            let alpha = ((radius - d + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
            data.extend_from_slice(&[alpha, r, g, b]);
        }
    }
    ksni::Icon {
        width: size,
        height: size,
        data,
    }
}

/// One tray per session. The `flock` is held for the process lifetime.
fn acquire_instance_lock() -> Option<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("punktfunk-tray.lock"))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// A desktop notification that the status icon isn't shown, titled with the host service's
/// state: `--start-host` from the app menu has nothing else to show for itself.
fn notify_no_tray() {
    let (title, body) = (status::host_unit_label(), tools::tray_icon_unavailable());
    let shown = notifications().and_then(|service| notify(&service, title, body, &[]));
    if let Err(e) = shown {
        eprintln!("punktfunk-tray: desktop notification did not show: {e}");
    }
}

/// The desktop's notification service, on the session bus.
fn notifications() -> zbus::Result<zbus::blocking::Proxy<'static>> {
    zbus::blocking::Proxy::new(
        &zbus::blocking::Connection::session()?,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
}

/// Shows a notification and returns its id. `actions` alternates each action's key and label.
fn notify(
    service: &zbus::blocking::Proxy,
    title: &str,
    body: &str,
    actions: &[&str],
) -> zbus::Result<u32> {
    let hints = HashMap::<&str, zbus::zvariant::Value>::new();
    let args = (
        "Punktfunk",
        0u32,
        "punktfunk-tray",
        title,
        body,
        actions,
        hints,
        -1i32,
    );
    service.call("Notify", &args)
}

/// Notifies of each device sent here; activating the notification opens the console's Devices
/// page. Its own thread: a notification service that hangs must not hold up the poller.
fn knock_notifier(web_port: u16) -> mpsc::Sender<Knock> {
    let (tx, rx) = mpsc::channel::<Knock>();
    std::thread::spawn(move || {
        let mut service = None;
        for knock in rx {
            let shown = match &service {
                Some(open) => Ok(open),
                None => KnockService::open(web_port).map(|s| &*service.insert(s)),
            };
            if let Err(e) = shown.and_then(|s| s.show(&knock)) {
                eprintln!("punktfunk-tray: desktop notification did not show: {e}");
            }
        }
    });
    tx
}

struct KnockService {
    service: zbus::blocking::Proxy<'static>,
    /// The service renders markup in the body.
    markup: bool,
    /// The notifications shown and not activated. Every program's activations arrive here.
    shown: Arc<Mutex<HashSet<u32>>>,
}

impl KnockService {
    fn open(web_port: u16) -> zbus::Result<KnockService> {
        let service = notifications()?;
        let can: Vec<String> = service.call("GetCapabilities", &())?;
        let shown = Arc::new(Mutex::new(HashSet::new()));
        let activated = service.receive_signal("ActionInvoked")?;
        let ours = shown.clone();
        std::thread::spawn(move || {
            for signal in activated {
                let Ok((id, _)) = signal.body().deserialize::<(u32, String)>() else {
                    continue;
                };
                let mut ours = ours.lock().unwrap_or_else(PoisonError::into_inner);
                if ours.remove(&id) {
                    open_console(web_port, status::DEVICES_PAGE);
                }
            }
        });
        Ok(KnockService {
            service,
            markup: can.iter().any(|c| c == "body-markup"),
            shown,
        })
    }

    fn show(&self, knock: &Knock) -> zbus::Result<()> {
        // Held over the call: an activation waits until its id is known.
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        // The specification's key for activating the notification itself.
        let actions = ["default", tools::tray_open_console()];
        let body = knock.text(self.markup);
        shown.insert(notify(&self.service, "Punktfunk", &body, &actions)?);
        Ok(())
    }
}

pub fn run(args: crate::Args) -> anyhow::Result<()> {
    if args.quit {
        // Windows-only convenience for the uninstaller; nothing to do here.
        return Ok(());
    }
    if args.start_host {
        // Before the instance lock, so a launch beside a running tray still starts them.
        // `--no-block`: the console's start would wait for the host's first files.
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "start", "--no-block"])
            .args(status::UNITS.map(|(unit, _)| unit))
            .status();
    }
    let Some(_lock) = acquire_instance_lock() else {
        return Ok(()); // another instance already runs in this session
    };

    let poller_slot = Arc::new(OnceLock::new());
    let tray = HostTray {
        status: TrayStatus::Stopped, // placeholder until the first poll
        companions: Vec::new(),
        at_login: None,
        web_port: args.web_port,
        web_console: false, // live-probed on the first poll
        poller: poller_slot.clone(),
    };
    // Autostart races the desktop watcher: wait. A manual launch says at once that the
    // desktop has no tray: the app menu shows no stderr.
    use ksni::blocking::TrayMethods;
    let handle = match tray.assume_sni_available(args.autostart).spawn() {
        Ok(h) => h,
        Err(e) if args.autostart => {
            eprintln!("punktfunk-tray: no StatusNotifier host ({e}); exiting");
            return Ok(());
        }
        Err(e) => {
            notify_no_tray();
            anyhow::bail!(
                "no StatusNotifier tray available ({e}) — on GNOME, install the AppIndicator extension"
            )
        }
    };

    let dead = Arc::new(AtomicBool::new(false));
    let dead_flag = dead.clone();
    let update_handle = handle.clone();
    let knocks = knock_notifier(args.web_port);
    let poller = Poller::spawn(
        args.mgmt_addr.clone(),
        args.mgmt_port,
        args.web_port,
        Box::new(move |st, console_up, companions, at_login| {
            let updated = update_handle.update(|t: &mut HostTray| {
                t.status = st;
                t.companions = companions;
                t.at_login = Some(at_login);
                t.web_console = console_up;
            });
            if updated.is_none() {
                dead_flag.store(true, Ordering::SeqCst);
            }
        }),
        Some(Box::new(move |knock| {
            let _ = knocks.send(knock);
        })),
    );
    let _ = poller_slot.set(poller);

    // The SNI service runs on its own thread; park until it dies.
    while !dead.load(Ordering::SeqCst) && !handle.is_closed() {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    Ok(())
}
