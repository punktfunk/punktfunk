//! The Windows plugin runner: the scheduled task, and the ACL policy on what LocalService may
//! read and write. A seat's runner is [`seat`]'s.
//!
//! The runner is a separate, unprivileged principal. It reads the scoped `plugin-token` and the
//! TLS pin, never `mgmt-token`, and in the config dir it writes only `plugin-state` — each grant
//! is an explicit `icacls` call listed here rather than a directory it inherits. That policy is
//! the whole reason this file exists: it should be readable in one place instead of found by
//! grepping for a `cfg`.

use super::ace_plan::{self, Aces};
use super::compiled::{self, Grantee, Right};
use super::*;
use crate::windows::folder_ace;

mod seat;

/// `NT AUTHORITY\LocalService` in icacls SID form.
pub(super) const LOCAL_SERVICE_SID: &str = "*S-1-5-19";

/// The runner's account: LocalService, or the account signed in to a seat's session.
pub(super) fn runner_sid() -> Option<String> {
    runner_sid_of(seat_runner(), seat::account_sid)
}

/// [`runner_sid`] for a host that is a seat's or not, with the seat's account read from `seat`.
fn runner_sid_of(on_seat: bool, seat: impl FnOnce() -> Option<String>) -> Option<String> {
    match on_seat {
        true => seat(),
        false => Some(LOCAL_SERVICE_SID.trim_start_matches('*').to_string()),
    }
}

/// `rights` for the runner's account, as icacls spells an ACE.
fn runner_ace(rights: &str) -> Result<String> {
    let sid = runner_sid().context("nobody is signed in to this seat")?;
    Ok(format!("*{sid}:{rights}"))
}

/// A Windows seat's failed runner, started again; no other host has one.
pub(super) fn restart_failed_seat_runner() {
    if seat_runner() {
        seat::restart_failed();
    }
}

/// Secrets the runner may read: the scoped `plugin-token`, the per-plugin tokens it hands each
/// sandboxed plugin, and the TLS-pin cert (`native-cert.pem` after the identity split, else
/// `cert.pem`). Never `mgmt-token`. Absent files are skipped, so listing both certs is safe.
const RUNNER_SECRET_FILES: [&str; 4] = [
    "plugin-token",
    "plugin-run/plugin-tokens.json",
    "native-cert.pem",
    "cert.pem",
];

/// Directory-bound inputs. The inheritable read grant covers grants files created by atomic
/// rename; the secret token also receives a direct ACE after each protected rewrite.
const RUNNER_INPUT_DIRS: [&str; 1] = [super::RUNNER_DATA_DIR];

/// Unit dirs the runner imports. Inheritable `(RX,WA)`: bun's loader opens unit
/// files with FILE_WRITE_ATTRIBUTES; plain `(RX)` is EPERM on every import. WA
/// can only touch timestamps/readonly bits — `windowsSddlUnsafeReason` treats it
/// as harmless.
const RUNNER_UNIT_DIRS: [&str; 2] = ["plugins", "scripts"];

/// Writable state: `<config_dir>\plugin-state`. Plugins persist under
/// `plugin-state\<name>`, so LocalService needs Modify here — code dirs are
/// (RX,WA), secrets are (R). Inheritable onto per-plugin subdirs. A plugin keeps
/// its settings here, so no other account holds an ACE.
const RUNNER_STATE_DIRS: [&str; 1] = ["plugin-state"];

/// Ingest inbox: `<config_dir>\ingest`. Inverse of `plugin-state`: `BUILTIN\Users`
/// gets Modify so an interactive-user app can drop `ingest\<plugin>\…` for the
/// LocalService runner to read. With `emulators\<id>\app` (`open_for_players`), one of the
/// places in the config tree a local account may write (trusted-single-user).
const RUNNER_INGEST_DIRS: [&str; 1] = ["ingest"];

/// `BUILTIN\Users` (S-1-5-32-545) in icacls SID form — the ingest inbox's writer.
const USERS_SID: &str = "*S-1-5-32-545";

/// Present once [`strip_users_read_once`] has run on this install.
const USERS_STRIP_MARKER: &str = "users-read-stripped";

/// Installs before 0.44 gave each config subdirectory made by `create_private_dir` an explicit,
/// inheritable `Users:(RX)`; the root's own re-ACL at start does not reach a protected child.
/// Walk the children once. `ingest` keeps its `Users:(M)`, and `emulators\<id>` keeps the Modify
/// the player's session runs on, so that one is not walked.
pub(super) fn strip_users_read_once() {
    let cfg = pf_paths::config_dir();
    let marker = cfg.join(USERS_STRIP_MARKER);
    if marker.exists() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&cfg) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !entry.path().is_dir() || name == "ingest" {
            continue;
        }
        let mut args = vec!["/remove:g", USERS_SID];
        if name != "emulators" {
            args.push("/T");
        }
        args.extend(["/C", "/Q"]);
        icacls(&entry.path(), &args);
    }
    if let Err(e) = std::fs::write(&marker, b"") {
        tracing::warn!(path = %marker.display(), error = %e, "users-read strip marker not written");
    }
}

pub(super) fn enable() -> Result<()> {
    if seat_runner() {
        return seat::enable();
    }
    // Converge the principal before start: an older task may still be SYSTEM.
    crate::windows::sched_task::run_as_local_service(TASK)
        .context(format!("run {TASK} as LocalService"))?;
    grant_runner_secret_reads();
    let _ = std::fs::write(pf_paths::config_dir().join(RUNNER_ACL_MARKER), b"");
    crate::windows::sched_task::set_enabled(TASK, true).context(format!("enable {TASK}"))?;
    crate::windows::sched_task::start(TASK).context(format!("start {TASK}"))?;
    println!("Plugin runner enabled and started ({TASK}, runs as LocalService).");
    Ok(())
}

pub(super) fn disable() -> Result<()> {
    if seat_runner() {
        return seat::disable();
    }
    let _ = crate::windows::sched_task::stop(TASK);
    crate::windows::sched_task::set_enabled(TASK, false).context(format!("disable {TASK}"))?;
    revoke_runner_secret_reads();
    println!("Plugin runner stopped and disabled ({TASK}).");
    Ok(())
}

/// Present once the grants below are applied. `serve` applies them only while it is missing, so
/// the plugin tree is re-ACL'd once per install, not on every boot.
const RUNNER_ACL_MARKER: &str = "plugin-run/runner-acl";

/// A fresh install registers and starts the task without `plugins enable`, which leaves the unit
/// and state dirs unreadable to LocalService: every plugin import fails EPERM. A seat's runner
/// takes its grants at each start.
pub(super) fn converge_runner_acls(status: &RuntimeStatus) {
    let marker = pf_paths::config_dir().join(RUNNER_ACL_MARKER);
    if seat_runner() || !status.installed || !status.enabled || marker.exists() {
        return;
    }
    grant_runner_secret_reads();
    if let Err(e) = std::fs::write(&marker, b"") {
        tracing::warn!(path = %marker.display(), error = %e, "runner grant marker not written");
    }
}

/// Grant LocalService read on runner inputs. The data directory uses an inheritable ACE so atomic
/// grant-file replacements stay readable; protected credential rewrites reapply a direct ACE.
/// The ingest inbox opens to `BUILTIN\Users` and is closed to seat accounts. Warnings stay ASCII:
/// `plugins enable` prints them on a console whose codepage drops an em dash.
/// Locking a folder drops every ACE on it, a plugin's container ACE included, so the last step
/// places those again: a plugin without the ACE on its own code can't start.
fn grant_runner_secret_reads() {
    let cfg = pf_paths::config_dir();
    for name in RUNNER_INPUT_DIRS {
        let dir = cfg.join(name);
        if !create_runner_dir(&dir) {
            continue;
        }
        if let Err(e) = grant_runner_data_dir(&dir) {
            tracing::warn!(error = %format!("{e:#}"), "runner data directory grant failed");
        }
    }
    for name in RUNNER_SECRET_FILES {
        let path = cfg.join(name);
        if !path.exists() {
            println!(
                "note: {} does not exist yet (the host writes it on first serve). Start the \
                 host once, then run `punktfunk-host plugins enable` again so the runner can \
                 authenticate.",
                path.display()
            );
            continue;
        }
        if let Err(e) = grant_runner_secret_read(&path) {
            tracing::warn!(
                error = %format!("{e:#}"),
                "runner secret grant failed - the plugin runner may not authenticate"
            );
        }
    }
    // Unit dirs: inheritable (RX,WA). Create now so later files inherit rather
    // than needing another `plugins enable`.
    for name in RUNNER_UNIT_DIRS {
        let dir = cfg.join(name);
        if !create_runner_dir(&dir) {
            continue;
        }
        let ok = icacls(
            &dir,
            &["/grant:r", &format!("{LOCAL_SERVICE_SID}:(OI)(CI)(RX,WA)")],
        );
        if !ok {
            tracing::warn!(
                dir = %dir.display(),
                "LocalService read not granted - the runner may not import plugins or scripts"
            );
        }
    }
    for name in RUNNER_STATE_DIRS {
        let dir = cfg.join(name);
        if !create_runner_dir(&dir) {
            continue;
        }
        let ok = icacls(
            &dir,
            &["/grant:r", &format!("{LOCAL_SERVICE_SID}:(OI)(CI)(M)")],
        );
        if !ok {
            tracing::warn!(
                dir = %dir.display(),
                "LocalService write not granted - plugins may not persist their state"
            );
        }
    }
    for name in RUNNER_INGEST_DIRS {
        let dir = cfg.join(name);
        if !create_runner_dir(&dir) {
            continue;
        }
        let ok = icacls(&dir, &["/grant:r", &format!("{USERS_SID}:(OI)(CI)(M)")]);
        if !ok {
            tracing::warn!(
                dir = %dir.display(),
                "ingest inbox not opened for writes - a plugin fed by a desktop app may see no data"
            );
        }
    }
    deny_seats();
    // `{app}\scripting` is not under the config dir. Same (RX,WA) as the unit
    // dirs: bun opens the entry script with FILE_WRITE_ATTRIBUTES, and the
    // install tree only carries Users:(RX). WA cannot change content.
    if let Some(dir) = runner_bundle_dir() {
        let ok = icacls(
            &dir,
            &["/grant:r", &format!("{LOCAL_SERVICE_SID}:(OI)(CI)(RX,WA)")],
        );
        if !ok {
            tracing::warn!(
                dir = %dir.display(),
                "LocalService read not granted on the runner bundle - the plugin runner will not start"
            );
        }
    }
    verify_next();
    super::converge_runner_roots();
}

