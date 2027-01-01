//! A Windows seat's Steam client. It is copied from the box's install into the seat's profile
//! the first time the seat's session is up. [`crate::steam`] says why a seat needs a copy.
//!
//! Every usual way of opening Steam on a seat starts that copy:
//!
//! - The box's shared Desktop and Start menu shortcuts go through `punktfunk-tray --steam`,
//!   which reads the seat's `SeatSteam` registry key.
//! - The seat's `steam://` handler and its autostart line name the copy.
//!
//! The seat can read those keys but can't change them. A start of the box's `steam.exe` itself,
//! from a shortcut of the account's own or another program, is turned into one of the copy by
//! [`super::steam_sessions`], which also lets the copies run beside the box's Steam.

use crate::ipc::Diagnostic;
use crate::model::SeatId;
use crate::persistence::{default_root, SecretRoot};
use crate::steam;
use crate::steam::shortcuts;
use crate::steam::unshared::{self, Record, Skipped, Unshared};
use crate::windows::accounts;
use crate::windows::enable::run;
use crate::windows::util::{io_error, wide, with_privilege, WinResult};
use pf_paths_win::SecurityAttributes;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::core::{Interface as _, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{ImpersonateLoggedOnUser, RevertToSelf};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegLoadKeyW, RegUnLoadKeyW, HKEY, HKEY_USERS as RAW_HKEY_USERS,
    KEY_ALL_ACCESS as RAW_ALL, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::RemoteDesktop::WTSQueryUserToken;
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_PublicDesktop, IShellLinkW, SHGetKnownFolderPath, ShellLink,
    KF_FLAG_DEFAULT,
};
use winreg::enums::KEY_WOW64_64KEY;
use winreg::enums::{HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_ALL_ACCESS, KEY_READ, KEY_SET_VALUE};
use winreg::RegKey;

/// Marks the `steam://` handler this module wrote, under the seat's classes key.
const HANDLER_MARKER: &str = "PunktfunkSeat";
/// The seat's copy for `punktfunk-tray --steam`, under the seat's own hive.
const SEAT_STEAM_KEY: &str = r"Software\Punktfunk\SeatSteam";
/// The Seats key value keeping what the box's shared Steam shortcuts pointed at.
const KEPT_LINKS: &str = "SteamLinks";
const TRAY_EXE: &str = "punktfunk-tray.exe";

/// Accounts a copy is running for, so a seat restarting mid-copy doesn't start a second.
static COPYING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// The box's install, where the console host's launches find it.
pub(super) fn box_install() -> Option<PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join("Steam"))
        .find(|dir| dir.join("steam.exe").is_file())
}

/// Where Steam registers its install machine-wide, as `InstallPath`.
const REGISTRATIONS: [&str; 2] = [r"SOFTWARE\WOW6432Node\Valve\Steam", r"SOFTWARE\Valve\Steam"];

/// The Steam registered machine-wide, when that isn't a seat's copy: a seat's copy rewrites
/// `InstallPath` to itself whenever it runs. Only for telling the operator where Steam is.
/// Users can write that key, so a value off a local disk is dropped before any filesystem call.
/// The rule reads only the text: a link on a local disk that leads to a share is still followed.
pub(super) fn registered_install() -> Option<PathBuf> {
    REGISTRATIONS
        .into_iter()
        .filter_map(|key| {
            RegKey::predef(HKEY_LOCAL_MACHINE)
                .open_subkey_with_flags(key, KEY_READ | KEY_WOW64_64KEY)
                .and_then(|key| key.get_value::<String, _>("InstallPath"))
                .ok()
        })
        .map(PathBuf::from)
        .filter(|dir| pf_paths::on_local_disk(dir) && dir.join("steam.exe").is_file())
        .find(|dir| !seat_copy(dir))
}

/// Put the machine-wide registration back on the box's Steam where it names a seat's copy.
/// The box's Steam and other software find Steam by it. A copy writes the entry at its start and
/// doesn't read it again.
pub(super) fn restore_registration() {
    let Some(install) = box_install() else {
        return;
    };
    let install = install.to_string_lossy().into_owned();
    for name in REGISTRATIONS {
        let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(name, KEY_READ | KEY_SET_VALUE | KEY_WOW64_64KEY)
        else {
            continue;
        };
        let registered = key.get_value::<String, _>("InstallPath");
        if !registered.is_ok_and(|dir| seat_copy(Path::new(&dir))) {
            continue;
        }
        match key.set_value("InstallPath", &install) {
            Ok(()) => tracing::debug!(key = name, %install, "steam registration back on the box"),
            Err(error) => tracing::warn!(key = name, %error, "steam registration not restored"),
        }
    }
}

/// `<profiles>\<account>\Steam`: a Steam under a Windows profile, as every seat's copy is.
fn seat_copy(dir: &Path) -> bool {
    let profiles = std::env::var_os("SystemDrive")
        .map(|drive| PathBuf::from(format!(r"{}\Users", drive.to_string_lossy())))
        .unwrap_or_else(|| PathBuf::from(r"C:\Users"));
    dir.parent()
        .and_then(Path::parent)
        .is_some_and(|grand| eq_path(grand, &profiles))
}

fn eq_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

