//! `punktfunk-host plugins …` — install plugins and turn the runner on or off.
//!
//! Package ops (`add`/`remove`/`list`) go to the bun runner (`sdk/src/plugins.ts`):
//! this binary locates it; it owns the vendored bun, `@punktfunk` scope, and plugins dir.
//! Service ops (`enable`/`disable`/`status`) run here — `systemctl --user`, the
//! `PunktfunkScripting` scheduled task, or the macOS host's own child — so they work without
//! the runner package.
//!
//! Windows: `add`, `remove`, `enable` and `disable` need elevation (`%ProgramData%\punktfunk`
//! is ACL'd; the task is admin-owned). Refuse unelevated rather than a bare EACCES from `bun add`.
//!
//! The task runs as `NT AUTHORITY\LocalService`, not SYSTEM. `enable` converges the
//! principal and grants LocalService read on `plugin-token` plus the TLS-pin cert
//! (`native-cert.pem` or legacy `cert.pem`) — never `mgmt-token`. A Windows seat's runner is no
//! task: its host starts it as the seat's account ([`seat_runner`]).
//!
//! POSIX runner discovery is pinned by `posix::tests::runner_resolution_table`.

use anyhow::{bail, Context, Result};
use std::process::Command;

/// Files the runner consumes through one directory bind. Binding the directory keeps atomic
/// replacements visible inside the runner's mount namespace.
pub(crate) const RUNNER_DATA_DIR: &str = "plugin-run";

pub mod access;
#[cfg(any(test, target_os = "windows"))]
mod ace_plan;
#[cfg(any(test, target_os = "windows"))]
mod compiled;
pub mod manifest;
pub(crate) mod netfs;
pub(crate) mod netpath;
#[cfg(any(test, target_os = "windows"))]
mod registry_keys;
pub(crate) mod walks;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use self::windows as plat;
#[cfg(not(target_os = "windows"))]
mod posix;
#[cfg(not(target_os = "windows"))]
use self::posix as plat;