/// Deny the seats group ([`pf_seats::windows::SEATS_GROUP`]) on the ingest inbox and on
/// `tray-token`. A seat account is in `BUILTIN\Users`, whose grants would let it replace the
/// owner's Playnite titles and read the box's summary; an explicit deny on the same object
/// outranks that allow. A token minted before the group existed is covered here, a later one at
/// its mint. A deny already there is left alone: `icacls /deny` adds another ACE on every call.
/// A box that never provisioned a seat has no group.
pub(super) fn deny_seats() {
    let Some(sid) = pf_seats::windows::seats_group_sid() else {
        return;
    };
    let cfg = pf_paths::config_dir();
    let inbox = RUNNER_INGEST_DIRS.map(|name| (cfg.join(name), "(OI)(CI)", "M"));
    let token = (cfg.join(crate::mgmt_token::TRAY_FILE), "", "R");
    for (path, inherit, rights) in inbox.into_iter().chain([token]) {
        if !path.exists() {
            continue;
        }
        let ace = format!(
            "\\{}:{inherit}(DENY)({rights})",
            pf_seats::windows::SEATS_GROUP
        );
        let listed = Command::new(icacls_path()).arg(&path).output();
        if listed.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(&ace)) {
            continue;
        }
        let ok = icacls(&path, &["/deny", &format!("*{sid}:{inherit}({rights})")]);
        if !ok {
            tracing::warn!(path = %path.display(), "still open to seat accounts");
        }
    }
}

/// Restore access after `write_secret_file` replaces the token with a protected file. The
/// directory ACE also lets the runner's account traverse into the runner-data directory.
pub(super) fn grant_runner_credential(path: &std::path::Path) -> Result<()> {
    let dir = path
        .parent()
        .context("resolve the runner credential directory")?;
    grant_runner_data_dir(dir)?;
    grant_runner_secret_read(path)
}

pub(super) fn grant_runner_data_dir(dir: &std::path::Path) -> Result<()> {
    if !icacls(dir, &["/grant:r", &runner_ace("(OI)(CI)(RX)")?]) {
        bail!("grant the runner read on {}", dir.display());
    }
    Ok(())
}

fn grant_runner_secret_read(path: &std::path::Path) -> Result<()> {
    if !icacls(path, &["/grant:r", &runner_ace("(R)")?]) {
        bail!("grant the runner read on {}", path.display());
    }
    Ok(())
}

/// Create a runner directory that the grants below re-ACL, refusing a reparse point.
///
/// `icacls` follows a junction, so a link planted here before the config dir was hardened would
/// move the grant — `BUILTIN\Users:(M)` for the ingest inbox — onto whatever it points at.
/// `create_private_dir` rejects one and locks the DACL first; the grant then adds its own ACE.
fn create_runner_dir(dir: &std::path::Path) -> bool {
    match pf_paths::create_private_dir(dir) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "runner directory not created");
            false
        }
    }
}

/// `None` if the exe path cannot be resolved; callers skip the grant rather than fail enable.
fn runner_bundle_dir() -> Option<std::path::PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("scripting"))
}

/// Drop the LocalService grants when the runner is switched off. `enable` re-grants.
fn revoke_runner_secret_reads() {
    let cfg = pf_paths::config_dir();
    let _ = std::fs::remove_file(cfg.join(RUNNER_ACL_MARKER));
    for name in RUNNER_SECRET_FILES
        .iter()
        .chain(RUNNER_INPUT_DIRS.iter())
        .chain(RUNNER_UNIT_DIRS.iter())
        .chain(RUNNER_STATE_DIRS.iter())
    {
        let path = cfg.join(name);
        if !path.exists() {
            continue;
        }
        icacls(&path, &["/remove:g", LOCAL_SERVICE_SID]);
    }
    // Ingest was granted to Users, not LocalService. Removing that ACE leaves
    // SYSTEM/Administrators alone: nothing drops into the inbox until `enable`. The seats deny
    // goes with it.
    let seats = pf_seats::windows::seats_group_sid().map(|sid| format!("*{sid}"));
    for name in RUNNER_INGEST_DIRS {
        let path = cfg.join(name);
        if !path.exists() {
            continue;
        }
        let mut args = vec!["/remove:g", USERS_SID];
        if let Some(seats) = &seats {
            args.extend(["/remove:d", seats.as_str()]);
        }
        icacls(&path, &args);
    }
    // Bundle dir is not under `cfg`. Removing the ACE leaves inherited
    // Users:(RX) from Program Files — read-only, not inaccessible.
    if let Some(dir) = runner_bundle_dir().filter(|d| d.exists()) {
        icacls(&dir, &["/remove:g", LOCAL_SERVICE_SID]);
    }
}

/// System32 `icacls`, not PATH: CreateProcess searches the launching EXE's directory first, so a
/// planted `icacls.exe` beside the host would run with these privileges.
pub(super) fn icacls_path() -> String {
    crate::install::sys32("icacls.exe")
}

/// `icacls <path> <args>` with its output dropped. `true` when it ran and reported success.
fn icacls(path: &std::path::Path, args: &[&str]) -> bool {
    let path = path.to_string_lossy();
    let mut all = vec![path.as_ref()];
    all.extend_from_slice(args);
    crate::install::run_quiet("icacls", &all)
}

// ---- elevation --------------------------------------------------------------------------------

/// Refuse unelevated admin-only ops. Do not self-elevate via UAC: that opens a
/// new console that closes on exit, hiding bun's output.
pub(super) fn require_elevation(what: &str) -> Result<()> {
    if is_elevated() {
        return Ok(());
    }
    // ASCII only: the default Windows console codepage drops em-dashes and arrows.
    bail!(
        "{what} needs administrator rights (the plugins directory under %ProgramData%\\punktfunk \
         and the runner task are admin-owned).\n\nOpen an elevated prompt: Start -> type \
         \"PowerShell\" -> right-click -> Run as administrator, then run this command again."
    )
}

/// Effective local-Administrator membership via `CheckTokenMembership`.
///
/// Not `TokenElevation`: a restricted/SAFER token from an elevated one
/// (`runas /trustlevel:0x20000`) still reports `TokenIsElevated = 1` while
/// Administrators is deny-only.
fn is_elevated() -> bool {
    use ::windows::Win32::Foundation::HANDLE;
    use ::windows::Win32::Security::{
        AllocateAndInitializeSid, CheckTokenMembership, FreeSid, PSID, SID_IDENTIFIER_AUTHORITY,
    };

    // BUILTIN\Administrators, S-1-5-32-544. Spelled out so this does not depend
    // on which windows crate module exports the RID constants.
    const NT_AUTHORITY: SID_IDENTIFIER_AUTHORITY = SID_IDENTIFIER_AUTHORITY {
        Value: [0, 0, 0, 0, 0, 5],
    };
    const BUILTIN_DOMAIN_RID: u32 = 32;
    const ALIAS_RID_ADMINS: u32 = 544;

    let mut admins = PSID::default();
    // SAFETY: AllocateAndInitializeSid is given a valid authority and exactly the 2 sub-authorities
    // its count argument declares (the remaining 6 are the API's required zero padding). On success
    // it yields a valid PSID that we pass to CheckTokenMembership and free on every path below;
    // `None` for the token means "the calling thread's effective token".
    unsafe {
        if AllocateAndInitializeSid(
            &NT_AUTHORITY,
            2,
            BUILTIN_DOMAIN_RID,
            ALIAS_RID_ADMINS,
            0,
            0,
            0,
            0,
            0,
            0,
            &mut admins,
        )
        .is_err()
        {
            return false;
        }
        let mut is_member = ::windows::core::BOOL::default();
        let ok = CheckTokenMembership(Some(HANDLE::default()), admins, &mut is_member).is_ok();
        FreeSid(admins);
        ok && is_member.as_bool()
    }
}