/// `<profile>\Steam\steam.exe`, the seat's copy whether or not it is made yet. `None` while the
/// account has no profile, which Windows makes at its first logon.
pub(super) fn seat_exe(account: &str) -> Option<PathBuf> {
    profile_dir(&accounts::sid_string(account)?)
        .map(|profile| profile.join("Steam").join("steam.exe"))
}

/// The profile folder of the account `sid` names, from its `ProfileList` entry. `None` while it
/// has none, which Windows makes at its first logon.
pub(super) fn profile_dir(sid: &str) -> Option<PathBuf> {
    let profile: String = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"),
            KEY_READ | KEY_WOW64_64KEY,
        )
        .ok()?
        .get_value("ProfileImagePath")
        .ok()?;
    // A local account's profile path is literal; an unexpanded one is not ours to guess.
    let profile = PathBuf::from(profile);
    (profile.is_absolute() && !profile.as_os_str().to_string_lossy().contains('%'))
        .then_some(profile)
}

/// Undoes what [`ensure_launchers`] wrote for `sid`, a person's account a seat gives back: the
/// `SeatSteam` key, the `steam://` handler marked as ours, and an autostart line that names the
/// seat's copy. Steam writes its own line again at its next start with the setting on. An
/// account that never signed in has nothing to undo. Logs, never fails, on a hive that won't load.
pub(super) fn unwire(sid: &str) {
    let Some(profile) = profile_dir(sid) else {
        return;
    };
    let rid = sid.rsplit('-').next().unwrap_or(sid);
    let copy = format!("\"{}\"", profile.join(r"Steam\steam.exe").display()).to_ascii_lowercase();
    let user = |hive: &RegKey| {
        delete_tree(hive, SEAT_STEAM_KEY);
        let run = hive.open_subkey_with_flags(RUN_KEY, KEY_READ | KEY_SET_VALUE);
        if let Ok(run) = run
            && run
                .get_value::<String, _>("Steam")
                .is_ok_and(|line| line.to_ascii_lowercase().starts_with(&copy))
            && let Err(error) = run.delete_value("Steam")
        {
            tracing::warn!(sid, %error, "seat steam autostart not removed");
        }
    };
    let classes = |hive: &RegKey| {
        let ours = hive
            .open_subkey("steam")
            .is_ok_and(|key| key.get_value::<u32, _>(HANDLER_MARKER).ok() == Some(1));
        if ours {
            delete_tree(hive, "steam");
        }
    };
    let edited = with_privilege("SeBackupPrivilege", || {
        with_privilege("SeRestorePrivilege", || {
            let mount = format!("pf-release-{rid}");
            edit_hive(sid, &mount, &profile.join("NTUSER.DAT"), user);
            edit_hive(
                &format!("{sid}_Classes"),
                &format!("{mount}_Classes"),
                &profile.join(r"AppData\Local\Microsoft\Windows\UsrClass.dat"),
                classes,
            );
        })
    });
    if let Err(error) = edited.and_then(|inner| inner) {
        tracing::warn!(sid, %error, "seat steam launchers not undone");
    }
}

/// The autostart key under a user's hive.
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// How long a hive gets to unload after its account's logoff before [`edit_hive`] gives up.
const HIVE_WAIT: Duration = Duration::from_secs(5);