/// What `plugins <args…>` asks for. [`parse`] decides it; [`main`] runs it.
#[derive(Debug, PartialEq)]
enum Action<'a> {
    /// `add`, `remove`, `list`: the runner does the work. `removing` is the packages whose
    /// library titles leave with them.
    Package {
        listing: bool,
        removing: Vec<&'a str>,
    },
    Enable,
    Disable,
    Status,
    Spawn(&'a [String]),
    /// The plugin and folder operands, then the flags after them.
    Grant(Option<&'a str>, Option<&'a str>, &'a [String]),
    Revoke(Option<&'a str>, Option<&'a str>, &'a [String]),
    Access(&'a [String]),
    Help,
}

/// The action `args` names. An empty `args` is `Help`; a missing operand stays `None` for the
/// command's own usage line.
fn parse(args: &[String]) -> Result<Action<'_>> {
    let word = |i: usize| args.get(i).map(String::as_str);
    let rest = args.get(1..).unwrap_or_default();
    let flags = args.get(3..).unwrap_or_default();
    Ok(match word(0) {
        Some("add") => Action::Package {
            listing: false,
            removing: Vec::new(),
        },
        Some("remove" | "rm" | "uninstall") => Action::Package {
            listing: false,
            removing: operands(rest),
        },
        Some("list" | "ls") => Action::Package {
            listing: true,
            removing: Vec::new(),
        },
        Some("enable") => Action::Enable,
        Some("disable") => Action::Disable,
        Some("status") => Action::Status,
        Some("spawn") => Action::Spawn(rest),
        Some("grant") => Action::Grant(word(1), word(2), flags),
        Some("access") => Action::Access(rest),
        Some("revoke") => Action::Revoke(word(1), word(2), flags),
        Some("-h" | "--help" | "help") | None => Action::Help,
        Some(other) => bail!("unknown plugins command '{other}' (try `plugins --help`)"),
    })
}

/// The package names in `args`: what the runner's `positionals()` keeps. Flags go, and so does
/// the value after `--plugins`, `--scripts` and `--registry`.
fn operands(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(a) = args.next() {
        if matches!(a, "--plugins" | "--scripts" | "--registry") {
            args.next();
        } else if !a.starts_with('-') {
            out.push(a);
        }
    }
    out
}

/// The plugins dir a package op acts on: the value of `--plugins`, else the default.
fn plugins_dir_of(args: &[String]) -> std::path::PathBuf {
    args.iter()
        .position(|a| a == "--plugins")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::store::plugins_dir)
}

/// Run `plugins <args…>`. `delete_titles` clears a removed plugin's library titles. On a person's
/// own account it only reads: their own console changes their plugins.
pub fn main(args: &[String], delete_titles: super::DeleteTitles) -> Result<()> {
    let action = parse(args)?;
    if person_runner() && changes(&action) {
        bail!("change plugins here: on a person's own account only their own console does");
    }
    match action {
        Action::Package { listing, removing } => {
            package_op(args, listing, &removing, delete_titles)
        }
        Action::Enable => {
            plat::require_elevation("enabling the plugin runner")?;
            plat::enable()
        }
        Action::Disable => {
            plat::require_elevation("disabling the plugin runner")?;
            plat::disable()
        }
        Action::Status => status(),
        Action::Spawn(rest) => spawn(rest),
        Action::Grant(plugin, dir, flags) => grant(plugin, dir, flags),
        Action::Access(flags) => access_list(flags),
        Action::Revoke(plugin, dir, flags) => revoke(plugin, dir, flags),
        Action::Help => {
            print_usage();
            Ok(())
        }
    }
}

/// Whether `action` installs, removes, switches or grants: what [`main`] leaves to a person's own
/// console on their own account.
fn changes(action: &Action<'_>) -> bool {
    match action {
        Action::Package { listing, .. } => !listing,
        Action::Enable | Action::Disable | Action::Grant(..) | Action::Revoke(..) => true,
        Action::Status | Action::Spawn(_) | Action::Access(_) | Action::Help => false,
    }
}

/// `add`, `remove` or `list` through the runner, then what an install or removal leaves to do
/// here: the removed plugins' titles, the plugins' credentials, the runner's restart.
fn package_op(
    args: &[String],
    listing: bool,
    removing: &[&str],
    delete_titles: super::DeleteTitles,
) -> Result<()> {
    if !listing {
        plat::require_elevation("installing or removing plugins")?;
    }
    // A removed plugin's titles leave with it; its id is read from the dir the runner removes
    // from, before its files are gone.
    let dir = plugins_dir_of(args);
    let providers: Vec<String> = removing
        .iter()
        .filter_map(|pkg| manifest::id_of_package(&dir, pkg))
        .collect();
    forward_to_runner(args)?;
    for provider in providers {
        if let Err(e) = delete_titles(&provider) {
            println!("Couldn't remove the library titles of {provider}: {e:#}");
        }
    }
    if listing {
        return Ok(());
    }
    settle_runtime(
        crate::mgmt_token::load_or_generate_per_plugin,
        restart_runtime,
    )
}

/// The tail of an install or removal: the plugins' credentials, then the runner's restart. The
/// runner discovers units at startup, so it restarts even when no token was issued; that
/// failure is the error returned after.
fn settle_runtime<T>(
    issue_tokens: impl FnOnce() -> Result<T>,
    restart: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    let issued = issue_tokens();
    match restart() {
        Ok(true) => println!("Plugin runner restarted."),
        Ok(false) => println!("The plugin runner is off — `plugins enable` starts it."),
        Err(e) => println!("Couldn't restart the plugin runner: {e:#}"),
    }
    issued
        .map(drop)
        .context("issue the plugins' API credentials")
}

/// `plugins grant <plugin> <dir> [--write]` — the operator's answer to "this package may also
/// reach here". Grants bind read-only; `--write` is the exception and says so on the record.
///
/// A package declares the standard locations it knows; where someone keeps their ROMs or installs
/// their games is not something it can know, and this is how that path becomes usable without the
/// package asking for the home directory.
fn grant(plugin: Option<&str>, dir: Option<&str>, flags: &[String]) -> Result<()> {
    let mut write = false;
    for flag in flags {
        match flag.as_str() {
            "--write" => write = true,
            other => bail!("unknown flag '{other}' (the only flag is --write)"),
        }
    }
    let (Some(plugin), Some(dir)) = (
        plugin.map(str::trim).filter(|s| !s.is_empty()),
        dir.map(str::trim).filter(|s| !s.is_empty()),
    ) else {
        bail!("usage: punktfunk-host plugins grant <plugin> <dir> [--write]");
    };
    // A port on this computer, spelled as its request spells it. The operator's own hand: only
    // Punktfunk's own range is refused, whatever port the API was moved to.
    if let Some(port) = access::port_of(dir) {
        if !access::FORWARDS_PORTS {
            bail!("a port on this computer is granted on a Linux or macOS host only");
        }
        let store = access::AccessStore::open(pf_paths::config_dir());
        let allowed = store
            .decide_port(plugin, port, access::Decision::Allow, 0)
            .with_context(|| format!("record the port for '{plugin}'"))?;
        println!("{plugin} may now connect to these ports on this computer:");
        for port in allowed.value.ports {
            println!("  {}", access::port_path(port));
        }
        println!("The plugin restarts with it within a few seconds.");
        return Ok(());
    }
    let path = std::path::Path::new(dir);
    // A typo must not report success: the grant would name a directory nothing ever reads.
    if !path.is_dir() {
        bail!("'{dir}' is not a directory (grant the folder, not a file inside it)");
    }
    let store = access::AccessStore::open(pf_paths::config_dir());
    let roots = show_walk(&format!("Opening {dir} for {plugin}."), || {
        store.grant(plugin, path, write, "cli")
    })
    .with_context(|| format!("record the grant for '{plugin}'"))?;
    println!("{plugin} may now reach:");
    for root in roots {
        println!("  {} ({})", root.path, mode(root.write, root.files));
    }
    converge_after_decision();
    println!("The plugin restarts with the new folder within a few seconds.");
    Ok(())
}

fn mode(write: bool, files: bool) -> &'static str {
    match (write, files) {
        (true, _) => "read and write",
        (false, true) => "read only, its own files",
        (false, false) => "read only",
    }
}

/// Run `work` and show that its folder walk is alive: Windows reports nothing until a walk ends,
/// minutes on a large tree. On one line at a terminal, every ten seconds anywhere else. ASCII: a
/// console codepage drops the rest.
fn show_walk<T>(intro: &str, work: impl FnOnce() -> T) -> T {
    use std::io::{IsTerminal, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    println!("{intro}");
    let started = std::time::Instant::now();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let ticker = scope.spawn(|| {
            let tty = std::io::stdout().is_terminal();
            let mut shown = false;
            while !stop.load(Ordering::Relaxed) {
                std::thread::park_timeout(std::time::Duration::from_secs(1));
                let secs = started.elapsed().as_secs();
                if walks::current().is_none() {
                    continue;
                }
                let line = format!("  Still working, {secs} s");
                if tty {
                    print!("\r{line}   ");
                    let _ = std::io::stdout().flush();
                    shown = true;
                } else if secs % 10 == 0 {
                    println!("{line}");
                    shown = true;
                }
            }
            if shown {
                let line_end = if tty { "\n" } else { "" };
                println!("{line_end}Done in {} s.", started.elapsed().as_secs());
            }
        });
        let out = work();
        stop.store(true, Ordering::Relaxed);
        ticker.thread().unpark();
        let _ = ticker.join();
        out
    })
}