const TASK: &str = "PunktfunkScripting";

pub(super) fn usage_note() {
    eprintln!(
        "    On Windows, `add`/`remove`/`enable`/`disable` need an elevated prompt (the plugins\n    \
         directory and the runner task are admin-owned)."
    );
}

/// Bundled bun needs the runner script path as a leading arg.
pub(super) fn runner_command() -> Result<(std::path::PathBuf, Vec<String>)> {
    let app = std::env::current_exe()
        .context("resolve current exe")?
        .parent()
        .context("resolve install dir")?
        .to_path_buf();
    let bun = app.join("bun").join("bun.exe");
    let runner = app.join("scripting").join("runner-cli.js");
    if !bun.exists() || !runner.exists() {
        bail!(
            "the plugin runner isn't installed (looked for {} and {}) — reinstall punktfunk",
            bun.display(),
            runner.display()
        );
    }
    Ok((bun, vec![runner.to_string_lossy().into_owned()]))
}

/// The runner's account, and `plugin`'s files capability with the sandbox on, may reach one
/// directory the operator owns: both ACEs in one walk of its tree, which the next converge
/// adopts rather than walking again. LocalService holds no ACE inside a user profile, so
/// without this a launcher installed there reads as not installed. A seat's folder is named by
/// its person or its plugin, so its ACE is placed as the seat's account ([`Hand::Seat`]).
pub(super) fn grant(
    plugin: Option<&str>,
    dir: &std::path::Path,
    write: bool,
    files: bool,
) -> Result<()> {
    let ace = Ace::of(write, files, false);
    let sids = decision_sids(plugin);
    let aces: Vec<(String, Ace)> = sids.iter().map(|sid| (sid.clone(), ace)).collect();
    grant_aces(dir, &aces, plugin, Hand::named())?;
    note(dir, &sids, Some(ace));
    Ok(())
}

/// The inverse of [`grant`] for a folder no plugin holds any more, in one walk. Removing an ACE
/// of the runner's own takes access away, so this host does it on any folder. A folder that
/// resolves elsewhere now is left alone, there and where it leads; the converge drops its record.
pub(super) fn revoke(plugin: &str, dir: &std::path::Path, files: bool) -> Result<()> {
    let sids = decision_sids(Some(plugin));
    let ace = Ace::of(false, files, false);
    let aces: Vec<(String, Ace)> = sids.iter().map(|sid| (sid.clone(), ace)).collect();
    if revoke_sids(dir, &aces, Some(plugin))? {
        note(dir, &sids, None);
    }
    Ok(())
}

/// LocalService's SID, and `plugin`'s files capability with the sandbox on, without icacls'
/// `*`. A seat's runner is the seat's account, which needs no ACE to reach what it may.
fn decision_sids(plugin: Option<&str>) -> Vec<String> {
    let mut sids = Vec::new();
    if !seat_runner() {
        sids.push(LOCAL_SERVICE_SID.trim_start_matches('*').to_string());
    }
    if let Some(id) = plugin.filter(|_| !runner_sandbox_off()) {
        sids.push(crate::windows::app_container::files_capability_sid(id));
    }
    sids
}

/// Who places a folder ACE: this host, or the account signed in to a seat's session, which may
/// change only a folder whose DACL it may change itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hand {
    Host,
    Seat,
}

impl Hand {
    /// The hand for a folder a person or a plugin named: on a seat host that is SYSTEM, the
    /// seat's account. A host that isn't SYSTEM already acts with its own account's rights.
    fn named() -> Hand {
        Hand::of(seat_runner(), crate::hooks::running_as_system())
    }

    fn of(on_seat: bool, system: bool) -> Hand {
        match on_seat && system {
            true => Hand::Seat,
            false => Hand::Host,
        }
    }

    /// `f`, run by this hand.
    fn run<R>(self, f: impl FnOnce() -> R) -> Result<R> {
        match self {
            Hand::Host => Ok(f()),
            Hand::Seat => crate::windows::interactive::as_session_user(f),
        }
    }

    /// `icacls <dir> <args>`, run by this hand, its output dropped. `true` when it succeeded.
    fn icacls(self, dir: &std::path::Path, args: &[String]) -> Result<bool> {
        match self {
            Hand::Host => Ok(Command::new(icacls_path())
                .arg(dir)
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .context("run icacls")?
                .success()),
            Hand::Seat => {
                let mut argv = vec![dir.to_string_lossy().into_owned()];
                argv.extend(args.iter().cloned());
                let program = std::path::PathBuf::from(icacls_path());
                let line = crate::windows::app_container::command_line(&program, &argv);
                let code = crate::windows::interactive::run_hidden_as_current_session_user(
                    &line,
                    SEAT_WALK_LIMIT,
                )?;
                Ok(code == 0)
            }
        }
    }
}

/// The longest a folder walk run as a seat's account may take: a large tree takes minutes.
const SEAT_WALK_LIMIT: std::time::Duration = std::time::Duration::from_secs(3600);

/// SIDs by how their ACE is placed: a folder's own files, a link, and the rest, which share one
/// walk of the tree.
fn by_reach(aces: &[(String, Ace)]) -> (Vec<&str>, Vec<&str>, Vec<&(String, Ace)>) {
    let (mut own, mut links, mut tree) = (Vec::new(), Vec::new(), Vec::new());
    for pair in aces {
        match pair.1.reach() {
            Reach::Files => own.push(pair.0.as_str()),
            Reach::Link => links.push(pair.0.as_str()),
            Reach::Tree => tree.push(pair),
        }
    }
    (own, links, tree)
}

/// Each `(SID, ACE)` on one directory, in a single `icacls /grant:r` for what walks the tree: an
/// earlier ACE for a SID is replaced, never stacked, and the tree below is walked once however
/// many SIDs share it. One directory only: a service account bypasses traverse checks, so the
/// locked parents above it stay shut. `dir` is the path the caller judged: one that resolves
/// elsewhere now gets nothing, and `/L` keeps a root turned link on the link. `plugin` names who
/// the walk is listed for; `hand` places the ACEs, and with [`Hand::Seat`] reads the folder too.
fn grant_aces(
    dir: &std::path::Path,
    aces: &[(String, Ace)],
    plugin: Option<&str>,
    hand: Hand,
) -> Result<()> {
    // A typo must not report success — the ACE would land on a name nothing ever reads.
    if !hand.run(|| dir.is_dir())? {
        bail!(
            "'{}' is not a directory (grant the folder holding the launcher, not the .exe)",
            dir.display()
        );
    }
    let owner = |detail: String| {
        anyhow::anyhow!(
            "'{}' is unchanged: a folder's permissions are changed by its OWNER or an \
             administrator - run this as the user who owns the folder, or from an elevated \
             prompt{detail}",
            dir.display()
        )
    };
    let refused = |e: anyhow::Error| match folder_ace::denied(&e) {
        true => owner(format!(": {e:#}")),
        false => e,
    };
    let (own, links, tree) = by_reach(aces);
    if !own.is_empty() {
        hand.run(|| folder_ace::place(dir, &own))?
            .map_err(refused)?;
    }
    if !links.is_empty() {
        hand.run(|| folder_ace::place_link(dir, &links))?
            .map_err(refused)?;
    }
    if tree.is_empty() {
        return Ok(());
    }
    if !hand.run(|| folder_ace::still_at(dir))?? {
        bail!("{} names another folder now", dir.display());
    }
    #[cfg(test)]
    WALKS.with(|w| w.set(w.get() + 1));
    let _walk = walks::begin(plugin, &dir.to_string_lossy(), false);
    if !hand.icacls(dir, &tree_args(true, &tree))? {
        return Err(owner(String::new()));
    }
    Ok(())
}

/// icacls arguments for one walk: `/grant:r *sid:ace…`, or `/remove:g *sid…` without `grant`.
/// Then `/L`: a root that became a link or mount point is changed itself, not its target.
fn tree_args(grant: bool, tree: &[&(String, Ace)]) -> Vec<String> {
    let verb = if grant { "/grant:r" } else { "/remove:g" };
    let sids = tree.iter().map(|(sid, ace)| match grant {
        true => format!("*{sid}:{}", ace.icacls()),
        false => format!("*{sid}"),
    });
    std::iter::once(verb.to_string())
        .chain(sids)
        .chain(["/L".to_string()])
        .collect()
}