/// `edit` on the hive at `HKU\<loaded>`, which a session of its account holds, or else on `file`
/// loaded at `HKU\<mount>` for the edit. A hive still unloading after a logoff can't load yet,
/// so the load retries for [`HIVE_WAIT`]. Needs SeBackupPrivilege and SeRestorePrivilege on.
fn edit_hive(loaded: &str, mount: &str, file: &Path, edit: impl Fn(&RegKey)) {
    if !file.is_file() {
        return;
    }
    let users = RegKey::predef(HKEY_USERS);
    // A mount a crashed release left would keep the account's own sign-in off its hive.
    let _ = unload_hive(mount);
    let give_up = Instant::now() + HIVE_WAIT;
    loop {
        if let Ok(hive) = users.open_subkey_with_flags(loaded, KEY_ALL_ACCESS) {
            edit(&hive);
            return;
        }
        match load_hive(mount, file) {
            Ok(()) => {
                if let Ok(hive) = users.open_subkey_with_flags(mount, KEY_ALL_ACCESS) {
                    edit(&hive);
                }
                if let Err(error) = unload_hive(mount) {
                    tracing::warn!(mount, %error, "released account's hive not unloaded");
                }
                return;
            }
            Err(error) if Instant::now() >= give_up => {
                tracing::warn!(file = %file.display(), %error, "released account's hive not loaded");
                return;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

fn load_hive(mount: &str, file: &Path) -> std::io::Result<()> {
    // SAFETY: both strings are owned HSTRINGs that outlive the call.
    unsafe {
        RegLoadKeyW(
            RAW_HKEY_USERS,
            &HSTRING::from(mount),
            &HSTRING::from(file.as_os_str()),
        )
    }
    .ok()
    .map_err(std::io::Error::other)
}

fn unload_hive(mount: &str) -> std::io::Result<()> {
    // SAFETY: `mount` is an owned HSTRING that outlives the call.
    unsafe { RegUnLoadKeyW(RAW_HKEY_USERS, &HSTRING::from(mount)) }
        .ok()
        .map_err(std::io::Error::other)
}

/// Deletes `path` under `hive` with its subkeys. One already gone is done.
fn delete_tree(hive: &RegKey, path: &str) {
    match hive.delete_subkey_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(path, %error, "seat steam key not removed");
        }
        _ => {}
    }
}

/// The copy for `account`, signed in to `session`, when the box has Steam and the seat has none
/// yet, then its library list and its launchers, and with `share` the owner's shortcuts
/// ([`share_shortcuts`]), or a blocked start in the record when the box has no Steam. The seat's
/// files are probed, read and written as that user: the profile is theirs, and SYSTEM opening a
/// path in a folder its user controls could be steered elsewhere through a junction. A copy whose
/// probe fails counts as not made yet.
pub(super) fn ensure_copy(session: u32, account: &str, seat_id: &str, share: bool) {
    let (Some(src), Some(exe)) = (box_install(), seat_exe(account)) else {
        if share {
            let _turn = SEAT_FILE_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            put_record(&pf_paths::config_dir(), seat_id, &Record::blocked());
        }
        return;
    };
    let Some(dst) = exe.parent().map(Path::to_path_buf) else {
        return;
    };
    // `as_user` needs a thread of its own; this one goes on to start processes as SYSTEM.
    let copied = std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("seat-steam-probe".into())
            .spawn_scoped(s, || as_user(session, |_| exe.is_file()).unwrap_or(false))
            .is_ok_and(|probe| probe.join().unwrap_or(false))
    });
    if copied {
        ensure_launchers(account, session, &exe);
    }
    if !claim(account) {
        return;
    }
    let owned = account.to_owned();
    let seat_id = seat_id.to_owned();
    let spawned = std::thread::Builder::new()
        .name("seat-steam-copy".into())
        .spawn(move || {
            if share {
                share_shortcuts(session, &src, &dst, &seat_id);
            }
            match as_user(session, |_| prepare(&src, &dst)) {
                Ok(Ok(())) if copied => {}
                Ok(Ok(())) => {
                    tracing::info!(account = %owned, dst = %dst.display(), "seat steam copied");
                    ensure_launchers(&owned, session, &exe);
                }
                Ok(Err(error)) => {
                    tracing::warn!(account = %owned, %error, "seat steam setup did not complete")
                }
                Err(error) => {
                    tracing::warn!(account = %owned, %error, "seat steam setup did not complete")
                }
            }
            release(&owned);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "seat steam setup did not start");
        release(account);
    }
}