/// `plugins access` — every plugin's grants, pending requests, and denials.
fn access_list(flags: &[String]) -> Result<()> {
    if let Some(flag) = flags.first() {
        bail!("unknown flag '{flag}' (`plugins access` takes none)");
    }
    let store = access::AccessStore::open(pf_paths::config_dir());
    let snapshots = store.snapshot().context("read plugin access records")?;
    if snapshots
        .iter()
        .all(|s| s.grants.is_empty() && s.pending.is_empty() && s.denied.is_empty())
        && (snapshots.iter()).all(|s| s.ports.is_empty() && s.denied_ports.is_empty())
    {
        println!("No plugin folder access is recorded.");
        return Ok(());
    }
    for s in snapshots {
        println!("{plugin}:", plugin = s.plugin);
        for g in &s.grants {
            println!(
                "  granted  {} ({}, by {})",
                g.path,
                mode(g.write, g.files),
                g.by
            );
        }
        for port in &s.ports {
            println!(
                "  granted  {} (port on this computer)",
                access::port_path(*port)
            );
        }
        for p in &s.pending {
            if p.port.is_some() {
                println!("  pending  {} (port on this computer)", p.path);
                continue;
            }
            let via = p
                .spelled
                .as_deref()
                .map(|spelled| format!(" via {spelled}"))
                .unwrap_or_default();
            println!("  pending  {}{via} ({})", p.path, mode(p.write, p.files));
        }
        for d in &s.denied {
            println!("  denied   {d}");
        }
        for port in &s.denied_ports {
            println!("  denied   {}", access::port_path(*port));
        }
    }
    Ok(())
}

/// `plugins spawn --package <id> -- <exe> [args…]`: the runner's way into a plugin's
/// AppContainer. Runs as the runner's account, which owns the profile; exits with the
/// plugin's own code. The capabilities come from the manifest of a plugin that runner runs,
/// never from argv. `--compile <work>` in place of `--package` runs a plugin's compile in the
/// compile container instead, in `work`, a folder inside the work folder.
#[cfg(windows)]
fn spawn(args: &[String]) -> Result<()> {
    const USAGE: &str =
        "usage: punktfunk-host plugins spawn (--package <id> | --compile <work>) -- <exe> [args…]";
    let (flag, value, rest) = match args {
        [flag, value, rest @ ..] => (flag.as_str(), value.as_str(), rest),
        _ => bail!(USAGE),
    };
    let rest = rest.strip_prefix(&["--".to_string()][..]).unwrap_or(rest);
    let Some((exe, exe_args)) = rest.split_first() else {
        bail!(USAGE);
    };
    let exe = std::path::Path::new(exe);
    let code = match flag {
        "--package" => {
            let Some(manifest) = manifest::runner_plugins().remove(value) else {
                bail!("{value} is not an installed plugin with a manifest");
            };
            crate::windows::app_container::spawn(value, manifest.network, exe, exe_args)?
        }
        "--compile" => {
            let root = pf_paths::config_dir()
                .join(compiled::PROGRAM_DIR)
                .join(compiled::WORK_DIR);
            let work = compiled::work_inside(std::path::Path::new(value), &root)?;
            crate::windows::app_container::spawn_compile(&work, exe, exe_args)?
        }
        _ => bail!(USAGE),
    };
    std::process::exit(i32::try_from(code).unwrap_or(1));
}

#[cfg(not(windows))]
fn spawn(_args: &[String]) -> Result<()> {
    bail!("`plugins spawn` is the Windows runner's AppContainer entry; Linux uses bubblewrap")
}

/// `plugins revoke <plugin> <dir>` — remove one grant by its recorded path.
fn revoke(plugin: Option<&str>, dir: Option<&str>, flags: &[String]) -> Result<()> {
    if let Some(flag) = flags.first() {
        bail!("unknown flag '{flag}' (`plugins revoke` takes none)");
    }
    let (Some(plugin), Some(dir)) = (
        plugin.map(str::trim).filter(|s| !s.is_empty()),
        dir.map(str::trim).filter(|s| !s.is_empty()),
    ) else {
        bail!("usage: punktfunk-host plugins revoke <plugin> <dir>");
    };
    let store = access::AccessStore::open(pf_paths::config_dir());
    if let Some(port) = access::port_of(dir) {
        store
            .decide_port(plugin, port, access::Decision::Forget, 0)
            .with_context(|| format!("take the port back from '{plugin}'"))?;
        println!("{plugin} no longer reaches {dir}.");
        return Ok(());
    }
    let roots = show_walk(&format!("Taking {dir} back from {plugin}."), || {
        store.revoke(plugin, std::path::Path::new(dir))
    })
    .with_context(|| format!("revoke the grant for '{plugin}'"))?;
    converge_after_decision();
    println!("{plugin} may now reach:");
    for root in roots {
        println!("  {} ({})", root.path, mode(root.write, root.files));
    }
    Ok(())
}