/// Every ACE of each `(SID, kind)` off one directory: what walks the tree in one walk. A folder
/// that is gone has nothing to remove; a link whose target is gone is still a link. `false` when
/// `dir` resolves elsewhere now: nothing was removed, there or where it leads.
fn revoke_sids(
    dir: &std::path::Path,
    aces: &[(String, Ace)],
    plugin: Option<&str>,
) -> Result<bool> {
    if std::fs::symlink_metadata(dir).is_err() {
        return Ok(true);
    }
    let context = || format!("remove the runner's ACE from {}", dir.display());
    let (own, links, tree) = by_reach(aces);
    if !own.is_empty() && !folder_ace::take(dir, &own).with_context(context)? {
        return Ok(false);
    }
    if !links.is_empty() && !folder_ace::take_link(dir, &links).with_context(context)? {
        return Ok(false);
    }
    if tree.is_empty() {
        return Ok(true);
    }
    if !folder_ace::still_at(dir).with_context(context)? {
        return Ok(false);
    }
    #[cfg(test)]
    WALKS.with(|w| w.set(w.get() + 1));
    let _walk = walks::begin(plugin, &dir.to_string_lossy(), true);
    let ok = Command::new(icacls_path())
        .arg(dir)
        .args(tree_args(false, &tree))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .context("run icacls")?
        .success();
    if !ok {
        bail!("{}", context());
    }
    Ok(true)
}