/// Points every usual start of Steam on the seat at the seat's copy, `exe`, then starts what waited
/// for it. In order: the seat's `SeatSteam` key, which the box's shared shortcuts read through
/// the tray, then the seat's autostart line, then the seat's `steam://` handler. The handler is
/// written on a thread of its own: its classes hive loads a moment after logon.
fn ensure_launchers(account: &str, session: u32, exe: &Path) {
    let Some(sid) = accounts::sid_string(account) else {
        tracing::warn!(account, "seat account has no SID; steam launchers skipped");
        return;
    };
    let exe = exe.to_string_lossy().into_owned();
    if let Err(error) = seat_steam_key(&sid, &exe) {
        tracing::warn!(account, %error, "seat steam key not written");
    }
    if let Err(error) = autostart(&sid, &exe) {
        tracing::warn!(account, %error, "seat steam autostart not rewritten");
    }
    super::steam_sessions::copy_ready(session);
    let owned = account.to_owned();
    let spawned = std::thread::Builder::new()
        .name("seat-steam-url".into())
        .spawn(move || {
            if let Err(error) = url_handler(&sid, &exe) {
                tracing::warn!(account = %owned, %error, "seat steam:// handler not written");
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "seat steam:// handler did not start");
    }
}

/// The copy that `sid`'s launchers name. `None` until it is made, and once it is deleted.
pub(super) fn wired_copy(sid: &str) -> Option<PathBuf> {
    RegKey::predef(HKEY_USERS)
        .open_subkey_with_flags(format!(r"{sid}\{SEAT_STEAM_KEY}"), KEY_READ)
        .and_then(|key| key.get_value::<String, _>("Exe"))
        .ok()
        .map(PathBuf::from)
        .filter(|exe| exe.is_file())
}

/// `HKU\<sid>\Software\Punktfunk\SeatSteam`: the copy, which `punktfunk-tray --steam` starts when
/// the seat opens one of the box's Steam shortcuts.
fn seat_steam_key(sid: &str, exe: &str) -> std::io::Result<()> {
    let users = RegKey::predef(HKEY_USERS);
    let path = format!(r"{sid}\{SEAT_STEAM_KEY}");
    if wired_copy(sid).as_deref() == Some(Path::new(exe)) {
        return Ok(());
    }
    match users.delete_subkey_all(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    users.create_subkey(format!(r"{sid}\Software\Punktfunk"))?;
    create_read_only_key(&path, sid)?;
    let key = users.open_subkey_with_flags(&path, KEY_ALL_ACCESS)?;
    key.set_value("Exe", &exe)
}

/// How long [`url_handler`] waits for the seat's classes hive to load after its logon.
const CLASSES_WAIT: Duration = Duration::from_secs(30);

/// `steam://` for the seat, in its classes hive: the seat's copy. The key is SYSTEM's and only
/// readable to the seat. Rewritten only when the command differs.
fn url_handler(sid: &str, exe: &str) -> std::io::Result<()> {
    let users = RegKey::predef(HKEY_USERS);
    let classes = format!("{sid}_Classes");
    let deadline = Instant::now() + CLASSES_WAIT;
    while users.open_subkey_with_flags(&classes, KEY_READ).is_err() {
        if Instant::now() >= deadline {
            return Err(std::io::Error::other("the seat's classes hive didn't load"));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let path = format!(r"{classes}\steam");
    let command = steam::seat_command(exe, r#"-- "%1""#);
    let current = users
        .open_subkey_with_flags(&path, KEY_READ)
        .ok()
        .filter(|key| key.get_value::<u32, _>(HANDLER_MARKER).ok() == Some(1))
        .and_then(|key| key.open_subkey(r"Shell\Open\Command").ok())
        .and_then(|key| key.get_value::<String, _>("").ok());
    if current.as_deref() == Some(command.as_str()) {
        return Ok(());
    }
    match users.delete_subkey_all(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    create_read_only_key(&path, sid)?;
    let key = users.open_subkey_with_flags(&path, KEY_ALL_ACCESS)?;
    key.set_value("", &"URL:steam protocol")?;
    key.set_value("URL Protocol", &"")?;
    key.set_value(HANDLER_MARKER, &1_u32)?;
    let (icon, _) = key.create_subkey("DefaultIcon")?;
    icon.set_value("", &format!("\"{exe}\",0"))?;
    let (open, _) = key.create_subkey(r"Shell\Open\Command")?;
    open.set_value("", &command)
}

/// `HKEY_USERS\<path>`, made by SYSTEM with a protected DACL its subkeys inherit: SYSTEM and
/// Administrators may change it, the user and packaged apps may only read it.
fn create_read_only_key(path: &str, sid: &str) -> std::io::Result<()> {
    let attributes = SecurityAttributes::new(&format!(
        "D:P(A;OICI;KA;;;SY)(A;OICI;KA;;;BA)(A;OICI;KR;;;{sid})(A;OICI;KR;;;AC)"
    ))
    .map_err(std::io::Error::other)?;
    let path = wide(path, "registry path").map_err(|error| std::io::Error::other(error.message))?;
    let mut key = HKEY::default();
    // SAFETY: `path` is NUL-terminated, `attributes` outlives the call, and
    // `key` is a live out-parameter.
    let created = unsafe {
        RegCreateKeyExW(
            RAW_HKEY_USERS,
            PCWSTR(path.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            RAW_ALL,
            Some(attributes.as_ptr()),
            &mut key,
            None,
        )
    };
    created.ok().map_err(std::io::Error::other)?;
    // SAFETY: the create succeeded, so `key` is an open handle this frame alone owns.
    let _ = unsafe { RegCloseKey(key) };
    Ok(())
}

/// Steam's `Run` entry for the seat, when it has one, starting the copy.
fn autostart(sid: &str, exe: &str) -> std::io::Result<()> {
    let run = match RegKey::predef(HKEY_USERS).open_subkey_with_flags(
        format!(r"{sid}\Software\Microsoft\Windows\CurrentVersion\Run"),
        KEY_READ | KEY_SET_VALUE,
    ) {
        Ok(run) => run,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let Ok(line) = run.get_value::<String, _>("Steam") else {
        return Ok(());
    };
    let fixed = steam::autostart_line(&line, exe);
    if fixed == line {
        return Ok(());
    }
    run.set_value("Steam", &fixed)
}

/// A known folder of SYSTEM's, such as the public Desktop.
fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: `id` is a live known-folder GUID; the path is CoTaskMem the shell hands us, copied
    // out and freed once.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text.map(PathBuf::from)
    }
}

/// The box's Steam shortcuts every user sees: the public Desktop's and the shared Start menu's.
fn box_shortcuts() -> Vec<PathBuf> {
    [
        known_folder(&FOLDERID_PublicDesktop).map(|dir| dir.join("Steam.lnk")),
        known_folder(&FOLDERID_CommonPrograms).map(|dir| dir.join(r"Steam\Steam.lnk")),
    ]
    .into_iter()
    .flatten()
    .filter(|path| path.is_file())
    .collect()
}

/// One shortcut's target, arguments, working folder and icon.
struct Link {
    target: String,
    args: String,
    dir: String,
    icon: (String, i32),
}

/// Point the box's shared Steam shortcuts at `punktfunk-tray --steam <their steam.exe>`, which
/// starts a seat's own copy on a seat and the box's Steam everywhere else. What each pointed at
/// is kept under the Seats key for [`unwrap_box_shortcuts`]. `temp` is a SYSTEM-only folder.
pub(super) fn wrap_box_shortcuts(host_path: &Path, temp: &Path) {
    let tray = host_path.with_file_name(TRAY_EXE);
    if !tray.is_file() {
        return;
    }
    let tray = tray.to_string_lossy().into_owned();
    with_com(|| {
        let mut kept = kept_links();
        for path in box_shortcuts() {
            let Some(link) = read_link(&path) else {
                continue;
            };
            if link.target.eq_ignore_ascii_case(&tray) {
                continue;
            }
            let wrapped = Link {
                args: format!("--steam \"{}\" {}", link.target, link.args)
                    .trim_end()
                    .to_owned(),
                target: tray.clone(),
                dir: link.dir.clone(),
                icon: if link.icon.0.is_empty() {
                    (link.target.clone(), 0)
                } else {
                    link.icon.clone()
                },
            };
            let path_text = path.to_string_lossy().into_owned();
            kept.retain(|(kept_path, _)| kept_path != &path_text);
            kept.push((path_text, link));
            if let Err(error) = keep_links(&kept).and_then(|()| replace_link(&path, &wrapped, temp))
            {
                tracing::warn!(path = %path.display(), %error, "box steam shortcut not rewired");
            }
        }
    });
}

/// Put the box's shared Steam shortcuts back as [`wrap_box_shortcuts`] found them. `Err` while
/// one still points at the tray: the Seats key holds the only record of them. A box that kept
/// none has nothing to restore and needs no staging folder.
pub(super) fn unwrap_box_shortcuts() -> std::io::Result<()> {
    let kept = kept_links();
    if kept.is_empty() {
        return Ok(());
    }
    let temp = SecretRoot::open(default_root())?.open_child_dir("temp")?;
    let mut restored = Ok(());
    with_com(|| {
        for (path, link) in kept {
            let path = PathBuf::from(path);
            let wrapped = read_link(&path).is_some_and(|now| now.target.ends_with(TRAY_EXE));
            if wrapped && let Err(error) = replace_link(&path, &link, temp.path()) {
                tracing::warn!(path = %path.display(), %error, "box steam shortcut not restored");
                restored = Err(error);
            }
        }
    });
    restored
}

/// The shortcuts the Seats key keeps, `path\ttarget\targs\tdir\ticon\tindex` per line.
fn kept_links() -> Vec<(String, Link)> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(super::backend::SEATS_KEY, KEY_READ | KEY_WOW64_64KEY)
        .and_then(|key| key.get_value::<String, _>(KEPT_LINKS))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut f = line.split('\t');
            let (path, target, args, dir, icon) =
                (f.next()?, f.next()?, f.next()?, f.next()?, f.next()?);
            let index = f.next()?.parse().ok()?;
            let link = Link {
                target: target.into(),
                args: args.into(),
                dir: dir.into(),
                icon: (icon.into(), index),
            };
            Some((path.to_owned(), link))
        })
        .collect()
}

fn keep_links(kept: &[(String, Link)]) -> std::io::Result<()> {
    let text = kept
        .iter()
        .map(|(path, l)| {
            format!(
                "{path}\t{}\t{}\t{}\t{}\t{}",
                l.target, l.args, l.dir, l.icon.0, l.icon.1
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(super::backend::SEATS_KEY, KEY_SET_VALUE | KEY_WOW64_64KEY)?
        .set_value(KEPT_LINKS, &text)
}

fn with_com(work: impl FnOnce()) {
    // SAFETY: COM is initialized for this thread and uninitialized below when this call did it;
    // every interface the work holds is released before that.
    let inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    work();
    if inited {
        // SAFETY: balances the successful CoInitializeEx above on this thread.
        unsafe { CoUninitialize() };
    }
}

fn read_link(path: &Path) -> Option<Link> {
    // SAFETY: COM is initialized on this thread; each buffer is a stack array whose length the
    // call is given, and the strings are copied out before it goes.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>()
            .ok()?
            .Load(&HSTRING::from(path.as_os_str()), STGM_READ)
            .ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let target = text(&buf);
        link.GetArguments(&mut buf).ok()?;
        let args = text(&buf);
        link.GetWorkingDirectory(&mut buf).ok()?;
        let dir = text(&buf);
        let mut index = 0;
        link.GetIconLocation(&mut buf, &mut index).ok()?;
        Some(Link {
            target,
            args,
            dir,
            icon: (text(&buf), index),
        })
    }
}

fn text(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Write `link` beside the seats' secrets, then move it over `path` and take the folder's ACL:
/// a move replaces the directory entry, so a hard link a user planted there points nowhere.
fn replace_link(path: &Path, link: &Link, temp: &Path) -> std::io::Result<()> {
    let staged = temp.join("steam.lnk");
    // SAFETY: COM is initialized on this thread; every argument is an owned HSTRING that lives
    // across its call.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell.SetPath(&HSTRING::from(link.target.as_str()))?;
        shell.SetArguments(&HSTRING::from(link.args.as_str()))?;
        shell.SetWorkingDirectory(&HSTRING::from(link.dir.as_str()))?;
        shell.SetIconLocation(&HSTRING::from(link.icon.0.as_str()), link.icon.1)?;
        shell
            .cast::<IPersistFile>()?
            .Save(&HSTRING::from(staged.as_os_str()), true)?;
    }
    std::fs::rename(&staged, path)?;
    match run("icacls.exe", &[&path.to_string_lossy(), "/reset", "/Q"]) {
        Some(0) => Ok(()),
        code => Err(std::io::Error::other(format!(
            "icacls /reset exited {code:?}"
        ))),
    }
}

fn claim(account: &str) -> bool {
    COPYING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashSet::new)
        .insert(account.to_owned())
}

fn release(account: &str) {
    if let Some(set) = COPYING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        set.remove(account);
    }
}

/// The token of the user signed in to `session`. For SYSTEM alone.
pub(super) fn user_token(session: u32) -> WinResult<OwnedHandle> {
    let mut token = HANDLE::default();
    // SAFETY: `session` is a plain id and `token` a live out-param; SYSTEM holds SE_TCB.
    unsafe { WTSQueryUserToken(session, &mut token) }
        .map_err(|error| io_error("seat_user", "WTSQueryUserToken failed", error))?;
    // SAFETY: the query succeeded, so this frame alone owns the fresh token handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(token.0) })
}

/// `work` on this thread as the user signed in to `session`, given that user's token. Call it
/// only on a thread of its own: a failed revert leaves the thread impersonating.
fn as_user<T>(session: u32, work: impl FnOnce(HANDLE) -> T) -> WinResult<T> {
    let token = user_token(session)?;
    let raw = HANDLE(token.as_raw_handle());
    // SAFETY: `token` is live; this thread reverts below before anything else runs on it.
    unsafe { ImpersonateLoggedOnUser(raw) }
        .map_err(|error| io_error("seat_user", "ImpersonateLoggedOnUser failed", error))?;
    let out = work(raw);
    // SAFETY: ends the impersonation this thread began above.
    unsafe { RevertToSelf() }
        .map_err(|error| io_error("seat_user", "RevertToSelf failed", error))?;
    Ok(out)
}

/// The copy when the seat has none, then its library lists. A list that can't be written leaves
/// the seat its own library only.
fn prepare(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !dst.join("steam.exe").is_file() {
        steam::copy_install(src, dst)?;
    }
    if let Err(error) = list_libraries(src, dst) {
        tracing::warn!(%error, "seat steam library list not written");
    }
    Ok(())
}

/// Twice what one plugin may send the box's host in a sync: the host writes the catalog
/// indented, and every plugin's titles share the file. Past this it isn't the box's.
const MAX_CATALOG_BYTES: u64 = 128 * 1024 * 1024;
/// A `shortcuts.vdf`, a piece of grid art or the box's shortcut list; past this it isn't one.
const MAX_STEAM_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Seats starting together rewrite the box's one [`shortcuts::SEAT_FILE`] and
/// [`unshared::RECORD_FILE`] in turn.
static SEAT_FILE_LOCK: Mutex<()> = Mutex::new(());

/// The appids of the owner's shortcuts that the box's catalog in `config` lists from a source
/// left on, of the accounts the owner chose, without the entries the Decky plugin made.
fn box_listed(config: &Path) -> BTreeSet<u32> {
    let read = |name: &str, max| read_capped(&config.join(name), max).ok().flatten();
    let off = shortcuts::off_sources(
        &read("library-scanners.json", MAX_STEAM_FILE_BYTES).unwrap_or_default(),
    );
    let listed = shortcuts::listed(
        &read("library.json", MAX_CATALOG_BYTES).unwrap_or_default(),
        &off,
        &read(crate::account_choice::FILE, MAX_STEAM_FILE_BYTES).unwrap_or_default(),
    );
    let plugin = read(shortcuts::PLUGIN_ENTRIES_FILE, MAX_STEAM_FILE_BYTES);
    &listed - &shortcuts::plugin_entries(&plugin.unwrap_or_default())
}

/// Seat `seat_id`'s [`Record`] into the box's [`unshared::RECORD_FILE`] in `config`. The caller
/// holds [`SEAT_FILE_LOCK`].
fn put_record(config: &Path, seat_id: &str, record: &Record) {
    let path = config.join(unshared::RECORD_FILE);
    let had = read_capped(&path, MAX_STEAM_FILE_BYTES).ok().flatten();
    let file = shortcuts::with_seat(had.as_deref(), seat_id, record);
    if had.as_deref() != Some(file.as_slice())
        && let Err(error) = replace(&path, &file)
    {
        tracing::warn!(seat = seat_id, %error, "seat shortcut record not written");
    }
}

/// Doctor's rows about the owner's shortcuts for the made `seats`, each with whether it runs.
pub(super) fn doctor_rows(seats: &[(SeatId, bool)]) -> Vec<Diagnostic> {
    let config = pf_paths::config_dir();
    let records = read_capped(&config.join(unshared::RECORD_FILE), MAX_STEAM_FILE_BYTES);
    let records = records.ok().flatten().unwrap_or_default();
    unshared::doctor_rows(seats, &records, || box_listed(&config))
}

/// One owner's shortcut a seat may get: its entry, and each grid art file by name, opened as the
/// seat's user and not yet read. [`place_shortcuts`] reads each file through its handle.
struct Owned {
    entry: shortcuts::Fields,
    art: Vec<(String, std::fs::File)>,
}

/// The box owner's shortcuts that seat `seat_id`, signed in to `session`, can start, into the
/// accounts of its Steam copy at `dst`, their appids into the box's [`shortcuts::SEAT_FILE`], and
/// what was left out, with why, into its [`unshared::RECORD_FILE`]. SYSTEM reads the catalog and
/// the box's list. The owner's files are read, and the seat's files written, as the seat's user:
/// the bytes reach that user, so a link in the Users-writable `userdata` reaches only what the
/// seat could open. The owner's files are opened before the list's lock is taken. Steam reads the
/// file at its start and rewrites it only when a shortcut changes or starts, so a Steam running
/// now gets them next.
fn share_shortcuts(session: u32, src: &Path, dst: &Path, seat_id: &str) {
    let config = pf_paths::config_dir();
    let listed = box_listed(&config);
    let found = as_user(session, |_| owner_shortcuts(src, &listed));
    let _turn = SEAT_FILE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let record = match found {
        Ok((owned, skipped)) => match place_listed(session, dst, seat_id, &config, &owned) {
            Some(ours) => Record::new(listed, skipped, ours.is_empty() && !owned.is_empty()),
            None => Record::blocked(),
        },
        Err(error) => {
            tracing::warn!(seat = seat_id, %error, "seat shortcuts not shared");
            Record::blocked()
        }
    };
    put_record(&config, seat_id, &record);
}

/// [`share_shortcuts`] with the list's lock held: `owned` into the copy at `dst` as the seat's
/// user, and the appids placed into the box's list in `config`. The appids placed, or `None` when
/// the list doesn't read or the placing fails.
fn place_listed(
    session: u32,
    dst: &Path,
    seat_id: &str,
    config: &Path,
    owned: &[Owned],
) -> Option<BTreeSet<u32>> {
    let list = config.join(shortcuts::SEAT_FILE);
    let had = match read_capped(&list, MAX_STEAM_FILE_BYTES) {
        Ok(had) => had,
        Err(error) => {
            tracing::warn!(seat = seat_id, %error, "box shortcut list unreadable; none shared");
            return None;
        }
    };
    let before = had
        .as_deref()
        .map_or_else(BTreeSet::new, |f| shortcuts::shared_with(f, seat_id));
    let ours = match as_user(session, |_| place_shortcuts(dst, owned, &before)) {
        Ok(ours) => ours,
        Err(error) => {
            tracing::warn!(seat = seat_id, %error, "seat shortcuts not shared");
            return None;
        }
    };
    let file = shortcuts::with_seat(had.as_deref(), seat_id, &ours);
    if had.as_deref() != Some(file.as_slice())
        && let Err(error) = replace(&list, &file)
    {
        tracing::warn!(seat = seat_id, %error, "box shortcut list not written");
    }
    tracing::info!(seat = seat_id, shared = ours.len(), "seat shortcuts shared");
    Some(ours)
}

/// As the seat's user: every shortcut whose appid is in `listed`, the catalog's from sources left
/// on, from each account of the box's Steam at `src`, with its grid art opened but not read, and
/// each listed appid left out, with why. The first entry of an appid whose program this user can
/// open ([`opens`]) is kept. An art file over [`MAX_STEAM_FILE_BYTES`] is left out.
fn owner_shortcuts(src: &Path, listed: &BTreeSet<u32>) -> (Vec<Owned>, Vec<Skipped>) {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut left_out = BTreeMap::new();
    for account in std::fs::read_dir(src.join("userdata"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let config = account.path().join("config");
        let file = read_capped(&config.join("shortcuts.vdf"), MAX_STEAM_FILE_BYTES);
        let Some(entries) = file
            .ok()
            .flatten()
            .and_then(|bytes| shortcuts::parse(&bytes))
        else {
            continue;
        };
        for entry in entries {
            let Some(id) = shortcuts::appid(&entry).filter(|id| listed.contains(id)) else {
                continue;
            };
            if seen.contains(&id) {
                continue;
            }
            if let Err(why) = opens(&entry) {
                let name = shortcuts::text(&entry, "AppName");
                left_out
                    .entry(id)
                    .or_insert_with(|| Skipped::new(id, name, why));
                continue;
            }
            seen.insert(id);
            left_out.remove(&id);
            let art = shortcuts::art_names(id)
                .filter_map(|name| {
                    let file = std::fs::File::open(config.join("grid").join(&name)).ok()?;
                    let small = file.metadata().ok()?.len() <= MAX_STEAM_FILE_BYTES;
                    small.then_some((name, file))
                })
                .collect();
            out.push(Owned { entry, art });
        }
    }
    let gone = (listed.iter())
        .filter(|id| !seen.contains(id) && !left_out.contains_key(id))
        .map(|&id| Skipped::new(id, None, Unshared::NotInSteam))
        .collect::<Vec<_>>();
    (out, left_out.into_values().chain(gone).collect())
}

/// As the seat's user: the shortcuts of `owned`, merged into each account of the copy at `dst`
/// that [`shortcuts::seat_accounts`] picks and that has a `config` folder, with their art. The
/// appids the box has in any of them.
///
/// Only the art of an appid the merge put in the account is read. Each file is read through its
/// handle, written when the seat's copy differs, and dropped before the next, so one file's bytes
/// are held at a time.
fn place_shortcuts(dst: &Path, owned: &[Owned], before: &BTreeSet<u32>) -> BTreeSet<u32> {
    let entries: Vec<shortcuts::Fields> = owned.iter().map(|o| o.entry.clone()).collect();
    let userdata = dst.join("userdata");
    let folders = (std::fs::read_dir(&userdata).into_iter().flatten().flatten())
        .filter_map(|account| account.file_name().into_string().ok())
        .collect();
    let login_users = read_list(&dst.join("config").join("loginusers.vdf")).unwrap_or_default();
    let mut ours = BTreeSet::new();
    for account in shortcuts::seat_accounts(folders, &login_users) {
        let config = userdata.join(account).join("config");
        if !config.is_dir() {
            continue;
        }
        let file = config.join("shortcuts.vdf");
        let merged = read_capped(&file, MAX_STEAM_FILE_BYTES)
            .map(|had| (shortcuts::merge(had.as_deref(), &entries, before), had));
        let (merged, had) = match merged {
            Ok((Some(merged), had)) => (merged, had),
            Ok((None, _)) | Err(_) => {
                tracing::warn!(file = %file.display(), "seat's shortcuts.vdf unreadable; left as it is");
                continue;
            }
        };
        if had.as_deref() != Some(merged.file.as_slice())
            && let Err(error) = replace(&file, &merged.file)
        {
            tracing::warn!(file = %file.display(), %error, "seat's shortcuts.vdf not written");
            continue;
        }
        let placed =
            |o: &&Owned| shortcuts::appid(&o.entry).is_some_and(|id| merged.ours.contains(&id));
        for (name, file) in owned.iter().filter(placed).flat_map(|o| &o.art) {
            let Ok(bytes) = read_opened(file, MAX_STEAM_FILE_BYTES) else {
                continue;
            };
            let path = config.join("grid").join(name);
            let same = read_capped(&path, MAX_STEAM_FILE_BYTES).ok().flatten();
            if same.as_deref() != Some(bytes.as_slice()) {
                let written = std::fs::create_dir_all(config.join("grid"))
                    .and_then(|()| replace(&path, &bytes));
                if let Err(error) = written {
                    tracing::warn!(file = %path.display(), %error, "seat's shortcut art not written");
                }
            }
        }
        ours.extend(merged.ours);
    }
    ours
}

/// Whether this thread's user can open the program `entry` starts, or why not. Steam keeps it
/// quoted. A [`device_path`] is refused unopened: a named pipe's server gets the opener's token.
fn opens(entry: &shortcuts::Fields) -> Result<(), Unshared> {
    let Some(shortcuts::Value::Str(exe)) = shortcuts::field(entry, "exe") else {
        return Err(Unshared::NoFolder);
    };
    let exe = String::from_utf8_lossy(exe);
    let exe = exe.trim().trim_matches('"');
    let path = Path::new(exe);
    if device_path(exe) || !path.is_absolute() {
        return Err(Unshared::NoFolder);
    }
    match std::fs::File::open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(Unshared::Missing),
        Err(_) => Err(Unshared::AccountCantOpen),
    }
}

/// `\\.\` or `\\?\`, with either slash: a path into the device namespace, pipes included.
fn device_path(path: &str) -> bool {
    let lead = path.get(..4).unwrap_or_default().replace('/', "\\");
    lead == r"\\.\" || lead == r"\\?\"
}

/// `path`'s bytes: `Ok(None)` when it isn't there, an error when it can't be read or runs over
/// `max`.
fn read_capped(path: &Path, max: u64) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(meta) if meta.len() > max => Err(std::io::Error::other("over the size cap")),
        Ok(_) => std::fs::read(path).map(Some),
    }
}

/// `file`'s bytes from its start, so a second account reads the same handle whole again. An error
/// when they run over `max`, as when the file grew after it was opened.
fn read_opened(file: &std::fs::File, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read as _, Seek as _};
    let mut file = file;
    file.seek(std::io::SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(std::io::Error::other("over the size cap"));
    }
    Ok(bytes)
}