fn print_usage() {
    eprintln!(
        "punktfunk-host plugins — install and run host plugins

USAGE:
    punktfunk-host plugins add <name…>       install a plugin (playnite, rom-manager, …)
    punktfunk-host plugins remove <name…>    uninstall a plugin
    punktfunk-host plugins list              list installed plugins
    punktfunk-host plugins enable            enable + start the plugin runner
    punktfunk-host plugins disable           stop + disable the plugin runner
    punktfunk-host plugins status            is the runner enabled/running?
    punktfunk-host plugins grant <plugin> <dir> [--write]
                                             let one plugin reach a directory of yours (a ROM
                                             library, a game install dir) — nothing else on
                                             this box changes; read-only unless --write
    punktfunk-host plugins grant <plugin> 127.0.0.1:<port>
                                             let one plugin connect to a server on this box
    punktfunk-host plugins access            list every plugin's granted, pending and denied folders
    punktfunk-host plugins revoke <plugin> <dir>
                                             take one granted directory back

NAMES:
    A bare first-party name resolves into the @punktfunk scope: `playnite` installs
    @punktfunk/plugin-playnite, `rom-manager` installs @punktfunk/plugin-rom-manager —
    always from Punktfunk's own package registry. Any other name (`punktfunk-plugin-*`,
    a foreign @scope) installs from the public npm registry and is refused unless you
    pass --allow-public-registry.

NOTES:
    Plugins run under the runner. The install turns it on; `plugins disable` turns it off
    and `plugins enable` turns it back on. Plugins are operator-installed code that runs
    with operator privileges; install only plugins you trust.
"
    );
    plat::usage_note();
}

// ---- package ops: forward to the bun runner ---------------------------------------------------

fn forward_to_runner(args: &[String]) -> Result<()> {
    // `bun add` walks up to the nearest `package.json`, so seed the plugins dir first or a
    // stray `~/package.json` captures the install (exit 0). The installed runner may predate
    // this binary (`store::ensure_plugin_root`).
    if args.first().map(String::as_str) == Some("add") {
        let dir = plugins_dir_of(args);
        crate::store::ensure_plugin_root(&dir)
            .with_context(|| format!("prepare {}", dir.display()))?;
    }
    let (program, prefix) = runner_command()?;
    let status = Command::new(&program)
        .args(&prefix)
        .args(args)
        .status()
        .with_context(|| format!("run the plugin runner ({})", program.display()))?;
    if !status.success() {
        // The runner already printed the reason; do not add a second error line.
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

/// The runner's launch line. Also the store job executor ([`crate::store::jobs`]): console
/// installs use this same invocation so the box has one "install a plugin" path.
pub(crate) fn runner_command() -> Result<(std::path::PathBuf, Vec<String>)> {
    plat::runner_command()
}

// ---- service ops ------------------------------------------------------------------------------

fn status() -> Result<()> {
    let st = runtime_status();
    println!(
        "runner:  {}\nstate:   {}\nenabled: {}",
        st.unit,
        if !st.installed {
            "not installed"
        } else if st.running {
            "running"
        } else {
            "stopped"
        },
        st.enabled
    );
    if let Some(principal) = &st.principal {
        println!("runs as: {principal}");
    }
    if st.installed && !st.running {
        println!("\nStart it with: punktfunk-host plugins enable");
    } else if !st.installed {
        println!("\n{}", st.detail);
    }
    Ok(())
}

// ---- runtime state, shared by the CLI and the plugin store's mgmt API --------------------------

/// Data for the store console (offer enable before first install; explain why a
/// just-installed plugin is not running). Not formatted for stdout.
#[derive(Debug, Clone)]
pub(crate) struct RuntimeStatus {
    pub installed: bool,
    /// systemd `enabled`, or a non-`Disabled` scheduled task.
    pub enabled: bool,
    pub running: bool,
    pub unit: &'static str,
    pub principal: Option<String>,
    pub detail: String,
}

/// Whether this host's runner is a person's own: a seat on their own account. On Linux that is
/// the seat's instance of their user manager's `punktfunk-scripting-seat@`, on Windows
/// [`seat_runner`]'s. Only their own lane switches it, installs into it or reads its state.
pub(crate) fn person_runner() -> bool {
    pf_paths::seat::own_account()
}

/// Whether this host starts its runner itself, at each start it is on, and its seat's stop ends
/// it: a person's own seat, or any Windows seat. A Windows seat's runner runs as the seat's
/// account, which the host (SYSTEM) launches into the seat's session.
pub(crate) fn seat_runner() -> bool {
    person_runner() || (cfg!(windows) && pf_paths::seat::role().is_seat_host())
}

/// The runner's account as a SID string: LocalService, or a Windows seat's account once it has
/// signed in to the seat's session.
#[cfg(windows)]
pub(crate) fn runner_sid() -> Option<String> {
    plat::runner_sid()
}

/// `f` with the seat account's rights alone. A Windows seat host is SYSTEM, so it runs `f` as
/// the account signed in to the seat's session; any other host already is the account it acts
/// for. An error is a seat account this host couldn't act as.
pub(crate) fn as_seat_account<R>(f: impl FnOnce() -> R) -> std::io::Result<R> {
    #[cfg(test)]
    SEAT_HAND.with(|calls| calls.set(calls.get() + 1));
    #[cfg(windows)]
    if system_seat_host() {
        return crate::windows::interactive::as_session_user(f)
            .map_err(|e| std::io::Error::other(format!("{e:#}")));
    }
    Ok(f())
}

/// `f` as the desk user, the person signed in on this host's own session. A SYSTEM host
/// impersonates them on this thread for `f` alone; any other host already is that person.
/// Nothing in `f` may await: the impersonation belongs to the thread.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only Windows has network paths")
)]
pub(crate) fn as_desk_user<R>(f: impl FnOnce() -> R) -> std::io::Result<R> {
    #[cfg(windows)]
    if crate::hooks::running_as_system() {
        return crate::windows::interactive::as_session_user(f)
            .map_err(|e| std::io::Error::other(format!("nobody is signed in: {e:#}")));
    }
    Ok(f())
}