#[cfg(test)]
thread_local! {
    /// Folder ACL changes on this thread, each one walk of a folder's tree.
    static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// A converge on this thread walked a folder itself since the last [`take_walked`].
    static CONVERGE_WALKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a converge on this thread placed or removed a folder ACE itself since the last ask.
pub(super) fn take_walked() -> bool {
    CONVERGE_WALKED.with(|w| w.replace(false))
}

/// What a grant or revoke already did to a folder, for the next converge to record rather than
/// walk again. `ace` is `None` for a removal; the path is spelled as the converge spells roots.
struct Noted {
    path: String,
    sid: String,
    ace: Option<Ace>,
    at: std::time::Instant,
}

static NOTED: std::sync::Mutex<Vec<Noted>> = std::sync::Mutex::new(Vec::new());

/// A note no converge used in this long is dropped: by then the converge has its own record.
const NOTE_TTL: std::time::Duration = std::time::Duration::from_secs(600);

fn note(dir: &std::path::Path, sids: &[String], ace: Option<Ace>) {
    let path = dir
        .canonicalize()
        .unwrap_or_else(|_| dir.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let mut noted = NOTED.lock().unwrap_or_else(|poison| poison.into_inner());
    noted.retain(|n| !(n.path == path && sids.contains(&n.sid)));
    noted.extend(sids.iter().map(|sid| Noted {
        path: path.clone(),
        sid: sid.clone(),
        ace,
        at: std::time::Instant::now(),
    }));
}

/// Whether `path`'s own DACL already gives `sid` what `ace` grants: one descriptor read, where
/// placing it again would walk the whole tree. A link is read as itself, not followed. An
/// inherit-only ACE is read from the ACEs that reach only what is made inside.
fn held(path: &str, sid: &str, ace: Ace) -> bool {
    use crate::windows::registry_ace::{rights, rights_inside};
    use ::windows::Win32::Security::Authorization::SE_FILE_OBJECT;
    let rights = match ace {
        Ace::Link => folder_ace::link_rights(std::path::Path::new(path), sid),
        Ace::ModifyInside => rights_inside(path, SE_FILE_OBJECT, sid),
        _ => rights(path, SE_FILE_OBJECT, sid),
    };
    rights.is_ok_and(|mask| mask & ace.mask() == ace.mask())
}

#[cfg(test)]
mod tests {
    /// The box's runner is LocalService; a seat's is the account signed in to its session, and
    /// there is none before anyone is.
    #[test]
    fn the_runner_is_localservice_or_the_seat_s_account() {
        use super::runner_sid_of;
        let seat = "S-1-5-21-1-2-3-1001";
        assert_eq!(
            runner_sid_of(false, || unreachable!()).as_deref(),
            Some("S-1-5-19")
        );
        assert_eq!(
            runner_sid_of(true, || Some(seat.into())).as_deref(),
            Some(seat)
        );
        assert_eq!(runner_sid_of(true, || None), None);
    }

    /// A seat host that is SYSTEM places a named folder's ACE as the seat's account; any other
    /// host already acts with its own account's rights.
    #[test]
    fn a_named_folder_on_a_system_seat_host_is_opened_as_the_seat() {
        use super::Hand;
        assert_eq!(Hand::of(true, true), Hand::Seat);
        assert_eq!(Hand::of(true, false), Hand::Host);
        assert_eq!(Hand::of(false, true), Hand::Host);
    }

    /// What each grantee gets on the two compiled-plugin folders, as the converge places it: the
    /// compile container's rule on the work folder reaches only what is made inside it.
    #[test]
    fn compiled_aces_name_each_folder_with_its_ace() {
        use super::{compiled_aces, Ace, Grantee};
        use std::path::PathBuf;
        let (program, work) = (r"C:\cfg\plugin-compiled", r"C:\cfg\plugin-compiled\work");
        let both = (Some(PathBuf::from(program)), Some(PathBuf::from(work)));
        let of = |pairs: &[(&str, Ace)]| {
            pairs
                .iter()
                .map(|(p, a)| (p.to_string(), *a))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert!(
            compiled_aces(Grantee::Runner, true, &both)
                == of(&[(program, Ace::Modify), (work, Ace::Modify)])
        );
        assert!(compiled_aces(Grantee::Plugin, true, &both) == of(&[(program, Ace::Read)]));
        assert!(compiled_aces(Grantee::Compiler, true, &both) == of(&[(work, Ace::ModifyInside)]));
        assert_eq!(Ace::ModifyInside.icacls(), "(OI)(CI)(IO)(M)");
        for who in [Grantee::Runner, Grantee::Plugin, Grantee::Compiler] {
            assert!(compiled_aces(who, false, &both).is_empty());
            assert!(compiled_aces(who, true, &(None, None)).is_empty());
        }
        let no_work = (Some(PathBuf::from(program)), None);
        assert!(compiled_aces(Grantee::Compiler, true, &no_work).is_empty());
    }

    /// A junction in place of either compiled-plugin folder gets no ACE: the runner's account
    /// writes there, and icacls would follow it.
    #[test]
    fn a_junction_in_place_of_a_compiled_folder_gets_no_ace() {
        use super::{compiled, compiled_aces, Grantee};
        let junction = |link: &std::path::Path, target: &std::path::Path| {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(made.status.success(), "mklink /J {}", link.display());
        };
        let config = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let program = config.path().join(compiled::PROGRAM_DIR);
        std::fs::create_dir(&program).unwrap();
        junction(&program.join(compiled::WORK_DIR), elsewhere.path());
        let folders = compiled::folders(config.path());
        assert!(folders.0.is_some() && folders.1.is_none());
        assert!(compiled_aces(Grantee::Compiler, true, &folders).is_empty());
        std::fs::remove_dir(program.join(compiled::WORK_DIR)).unwrap();
        std::fs::remove_dir(&program).unwrap();
        junction(&program, elsewhere.path());
        let folders = compiled::folders(config.path());
        assert!(folders == (None, None));
        for who in [Grantee::Runner, Grantee::Plugin, Grantee::Compiler] {
            assert!(compiled_aces(who, true, &folders).is_empty());
        }
        std::fs::remove_dir(&program).unwrap();
    }

    /// The compile container's rule on the work folder: the folder itself holds nothing, a folder
    /// made inside later holds Modify, and a recheck reads it without a walk. Writes ACLs on a
    /// scratch folder, so it runs on a Windows box with `--ignored`.
    #[test]
    #[ignore = "edits ACLs with icacls; run on a Windows box"]
    fn the_compile_rule_reaches_only_inside_the_work_folder() {
        use super::{converge_folders, held, Ace, Hand, Placed, PlacedAces, WALKS};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let path = dir.to_string_lossy().into_owned();
        let cap = "S-1-15-3-1024-1-2-3-4-5-6-7-8".to_string();
        let paths = [(path.clone(), Ace::ModifyInside)].into();
        let keys = Default::default();
        let want = PlacedAces {
            grantees: [(cap.clone(), Placed { paths, keys })].into(),
        };
        let mut placed = PlacedAces::default();
        converge_folders(&want, &PlacedAces::default(), &mut placed, false, &|_| {
            Hand::Host
        });
        assert!(placed == want);
        assert!(held(&path, &cap, Ace::ModifyInside));
        assert!(
            !held(&path, &cap, Ace::Read),
            "the folder itself holds nothing"
        );
        let inside = dir.join(".work-1");
        std::fs::create_dir(&inside).unwrap();
        assert!(held(&inside.to_string_lossy(), &cap, Ace::Modify));
        let start = WALKS.with(std::cell::Cell::get);
        let mut again = want.clone();
        converge_folders(&want, &want, &mut again, true, &|_| Hand::Host);
        assert_eq!(WALKS.with(std::cell::Cell::get) - start, 0);
    }

    /// A folder's SIDs share one walk; what a grant noted, or the folder still carries on a
    /// recheck, costs none; an ACE an installer stripped is placed again. Writes ACLs on a
    /// scratch tree, so it runs on a Windows box with `--ignored`.
    #[test]
    #[ignore = "edits ACLs with icacls; run on a Windows box"]
    fn a_folder_takes_one_walk_and_a_recheck_none() {
        use super::{converge_folders, held, note, Ace, Hand, Placed, PlacedAces, WALKS};
        let tmp = tempfile::tempdir().unwrap();
        for d in 0..20 {
            let sub = tmp.path().join(format!("d{d}"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..20 {
                std::fs::write(sub.join(format!("f{f}")), b"x").unwrap();
            }
        }
        let dir = tmp.path().canonicalize().unwrap();
        let path = dir.to_string_lossy().into_owned();
        let deep = dir.join("d19").join("f19").to_string_lossy().into_owned();
        let runner = super::LOCAL_SERVICE_SID.trim_start_matches('*').to_string();
        // Any well-formed capability SID: an ACE needs no container that holds it.
        let pkg = "S-1-15-3-1024-1-2-3-4-5-6-7-8".to_string();
        let walks = || WALKS.with(std::cell::Cell::get);
        let aces = |ace: Ace| PlacedAces {
            grantees: [&runner, &pkg]
                .into_iter()
                .map(|sid| {
                    let paths = [(path.clone(), ace)].into();
                    let keys = Default::default();
                    (sid.clone(), Placed { paths, keys })
                })
                .collect(),
        };
        let none = PlacedAces::default();
        let want = aces(Ace::Read);
        assert!(!held(&path, &pkg, Ace::Read));

        let start = walks();
        let mut placed = none.clone();
        converge_folders(&want, &none, &mut placed, false, &|_| Hand::Host);
        assert_eq!(walks() - start, 1, "both SIDs in one walk");
        assert!(placed == want);
        assert!(held(&path, &pkg, Ace::Read) && held(&path, &runner, Ace::Read));
        assert!(held(&deep, &pkg, Ace::Read), "the tree below inherited it");
        assert!(!held(&path, &pkg, Ace::Modify));

        let start = walks();
        let mut again = want.clone();
        converge_folders(&want, &want, &mut again, true, &|_| Hand::Host);
        assert_eq!(
            walks() - start,
            0,
            "a recheck reads the folder, it does not walk it"
        );
        assert!(again == want);

        // A grant already placed them: the converge records without a walk.
        let start = walks();
        note(&dir, &[runner.clone(), pkg.clone()], Some(Ace::Read));
        let mut adopted = none.clone();
        converge_folders(&want, &none, &mut adopted, false, &|_| Hand::Host);
        assert_eq!(walks() - start, 0);
        assert!(adopted == want);

        // An installer stripped the capability's ACE: the recheck sees it and walks once.
        let strip = |sid: &String| {
            assert!(super::revoke_sids(&dir, &[(sid.clone(), Ace::Read)], None).unwrap())
        };
        strip(&pkg);
        let start = walks();
        let mut healed = want.clone();
        converge_folders(&want, &want, &mut healed, true, &|_| Hand::Host);
        assert_eq!(walks() - start, 1);
        assert!(held(&path, &pkg, Ace::Read));

        // A folder on the refused list costs a verify no walk, stripped or not.
        strip(&pkg);
        let refused = || super::REFUSED.lock().unwrap();
        refused().insert((pkg.clone(), path.clone()));
        let start = walks();
        let mut skipped = want.clone();
        converge_folders(&want, &want, &mut skipped, true, &|_| Hand::Host);
        assert_eq!(walks() - start, 0);
        assert!(!held(&path, &pkg, Ace::Read));
        refused().clear();
        converge_folders(&want, &want, &mut skipped, true, &|_| Hand::Host);
        assert!(held(&path, &pkg, Ace::Read));

        // Both come off in one walk, and a noted removal costs none.
        let start = walks();
        let mut gone = want.clone();
        converge_folders(&none, &want, &mut gone, false, &|_| Hand::Host);
        assert_eq!(walks() - start, 1);
        assert!(!held(&path, &pkg, Ace::Read));
        let start = walks();
        note(&dir, &[runner.clone(), pkg.clone()], None);
        let mut dropped = want.clone();
        converge_folders(&none, &want, &mut dropped, false, &|_| Hand::Host);
        assert_eq!(walks() - start, 0);
        assert!(dropped.grantees.values().all(|p| p.paths.is_empty()));
    }

    /// A folder's own ACE reaches its files and stops; a private folder inside keeps its DACL
    /// through a tree grant. Writes ACLs on a scratch tree, so it runs with `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_files_ace_stops_at_the_folder_and_a_tree_ace_at_protection() {
        use super::{converge_folders, held, Ace, Hand, Placed, PlacedAces};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let spell = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
        let (path, own) = (spell(dir.clone()), spell(dir.join("appmanifest_1.acf")));
        let (sub, deep) = (dir.join("common"), dir.join("common").join("f"));
        let locked = dir.join("locked");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(&own, b"x").unwrap();
        std::fs::write(&deep, b"x").unwrap();
        let cut = std::process::Command::new(super::icacls_path())
            .arg(&locked)
            .args(["/inheritance:d", "/Q"])
            .output()
            .unwrap();
        assert!(cut.status.success());
        let (sub, deep, locked) = (spell(sub), spell(deep), spell(locked));
        let pkg = "S-1-15-3-1024-1-2-3-4-5-6-7-9".to_string();
        let aces = |ace: Ace| PlacedAces {
            grantees: [(
                pkg.clone(),
                Placed {
                    paths: [(path.clone(), ace)].into(),
                    keys: Default::default(),
                },
            )]
            .into(),
        };
        let none = PlacedAces::default();
        let files = aces(Ace::Files);
        let mut placed = none.clone();
        converge_folders(&files, &none, &mut placed, false, &|_| Hand::Host);
        assert!(held(&path, &pkg, Ace::Read) && held(&own, &pkg, Ace::Read));
        let late = spell(dir.join("appmanifest_2.acf"));
        std::fs::write(&late, b"x").unwrap();
        assert!(held(&late, &pkg, Ace::Read), "a new file inherits it");
        assert!(!held(&sub, &pkg, Ace::Read) && !held(&deep, &pkg, Ace::Read));

        // Widened to the tree: everything below takes it, except what is protected.
        let tree = aces(Ace::Read);
        let mut widened = files.clone();
        converge_folders(&tree, &files, &mut widened, false, &|_| Hand::Host);
        assert!(held(&deep, &pkg, Ace::Read));
        assert!(!held(&locked, &pkg, Ace::Read));

        // Narrowed back, the tree loses it again.
        let mut narrowed = tree.clone();
        converge_folders(&files, &tree, &mut narrowed, false, &|_| Hand::Host);
        assert!(held(&own, &pkg, Ace::Read) && !held(&deep, &pkg, Ace::Read));

        let mut gone = files.clone();
        converge_folders(&none, &files, &mut gone, false, &|_| Hand::Host);
        assert!(!held(&path, &pkg, Ace::Read) && !held(&own, &pkg, Ace::Read));
        assert!(!held(&late, &pkg, Ace::Read), "what it inherited goes too");
    }

    /// A link's ACE lands on the link object, not on what it points at, and comes off alone.
    /// Makes a junction in a scratch tree, so `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_link_ace_lands_on_the_link_not_its_target() {
        use super::{held, Ace};
        use crate::windows::folder_ace;
        let tmp = tempfile::tempdir().unwrap();
        // By its real path without `\\?\`: TEMP may be spelled `ADMINI~1`, which no final path
        // is, and `mklink` takes no verbatim path.
        let real = tmp.path().canonicalize().unwrap();
        let root = std::path::PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        let target = root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let link = root.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let pkg = "S-1-15-3-1024-1-2-3-4-5-6-7-10";
        let spell = |p: &std::path::Path| p.to_string_lossy().into_owned();
        folder_ace::place_link(&link, &[pkg]).unwrap();
        assert!(held(&spell(&link), pkg, Ace::Link));
        assert!(
            !held(&spell(&target), pkg, Ace::Read),
            "the target is untouched"
        );
        assert!(folder_ace::take_link(&link, &[pkg]).unwrap());
        assert!(!held(&spell(&link), pkg, Ace::Link));
    }

    /// Both icacls verbs end in `/L`, so a root that became a link is changed itself.
    #[test]
    fn a_tree_walk_stays_on_a_link() {
        use super::{tree_args, Ace};
        let pair = ("S-1-5-19".to_string(), Ace::Read);
        let tree = [&pair];
        assert_eq!(
            tree_args(true, &tree),
            ["/grant:r", "*S-1-5-19:(OI)(CI)(RX)", "/L"]
        );
        assert_eq!(tree_args(false, &tree), ["/remove:g", "*S-1-5-19", "/L"]);
    }

    /// A root nobody can vouch for yet keeps an ACE only where the grantee's record holds one; a
    /// sure root gets one either way.
    #[test]
    fn an_undecided_root_keeps_only_what_the_record_holds() {
        use super::{access::RunnerRoot, root_aces, Ace, Placed};
        let tmp = tempfile::tempdir().unwrap();
        let root = |name: &str, undecided| {
            let path = tmp.path().join(name);
            std::fs::create_dir(&path).unwrap();
            RunnerRoot {
                path,
                write: false,
                files: true,
                link: false,
                undecided,
            }
        };
        let roots = [
            root("new", true),
            root("recorded", true),
            root("sure", false),
        ];
        let key = |r: &RunnerRoot| r.path.to_string_lossy().into_owned();
        let mut had = Placed::default();
        had.paths
            .insert(key(&roots[1]), Ace::of(false, true, false));
        let got: Vec<String> = root_aces(&roots, &tmp.path().join("home"), &had)
            .into_keys()
            .collect();
        assert_eq!(got, [key(&roots[1]), key(&roots[2])]);
    }

    /// A recorded root renamed away and replaced by a junction gets no tree ACE, and the folder
    /// the junction leads to keeps its DACL. Makes a junction in a scratch tree, so `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_tree_grant_on_a_root_swapped_for_a_junction_is_refused() {
        use super::{grant_aces, held, revoke_sids, Ace, Hand};
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap();
        let root = std::path::PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        let (judged, other) = (root.join("a"), root.join("b"));
        std::fs::create_dir(&judged).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::rename(&judged, root.join("a.old")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&judged)
            .arg(&other)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let pkg = "S-1-15-3-1024-1-2-3-4-5-6-7-12";
        let aces = [(pkg.to_string(), Ace::Read)];
        assert!(grant_aces(&judged, &aces, None, Hand::Host).is_err());
        let spell = |p: &std::path::Path| p.to_string_lossy().into_owned();
        assert!(
            !held(&spell(&other), pkg, Ace::Read),
            "the target is untouched"
        );
        grant_aces(&other, &aces, None, Hand::Host).unwrap();
        assert!(!revoke_sids(&judged, &aces, None).unwrap());
        assert!(
            held(&spell(&other), pkg, Ace::Read),
            "the target keeps its ACE"
        );
    }
}

/// The `PunktfunkScripting` task's state, or a seat's own runner's ([`seat::status`]).
pub(super) fn runtime_status() -> RuntimeStatus {
    if seat_runner() {
        return seat::status();
    }
    let missing = |detail: String| RuntimeStatus {
        installed: false,
        enabled: false,
        running: false,
        unit: TASK,
        principal: None,
        detail,
    };
    match crate::windows::sched_task::query(TASK) {
        Ok(Some(task)) => RuntimeStatus {
            installed: true,
            enabled: task.enabled,
            running: task.running,
            unit: TASK,
            principal: task.principal,
            detail: String::new(),
        },
        Ok(None) => missing(
            "reinstall punktfunk with the scripting component to get the plugin runner".into(),
        ),
        Err(e) => {
            // The console polls this; one warning per host start is enough.
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| tracing::warn!(error = %e, "plugin runner task not read"));
            missing(format!("Task Scheduler didn't answer for {TASK}: {e}"))
        }
    }
}

/// The host's word to the runner that the operator turned the sandbox off: `host.env`'s
/// `PUNKTFUNK_PLUGIN_SANDBOX`, which the runner's task never sees.
const SANDBOX_OFF_MARKER: &str = "sandbox-off";

/// Is `PUNKTFUNK_PLUGIN_SANDBOX` off in `host.env`? Read from the marker the host published,
/// so a CLI process reads the host's answer and not its own environment.
pub(super) fn runner_sandbox_off() -> bool {
    pf_paths::config_dir()
        .join(RUNNER_DATA_DIR)
        .join(SANDBOX_OFF_MARKER)
        .exists()
}

/// Write or remove [`SANDBOX_OFF_MARKER`] from this process's environment. The serving host
/// alone calls it: its environment is `host.env`.
pub(super) fn publish_sandbox_override() {
    let off = pf_host_config::env_on("PUNKTFUNK_PLUGIN_SANDBOX") == Some(false);
    let marker = pf_paths::config_dir()
        .join(RUNNER_DATA_DIR)
        .join(SANDBOX_OFF_MARKER);
    let result = if off {
        tracing::warn!("PUNKTFUNK_PLUGIN_SANDBOX=off — plugins run outside their AppContainers");
        std::fs::write(&marker, b"")
    } else {
        match std::fs::remove_file(&marker) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    if let Err(e) = result {
        tracing::warn!(path = %marker.display(), error = %e, "sandbox marker not updated");
    }
}

/// The ACE a placed directory carries.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Ace {
    /// `(RX)`: a declared read, a read grant, or the compiled programs a plugin runs.
    Read,
    /// `(RX,WA)`: code bun loads — its loader opens files with `FILE_WRITE_ATTRIBUTES`.
    Code,
    /// `(M)`: a declared write, a write grant, or the plugin's own state.
    Modify,
    /// `(OI)(CI)(IO)(M)`: Modify on what is made inside this folder, not on the folder itself:
    /// the compile container's rule on the work folder.
    ModifyInside,
    /// `(RX)` on this folder alone: the names in it, none of what they hold. `(RD)` alone
    /// does not open the folder for a listing.
    List,
    /// `(OI)(NP)(RX)`: this folder and the files directly in it, and no folder below. Placed
    /// with no walk; a file made here later inherits it.
    Files,
    /// `(RX)` on a junction or symbolic link itself, never followed: what the runner opens
    /// through on its way to a root. Placed by handle; a link has nothing below it.
    Link,
}

/// How an ACE is placed, which is also how far it reaches.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// icacls, one walk of the tree.
    Tree,
    /// The folder's DACL and each file's, each read and written through one handle.
    Files,
    /// A handle on the link object.
    Link,
}

