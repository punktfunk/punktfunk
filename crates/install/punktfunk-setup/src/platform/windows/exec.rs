//! Windows `WinPlan` executor. One walk: echo always, mutate only when not dry.
//!
//! Spawnable work goes through `CommandRunner` (FakeRunner-testable on any OS): `reg.exe` for
//! PATH and ARP, `netstat` for the port sweep (PID + port; never the localized STATE),
//! `schtasks` for tasks and the de-elevated tray. SCM stop/wait, `.lnk` writing, the env-change
//! broadcast, and Appx presence live in `sys.rs` (`cfg(windows)`; error stubs elsewhere).
//!
//! Placeholders (`<staging>`, `<temp>`, `<version>`, the host's `<common start menu>`, and the
//! client's `%LocalAppData%`, `<start menu>`, `<desktop>`) render verbatim in a dry run and are
//! substituted from `Subst` on a real one — except in the PATH edit, where `%LocalAppData%`
//! stays literal on purpose: `REG_EXPAND_SZ` expands it per user. Goldens enter through
//! [`render`].

use std::path::{Path, PathBuf};

use pf_l10n::tools as t;

use super::plan::{join_argv, WinAction, WinPlan};
use super::sys;
use super::NetProbe;
use crate::exec::Failed;
use crate::plan::Level;
use crate::seam::{BasePaths, CommandRunner};
use crate::ui::Reporter;

#[derive(Debug, Clone, Default)]
pub struct Subst {
    pub version: String,
    /// Admin-only dir the driver payloads were staged into.
    pub staging: String,
    /// Same ACLs as staging; password file and generated task XML.
    pub temp: String,
    /// The per-user roots the client plan names symbolically.
    pub local_app_data: String,
    pub start_menu: String,
    pub desktop: String,
    /// Every user's Start menu Programs folder, for the host's link.
    pub common_start_menu: String,
    /// Roots a sweep may name beside `local_app_data`: the Windows folder and the roaming
    /// profile.
    pub system_root: String,
    pub app_data: String,
}

/// `Ok` carries the files a running process kept mapped, queued to be replaced at the next
/// boot instead of failing the tree.
pub trait PayloadSource {
    fn deploy(&self, dest: &Path) -> Result<Vec<std::path::PathBuf>, String>;
}

/// Records the destinations and touches nothing.
#[derive(Debug, Default)]
pub struct FakePayload {
    pub deployed: std::cell::RefCell<Vec<String>>,
}

impl PayloadSource for FakePayload {
    fn deploy(&self, dest: &Path) -> Result<Vec<std::path::PathBuf>, String> {
        self.deployed.borrow_mut().push(dest.display().to_string());
        Ok(Vec::new())
    }
}

/// What a spawn makes of a non-zero exit or a missing binary.
#[derive(Clone, Copy, PartialEq)]
enum Exit {
    Strict,
    /// Both fine. The last stderr line still warns: the host prints a failed leg's `warning:`
    /// there and exits 0.
    Lenient,
    /// Both fine and expected: the thing to remove was never there. Stderr is a detail line.
    Cleanup,
}

pub struct WinExecutor<'a> {
    pub run: &'a dyn CommandRunner,
    pub net: &'a dyn NetProbe,
    pub payload: &'a dyn PayloadSource,
    pub paths: &'a BasePaths,
    pub ui: &'a dyn Reporter,
    pub dry: bool,
    /// Silent install: no window; skip tray launch — the host's supervision starts one.
    pub silent: bool,
    /// The web password when the wizard edited it; `None` = generate at the step.
    pub web_password: Option<String>,
    pub subst: Subst,
}

/// The goldens' entry: render as `--dry-run` with seams that cannot touch anything.
pub fn render(plan: &WinPlan, ui: &dyn Reporter) {
    let run = crate::seam::FakeRunner::new();
    let net = super::FakeNet::default();
    let payload = FakePayload::default();
    let paths = BasePaths::rooted(Path::new("/nowhere"));
    WinExecutor {
        run: &run,
        net: &net,
        payload: &payload,
        paths: &paths,
        ui,
        dry: true,
        silent: false,
        web_password: None,
        subst: Subst::default(),
    }
    .execute(plan)
    .expect("a dry run cannot fail");
}

