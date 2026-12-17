//! The two injection seams every other module reads the world through.
//!
//! `BasePaths` owns every filesystem root a probe may touch; `CommandRunner` owns every
//! process spawn. Nothing else in the crate may call `std::process::Command::new` — the
//! crate-local `clippy.toml` denies it, and `SystemRunner` carries the two `#[allow]`s.
//!
//! Swap both for the fake pair and the engine cannot reach the host. See
//! `design/installer-v2.md` D3.
//!
//! `PUNKTFUNK_INSTALL_OS_RELEASE` and `PUNKTFUNK_INSTALL_ETC` override the real
//! `/etc` paths so installer-smoke's fake boxes keep working against this binary.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Every filesystem root a probe may read.
///
/// `etc_root` is a prefix, not `/etc` itself: `etc()` joins `etc/` onto it, and the default
/// is `/`.
#[derive(Debug, Clone)]
pub struct BasePaths {
    pub os_release: PathBuf,
    pub etc_root: PathBuf,
    pub sys: PathBuf,
    pub run: PathBuf,
    pub config: PathBuf,
    pub home: PathBuf,
}

impl BasePaths {
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/root"), PathBuf::from);
        let config = Some(pf_paths::xdg_home("XDG_CONFIG_HOME", ".config"))
            .filter(|c| c.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        let etc_root = std::env::var_os("PUNKTFUNK_INSTALL_ETC")
            .map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let os_release = std::env::var_os("PUNKTFUNK_INSTALL_OS_RELEASE")
            .map_or_else(|| PathBuf::from("/etc/os-release"), PathBuf::from);
        Self {
            os_release,
            etc_root,
            sys: "/sys".into(),
            run: "/run".into(),
            config,
            home,
        }
    }

    pub fn rooted(root: &Path) -> Self {
        Self {
            os_release: root.join("etc/os-release"),
            etc_root: root.to_path_buf(),
            sys: root.join("sys"),
            run: root.join("run"),
            config: root.join("config"),
            home: root.join("home"),
        }
    }

    pub fn etc(&self, rel: &str) -> PathBuf {
        self.etc_root.join("etc").join(rel)
    }

    /// Path is reported verbatim in dry-run output.
    pub fn host_env(&self) -> PathBuf {
        self.config.join("punktfunk/host.env")
    }

    /// The host's settings store; the web console edits the same file.
    pub fn host_settings(&self) -> PathBuf {
        self.config.join("punktfunk/host-settings.json")
    }

    pub fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// Process environment, snapshotted once. Probes must not read `std::env`:
/// `set_var` is unsafe in Rust 2024, so tests cannot stage `DISPLAY` in a parallel suite.
#[derive(Debug, Default, Clone)]
pub struct Env(pub HashMap<String, String>);

impl Env {
    pub fn from_env() -> Self {
        Self(std::env::vars().collect())
    }

    /// Staged pairs only; any other key reads as unset.
    pub fn of(pairs: &[(&str, &str)]) -> Self {
        Self(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        )
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }
}

/// Spawn stdin. `Tty` is the package manager's prompt; without a terminal use
/// `/dev/null`, never the script's own stdin under `curl | sh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stdin {
    Tty,
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

/// The command did not spawn or exited non-zero. No message: the caller owns the die line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunFailed;

/// Set by the self-extractor on the installer it re-runs, and read by that copy to know it has
/// been extracted. A program the installer leaves running must not carry it: its own next
/// update would take the stale value for "already extracted".
pub const SETUP_ROOT_ENV: &str = "PUNKTFUNK_SETUP_ROOT";

pub trait CommandRunner {
    fn run_shell(&self, cmd: &str, stdin: Stdin) -> Result<(), RunFailed>;

    /// `run_shell` with the output captured instead of inherited. The progress view shows
    /// nothing while a step runs, so on failure the tail is what the user gets to act on.
    fn run_shell_quiet(&self, cmd: &str, stdin: Stdin) -> Result<(), Vec<String>> {
        self.run_shell(cmd, stdin).map_err(|RunFailed| Vec::new())
    }

    /// Spawn a probe and capture it. `None` when the program is not on `PATH`.
    fn probe(&self, program: &str, args: &[&str]) -> Option<Output>;

    fn which(&self, program: &str) -> bool;

    /// Start `exe` and leave it running after this process ends. `Ok` once it has started. A
    /// fake starts nothing.
    fn spawn_detached(&self, _exe: &Path) -> Result<(), String> {
        Ok(())
    }