#[cfg(test)]
thread_local! {
    /// How often this thread asked [`as_seat_account`].
    pub(crate) static SEAT_HAND: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A Windows seat host: SYSTEM, for a runner that runs as the seat's account.
pub(crate) fn system_seat_host() -> bool {
    #[cfg(windows)]
    return seat_runner() && crate::hooks::running_as_system();
    #[cfg(not(windows))]
    false
}

/// The runner's state, which tokens, roots and restarts follow.
pub(crate) fn runtime_status() -> RuntimeStatus {
    plat::runtime_status()
}

/// [`runtime_status`] as a caller reads it, `person` when on the seat's person lane. Any other
/// lane reads a person's own runner ([`person_runner`]) as not installed.
pub(crate) fn runtime_status_as(person: bool) -> RuntimeStatus {
    if person_runner() && !person {
        return RuntimeStatus {
            installed: false,
            enabled: false,
            running: false,
            unit: "punktfunk-scripting",
            principal: None,
            detail: "This profile's plugins are installed by its person, from their own desktop."
                .into(),
        };
    }
    runtime_status()
}

/// Has the operator turned the per-plugin sandbox off for the runner?
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn runner_sandbox_off() -> bool {
    plat::runner_sandbox_off()
}

/// Why the runner stopped at its last start instead of running a plugin unsandboxed, in its own
/// words. It leaves `plugin-state/runner.refused` then and removes it at the next start that
/// gets past its probe. The host can't repeat that probe: it runs outside the runner's unit.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn sandbox_refusal() -> Option<String> {
    sandbox_refusal_in(&pf_paths::config_dir())
}

/// One line, no control characters, 300 at most: the runner's text ends up in the console.
#[cfg(any(test, target_os = "linux", target_os = "macos", windows))]
fn sandbox_refusal_in(config_dir: &std::path::Path) -> Option<String> {
    let file = config_dir.join("plugin-state").join("runner.refused");
    let text = std::fs::read_to_string(file).ok()?;
    let line = text.lines().next().unwrap_or_default().trim();
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    Some(line.chars().map(plain).take(300).collect())
}

/// [`enable`]/[`disable`], also `POST /store/runtime`. Windows: the SYSTEM service
/// already clears the elevation bar the CLI checks. On a person's own account the route's gate
/// admits their lane alone.
pub(crate) fn set_runtime_enabled(enabled: bool) -> Result<()> {
    if enabled {
        plat::enable()
    } else {
        plat::disable()
    }
}

/// The ACL half of a grant, as `io::Error` for [`access::AccessStore`]: the runner's account,
/// and `plugin`'s files capability when it is named, in one walk of the folder. A Windows seat's
/// account already reaches what it may, so there only the capability's ACE lands, placed as that
/// account. POSIX needs none: the runner is the operator's own user unit.
pub(crate) fn grant_acl(
    plugin: Option<&str>,
    dir: &std::path::Path,
    write: bool,
    files: bool,
) -> std::io::Result<()> {
    plat::grant(plugin, dir, write, files).map_err(|e| std::io::Error::other(e.to_string()))
}

/// A managed emulator runs in the player's session and, portable, writes beside its exe: on
/// Windows its `app` folder gets `Users: Modify`. The folder around it, where the host writes
/// the release's manifests by path, keeps no Users grant. Best-effort; POSIX needs none.
///
/// A player can turn `app` into a link at any time. The grant lands only once the folder around
/// it is closed and `app`, held open with neither write nor delete shared, is a plain folder on
/// that handle; `/L` keeps the grant on `app` itself. Another handle that may write or delete
/// `app` fails the open, and `app` stays closed. An entry a player made in the folder while it
/// was open stays its owner's.
#[cfg(windows)]
pub(crate) fn open_for_players(app: &std::path::Path) {
    use ::windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    };
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let icacls = |dir: &std::path::Path, args: &[&str]| {
        std::process::Command::new(windows::icacls_path())
            .arg(dir)
            .args(args)
            .status()
            .is_ok_and(|s| s.success())
    };
    let Some(own) = app.parent().filter(|own| own.is_dir()) else {
        return;
    };
    if !icacls(own, &["/remove:g", "*S-1-5-32-545"]) {
        tracing::warn!(dir = %own.display(), "emulator folder not closed to players");
        return;
    }
    // Listing rights put the handle in the share check; without them it blocks no one.
    let held = std::fs::OpenOptions::new()
        .access_mode((FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES).0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
        .open(app);
    let held = match held {
        Ok(held) => held,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!(dir = %app.display(), %error, "emulator folder left closed: in use");
            return;
        }
    };
    let (folder, link) = (FILE_ATTRIBUTE_DIRECTORY.0, FILE_ATTRIBUTE_REPARSE_POINT.0);
    if !held
        .metadata()
        .is_ok_and(|md| md.file_attributes() & (folder | link) == folder)
    {
        tracing::warn!(dir = %app.display(), "emulator folder left closed: not a plain folder");
        return;
    }
    if !icacls(app, &["/grant", "*S-1-5-32-545:(OI)(CI)M", "/L"]) {
        tracing::warn!(dir = %app.display(), "emulator folder not opened to players");
    }
    drop(held);
}