impl Ace {
    fn of(write: bool, files: bool, link: bool) -> Self {
        match (write, files, link) {
            (_, _, true) => Ace::Link,
            (true, _, false) => Ace::Modify,
            (false, true, false) => Ace::Files,
            (false, false, false) => Ace::Read,
        }
    }

    fn reach(self) -> Reach {
        match self {
            Ace::Read | Ace::Code | Ace::Modify | Ace::ModifyInside | Ace::List => Reach::Tree,
            Ace::Files => Reach::Files,
            Ace::Link => Reach::Link,
        }
    }

    /// The ACE as icacls spells it. A link never reaches icacls, see [`by_reach`].
    fn icacls(self) -> &'static str {
        match self {
            Ace::Read => "(OI)(CI)(RX)",
            Ace::Code => "(OI)(CI)(RX,WA)",
            Ace::Modify => "(OI)(CI)(M)",
            Ace::ModifyInside => "(OI)(CI)(IO)(M)",
            Ace::List | Ace::Link => "(RX)",
            Ace::Files => "(OI)(NP)(RX)",
        }
    }

    /// The access mask icacls writes for [`Ace::icacls`]: `RX` is FILE_GENERIC_READ |
    /// FILE_GENERIC_EXECUTE, `WA` adds FILE_WRITE_ATTRIBUTES, `M` is Modify.
    fn mask(self) -> u32 {
        match self {
            Ace::Read | Ace::List | Ace::Files | Ace::Link => folder_ace::READ_MASK,
            Ace::Code => 0x0012_01A9,
            Ace::Modify | Ace::ModifyInside => 0x0013_01BF,
        }
    }
}

/// What this host placed, by grantee SID: directories with the ACE each carries, and registry
/// keys as `SetNamedSecurityInfoW` spells them. A strip reads this, never a manifest that may
/// have changed since the ACE was placed.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PlacedAces {
    #[serde(default)]
    grantees: std::collections::BTreeMap<String, Placed>,
}

#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Placed {
    #[serde(default)]
    paths: std::collections::BTreeMap<String, Ace>,
    #[serde(default)]
    keys: std::collections::BTreeSet<String>,
}

/// Under `plugin-run`, beside the grants it mirrors.
const RUNNER_ACES_FILE: &str = "runner-aces.json";