/// `bytes` at `path` through a sibling written whole first, so Steam never reads half a file.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".punktfunk");
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, path)
}

/// A Steam library list or `loginusers.vdf` is a few kilobytes. The seat's copy is the seat
/// user's to write, and the service parses it whole: one over this reads as no list, and a library
/// list is then written afresh.
const MAX_LIST_BYTES: u64 = 1024 * 1024;

/// `file`'s text, `None` when it is missing, unreadable or over [`MAX_LIST_BYTES`].
fn read_list(file: &Path) -> Option<String> {
    let small = std::fs::metadata(file).ok()?.len() <= MAX_LIST_BYTES;
    small.then(|| std::fs::read_to_string(file).ok()).flatten()
}

/// Names the box's library folders in both of the copy's lists, after the copy itself. Steam
/// reads them at sign-in and writes them back, so a change made under a running Steam lasts
/// only until that write.
fn list_libraries(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut shared = ["config", "steamapps"]
        .into_iter()
        .find_map(|dir| read_list(&src.join(dir).join("libraryfolders.vdf")))
        .map(|vdf| steam::library_paths(&vdf))
        .unwrap_or_default();
    if shared.is_empty() {
        shared.push(src.to_string_lossy().into_owned());
    }
    let own = dst.to_string_lossy();
    for dir in ["config", "steamapps"] {
        let file = dst.join(dir).join("libraryfolders.vdf");
        let had = read_list(&file);
        let list = steam::seat_library_list(had.as_deref(), &own, &shared);
        if had.as_deref() != Some(list.as_str()) {
            std::fs::create_dir_all(dst.join(dir))?;
            std::fs::write(file, list)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_device_path_is_never_a_shortcut_program() {
        for device in [
            r"\\.\pipe\x",
            "//./pipe/x",
            r"\/.\pipe\x",
            r"\\?\C:\x.exe",
            r"\\?\UNC\s\x",
        ] {
            assert!(super::device_path(device), "{device}");
        }
        for plain in [
            r"C:\Games\x.exe",
            r"\\server\share\x.exe",
            r"\??\C:\x.exe",
            "",
            "aéé",
        ] {
            assert!(!super::device_path(plain), "{plain}");
        }
    }
}