    /// A string value under registry `key`, unexpanded; `None` when absent. This default reads
    /// `reg query` text, all a fake has. [`SystemRunner`] reads the registry on Windows: `reg`
    /// prints data in the console code page, which mangles a non-ASCII path.
    fn reg_string(&self, key: &str, name: &str) -> Option<String> {
        let parse = |o: Output| crate::platform::windows::parse_reg_value(&o.stdout, name);
        self.probe("reg", &["query", key, "/v", name])
            .filter(|o| o.ok())
            .and_then(parse)
            .or_else(|| {
                self.probe("reg", &["query", key])
                    .filter(|o| o.ok())
                    .and_then(parse)
            })
    }

    fn first_line(&self, program: &str, args: &[&str]) -> Option<String> {
        let out = self.probe(program, args)?;
        if !out.ok() {
            return None;
        }
        out.stdout.lines().next().map(|l| l.trim().to_string())
    }
}

/// The one implementation that touches the machine.
pub struct SystemRunner {
    /// Prepended to `PATH` for the root-without-sudo shim.
    pub path_prefix: Option<PathBuf>,
    /// Injected into every spawn. Plan commands carry a literal `"$USER"`, so it must
    /// be set even when the installer was invoked without one.
    pub exports: Vec<(String, String)>,
    /// Every spawn's working directory. `ujust` starts us in read-only `/usr`, where a
    /// step's `curl -O` cannot write.
    pub cwd: Option<PathBuf>,
}

impl SystemRunner {
    pub fn new() -> Self {
        Self {
            path_prefix: None,
            exports: Vec::new(),
            cwd: None,
        }
    }

    /// `sh -ec <cmd>` with stdin wired the way the caller asked.
    fn sh(&self, cmd: &str, stdin: Stdin) -> std::process::Command {
        let source = match stdin {
            Stdin::Tty => std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .ok(),
            Stdin::Null => None,
        };
        let mut c = self.command("sh");
        c.arg("-ec").arg(cmd);
        match source {
            Some(tty) => c.stdin(std::process::Stdio::from(tty)),
            None => c.stdin(std::process::Stdio::null()),
        };
        c
    }

    // One of the two sanctioned `Command::new`s in the crate; everything else routes through the
    // trait so demo mode and the tests cannot be bypassed by accident.
    #[allow(clippy::disallowed_methods)]
    fn command(&self, program: &str) -> std::process::Command {
        // Windows: a bare tool name becomes its System32 path, PowerShell one level down.
        // The engine runs elevated from the download directory, which `CreateProcess`
        // searches before `%PATH%`.
        #[cfg(windows)]
        let program = &match program {
            p if p.contains(['\\', '/']) => p.to_string(),
            "powershell" | "powershell.exe" => pf_paths::system32(pf_paths::POWERSHELL),
            p if p.contains('.') => pf_paths::system32(p),
            p => pf_paths::system32(&format!("{p}.exe")),
        };
        let mut c = std::process::Command::new(program);
        // CREATE_NO_WINDOW: a fresh hidden console per child. Without it, a child spawned
        // after this run stops the updater's service exits 0xC0000142.
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
        for (key, value) in &self.exports {
            c.env(key, value);
        }
        if let Some(dir) = &self.cwd {
            c.current_dir(dir);
        }
        if let Some(prefix) = &self.path_prefix {
            let existing = std::env::var_os("PATH").unwrap_or_default();
            let mut parts = vec![prefix.clone()];
            parts.extend(std::env::split_paths(&existing));
            if let Ok(joined) = std::env::join_paths(parts) {
                c.env("PATH", joined);
            }
        }
        c
    }
}

impl Default for SystemRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRunner for SystemRunner {
    #[cfg(windows)]
    fn reg_string(&self, key: &str, name: &str) -> Option<String> {
        crate::platform::windows::sys::reg_string(key, name)
    }

    fn run_shell(&self, cmd: &str, stdin: Stdin) -> Result<(), RunFailed> {
        match self.sh(cmd, stdin).status() {
            Ok(s) if s.success() => Ok(()),
            _ => Err(RunFailed),
        }
    }