#[cfg(not(windows))]
pub(crate) fn open_for_players(_app: &std::path::Path) {}

/// Take the runner's ACE and `plugin`'s capability ACE off a folder no plugin holds any more, in
/// one walk. POSIX has none to take.
pub(crate) fn revoke_acl(plugin: &str, dir: &std::path::Path, files: bool) -> std::io::Result<()> {
    plat::revoke(plugin, dir, files).map_err(|e| std::io::Error::other(e.to_string()))
}

/// Windows: the runner grants `plugins enable` applies, which a fresh install never ran.
/// `serve` calls this; it acts once per install. POSIX needs none.
pub(crate) fn converge_runner_acls(status: &RuntimeStatus) {
    plat::converge_runner_acls(status);
}

/// Windows: close the ingest inbox and the tray token to seat accounts. `serve` calls this, and
/// so does a seat's creation, which can make the group first. No-op off Windows.
pub(crate) fn converge_seat_denies() {
    #[cfg(target_os = "windows")]
    plat::deny_seats();
}

/// Windows: installs before 0.44 granted `BUILTIN\Users` read on every config subdirectory.
/// `serve` strips it once per install. POSIX dirs are 0700 from birth.
#[cfg(windows)]
pub(crate) fn converge_config_dir_acls() {
    plat::strip_users_read_once();
}

/// Keep a rewritten runner credential readable by the enabled Windows service. POSIX runners
/// inherit access from the operator and need no ACL adjustment.
pub(crate) fn converge_runner_credential(path: &std::path::Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let st = runtime_status();
        if st.installed && st.enabled {
            plat::grant_runner_credential(path)?;
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = path;
    Ok(())
}

/// Restore the enabled Windows runner's directory ACE after secret-directory hardening. POSIX
/// uses the operator's own account for both processes.
pub(crate) fn converge_runner_data_dir(dir: &std::path::Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let st = runtime_status();
        if st.installed && st.enabled {
            plat::grant_runner_data_dir(dir)?;
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = dir;
    Ok(())
}

/// Restart so the runner rediscovers units. `false` when it is off — not an error;
/// the store reports "installed, but off".
///
/// Discovery runs once at runner startup ([`sdk/src/runner.ts`]); this restart is
/// how a newly installed plugin becomes active. An enabled runner that is not running
/// (installed after login, crashed out) is started, not skipped, and a running one is
/// restarted however it started: a made seat's starts with its account's login. The unit's
/// roots are converged first: a new manifest may name paths the runner cannot see yet.
pub(crate) fn restart_runtime() -> Result<bool> {
    converge_runner_roots();
    let st = runtime_status();
    if !st.installed || !(st.enabled || st.running) {
        return Ok(false);
    }
    plat::restart_runtime()?;
    Ok(true)
}

/// [`restart_runtime`] off the caller's thread, for a start the running runner predates: one
/// that minted its token or moved the management port. A runner already up holds what it saw
/// at its own start: on Linux its unit bound only the token, TLS pin and endpoint file that
/// existed then, and a rename leaves it reading the old ones; on Windows it had none of its
/// grants.
pub(crate) fn restart_stale_runtime() {
    let spawned = std::thread::Builder::new()
        .name("runner-restart".into())
        .spawn(|| match restart_runtime() {
            Ok(true) => {
                tracing::info!("plugin runner restarted onto the host's credentials and port")
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "plugin runner not restarted"),
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "plugin runner not restarted");
    }
}

/// The serving host's first converge places every runner ACE again, not only the changed ones.
#[cfg(windows)]
pub(crate) fn recheck_runner_roots() {
    plat::recheck_next();
}

/// The minute's converge, which also reads every folder ACE off its folder, and starts a
/// Windows seat's runner again when it failed. The converge sits out a store job: while `bun`
/// rewrites the tree an installed plugin reads as gone, and its ACEs go with it.
#[cfg(windows)]
pub(crate) fn heal_runner_roots() {
    plat::restart_failed_seat_runner();
    if crate::store::jobs::busy() {
        return;
    }
    plat::verify_next();
    converge_runner_roots();
}

/// The minute's check that the runner reaches every folder its unit binds: one made after the
/// runner started stays outside its view until the runner restarts. Sits out a store job, whose
/// install restarts the runner itself.
#[cfg(target_os = "linux")]
pub(crate) fn heal_runner_roots() {
    if crate::store::jobs::busy() {
        return;
    }
    let Some(home) = manifest::home_dir() else {
        return;
    };
    let manifests = manifest::runner_plugins();
    let roots = access::AccessStore::open(pf_paths::config_dir()).runner_roots(&manifests);
    match plat::restart_for_late_roots(&roots, &home) {
        Ok(Some(path)) => tracing::info!(
            path = %path.display(),
            "plugin runner restarted onto a folder made after it started"
        ),
        Ok(None) => {}
        Err(e) => tracing::warn!(error = %format!("{e:#}"), "plugin runner not restarted"),
    }
}

/// Tell the runner whether `host.env` turned the sandbox off. The serving host calls this
/// before it converges roots, because the grantee depends on the answer.
#[cfg(windows)]
pub(crate) fn publish_sandbox_override() {
    plat::publish_sandbox_override();
}

/// Give the runner every root a plugin declared or was granted: on Linux the unit's drop-in,
/// which bwrap binds from and whose empty home hides the rest, restarting the runner when the
/// set changed; on Windows an ACE per root for the runner's account, stripped when its plugin
/// goes. The macOS runner needs neither: it is unconfined, each plugin's profile names its roots,
/// and it reads `plugin-grants.json` itself.
/// Off Windows a declared write outside `/tmp` first files the request the operator answers.
/// `true` when a root or ACE changed.
pub(crate) fn converge_runner_roots() -> bool {
    // Tests never touch the operator's systemd config or a folder's ACL.
    if cfg!(test) || !runtime_status().installed {
        return false;
    }
    // Two quick decisions must not race: the later one reads the grants the earlier wrote.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(home) = manifest::home_dir() else {
        return false;
    };
    let manifests = manifest::runner_plugins();
    let store = access::AccessStore::open(pf_paths::config_dir());
    #[cfg(unix)]
    if let Err(e) = store.request_declared_writes(&manifests) {
        tracing::warn!(error = %e, "declared plugin writes not filed as requests");
    }
    let roots = store.runner_roots(&manifests);
    match plat::converge_runner_roots(&roots, &home, &manifests) {
        Ok(true) => {
            tracing::info!(roots = roots.len(), "plugin runner roots updated");
            true
        }
        Ok(false) => false,
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "plugin runner roots not updated");
            false
        }
    }
}