static RECHECK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static VERIFY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The `(SID, path)` grants Windows refused this run, or that a placing left unseen on the folder.
/// Neither is walked again before a recheck.
static REFUSED: std::sync::Mutex<std::collections::BTreeSet<(String, String)>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// The next converge checks every folder ACE on the folder itself and places any it lacks, tries
/// a refused folder again, and places every key ACE its key lacks. The service asks at start: it
/// runs as SYSTEM, which may edit a folder like `WindowsApps` that an admin's CLI may not.
pub(super) fn recheck_next() {
    RECHECK.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The next converge checks every folder ACE on the folder itself and places any it lacks: one
/// descriptor read per ACE, cheap enough to run every minute.
pub(super) fn verify_next() {
    VERIFY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Every directory a plugin declared or was granted carries an ACE for the runner's account,
/// read or Modify, and every launcher key it declared a read; what a gone plugin placed, or a
/// key the policy refuses, is stripped. With the sandbox on, the plugin's files capability gets
/// the same plus its code, state and inbox: a container passes only an ACE its account and its
/// capability both hold, so a root in a user profile needs both. An ACE an older host placed
/// for the package SID is in the record and comes off here. A root under the host's own
/// profile is nobody's `~` and gets nothing; a directory that does not exist yet waits for the
/// next start. The record alone can't see an ACE that went from its folder, so [`verify_next`]
/// and [`recheck_next`] read the folders: a plugin without the ACE on its own code can't start.
/// A seat's runner is the seat's account and gets no ACE; a granted folder's ACE there is placed
/// as that account ([`Hand::named`]). A root nobody can vouch for yet
/// ([`access::RunnerRoot::undecided`]) keeps what the record holds and gets nothing new. On a
/// runner that compiles, the runner's account, each plugin and the compile container also get
/// what [`compiled::rights`] gives them, and the compile container gets the plugins' code.
pub(super) fn converge_runner_roots(
    roots: &[access::RunnerRoot],
    home: &std::path::Path,
    manifests: &std::collections::BTreeMap<String, manifest::PluginManifest>,
) -> Result<bool> {
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let sids = user_sids();
    let declared: std::collections::BTreeMap<&String, std::collections::BTreeSet<String>> =
        manifests
            .iter()
            .map(|(id, m)| (id, plugin_keys(id, &m.registry, &sids)))
            .collect();
    let file = pf_paths::config_dir()
        .join(RUNNER_DATA_DIR)
        .join(RUNNER_ACES_FILE);
    let had: PlacedAces = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let empty = Placed::default();
    let had_of = |sid: &str| had.grantees.get(sid).unwrap_or(&empty);
    let mut want = PlacedAces::default();
    // A seat's runner, and one with the sandbox off, compile no plugin (`sdk/src/compile.ts`).
    let compiles = !seat_runner() && !runner_sandbox_off();
    let folders = match compiles {
        true => compiled::folders(&pf_paths::config_dir()),
        false => (None, None),
    };
    if !seat_runner() {
        let sid = LOCAL_SERVICE_SID.trim_start_matches('*').to_string();
        let mut paths = root_aces(roots, &home, had_of(sid.as_str()));
        paths.extend(compiled_aces(Grantee::Runner, compiles, &folders));
        let runner = Placed {
            paths,
            keys: declared.values().flatten().cloned().collect(),
        };
        want.grantees.insert(sid, runner);
    }
    // What this host places itself: a plugin's own folders and what its manifest declares.
    let mut by_host = std::collections::BTreeSet::new();
    if !runner_sandbox_off() {
        let store = access::AccessStore::open(pf_paths::config_dir());
        for (id, m) in manifests {
            let sid = crate::windows::app_container::files_capability_sid(id);
            let mut own = package_dirs(id);
            own.extend(compiled_aces(Grantee::Plugin, compiles, &folders));
            if m.per_account() {
                own.extend(profiles_root());
            }
            by_host.extend(own.keys().cloned());
            let declared_roots = store.declared_roots(m);
            by_host.extend(root_aces(&declared_roots, &home, had_of(sid.as_str())).into_keys());
            let mut paths = root_aces(&store.plugin_roots(id, m), &home, had_of(sid.as_str()));
            paths.extend(own);
            let keys = declared[id].clone();
            want.grantees.insert(sid, Placed { paths, keys });
        }
    }
    if compiles {
        let mut paths = code_dirs();
        paths.extend(compiled_aces(Grantee::Compiler, compiles, &folders));
        let sid = crate::windows::app_container::compile_capability_sid();
        want.grantees.insert(
            sid,
            Placed {
                paths,
                keys: Default::default(),
            },
        );
    }
    let named = Hand::named();
    let hand = |path: &str| match by_host.contains(path) {
        true => Hand::Host,
        false => named,
    };
    let recheck = RECHECK.swap(false, std::sync::atomic::Ordering::Relaxed);
    if recheck {
        REFUSED
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }
    let verify = VERIFY.swap(false, std::sync::atomic::Ordering::Relaxed) || recheck;
    if want == had && !verify {
        return Ok(false);
    }
    let mut placed = had.clone();
    converge_folders(&want, &had, &mut placed, verify, &hand);
    // Stale keys first: an ACE that outlives its plugin is the leak this file exists to close.
    for (sid, old) in &had.grantees {
        let new = want.grantees.get(sid).unwrap_or(&empty);
        for key in old.keys.difference(&new.keys) {
            match crate::windows::registry_ace::revoke(key, sid) {
                Ok(()) => {
                    placed
                        .grantees
                        .entry(sid.clone())
                        .or_default()
                        .keys
                        .remove(key);
                }
                // A signed-out account's hive is unloaded and keeps its ACE: kept on record so
                // the next converge after sign-in takes it, or holds it, as it should.
                Err(e) if crate::windows::registry_ace::is_absent(&e) => {
                    tracing::debug!(%sid, %key, "key ACE waits for its hive")
                }
                Err(e) => {
                    tracing::warn!(%sid, %key, error = %format!("{e:#}"), "key ACE not removed")
                }
            }
        }
    }
    for (sid, new) in &want.grantees {
        let old = had.grantees.get(sid).unwrap_or(&empty);
        let keys: Vec<&String> = if recheck {
            new.keys.iter().collect()
        } else {
            new.keys.difference(&old.keys).collect()
        };
        for key in keys {
            let grant = match crate::windows::registry_ace::holds_read(key, sid) {
                true => Ok(()),
                false => crate::windows::registry_ace::grant_read(key, sid),
            };
            match grant {
                Ok(()) => {
                    placed
                        .grantees
                        .entry(sid.clone())
                        .or_default()
                        .keys
                        .insert(key.clone());
                }
                // Not recorded either way, so the next converge tries a key that appeared since.
                Err(e) if crate::windows::registry_ace::is_absent(&e) => {
                    tracing::debug!(%sid, %key, "key ACE waits for its key")
                }
                Err(e) => {
                    tracing::warn!(%sid, %key, error = %format!("{e:#}"), "key ACE not placed")
                }
            }
        }
    }
    placed
        .grantees
        .retain(|_, p| !p.paths.is_empty() || !p.keys.is_empty());
    if placed == had {
        return Ok(false);
    }
    pf_paths::replace_file(&file, serde_json::to_string_pretty(&placed)?.as_bytes())
        .with_context(|| format!("replace {}", file.display()))?;
    Ok(true)
}

/// Move every folder ACE in `placed` from `had` to `want`, one walk per folder and verb: an
/// inheritable ACE makes Windows rewrite every file below, so a folder's SIDs share the walk.
/// What a grant or revoke already did is recorded without one. With `verify`, a recorded ACE
/// counts only if the folder's own DACL still carries it. `hand` names who places a folder's ACEs;
/// this host removes them. A recorded path that resolves elsewhere now is neither placed nor
/// stripped there.
fn converge_folders(
    want: &PlacedAces,
    had: &PlacedAces,
    placed: &mut PlacedAces,
    verify: bool,
    hand: &dyn Fn(&str) -> Hand,
) {
    let paths = |p: &PlacedAces| -> Aces<Ace> {
        p.grantees
            .iter()
            .map(|(sid, g)| (sid.clone(), g.paths.clone()))
            .collect()
    };
    let (want_paths, had_paths) = (paths(want), paths(had));
    let noted = std::mem::take(&mut *NOTED.lock().unwrap_or_else(|poison| poison.into_inner()));
    let noted_ace = |sid: &str, path: &str| {
        noted
            .iter()
            .find(|n| n.sid == sid && n.path == path)
            .map(|n| n.ace)
    };
    let plan = ace_plan::plan(
        &want_paths,
        &had_paths,
        |sid, path, ace| {
            if noted_ace(sid, path) == Some(Some(ace)) {
                return true;
            }
            let same = had_paths.get(sid).and_then(|p| p.get(path)) == Some(&ace);
            same && (!verify || held(path, sid, ace))
        },
        |sid, path| noted_ace(sid, path) == Some(None),
    );
    // A note this pass had no use for may belong to a grant whose record lands after it.
    let used = |n: &Noted| match n.ace {
        Some(ace) => plan
            .kept
            .iter()
            .any(|(s, p, a)| *s == n.sid && *p == n.path && *a == ace),
        None => plan
            .dropped
            .iter()
            .any(|(s, p)| *s == n.sid && *p == n.path),
    };
    let left: Vec<Noted> = noted
        .into_iter()
        .filter(|n| !used(n) && n.at.elapsed() < NOTE_TTL)
        .collect();
    NOTED
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .extend(left);

    for (sid, path, ace) in &plan.kept {
        record(placed, sid, path, Some(*ace));
    }
    for (sid, path) in &plan.dropped {
        record(placed, sid, path, None);
    }
    let had_ace = |sid: &str, path: &str| had_paths.get(sid).and_then(|p| p.get(path)).copied();
    let mut refused = REFUSED.lock().unwrap_or_else(|poison| poison.into_inner());
    for step in plan.steps {
        let dir = std::path::Path::new(&step.path);
        let was = |sid: &String| had_ace(sid, &step.path).map(|ace| (sid.clone(), ace));
        // A folder's own files, a link and a tree are different ACEs: a change of kind undoes
        // the old.
        let changed = step
            .place
            .iter()
            .filter_map(|(sid, ace)| was(sid).filter(|(_, old)| old.reach() != ace.reach()));
        let gone: Vec<(String, Ace)> = step.remove.iter().filter_map(was).chain(changed).collect();
        if !gone.is_empty() {
            CONVERGE_WALKED.with(|w| w.set(true));
            // A folder that resolves elsewhere now leaves the record too: the folder that held
            // the ACE has moved, and the one at its name gets nothing stripped.
            match revoke_sids(dir, &gone, None) {
                Ok(_) => {
                    for (sid, _) in &gone {
                        record(placed, sid, &step.path, None);
                    }
                }
                Err(e) => tracing::warn!(path = %step.path, error = %e, "runner ACE not removed"),
            }
        }
        // A folder Windows won't let the service re-ACL stays wanted and unplaced, so every
        // pass comes back here: one try and one line per run, more only on a recheck.
        let place: Vec<(String, Ace)> = step
            .place
            .into_iter()
            .filter(|(sid, _)| !refused.contains(&(sid.clone(), step.path.clone())))
            .collect();
        if place.is_empty() {
            continue;
        }
        CONVERGE_WALKED.with(|w| w.set(true));
        match grant_aces(dir, &place, None, hand(&step.path)) {
            Ok(()) => {
                for (sid, ace) in &place {
                    let key = (sid.clone(), step.path.clone());
                    // Unseen after placing, it would walk this tree on every minute's verify.
                    if verify && !held(&step.path, sid, *ace) {
                        refused.insert(key);
                    } else {
                        refused.remove(&key);
                    }
                    if had_paths.get(sid).and_then(|p| p.get(&step.path)) == Some(ace) {
                        tracing::warn!(%sid, path = %step.path, "runner ACE had gone, placed again");
                    }
                    record(placed, sid, &step.path, Some(*ace));
                }
            }
            Err(e) => {
                let mut fresh = false;
                for (sid, _) in &place {
                    fresh |= refused.insert((sid.clone(), step.path.clone()));
                }
                if fresh {
                    tracing::warn!(path = %step.path, error = %e, "runner ACE not placed");
                }
            }
        }
    }
}

fn record(placed: &mut PlacedAces, sid: &str, path: &str, ace: Option<Ace>) {
    let paths = &mut placed.grantees.entry(sid.to_string()).or_default().paths;
    match ace {
        Some(ace) => {
            paths.insert(path.to_string(), ace);
        }
        None => {
            paths.remove(path);
        }
    }
}

/// The roots that get an ACE: existing directories outside the host's own profile. A root
/// nobody can vouch for yet stays only where `had`, the grantee's record, already holds it.
fn root_aces(
    roots: &[access::RunnerRoot],
    home: &std::path::Path,
    had: &Placed,
) -> std::collections::BTreeMap<String, Ace> {
    roots
        .iter()
        .filter(|r| !r.path.starts_with(home) && r.path.is_dir())
        .map(|r| (r.path.to_string_lossy().into_owned(), r))
        .filter(|(path, r)| !r.undecided || had.paths.contains_key(path))
        .map(|(path, r)| (path, Ace::of(r.write, r.files, r.link)))
        .collect()
}

/// The code a plugin's container and the compile container load: the runtime, the runner bundle
/// and the plugin tree. Each folder is keyed by its real path where that is another spelling
/// (a config dir behind a junction): the ACE lands only where a folder's final path is its key.
fn code_dirs() -> std::collections::BTreeMap<String, Ace> {
    let bun = runner_command()
        .ok()
        .and_then(|(bun, _)| bun.parent().map(Into::into));
    [
        bun,
        runner_bundle_dir(),
        Some(pf_paths::config_dir().join("plugins")),
    ]
    .into_iter()
    .flatten()
    .filter(|d| d.is_dir())
    .map(|d| {
        (
            crate::hostsys::files::real(&d)
                .to_string_lossy()
                .into_owned(),
            Ace::Code,
        )
    })
    .collect()
}

/// What a plugin's container needs beyond its roots: its code ([`code_dirs`]), its own state, and
/// its inbox when it has one. A state folder that is a link gets nothing: the runner's account
/// may write in `plugin-state`, and icacls would follow the link.
fn package_dirs(id: &str) -> std::collections::BTreeMap<String, Ace> {
    use crate::hostsys::files::real;
    let cfg = pf_paths::config_dir();
    let mut dirs = code_dirs();
    let state = cfg.join("plugin-state").join(id);
    let link = std::fs::symlink_metadata(&state).is_ok_and(|m| m.file_type().is_symlink());
    if !link && (state.is_dir() || std::fs::create_dir_all(&state).is_ok()) {
        dirs.insert(real(&state).to_string_lossy().into_owned(), Ace::Modify);
    }
    let inbox = cfg.join("ingest").join(id);
    if inbox.is_dir() {
        dirs.insert(real(&inbox).to_string_lossy().into_owned(), Ace::Read);
    }
    dirs
}

/// The ACEs `who` holds on the compiled-plugin folders that exist ([`compiled::rights`]).
fn compiled_aces(
    who: Grantee,
    compiles: bool,
    folders: &(Option<std::path::PathBuf>, Option<std::path::PathBuf>),
) -> std::collections::BTreeMap<String, Ace> {
    let (program, work) = compiled::rights(who, compiles);
    [(&folders.0, program), (&folders.1, work)]
        .into_iter()
        .filter_map(|(dir, right)| {
            let ace = match right? {
                Right::Run => Ace::Read,
                Right::Modify => Ace::Modify,
                Right::ModifyInside => Ace::ModifyInside,
            };
            Some((dir.as_ref()?.to_string_lossy().into_owned(), ace))
        })
        .collect()
}

/// `%SystemDrive%\Users`, list only: a per-account source finds each profile's folder there
/// and asks for the one it reads, as the runner's account can outside the container
/// (Windows 11 26200). Keyed by its real path where that is another spelling.
fn profiles_root() -> Option<(String, Ace)> {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let users = std::path::PathBuf::from(format!(r"{drive}\Users"));
    users.is_dir().then(|| {
        let users = crate::hostsys::files::real(&users);
        (users.to_string_lossy().into_owned(), Ace::List)
    })
}

/// The keys plugin `id` declared, named in every loaded hive of `sids`. A key the policy refuses
/// gets no ACE and one warning per run of this host.
fn plugin_keys(
    id: &str,
    declared: &[String],
    sids: &[String],
) -> std::collections::BTreeSet<String> {
    static WARNED: std::sync::Mutex<std::collections::BTreeSet<(String, String)>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut keys = std::collections::BTreeSet::new();
    for key in declared {
        match super::registry_keys::named_keys_for(key, sids) {
            Some(named) => keys.extend(named),
            None => {
                let first = WARNED
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .insert((id.to_string(), key.clone()));
                if first {
                    tracing::warn!(
                        plugin = %id,
                        %key,
                        cause = "not a launcher's key under Software",
                        "plugin registry key not granted"
                    );
                }
            }
        }
    }
    keys
}

/// The loaded hives of real accounts: local and domain (`S-1-5-21-…`) and Entra ID
/// (`S-1-12-1-…`). Service and `_Classes` hives hold no launcher state. A seat's plugins read
/// its own account's hive alone.
fn user_sids() -> Vec<String> {
    use winreg::{enums::HKEY_USERS, RegKey};
    if seat_runner() {
        return seat::account_sid().into_iter().collect();
    }
    RegKey::predef(HKEY_USERS)
        .enum_keys()
        .flatten()
        .filter(|s| s.starts_with("S-1-5-21-") || s.starts_with("S-1-12-1-"))
        .filter(|s| !s.ends_with("_Classes"))
        .collect()
}

/// Stop then start: Task Scheduler has no restart, and a start on a running task keeps its one
/// instance. A seat's runner restarts as [`seat::restart`] does.
pub(super) fn restart_runtime() -> Result<()> {
    if seat_runner() {
        return seat::restart();
    }
    let _ = crate::windows::sched_task::stop(TASK);
    crate::windows::sched_task::start(TASK).context(format!("restart {TASK}"))
}