impl WinExecutor<'_> {
    pub fn execute(&self, plan: &WinPlan) -> Result<(), Failed> {
        for phase in &plan.phases {
            self.ui.say(&phase.title);
            for step in &phase.steps {
                if let Err(e) = self.step(step) {
                    self.restore_after_failure(plan);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// `/RELAUNCH`: start the client again, where the update stopped it. A dry run says so and
    /// starts nothing. A missing exe is not an error: a failed first install leaves none.
    pub fn start_client(&self, exe: &str) {
        let exe = self.sub(exe);
        if self.dry {
            self.ui.ok(&format!("would start {exe}"));
        } else if !Path::new(&exe).is_file() {
            self.ui
                .detail(&format!("{exe} isn't there — nothing to start"));
        } else {
            match self.run.spawn_detached(Path::new(&exe)) {
                Ok(()) => self.ui.ok(&format!("started {exe}")),
                Err(e) => self.ui.warn(&format!("couldn't start {exe}: {e}")),
            }
        }
    }

    /// A failed upgrade owes back what its stop took: run the plan's `RestoreTasks` and its
    /// `service start` wherever they sit. A host that can't start is no worse off than one
    /// left stopped. A fresh install stopped nothing and starts nothing here.
    fn restore_after_failure(&self, plan: &WinPlan) {
        let stopped = plan
            .steps()
            .any(|s| matches!(s, WinAction::StopHostRuntime { .. }));
        for step in plan.steps() {
            let owed = match step {
                WinAction::RestoreTasks { .. } => true,
                WinAction::Run(argv) => {
                    stopped && argv.ends_with(&["service".into(), "start".into()])
                }
                _ => false,
            };
            if owed {
                let _ = self.step(step);
            }
        }
    }

    fn sub(&self, s: &str) -> String {
        if self.dry {
            return s.to_string();
        }
        s.replace("<staging>", &self.subst.staging)
            .replace("<temp>", &self.subst.temp)
            .replace("<version>", &self.subst.version)
            .replace("<common start menu>", &self.subst.common_start_menu)
            .replace("<start menu>", &self.subst.start_menu)
            .replace("<desktop>", &self.subst.desktop)
            .replace("%LocalAppData%", &self.subst.local_app_data)
    }

    /// A sweep's folder, with its `%NAME%` root from the seams and never from the
    /// environment: a demo names sandbox folders, so its sweep stays inside them. A root the
    /// seams leave unnamed stays as written, which is no folder, and nothing is swept.
    fn sweep_dir(&self, dir: &str) -> String {
        let named = dir.strip_prefix('%').and_then(|rest| rest.split_once('%'));
        let Some((name, rest)) = named else {
            return dir.to_string();
        };
        let root = match name.to_ascii_lowercase().as_str() {
            "programdata" => self.paths.config.display().to_string(),
            "systemroot" => self.subst.system_root.clone(),
            "appdata" => self.subst.app_data.clone(),
            "localappdata" => self.subst.local_app_data.clone(),
            _ => String::new(),
        };
        if root.is_empty() {
            dir.to_string()
        } else {
            format!("{root}{rest}")
        }
    }

    /// Echo, then run unless dry. `exit` decides what a non-zero exit or a missing binary means.
    fn spawn(&self, argv: &[String], exit: Exit) -> Result<(), Failed> {
        let argv: Vec<String> = argv.iter().map(|a| self.sub(a)).collect();
        self.ui.plus(&join_argv(&argv));
        if self.dry {
            return Ok(());
        }
        let args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
        match self.run.probe(&argv[0], &args) {
            Some(out) if out.ok() || exit != Exit::Strict => {
                if let Some(line) = out.stderr.lines().rev().find(|l| !l.trim().is_empty()) {
                    if exit == Exit::Cleanup {
                        self.ui.detail(line.trim());
                    } else {
                        self.ui.warn(line.trim());
                    }
                }
                Ok(())
            }
            Some(out) => Err(Failed(format!(
                "'{}' exited {} — {}",
                argv[0],
                out.code,
                out.stderr.lines().last().unwrap_or("(no error output)")
            ))),
            None if exit != Exit::Strict => {
                self.ui
                    .detail(&format!("{} — not there, nothing to do", argv[0]));
                Ok(())
            }
            None => Err(Failed(format!("'{}' did not start", argv[0]))),
        }
    }

    /// Helper spawn; the step already echoed this line.
    fn spawn_quiet(&self, argv: &[&str], lenient: bool) -> Result<(), Failed> {
        let owned: Vec<String> = argv.iter().map(|a| self.sub(a)).collect();
        if self.dry {
            return Ok(());
        }
        let args: Vec<&str> = owned[1..].iter().map(String::as_str).collect();
        match self.run.probe(&owned[0], &args) {
            Some(out) if out.ok() || lenient => Ok(()),
            Some(out) => Err(Failed(format!("'{}' exited {}", owned[0], out.code))),
            None if lenient => Ok(()),
            None => Err(Failed(format!("'{}' did not start", owned[0]))),
        }
    }

    /// One step: its [`dry_line`] in a dry run where it has one, else the step itself.
    fn step(&self, action: &WinAction) -> Result<(), Failed> {
        if self.dry
            && let Some(line) = dry_line(action)
        {
            self.ui.ok(&line);
            return Ok(());
        }
        match action {
            WinAction::Run(argv) => self.spawn(argv, Exit::Strict),
            WinAction::RunLenient(argv) => self.spawn(argv, Exit::Lenient),
            WinAction::Cleanup(argv) => self.spawn(argv, Exit::Cleanup),
            // A dry run reports it like any other step; only a real one stops here.
            WinAction::Refuse(msg) => {
                if self.dry {
                    self.ui.warn(&format!("would refuse: {msg}"));
                    return Ok(());
                }
                Err(Failed(msg.clone()))
            }
            WinAction::Note(Level::Ok, text) => {
                self.ui.ok(text);
                Ok(())
            }
            WinAction::Note(Level::Warn, text) => {
                self.ui.warn(text);
                Ok(())
            }
            WinAction::DeployFiles { dest } => self.deploy_files(dest),
            WinAction::DeleteFiles { paths } => {
                self.delete_files(paths);
                Ok(())
            }
            WinAction::RemoveFiles { dir } => {
                self.remove_tree(&self.sweep_dir(dir));
                Ok(())
            }
            WinAction::PathAdd { machine, dir } => self.path_edit(*machine, dir, true),
            WinAction::PathRemove { machine, dir } => self.path_edit(*machine, dir, false),
            WinAction::ArpRegister {
                key,
                display_name,
                version,
                location,
            } => self.arp_register(key, display_name, version, location),
            WinAction::ArpRemove { key } => self.spawn(
                &["reg", "delete", key, "/f"].map(str::to_string),
                Exit::Cleanup,
            ),
            WinAction::Shortcut { link, target, args } => {
                match sys::create_shortcut(&self.sub(link), &self.sub(target), args) {
                    Ok(()) => self.ui.ok(&format!("created {link}")),
                    Err(e) => self.ui.warn(&format!("couldn't create {link}: {e}")),
                }
                Ok(())
            }
            WinAction::MakeNetworkPrivate { network } => {
                if self.net.make_private(network) {
                    self.ui.ok(&t::setup_win_network_now_private(network));
                } else {
                    self.ui.warn(&t::setup_win_network_change_failed(network));
                }
                Ok(())
            }
            WinAction::StopHostRuntime { app_dir } => self.stop_host_runtime(app_dir),
            WinAction::RestoreTasks {
                web_enabled,
                scripting_enabled,
            } => self.restore_tasks(*web_enabled, *scripting_enabled),
            WinAction::WebSetup {
                app_dir,
                fresh_password,
            } => self.web_setup(app_dir, *fresh_password),
            WinAction::RegisterScriptingTask { app_dir, start_now } => {
                self.register_scripting(app_dir, *start_now)
            }
            WinAction::LaunchTray { exe } => self.launch_tray(exe),
            WinAction::EnsureAppRuntime { arch } => self.ensure_app_runtime(arch),
            WinAction::KillPortListeners { ports } => self.kill_port_listeners(ports),
        }
    }

    fn deploy_files(&self, dest: &str) -> Result<(), Failed> {
        let dest_dir = self.sub(dest);
        let deferred = self.payload.deploy(Path::new(&dest_dir)).map_err(Failed)?;
        // An earlier uninstall queued what it could not delete here, its own exe included.
        let kept = super::sys::cancel_restart_deletes(Path::new(&dest_dir));
        if kept > 0 {
            self.ui.detail(&format!(
                "{kept} file(s) an earlier uninstall left for the next restart stay"
            ));
        }
        if deferred.is_empty() {
            self.ui.ok(&format!("payload unpacked into {dest}"));
        } else {
            self.ui.warn(&t::setup_win_payload_deferred(
                dest,
                deferred.len() as u64,
                file_names(&deferred),
            ));
        }
        Ok(())
    }

    /// Best-effort: a missing file is already gone, a locked one warns.
    fn delete_files(&self, paths: &[String]) {
        for path in paths {
            // `<start menu>` and friends resolve here, not in the dry run: the
            // transcript keeps the placeholder, the real run needs the folder.
            let path = self.sub(path);
            match std::fs::remove_file(&path) {
                Ok(()) => self.ui.ok(&format!("deleted {path}")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.ui.detail(&format!("{path} — already gone"));
                }
                Err(e) => self.ui.warn(&format!("couldn't delete {path}: {e}")),
            }
        }
    }

    /// Best-effort: the uninstaller still lives here; a locked file must not fail teardown,
    /// and must not stop the sweep either (`remove_dir_all` aborts at the first one). What
    /// stays is queued for deletion at the next boot.
    fn remove_tree(&self, dir: &str) {
        let mut locked = Vec::new();
        sweep(Path::new(dir), own_dir().as_deref(), &mut locked);
        if locked.is_empty() {
            self.ui.ok(&format!("removed {dir}"));
            return;
        }
        let deferred = locked
            .iter()
            .filter(|p| super::sys::delete_on_reboot(p))
            .count();
        // The dir itself goes last, after its files — Windows replays the list
        // in order at boot.
        let dir_deferred = deferred == locked.len() && super::sys::delete_on_reboot(Path::new(dir));
        let (count, names) = (locked.len() as u64, file_names(&locked));
        self.ui.warn(&if dir_deferred {
            t::setup_win_files_locked(count, dir, names)
        } else {
            t::setup_win_files_locked_by_hand(count, dir, names)
        });
    }

    /// Re-enable only the tasks the stop found enabled, then start the scripting runner again
    /// or put back the operator's off: the stop ended it and `/Create /F` left it enabled,
    /// and its boot trigger alone would wait for the next reboot.
    fn restore_tasks(
        &self,
        web_enabled: Option<bool>,
        scripting_enabled: Option<bool>,
    ) -> Result<(), Failed> {
        if self.dry {
            self.ui
                .ok("would re-enable only the tasks that were enabled before the stop");
        } else {
            for (task, enabled) in [
                ("PunktfunkWeb", web_enabled),
                ("PunktfunkScripting", scripting_enabled),
            ] {
                if enabled == Some(true) {
                    self.spawn_quiet(&["schtasks", "/Change", "/TN", task, "/ENABLE"], true)?;
                }
            }
            self.ui
                .ok("re-enabled the tasks that were enabled before the stop");
        }
        let runner: &[&str] = match scripting_enabled {
            Some(true) => &["schtasks", "/Run", "/TN", "PunktfunkScripting"],
            Some(false) => &[
                "schtasks",
                "/Change",
                "/TN",
                "PunktfunkScripting",
                "/DISABLE",
            ],
            None => return Ok(()),
        };
        self.spawn(
            &runner.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
            Exit::Lenient,
        )
    }

    /// PATH via `reg.exe` so FakeRunner pins the write; type is REG_EXPAND_SZ.
    fn path_edit(&self, machine: bool, dir: &str, add: bool) -> Result<(), Failed> {
        let scope = path_scope(machine);
        let key = if machine {
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
        } else {
            r"HKCU\Environment"
        };
        let current = self.run.reg_string(key, "Path").unwrap_or_default();
        let Some(new) = (if add {
            path_with(&current, dir, &|e| self.sub(e))
        } else {
            path_without(&current, dir, &|e| self.sub(e))
        }) else {
            self.ui.ok(&format!("{scope} PATH already right"));
            return Ok(());
        };
        self.spawn_quiet(
            &[
                "reg",
                "add",
                key,
                "/v",
                "Path",
                "/t",
                "REG_EXPAND_SZ",
                "/d",
                &new,
                "/f",
            ],
            false,
        )?;
        self.ui.ok(&format!("{scope} PATH updated"));
        if let Err(e) = sys::broadcast_env_change() {
            self.ui
                .detail(&format!("env-change broadcast skipped: {e}"));
        }
        Ok(())
    }

    fn arp_register(
        &self,
        key: &str,
        display_name: &str,
        version: &str,
        location: &str,
    ) -> Result<(), Failed> {
        let location = self.sub(location);
        let uninstall = format!("\"{location}\\unins000.exe\"");
        let values: [(&str, &str, String); 8] = [
            ("DisplayName", "REG_SZ", display_name.into()),
            ("DisplayVersion", "REG_SZ", self.sub(version)),
            ("Publisher", "REG_SZ", "unom".into()),
            ("InstallLocation", "REG_SZ", location.clone()),
            (
                "DisplayIcon",
                "REG_SZ",
                format!("{location}\\punktfunk.ico"),
            ),
            ("UninstallString", "REG_SZ", uninstall.clone()),
            (
                "QuietUninstallString",
                "REG_SZ",
                format!("{uninstall} /VERYSILENT /SUPPRESSMSGBOXES"),
            ),
            ("NoModify", "REG_DWORD", "1".into()),
        ];
        for (name, ty, data) in &values {
            self.spawn_quiet(
                &["reg", "add", key, "/v", name, "/t", ty, "/d", data, "/f"],
                false,
            )?;
        }
        self.ui.ok(&format!(
            "registered '{display_name}' in Add/Remove Programs"
        ));
        Ok(())
    }

    fn stop_host_runtime(&self, app_dir: &str) -> Result<(), Failed> {
        if let Err(e) = sys::stop_service_wait("PunktfunkHost") {
            self.ui.warn(&format!("service stop: {e}"));
        }
        self.spawn_quiet(&["taskkill", "/F", "/IM", "punktfunk-tray.exe"], true)?;
        for task in ["PunktfunkWeb", "PunktfunkScripting"] {
            self.spawn_quiet(&["schtasks", "/Change", "/TN", task, "/DISABLE"], true)?;
            self.spawn_quiet(&["schtasks", "/End", "/TN", task], true)?;
        }
        self.ui
            .ok("stopped the service, trays and console/plugin tasks");
        // The runner's bun binds no port and outlives its task's End, so it is killed by image
        // path; and a kill returns before the image unmaps, so re-probe until a pass finds
        // nothing — the copy that follows fails on anything still mapped.
        let under = format!("{}\\", self.sub(app_dir).trim_end_matches('\\'))
            .to_lowercase()
            .replace('\'', "''");
        let kill = format!(
            "Get-Process bun -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -and \
             $_.Path.ToLower().StartsWith('{under}') }} | ForEach-Object {{ Stop-Process -Force \
             -InputObject $_; $_.Id }}"
        );
        for _ in 0..40 {
            self.kill_port_listeners(&[47992, 47993, 3000])?;
            let killed = self
                .run
                .probe(
                    "powershell",
                    &["-NoProfile", "-NonInteractive", "-Command", &kill],
                )
                .is_some_and(|o| !o.stdout.trim().is_empty());
            if !killed {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        Ok(())
    }

    fn web_setup(&self, app_dir: &str, fresh_password: bool) -> Result<(), Failed> {
        let host_exe = format!("{app_dir}\\punktfunk-host.exe");
        if self.dry {
            let password = if fresh_password {
                r#" --password-file "<temp>\webpw.txt""#
            } else {
                ""
            };
            self.ui.plus(&format!(
                r#""{host_exe}" web setup --app-dir "{app_dir}"{password}"#
            ));
            return Ok(());
        }
        let mut argv = vec![
            host_exe,
            "web".into(),
            "setup".into(),
            "--app-dir".into(),
            app_dir.to_string(),
        ];
        let mut pw_file = None;
        if fresh_password {
            let password = match &self.web_password {
                Some(p) => p.clone(),
                None => sys::random_hex(12).map_err(Failed)?,
            };
            let file = format!("{}\\webpw.txt", self.subst.temp);
            std::fs::write(&file, format!("{password}\n"))
                .map_err(|e| Failed(format!("couldn't stage the password file: {e}")))?;
            argv.push("--password-file".into());
            argv.push(file.clone());
            pw_file = Some(file);
        }
        let outcome = self.spawn(&argv, Exit::Strict);
        if let Some(file) = pw_file {
            let _ = std::fs::remove_file(file);
        }
        outcome
    }

    fn register_scripting(&self, app_dir: &str, start_now: bool) -> Result<(), Failed> {
        self.ui
            .plus("schtasks /Create /TN PunktfunkScripting /XML <generated> /F");
        if !self.dry {
            let xml = scripting_task_xml(app_dir);
            let file = format!("{}\\pf-scripting-task.xml", self.subst.temp);
            std::fs::write(&file, to_utf16le_bom(&xml))
                .map_err(|e| Failed(format!("couldn't stage the task XML: {e}")))?;
            let outcome = self.spawn_quiet(
                &[
                    "schtasks",
                    "/Create",
                    "/TN",
                    "PunktfunkScripting",
                    "/XML",
                    &file,
                    "/F",
                ],
                false,
            );
            let _ = std::fs::remove_file(&file);
            outcome?;
        }
        if start_now {
            self.spawn(
                &["schtasks", "/Run", "/TN", "PunktfunkScripting"].map(str::to_string),
                Exit::Lenient,
            )?;
        }
        Ok(())
    }

    /// De-elevate via `/IT` without `/RL`: limited interactive token from an elevated process.
    /// No COM, no PowerShell.
    fn launch_tray(&self, exe: &str) -> Result<(), Failed> {
        if self.silent {
            self.ui
                .ok("tray launch skipped (silent install) — the host's supervision starts one");
            return Ok(());
        }
        let name = "pf-tray-launch";
        // Quoted: the task splits an unquoted `/TR` at its first space (`C:\Program Files`).
        let tr = format!("\"{exe}\"");
        for argv in [
            vec![
                "schtasks", "/Create", "/TN", name, "/TR", &tr, "/SC", "ONCE", "/ST", "00:00",
                "/IT", "/F",
            ],
            vec!["schtasks", "/Run", "/TN", name],
            vec!["schtasks", "/Delete", "/TN", name, "/F"],
        ] {
            self.spawn_quiet(&argv, true)?;
        }
        self.ui.ok(&format!("started the tray ({exe})"));
        Ok(())
    }

    fn ensure_app_runtime(&self, arch: &str) -> Result<(), Failed> {
        if sys::app_runtime_present() {
            self.ui.ok("Windows App Runtime already installed");
            return Ok(());
        }
        let (major, minor, _) = sys::APP_RUNTIME_MIN;
        let url = format!(
            "https://aka.ms/windowsappsdk/{major}.{minor}/latest/windowsappruntimeinstall-{arch}.exe"
        );
        let file = format!("{}\\windowsappruntimeinstall.exe", self.subst.temp);
        // `latest` cannot be hash-pinned, so the elevated run is gated on Microsoft's
        // Authenticode signature instead of TLS alone.
        let signed = format!(
            "$s = Get-AuthenticodeSignature -LiteralPath '{file}'; \
             exit [int](-not ($s.Status -eq 'Valid' -and \
             $s.SignerCertificate.Subject -like '*O=Microsoft Corporation*'))"
        );
        let steps: [Vec<&str>; 3] = [
            vec!["curl", "-fsSL", "-o", &file, &url],
            vec![
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &signed,
            ],
            vec![&file, "--quiet"],
        ];
        for argv in steps {
            if self.spawn_quiet(&argv, false).is_err() {
                self.ui.warn(&t::setup_win_app_runtime_failed(&url));
                return Ok(());
            }
        }
        self.ui.ok("Windows App Runtime installed");
        Ok(())
    }

    fn kill_port_listeners(&self, ports: &[u16]) -> Result<(), Failed> {
        let Some(out) = self
            .run
            .probe("netstat", &["-ano", "-p", "TCP"])
            .filter(|o| o.ok())
        else {
            return Ok(());
        };
        for pid in pids_listening_on(&out.stdout, ports) {
            self.spawn_quiet(&["taskkill", "/F", "/PID", &pid], true)?;
        }
        Ok(())
    }
}

/// What a dry run reports instead of the step, for every step whose real run only mutates.
/// `None` for the steps that echo their own commands in a dry run, refuse, or note.
fn dry_line(action: &WinAction) -> Option<String> {
    Some(match action {
        WinAction::DeployFiles { dest } => format!("would unpack the payload into {dest}"),
        WinAction::DeleteFiles { paths } => format!("would delete {}", paths.join(", ")),
        WinAction::RemoveFiles { dir } => format!("would remove {dir}"),
        WinAction::PathAdd { machine, dir } => {
            format!("would add {dir} to the {} PATH", path_scope(*machine))
        }
        WinAction::PathRemove { machine, dir } => format!(
            "would remove {dir} from the {} PATH (entry-by-entry, never a substring delete)",
            path_scope(*machine)
        ),
        WinAction::ArpRegister {
            key, display_name, ..
        } => format!("would register '{display_name}' in Add/Remove Programs ({key})"),
        WinAction::ArpRemove { key } => {
            format!("would remove the Add/Remove Programs entry ({key})")
        }
        WinAction::Shortcut { link, target, args } if args.is_empty() => {
            format!("would create {link} → {target}")
        }
        WinAction::Shortcut { link, target, args } => {
            format!("would create {link} → {target} {args}")
        }
        WinAction::MakeNetworkPrivate { network } => {
            format!("would set network '{network}' to Private")
        }
        WinAction::StopHostRuntime { .. } => {
            "would stop the service, every tray, and the console/plugin tasks".to_string()
        }
        WinAction::LaunchTray { exe } => {
            format!("would start the tray ({exe}) — skipped in silent installs")
        }
        WinAction::EnsureAppRuntime { arch } => format!(
            "would ensure the Windows App Runtime ({arch}; downloaded when missing — a failure warns and never aborts)"
        ),
        WinAction::KillPortListeners { ports } => format!(
            "would stop anything still listening on {}",
            ports
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        WinAction::Run(_)
        | WinAction::RunLenient(_)
        | WinAction::Cleanup(_)
        | WinAction::Refuse(_)
        | WinAction::Note(..)
        | WinAction::RestoreTasks { .. }
        | WinAction::WebSetup { .. }
        | WinAction::RegisterScriptingTask { .. } => return None,
    })
}

fn path_scope(machine: bool) -> &'static str {
    if machine {
        "machine"
    } else {
        "user"
    }
}

/// `a.dll, b.exe` for a warning line.
fn file_names(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.file_name().unwrap_or_default().to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `None` = already an entry (case-insensitive, slash-insensitive). `expand` resolves a
/// `%LocalAppData%` entry, so a fresh install's literal one matches an upgrade's expanded dir.
fn path_with(current: &str, dir: &str, expand: &dyn Fn(&str) -> String) -> Option<String> {
    if current.split(';').any(|e| same_entry(e, dir, expand)) {
        return None;
    }
    if current.is_empty() {
        Some(dir.to_string())
    } else {
        Some(format!("{current};{dir}"))
    }
}

/// `None` = the dir was not an entry. Rebuilds entry-by-entry, never a substring delete.
fn path_without(current: &str, dir: &str, expand: &dyn Fn(&str) -> String) -> Option<String> {
    let kept: Vec<&str> = current
        .split(';')
        .filter(|e| !same_entry(e, dir, expand))
        .collect();
    if kept.len() == current.split(';').count() {
        return None;
    }
    Some(kept.join(";"))
}

fn same_entry(entry: &str, dir: &str, expand: &dyn Fn(&str) -> String) -> bool {
    let (a, b) = (expand(entry), expand(dir));
    a.trim_end_matches('\\')
        .eq_ignore_ascii_case(b.trim_end_matches('\\'))
}

/// PID column of `netstat -ano` rows whose local address ends in `ports`. STATE is localized;
/// never read it.
fn pids_listening_on(netstat: &str, ports: &[u16]) -> Vec<String> {
    let suffixes: Vec<String> = ports.iter().map(|p| format!(":{p}")).collect();
    let mut pids: Vec<String> = vec![];
    for line in netstat.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 || cols[0] != "TCP" {
            continue;
        }
        if suffixes.iter().any(|s| cols[1].ends_with(s.as_str()))
            && let Some(pid) = cols.last()
            && pid.chars().all(|c| c.is_ascii_digit())
            && !pids.iter().any(|p| p == pid)
        {
            pids.push((*pid).to_string());
        }
    }
    pids
}

/// XML because `schtasks` flags cannot express restart-on-failure. Boot, LocalService, 999×/1 min,
/// battery-tolerant. No `<LogonType>`: `schtasks /XML` rejects an explicit `ServiceAccount`
/// ("value malformed or out of range"), and a bare service SID registers as one anyway —
/// exactly what `Export-ScheduledTask` prints for the cmdlet-registered task.
fn scripting_task_xml(app_dir: &str) -> String {
    let cmd = format!("{app_dir}\\scripting\\scripting-run.cmd");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><BootTrigger><Enabled>true</Enabled></BootTrigger></Triggers>
  <Principals><Principal id="LocalService"><UserId>S-1-5-19</UserId></Principal></Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure>
  </Settings>
  <Actions Context="LocalService"><Exec><Command>{cmd}</Command></Exec></Actions>
</Task>
"#
    )
}

/// The folder this exe runs from. A packed wizard's is its extract, which sits under the
/// host's data dir until the outer exe removes it.
fn own_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(canonical)
}

/// Remove everything under `dir` that will go, then `dir` itself; what stays (locked, or a
/// dir that still holds something locked) lands in `locked`. A link goes as a link: what it
/// points at is not touched. `keep`, a canonical path, stays with the folders above it and
/// is not `locked`.
fn sweep(dir: &Path, keep: Option<&Path>, locked: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // `file_type` reads the entry itself: a junction or a symlink is not a dir here.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if keep != Some(canonical(&path).as_path()) {
                sweep(&path, keep, locked);
                let _ = std::fs::remove_dir(&path);
            }
        } else if std::fs::remove_file(&path).is_err() && std::fs::remove_dir(&path).is_err() {
            locked.push(path);
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// `path` as the file system spells it, since one folder answers to a short name, either
/// case and either separator. A path that does not resolve stays as written.
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn to_utf16le_bom(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::super::choices::WinChoices;
    use super::super::plan::{self, Artifact};
    use super::super::{FakeNet, WinFacts, WinInstall};
    use super::*;
    use crate::fixtures::fresh_win as fresh_facts;
    use crate::seam::FakeRunner;
    use crate::ui::Plain;

    fn executor<'a>(
        run: &'a FakeRunner,
        net: &'a FakeNet,
        payload: &'a FakePayload,
        paths: &'a BasePaths,
        ui: &'a dyn Reporter,
    ) -> WinExecutor<'a> {
        WinExecutor {
            run,
            net,
            payload,
            paths,
            ui,
            dry: false,
            silent: true,
            web_password: Some("test-password".into()),
            subst: Subst {
                version: "9.9.9".into(),
                staging: r"C:\stage".into(),
                temp: std::env::temp_dir().display().to_string(),
                local_app_data: r"C:\Users\me\AppData\Local".into(),
                start_menu: r"C:\Users\me\Start Menu\Programs".into(),
                desktop: r"C:\Users\me\Desktop".into(),
                common_start_menu: r"C:\ProgramData\Start Menu\Programs".into(),
                ..Subst::default()
            },
        }
    }

    /// `PATH` is set on every box and the helper names no roaming profile: both stay as
    /// written, so neither can aim a sweep at a real folder.
    #[test]
    fn a_sweep_takes_its_root_from_the_seams_and_never_the_environment() {
        let (ui, _buf) = Plain::capture();
        let run = FakeRunner::new();
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let exec = executor(&run, &net, &payload, &paths, &ui);
        assert_eq!(
            exec.sweep_dir(r"%ProgramData%\punktfunk"),
            format!("{}\\punktfunk", paths.config.display())
        );
        assert_eq!(
            exec.sweep_dir(r"%LOCALAPPDATA%\punktfunk\logs"),
            r"C:\Users\me\AppData\Local\punktfunk\logs"
        );
        for unnamed in [
            r"%PATH%\x",
            r"%AppData%\punktfunk",
            r"%SystemRoot%\System32",
        ] {
            assert_eq!(exec.sweep_dir(unnamed), unnamed);
        }
        assert_eq!(exec.sweep_dir(r"C:\Program Files\x"), r"C:\Program Files\x");
    }

    // The client plan names per-user roots symbolically (so its goldens render on every OS);
    // a real run lands the payload where the user actually lives.
    #[test]
    fn a_real_client_run_expands_the_per_user_roots() {
        let (ui, _buf) = Plain::capture();
        let run = FakeRunner::new();
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let exec = executor(&run, &net, &payload, &paths, &ui);
        exec.step(&WinAction::DeployFiles {
            dest: r"%LocalAppData%\Programs\Punktfunk".into(),
        })
        .unwrap();
        assert_eq!(
            payload.deployed.borrow().as_slice(),
            [r"C:\Users\me\AppData\Local\Programs\Punktfunk"]
        );
        assert_eq!(
            exec.sub(r"<start menu>\Punktfunk.lnk"),
            r"C:\Users\me\Start Menu\Programs\Punktfunk.lnk"
        );
    }

    #[test]
    fn path_edit_is_containment_checked_and_entry_exact() {
        let id = |e: &str| e.to_string();
        assert_eq!(
            path_with(r"C:\a;C:\b", r"C:\c", &id).unwrap(),
            r"C:\a;C:\b;C:\c"
        );
        assert!(path_with(r"C:\a;c:\PF\", r"C:\pf", &id).is_none());
        // A fresh install's literal entry is the upgrade's expanded dir.
        let lad = |e: &str| e.replace("%LocalAppData%", r"C:\Users\me\AppData\Local");
        let literal = r"C:\a;%LocalAppData%\Programs\Punktfunk";
        let expanded = r"C:\Users\me\AppData\Local\Programs\Punktfunk";
        assert!(path_with(literal, expanded, &lad).is_none());
        assert_eq!(path_without(literal, expanded, &lad).unwrap(), r"C:\a");
        // Entry-by-entry: a substring of another entry survives.
        assert_eq!(
            path_without(r"C:\pf;C:\pf-tools;C:\b", r"C:\pf", &id).unwrap(),
            r"C:\pf-tools;C:\b"
        );
        assert!(path_without(r"C:\a", r"C:\nope", &id).is_none());
    }

    #[test]
    fn netstat_parse_matches_ports_and_ignores_the_state_word() {
        let out = "\r\nAktive Verbindungen\r\n\r\n  Proto  Lokale Adresse  Remoteadresse  Status  PID\r\n  TCP    0.0.0.0:47992   0.0.0.0:0      ABH\u{00d6}REN  4711\r\n  TCP    127.0.0.1:9000  0.0.0.0:0      ABH\u{00d6}REN  1234\r\n  TCP    [::]:47992      [::]:0         ABH\u{00d6}REN  4711\r\n";
        assert_eq!(pids_listening_on(out, &[47992, 3000]), ["4711"]);
    }

    #[test]
    fn a_real_run_substitutes_placeholders() {
        let (ui, buf) = Plain::capture();
        let run = FakeRunner::new().answer(
            r"C:\app\punktfunk-host.exe driver install --dir C:\stage\pfvdisplay",
            0,
            "",
        );
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let exec = executor(&run, &net, &payload, &paths, &ui);
        exec.spawn(
            &[
                r"C:\app\punktfunk-host.exe",
                "driver",
                "install",
                "--dir",
                r"<staging>\pfvdisplay",
            ]
            .map(str::to_string),
            Exit::Strict,
        )
        .unwrap();
        assert!(buf.borrow().contains(r"C:\stage\pfvdisplay"));
    }

    #[test]
    fn a_failed_upgrade_starts_the_service_it_stopped() {
        let start = r"C:\app\punktfunk-host.exe service start";
        let run = FakeRunner::new().answer(start, 0, "");
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let phase = |step: WinAction| super::super::plan::WinPhase {
            title: "t".into(),
            steps: vec![step],
        };
        let fails = phase(WinAction::Run(vec!["no-such-tool".into()]));
        let starts = phase(WinAction::Run(
            start.split(' ').map(str::to_string).collect(),
        ));
        let stops = phase(WinAction::StopHostRuntime {
            app_dir: r"C:\app".into(),
        });

        let (ui, buf) = Plain::capture();
        let upgrade = WinPlan {
            phases: vec![fails.clone(), stops, starts.clone()],
        };
        let exec = executor(&run, &net, &payload, &paths, &ui);
        assert!(exec.execute(&upgrade).is_err());
        assert!(buf.borrow().contains("service start"), "{}", buf.borrow());

        // A fresh install stopped nothing, so its failure starts nothing.
        let (ui, buf) = Plain::capture();
        let fresh = WinPlan {
            phases: vec![fails, starts],
        };
        let exec = executor(&run, &net, &payload, &paths, &ui);
        assert!(exec.execute(&fresh).is_err());
        assert!(!buf.borrow().contains("service start"), "{}", buf.borrow());
    }

    #[test]
    fn start_client_spawns_only_an_exe_that_is_there_and_never_in_a_dry_run() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("punktfunk-client.exe");
        let exe_str = exe.display().to_string();
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let run = |dry: bool| {
            let (ui, buf) = Plain::capture();
            let run = FakeRunner::new();
            let mut exec = executor(&run, &net, &payload, &paths, &ui);
            exec.dry = dry;
            exec.start_client(&exe_str);
            let said = buf.borrow().clone();
            let spawned = run.ran.borrow().clone();
            (said, spawned)
        };

        let (said, spawned) = run(false);
        assert!(said.contains("isn't there"), "{said}");
        assert!(spawned.is_empty());

        std::fs::write(&exe, b"").unwrap();
        let (said, spawned) = run(false);
        assert!(said.contains("started"), "{said}");
        assert_eq!(spawned, [format!("spawn_detached {exe_str}")]);

        let (said, spawned) = run(true);
        assert!(said.contains("would start"), "{said}");
        assert!(spawned.is_empty());
    }

    #[test]
    fn lenient_and_cleanup_runs_tolerate_a_failure_or_a_missing_binary() {
        let (ui, _buf) = Plain::capture();
        let run = FakeRunner::new().with_path("taskkill");
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let exec = executor(&run, &net, &payload, &paths, &ui);
        // Unscripted on-PATH probe exits 1: ok lenient or cleanup, fatal otherwise.
        let argv = ["taskkill", "/F", "/IM", "x.exe"].map(str::to_string);
        assert!(exec.spawn(&argv, Exit::Lenient).is_ok());
        assert!(exec.spawn(&argv, Exit::Cleanup).is_ok());
        assert!(exec.spawn(&argv, Exit::Strict).is_err());
        // Missing binary: ok lenient or cleanup (absence is the goal), fatal otherwise.
        let missing = ["no-such-tool"].map(str::to_string);
        assert!(exec.spawn(&missing, Exit::Lenient).is_ok());
        assert!(exec.spawn(&missing, Exit::Cleanup).is_ok());
        assert!(exec.spawn(&missing, Exit::Strict).is_err());
    }

    #[test]
    fn arp_register_writes_the_frozen_uninstall_contract() {
        let (ui, _buf) = Plain::capture();
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let mut ok = FakeRunner::new();
        for (name, ty, data) in [
            ("DisplayName", "REG_SZ", "Punktfunk Host".to_string()),
            ("DisplayVersion", "REG_SZ", "9.9.9".to_string()),
            ("Publisher", "REG_SZ", "unom".to_string()),
            ("InstallLocation", "REG_SZ", r"C:\app".to_string()),
            ("DisplayIcon", "REG_SZ", r"C:\app\punktfunk.ico".to_string()),
            (
                "UninstallString",
                "REG_SZ",
                r#""C:\app\unins000.exe""#.to_string(),
            ),
            (
                "QuietUninstallString",
                "REG_SZ",
                r#""C:\app\unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES"#.to_string(),
            ),
            ("NoModify", "REG_DWORD", "1".to_string()),
        ] {
            ok = ok.answer(
                &format!(
                    "reg add {} /v {name} /t {ty} /d {data} /f",
                    super::super::HOST_ARP_KEY
                ),
                0,
                "",
            );
        }
        let exec = executor(&ok, &net, &payload, &paths, &ui);
        exec.arp_register(
            super::super::HOST_ARP_KEY,
            "Punktfunk Host",
            "<version>",
            r"C:\app",
        )
        .unwrap();
        // Unscripted `reg` fails: writes go through the runner, not around it.
        let bare = FakeRunner::new();
        let exec = executor(&bare, &net, &payload, &paths, &ui);
        assert!(exec
            .arp_register(super::super::HOST_ARP_KEY, "x", "1", r"C:\app")
            .is_err());
    }

    #[test]
    fn the_full_uninstall_plan_executes_through_the_seams() {
        let facts = WinFacts {
            installed: Some(WinInstall {
                version: Some("0.34.0".into()),
                location: Some(r"C:\Program Files\punktfunk\".into()),
            }),
            ..fresh_facts()
        };
        let choices = WinChoices::derive(&facts, Artifact::Host);
        let plan = plan::build(&facts, &choices, Artifact::Host, true);
        let (ui, _buf) = Plain::capture();
        let mut run = FakeRunner::new();
        for tool in ["taskkill", "schtasks", "netsh", "reg", "netstat"] {
            run = run.with_path(tool);
        }
        for cmd in [
            "service uninstall",
            "driver uninstall",
            "driver uninstall --gamepad",
            "driver uninstall --audio",
        ] {
            run = run.answer(
                &format!(r"C:\Program Files\punktfunk\punktfunk-host.exe {cmd}"),
                0,
                "",
            );
        }
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let exec = executor(&run, &net, &payload, &paths, &ui);
        // Lenient legs, empty PATH, missing dir: warn, never fail.
        exec.execute(&plan).unwrap();
        assert!(
            run.ran.borrow().is_empty(),
            "nothing may go through run_shell"
        );
    }

    #[test]
    fn make_network_private_goes_through_the_net_seam() {
        let (ui, _buf) = Plain::capture();
        let run = FakeRunner::new();
        let (net, payload) = (FakeNet::default(), FakePayload::default());
        let paths = BasePaths::rooted(Path::new("/box"));
        let exec = executor(&run, &net, &payload, &paths, &ui);
        exec.step(&WinAction::MakeNetworkPrivate {
            network: "Netzwerk 2".into(),
        })
        .unwrap();
        assert_eq!(net.made_private.borrow().as_slice(), ["Netzwerk 2"]);
    }

    #[test]
    fn the_sweep_takes_the_whole_tree_with_it() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        std::fs::create_dir_all(app.join("web/static")).unwrap();
        std::fs::write(app.join("web/static/a.js"), b"1").unwrap();
        std::fs::write(app.join("host.exe"), b"2").unwrap();
        let mut locked = Vec::new();
        sweep(&app, None, &mut locked);
        assert!(locked.is_empty());
        assert!(!app.exists());
    }

    /// Deleting the host's data runs from inside it: the wizard's own folder has to survive,
    /// and a link in the data must not take the folder it points at with it.
    #[test]
    #[cfg_attr(windows, allow(clippy::disallowed_methods))]
    fn the_sweep_steps_around_its_own_folder_and_never_follows_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let own = data.join("setup/1-ab/runtime");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(data.join("setup/0-old/runtime")).unwrap();
        std::fs::create_dir_all(data.join("logs")).unwrap();
        for file in [
            "setup/1-ab/runtime/wizard.exe",
            "setup/0-old/runtime/x",
            "logs/host.log",
            "key.pem",
        ] {
            std::fs::write(data.join(file), b"1").unwrap();
        }
        let saves = tmp.path().join("saves");
        std::fs::create_dir(&saves).unwrap();
        std::fs::write(saves.join("slot1"), b"1").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&saves, data.join("saves")).unwrap();
        // A junction: the link a Windows account makes without a privilege.
        #[cfg(windows)]
        {
            let made = std::process::Command::new(pf_paths::system32("cmd.exe"))
                .args(["/C", "mklink", "/J"])
                .args([data.join("saves"), saves.clone()])
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(made.success());
        }

        let mut locked = Vec::new();
        sweep(&data, Some(&canonical(&own)), &mut locked);

        assert!(locked.is_empty());
        assert!(own.join("wizard.exe").exists());
        assert!(saves.join("slot1").exists());
        let left: Vec<_> = std::fs::read_dir(&data)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["setup"]);
        assert!(!data.join("setup/0-old").exists());
    }

    #[test]
    fn scripting_task_xml_carries_the_iss_semantics() {
        let xml = scripting_task_xml(r"C:\app");
        assert!(xml.contains(r"C:\app\scripting\scripting-run.cmd"));
        assert!(xml.contains("<UserId>S-1-5-19</UserId>"));
        // schtasks exits 1 on an explicit ServiceAccount LogonType.
        assert!(!xml.contains("LogonType"));
        assert!(xml.contains("<Count>999</Count>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false"));
        assert_eq!(to_utf16le_bom("ab"), [0xFF, 0xFE, b'a', 0, b'b', 0]);
    }
}