/// [`converge_runner_roots`] after the operator grants or takes a folder. On Windows a grant
/// places its plugin's ACE before the grants file changes, so the runner's own restart of that
/// plugin finds the folder open. Only an ACE this converge had to place itself — a package the
/// grant could not name — lands after that restart, so then the runner restarts once more.
pub(crate) fn converge_after_decision() {
    #[cfg(windows)]
    plat::take_walked();
    let changed = converge_runner_roots();
    #[cfg(windows)]
    if changed && plat::take_walked() && runtime_status().running {
        match plat::restart_runtime() {
            Ok(()) => tracing::info!("plugin runner restarted onto a changed folder grant"),
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "plugin runner not restarted"),
        }
    }
    #[cfg(not(windows))]
    let _ = changed;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::args as argv;

    #[test]
    fn the_runners_refusal_reads_as_one_bounded_line() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(sandbox_refusal_in(dir.path()), None);
        let state = dir.path().join("plugin-state");
        std::fs::create_dir_all(&state).unwrap();
        let long = "x".repeat(400);
        std::fs::write(
            state.join("runner.refused"),
            format!("no user\tnamespaces\u{1b}[0m {long}\nsecond line\n"),
        )
        .unwrap();
        let shown = sandbox_refusal_in(dir.path()).unwrap();
        assert!(shown.starts_with("no user namespaces [0m xxx"), "{shown}");
        assert_eq!(shown.chars().count(), 300);
        // An empty file is still a refusal: the runner wrote it, whatever the reason was.
        std::fs::write(state.join("runner.refused"), "").unwrap();
        assert_eq!(sandbox_refusal_in(dir.path()), Some(String::new()));
    }

    fn run(args: &[&str]) -> Result<()> {
        main(&argv(args), |_| Ok(0))
    }

    fn refusal(args: &[&str]) -> String {
        run(args).unwrap_err().to_string()
    }

    /// `add` and `remove` need the runner, so `main` stops before this step in a test: the
    /// step takes its two effects as arguments.
    #[test]
    fn an_install_that_issues_no_credentials_still_restarts_the_runner_then_fails() {
        let mut restarted = false;
        let err = settle_runtime(
            || Err::<(), _>(anyhow::anyhow!("disk full")),
            || {
                restarted = true;
                Ok(true)
            },
        )
        .unwrap_err();
        assert!(restarted, "the runner restarts onto the plugins it has");
        assert_eq!(
            format!("{err:#}"),
            "issue the plugins' API credentials: disk full"
        );
        assert!(settle_runtime(|| Ok(()), || Ok(false)).is_ok());
    }

    #[test]
    fn help_is_the_default_and_never_fails() {
        for args in [&[][..], &["-h"], &["--help"], &["help"]] {
            run(args).unwrap();
        }
    }

    #[test]
    fn a_command_that_stops_before_any_effect_says_why() {
        const GRANT: &str = "usage: punktfunk-host plugins grant <plugin> <dir> [--write]";
        const REVOKE: &str = "usage: punktfunk-host plugins revoke <plugin> <dir>";
        let rows: [(&[&str], &str); 10] = [
            (
                &["bogus"],
                "unknown plugins command 'bogus' (try `plugins --help`)",
            ),
            (
                &["--allow-public-registry", "add", "x"],
                "unknown plugins command '--allow-public-registry' (try `plugins --help`)",
            ),
            // A missing operand reaches the usage line instead of slicing past the end.
            (&["grant"], GRANT),
            (&["grant", "p"], GRANT),
            (&["grant", "p", " "], GRANT),
            (
                &["grant", "p", "d", "--bad"],
                "unknown flag '--bad' (the only flag is --write)",
            ),
            (&["revoke"], REVOKE),
            (&["revoke", "p"], REVOKE),
            (
                &["revoke", "p", "d", "--x"],
                "unknown flag '--x' (`plugins revoke` takes none)",
            ),
            (
                &["access", "--x"],
                "unknown flag '--x' (`plugins access` takes none)",
            ),
        ];
        for (args, want) in rows {
            assert_eq!(refusal(args), want, "{args:?}");
        }
    }

    #[test]
    fn package_verbs_name_what_they_remove() {
        let rows: [(&[&str], bool, &[&str]); 12] = [
            (&["add", "playnite"], false, &[]),
            (&["add"], false, &[]),
            (&["list"], true, &[]),
            (&["ls", "x"], true, &[]),
            (&["remove", "playnite"], false, &["playnite"]),
            (
                &["rm", "a", "@punktfunk/plugin-b"],
                false,
                &["a", "@punktfunk/plugin-b"],
            ),
            (&["uninstall", "a"], false, &["a"]),
            (&["remove"], false, &[]),
            (
                &["remove", "--exact", "a", "--allow-public-registry"],
                false,
                &["a"],
            ),
            // The runner skips the value of --plugins, --scripts and --registry, wherever they sit.
            (&["remove", "a", "--plugins", "/dir"], false, &["a"]),
            (
                &["rm", "--scripts", "/s", "a", "--registry", "@x=y", "b"],
                false,
                &["a", "b"],
            ),
            // `add` and `list` never look at their names.
            (&["add", "-x", "--plugins", "/dir"], false, &[]),
        ];
        for (args, listing, removing) in rows {
            let args = argv(args);
            let want = Action::Package {
                listing,
                removing: removing.to_vec(),
            };
            assert_eq!(parse(&args).unwrap(), want, "{args:?}");
        }
    }

    /// What the CLI leaves to a person's own console on their own account: every change.
    #[test]
    fn a_person_s_own_account_leaves_the_cli_its_reads() {
        let rows: [(&[&str], bool); 10] = [
            (&["add", "x"], true),
            (&["remove", "x"], true),
            (&["enable"], true),
            (&["disable"], true),
            (&["grant", "p", "d"], true),
            (&["revoke", "p", "d"], true),
            (&["list"], false),
            (&["status"], false),
            (&["access"], false),
            (&["help"], false),
        ];
        for (args, want) in rows {
            let args = argv(args);
            assert_eq!(changes(&parse(&args).unwrap()), want, "{args:?}");
        }
    }

    #[test]
    fn a_package_op_acts_on_the_dir_it_is_given() {
        let a = argv(&["remove", "a", "--plugins", "/dir"]);
        assert_eq!(plugins_dir_of(&a), std::path::Path::new("/dir"));
    }

    #[test]
    fn the_other_verbs_parse_to_their_actions() {
        let a = argv(&["grant", "p", "d", "--write"]);
        assert_eq!(
            parse(&a).unwrap(),
            Action::Grant(Some("p"), Some("d"), &a[3..])
        );
        let a = argv(&["revoke", "p"]);
        assert_eq!(parse(&a).unwrap(), Action::Revoke(Some("p"), None, &[]));
        let a = argv(&["grant"]);
        assert_eq!(parse(&a).unwrap(), Action::Grant(None, None, &[]));
        let a = argv(&["access", "--x"]);
        assert_eq!(parse(&a).unwrap(), Action::Access(&a[1..]));
        let a = argv(&["spawn", "--package", "x", "--", "e"]);
        assert_eq!(parse(&a).unwrap(), Action::Spawn(&a[1..]));
        for (word, want) in [
            ("enable", Action::Enable),
            ("disable", Action::Disable),
            ("status", Action::Status),
            ("help", Action::Help),
            ("-h", Action::Help),
            ("--help", Action::Help),
        ] {
            assert_eq!(parse(&argv(&[word])).unwrap(), want, "{word}");
        }
        assert_eq!(parse(&[]).unwrap(), Action::Help);
        assert!(parse(&argv(&["Enable"])).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn spawn_is_the_windows_runners_entry() {
        assert!(refusal(&["spawn", "--package", "x"]).contains("Windows runner"));
    }

    /// The Users grant on `app` reaches no folder a junction in `app`, or `app` itself as a
    /// junction, points at, even one made after the handle's check. `elsewhere` inherits its ACL,
    /// so a grant passed into it would show. Needs Windows and `mklink`.
    #[cfg(windows)]
    #[test]
    fn a_junction_in_or_as_app_leaves_its_target_s_acl_alone() {
        use ::windows::Win32::Security::Authorization::SE_FILE_OBJECT;
        let base = tempfile::tempdir().unwrap();
        let text = |p: &std::path::Path| p.to_str().unwrap().to_string();
        let junction = |link: &std::path::Path, target: &std::path::Path| {
            let made = std::process::Command::new(pf_paths::system32("cmd.exe"))
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status();
            assert!(made.is_ok_and(|s| s.success()), "mklink {}", link.display());
        };
        let acl = |dir: &std::path::Path| {
            let out = std::process::Command::new(pf_paths::system32("icacls.exe"))
                .arg(dir)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let elsewhere = base.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let before = acl(&elsewhere);

        let app = base.path().join("inside").join("app");
        std::fs::create_dir_all(&app).unwrap();
        junction(&app.join("j"), &elsewhere);
        open_for_players(&app);
        let users =
            crate::windows::registry_ace::rights(&text(&app), SE_FILE_OBJECT, "S-1-5-32-545");
        assert_eq!(
            users.unwrap() & 0x0013_01BF,
            0x0013_01BF,
            "`app` itself opened"
        );

        let as_link = base.path().join("as-link").join("app");
        std::fs::create_dir(as_link.parent().unwrap()).unwrap();
        junction(&as_link, &elsewhere);
        open_for_players(&as_link);

        // A player can empty `app` and make it a junction after the handle's check: the grant
        // itself, with `/L`, stays on the junction.
        let raced = base.path().join("raced").join("app");
        std::fs::create_dir(raced.parent().unwrap()).unwrap();
        junction(&raced, &elsewhere);
        let granted = std::process::Command::new(super::windows::icacls_path())
            .arg(&raced)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)M", "/L"])
            .status();
        assert!(granted.is_ok_and(|s| s.success()), "icacls on the junction");

        assert_eq!(acl(&elsewhere), before);
    }
}