    /// `exec 2>&1` keeps stderr in order with stdout. sudo's password prompt talks to the
    /// terminal directly, so it still reaches the user.
    fn run_shell_quiet(&self, cmd: &str, stdin: Stdin) -> Result<(), Vec<String>> {
        match self.sh(&format!("exec 2>&1\n{cmd}"), stdin).output() {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_string)
                .collect()),
            Err(_) => Err(Vec::new()),
        }
    }

    fn probe(&self, program: &str, args: &[&str]) -> Option<Output> {
        let out = self
            .command(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        Some(Output {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn which(&self, program: &str) -> bool {
        self.probe(
            "sh",
            &["-c", &format!("command -v {program} >/dev/null 2>&1")],
        )
        .is_some_and(|o| o.ok())
    }

    /// Standard handles are NUL, [`SETUP_ROOT_ENV`] is unset, and the working directory is the
    /// exe's own folder. This installer's extract dir is deleted when it ends, and the new
    /// process must neither hold it open nor go with it. On Windows it also breaks away from a
    /// job object when the job allows, so a launcher's job does not end it either.
    // The second sanctioned `Command::new`: `probe` waits for its child, this one must not.
    #[allow(clippy::disallowed_methods)]
    fn spawn_detached(&self, exe: &Path) -> Result<(), String> {
        use std::process::Stdio;
        let mut c = std::process::Command::new(exe);
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_remove(SETUP_ROOT_ENV);
        if let Some(dir) = exe.parent() {
            c.current_dir(dir);
        }
        #[cfg(windows)]
        let started = {
            use std::os::windows::process::CommandExt;
            const ACCESS_DENIED: i32 = 5;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            let detached = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
            c.creation_flags(detached | CREATE_BREAKAWAY_FROM_JOB);
            match c.spawn() {
                // A job that forbids breakaway refuses the flag, not the process.
                Err(e) if e.raw_os_error() == Some(ACCESS_DENIED) => {
                    c.creation_flags(detached).spawn()
                }
                other => other,
            }
        };
        #[cfg(not(windows))]
        let started = c.spawn();
        started.map(drop).map_err(|e| e.to_string())
    }
}

/// Scripted answers, no spawn. Keyed by the whole command line
/// (`"systemctl is-active sunshine.service"`). An unscripted probe of a program that is not
/// on the path returns `None`, the same as a missing binary; on the path it exits 1.
#[derive(Debug, Default, Clone)]
pub struct FakeRunner {
    pub answers: HashMap<String, Output>,
    pub on_path: Vec<String>,
    pub ran: std::cell::RefCell<Vec<String>>,
    /// Fail `run_shell` when the snippet contains this substring.
    pub fail_matching: Option<String>,
}

impl FakeRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn answer(mut self, line: &str, code: i32, stdout: &str) -> Self {
        self.answers.insert(
            line.to_string(),
            Output {
                code,
                stdout: stdout.to_string(),
                stderr: String::new(),
            },
        );
        self.on_path
            .push(line.split_whitespace().next().unwrap_or(line).to_string());
        self
    }

    pub fn with_path(mut self, program: &str) -> Self {
        self.on_path.push(program.to_string());
        self
    }
}

impl CommandRunner for FakeRunner {
    fn run_shell(&self, cmd: &str, _stdin: Stdin) -> Result<(), RunFailed> {
        self.ran.borrow_mut().push(cmd.to_string());
        match &self.fail_matching {
            Some(needle) if cmd.contains(needle.as_str()) => Err(RunFailed),
            _ => Ok(()),
        }
    }

    fn probe(&self, program: &str, args: &[&str]) -> Option<Output> {
        let mut line = String::from(program);
        for a in args {
            line.push(' ');
            line.push_str(a);
        }
        if let Some(out) = self.answers.get(&line) {
            return Some(out.clone());
        }
        // On PATH but unscripted: exit 1, not `None`. Missing and "says no" are different.
        if self.on_path.iter().any(|p| p == program) {
            return Some(Output {
                code: 1,
                stdout: String::new(),
                stderr: String::new(),
            });
        }
        None
    }

    fn which(&self, program: &str) -> bool {
        self.on_path.iter().any(|p| p == program)
    }

    fn spawn_detached(&self, exe: &Path) -> Result<(), String> {
        self.ran
            .borrow_mut()
            .push(format!("spawn_detached {}", exe.display()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etc_root_is_a_prefix_not_the_directory() {
        let p = BasePaths::rooted(Path::new("/tmp/box"));
        // Compare as `Path`s, not strings: `join` writes `\` on Windows.
        assert_eq!(
            p.etc("apt/sources.list.d/punktfunk.list"),
            Path::new("/tmp/box/etc/apt/sources.list.d/punktfunk.list")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_step_writes_relative_files_into_the_runner_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = SystemRunner::new();
        r.cwd = Some(dir.path().to_path_buf());
        r.run_shell("echo ok > fetched.sh", Stdin::Null).unwrap();
        assert!(dir.path().join("fetched.sh").exists());
    }

    #[test]
    fn an_unscripted_probe_of_a_missing_program_is_none() {
        let r = FakeRunner::new().with_path("systemctl");
        assert!(r.probe("nvidia-smi", &[]).is_none());
        assert_eq!(r.probe("systemctl", &["is-active", "x"]).unwrap().code, 1);
    }

    #[test]
    fn fake_runner_records_every_snippet_it_was_handed() {
        let r = FakeRunner::new();
        r.run_shell("sudo apt update", Stdin::Null).unwrap();
        assert_eq!(r.ran.borrow().as_slice(), ["sudo apt update"]);
    }
}
