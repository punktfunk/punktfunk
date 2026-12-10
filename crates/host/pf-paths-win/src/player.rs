//! Rights the SYSTEM host gives the session's player on one file, in a folder that player
//! controls, and whether a folder is that player's alone. Nothing here follows a path the player
//! can bend: each check and change acts on the handle it opened.

use std::path::Path;

use windows::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};

/// What a process needs of a DLL it loads: read, and execute to map it as an image.
pub const READ_EXECUTE: u32 = FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0;

/// Gives `sid` `access` on the file at `path`, when the file is what `path` names: opened
/// without following a link, with one name, and its real path `path` itself, so a junction or
/// link anywhere on the way reaches nothing. The ACE is explicit, on that file alone; granting
/// again changes nothing.
pub fn grant_on_file(path: &Path, sid: &str, access: u32) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::core::{Owned, HSTRING, PWSTR};
    use windows::Win32::Foundation::{HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertStringSidToSidW, GetSecurityInfo, SetEntriesInAclW, SetSecurityInfo,
        EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID,
        TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, NO_INHERITANCE, PSECURITY_DESCRIPTOR, PSID,
    };
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_ATTRIBUTES, READ_CONTROL, WRITE_DAC,
    };

    let refused = |why: &str| std::io::Error::other(format!("{}: {why}", path.display()));
    let access_needed = (READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES).0;
    let (file, real) = open_named(path, access_needed, false)?;
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `handle` is `file`'s, open for this whole frame; `info` is a live out-param.
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(std::io::Error::other)?;
    let not_a_file = (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT).0;
    if info.dwFileAttributes & not_a_file != 0 || info.nNumberOfLinks != 1 {
        return Err(refused("a folder, a link, or a file with another name"));
    }
    if !names(&real, path) {
        return Err(refused("reached through a link"));
    }

    let mut trustee = PSID::default();
    // SAFETY: the `HSTRING` is NUL-terminated and outlives the call; `trustee` is a live out-param.
    unsafe { ConvertStringSidToSidW(&HSTRING::from(sid), &mut trustee) }
        .map_err(std::io::Error::other)?;
    // SAFETY: ConvertStringSidToSidW allocates with LocalAlloc; `Owned` frees it once.
    let _trustee = unsafe { Owned::new(HLOCAL(trustee.0)) };
    let (mut sd, mut dacl) = (PSECURITY_DESCRIPTOR::default(), std::ptr::null_mut::<ACL>());
    // SAFETY: `handle` was opened with READ_CONTROL; `dacl` points into `sd`, freed below.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut sd),
        )
    };
    if status.is_err() {
        return Err(std::io::Error::from_raw_os_error(status.0 as i32));
    }
    // SAFETY: GetSecurityInfo returned one LocalAlloc'd descriptor; `Owned` frees it once.
    let _sd = unsafe { Owned::new(HLOCAL(sd.0)) };
    let grant = EXPLICIT_ACCESS_W {
        grfAccessPermissions: access,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(trustee.0.cast()),
        },
    };
    let mut merged = std::ptr::null_mut::<ACL>();
    // SAFETY: `grant` names `trustee`, alive in `_trustee`; `dacl` lives in `_sd`. The new ACL
    // is LocalAlloc'd into `merged`, freed below.
    let status = unsafe { SetEntriesInAclW(Some(&[grant]), Some(dacl.cast_const()), &mut merged) };
    if status.is_err() {
        return Err(std::io::Error::from_raw_os_error(status.0 as i32));
    }
    // SAFETY: SetEntriesInAclW allocated `merged` with LocalAlloc; `Owned` frees it once.
    let _merged = unsafe { Owned::new(HLOCAL(merged.cast())) };
    // SAFETY: `handle` was opened with WRITE_DAC; `merged` is a valid ACL alive in `_merged`.
    let status = unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(merged.cast_const()),
            None,
        )
    };
    if status.is_err() {
        return Err(std::io::Error::from_raw_os_error(status.0 as i32));
    }
    Ok(())
}

/// `real`, a path as GetFinalPathNameByHandleW spells it, is `path`: the same letters in any
/// case once each loses its `\\?\` prefix.
fn names(real: &str, path: &Path) -> bool {
    fn plain(p: &str) -> String {
        let p = p.replace('/', "\\");
        let p = match p.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => p.strip_prefix(r"\\?\").unwrap_or(&p).to_string(),
        };
        p.to_lowercase()
    }
    plain(real) == plain(&path.to_string_lossy())
}

/// Opens `path` with `access`, a folder too, and returns the handle with its real path as
/// GetFinalPathNameByHandleW spells it. `follow: false` opens a link itself, not what it
/// points to; a link earlier on the way is followed either way.
fn open_named(path: &Path, access: u32, follow: bool) -> std::io::Result<(std::fs::File, String)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let link = if follow {
        0
    } else {
        FILE_FLAG_OPEN_REPARSE_POINT.0
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(access)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | link)
        .open(path)?;
    let handle = HANDLE(file.as_raw_handle());
    let mut buf = vec![0u16; 32_768];
    // SAFETY: `file` keeps `handle` open; the call writes at most `buf.len()` units into `buf`.
    let n = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, FILE_NAME_NORMALIZED) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(std::io::Error::last_os_error());
    }
    Ok((file, String::from_utf16_lossy(&buf[..n])))
}

/// What a walk asks of each folder: its owner and DACL, and whether it is a link.
const READ_SECURITY: u32 = windows::Win32::Storage::FileSystem::READ_CONTROL.0
    | windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES.0;

/// Whether only `sid` and the trusted accounts may change what the folder `dir` holds or which
/// folder its path reaches. Trusted: SYSTEM, Administrators, TrustedInstaller, and the CREATOR
/// OWNER and OWNER RIGHTS placeholders. Each folder from the volume root down must have one of
/// them as its owner, on two chains:
/// - as spelled, each folder opened without following it. `dir` and each link on the way let
///   nobody else write in them (`Contents`), so nobody else re-points a link. Each folder above
///   lets nobody else rename or re-ACL it or a child (`Entry`), and the volume root nobody else
///   rename a child or re-ACL it (`Root`).
/// - as Windows resolves it: the real path of `dir` opened through its links, each folder on
///   that path opened by its real path, which must be its own.
///
/// A `dir` not made yet is judged at its nearest existing folder, which then lets nobody else
/// write in it. Missing means not found: a link to nothing is false. So are a relative path, a
/// share, a device path, a `.` or `..`, a file, and a descriptor that can't be read.
pub fn only_writable_by(dir: &Path, sid: &str) -> bool {
    judged(dir, sid, None)
}

/// [`only_writable_by`] for a folder of the account `sid` while it is signed in. Windows then
/// holds `profile`'s `NTUSER.DAT` open, and a folder above an open file can't be renamed. So
/// on a chain that runs through `profile` with no link from the volume root down to it, the
/// folders above `profile` count as fixed: their owners and rights are not read.
pub fn only_writable_by_signed_in(dir: &Path, sid: &str, profile: &Path) -> bool {
    judged(dir, sid, Some(profile))
}

fn judged(dir: &Path, sid: &str, profile: Option<&Path>) -> bool {
    let accounts: Vec<&str> = (super::PRIVILEGED.iter().copied())
        .chain(["S-1-3-0", "S-1-3-4", sid])
        .collect();
    let Ok(trusted) = super::sids(&accounts) else {
        return false;
    };
    let Some(spelled) = chain(dir).and_then(|c| opened(&c, false)) else {
        return false;
    };
    let Some(Ok((_, real))) = spelled
        .last()
        .map(|last| open_named(&last.path, READ_SECURITY, true))
    else {
        return false;
    };
    let Some(real) = chain(Path::new(&real)).and_then(|c| opened(&c, true)) else {
        return false;
    };
    passes(&spelled, &trusted, profile) && passes(&real, &trusted, profile)
}

/// The folders from `path`'s volume root down to `path`, as spelled. `None` for a relative path,
/// a share, a device path, or a `.` or `..` in it.
fn chain(path: &Path) -> Option<Vec<std::path::PathBuf>> {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    let Some(Component::Prefix(disk)) = parts.next() else {
        return None;
    };
    let on_disk = matches!(disk.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_));
    if !on_disk || parts.next() != Some(Component::RootDir) {
        return None;
    }
    let mut at = std::path::PathBuf::from(disk.as_os_str());
    at.push(r"\");
    let mut out = vec![at.clone()];
    for part in parts {
        let Component::Normal(name) = part else {
            return None;
        };
        at.push(name);
        out.push(at.clone());
    }
    Some(out)
}

/// One folder of a chain, its owner and DACL read through the handle that opened it.
struct Folder {
    path: std::path::PathBuf,
    link: bool,
    info: super::SecurityInfo,
}

/// The folders of `paths` that exist, in order. Without `follow`, the first one not found ends
/// the list. With it, every folder must exist and its real path be its own. `None` when a
/// folder is a file, or anything else fails.
fn opened(paths: &[std::path::PathBuf], follow: bool) -> Option<Vec<Folder>> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::Authorization::SE_FILE_OBJECT;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    let mut out = Vec::new();
    for path in paths {
        let (file, real) = match open_named(path, READ_SECURITY, follow) {
            Ok(opened) => opened,
            Err(e) if !follow && !out.is_empty() && e.kind() == std::io::ErrorKind::NotFound => {
                break;
            }
            Err(_) => return None,
        };
        let attributes = file.metadata().ok()?.file_attributes();
        if attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 || (follow && !names(&real, path)) {
            return None;
        }
        let handle = HANDLE(file.as_raw_handle());
        let info = super::SecurityInfo::of_object(handle, SE_FILE_OBJECT, true).ok()?;
        out.push(Folder {
            path: path.clone(),
            link: attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
            info,
        });
    }
    Some(out)
}

/// Whether every folder of `chain` has a trusted owner and lets nobody else in at its reach:
/// the last folder and each link `Contents`, the volume root `Root`, the rest `Entry`. With a
/// `profile`, the folders [`above_profile`] skip both checks.
fn passes(chain: &[Folder], trusted: &[Vec<u8>], profile: Option<&Path>) -> bool {
    use super::Reach;
    let last = chain.len().saturating_sub(1);
    let skip = profile.map_or(0, |p| above_profile(chain, p));
    chain.iter().enumerate().skip(skip).all(|(i, folder)| {
        let reach = match i {
            _ if i == last || folder.link => Reach::Contents,
            0 => Reach::Root,
            _ => Reach::Entry,
        };
        let owned = folder.info.owner_in(trusted) == Some(true);
        let open = match folder.info.foreign_writer(trusted, false, reach) {
            Ok(why) => why,
            Err(e) => Some(e.to_string()),
        };
        if !owned || open.is_some() {
            let why = open.as_deref().unwrap_or("");
            tracing::debug!(folder = %folder.path.display(), owned, why, "folder another account may change");
        }
        owned && open.is_none()
    })
}

/// How many folders of `chain` lie above `profile`, when the chain runs through `profile` and
/// no folder from the volume root down to it is a link; else 0.
fn above_profile(chain: &[Folder], profile: &Path) -> usize {
    let at = chain
        .iter()
        .position(|f| names(&f.path.to_string_lossy(), profile));
    match at {
        Some(at) if !chain[..=at].iter().any(|f| f.link) => at,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_final_path_names_the_path_whatever_its_prefix_and_case() {
        let path =
            Path::new(r"C:\Users\Player\AppData\Roaming\RetroArch\cores\snes9x_libretro.dll");
        let real = r"\\?\C:\Users\player\AppData\Roaming\RetroArch\cores\snes9x_libretro.dll";
        assert!(names(real, path));
        assert!(names(
            r"\\?\UNC\nas\share\a.dll",
            Path::new(r"\\nas\share\a.dll")
        ));
        assert!(!names(r"\\?\C:\ProgramData\punktfunk\native-key", path));
        assert!(!names(
            r"\\?\D:\Users\Player\AppData\Roaming\RetroArch\cores\snes9x_libretro.dll",
            path
        ));
    }

    /// The explicit allow ACEs `icacls /save` lists for `file`, as SDDL strings.
    fn explicit_allows(file: &Path, saved: &Path) -> Vec<String> {
        let ok = std::process::Command::new("icacls")
            .arg(file)
            .arg("/save")
            .arg(saved)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "icacls /save {}", file.display());
        // `/save` writes the file's name and its SDDL as UTF-16LE.
        let raw = std::fs::read(saved).unwrap();
        let wide: Vec<u16> = raw
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&wide)
            .split(')')
            .filter_map(|ace| ace.split_once('(').map(|(_, a)| a.to_string()))
            .filter(|ace| ace.starts_with("A;;"))
            .collect()
    }

    /// The file named by its own path gets one read-and-execute ACE for the trustee, however
    /// often it is granted.
    #[test]
    fn a_file_reached_by_its_own_name_gets_one_explicit_ace() {
        let base = tempfile_dir("grant");
        let file = base.join("snes9x_libretro.dll");
        std::fs::write(&file, b"core").unwrap();

        grant_on_file(&file, "S-1-5-32-545", READ_EXECUTE).unwrap();
        grant_on_file(&file, "S-1-5-32-545", READ_EXECUTE).unwrap();

        let users: Vec<String> = explicit_allows(&file, &base.join("acl"))
            .into_iter()
            .filter(|ace| ace.ends_with(";;;BU"))
            .collect();
        assert_eq!(users.len(), 1, "{users:?}");
        let rights = users[0].split(';').nth(2).unwrap_or_default();
        assert!(["FRFX", "FXFR", "0x1200a9"].contains(&rights), "{users:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A junction on the way, a second name and a folder get nothing.
    #[test]
    fn a_junction_a_second_name_or_a_folder_gets_nothing() {
        let base = tempfile_dir("refuse");
        let target = base.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let file = target.join("snes9x_libretro.dll");
        std::fs::write(&file, b"core").unwrap();
        let junction = base.join("cores");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .status()
            .is_ok_and(|s| s.success());
        assert!(made, "mklink /J");

        let through = junction.join("snes9x_libretro.dll");
        assert!(grant_on_file(&through, "S-1-5-32-545", READ_EXECUTE).is_err());
        assert!(grant_on_file(&target, "S-1-5-32-545", READ_EXECUTE).is_err());
        std::fs::hard_link(&file, target.join("second-name.dll")).unwrap();
        assert!(grant_on_file(&file, "S-1-5-32-545", READ_EXECUTE).is_err());
        let none = explicit_allows(&file, &base.join("acl"));
        assert!(none.iter().all(|ace| !ace.ends_with(";;;BU")), "{none:?}");
        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A chain runs from the volume root as spelled, and refuses what it can't walk.
    #[test]
    fn a_chain_runs_from_the_volume_root_down() {
        let spelled = chain(Path::new(r"C:\Users\p\")).unwrap();
        let expected = [r"C:\", r"C:\Users", r"C:\Users\p"].map(Path::new);
        assert_eq!(spelled, expected);
        assert_eq!(chain(Path::new(r"\\?\D:\x")).unwrap().len(), 2);
        for refused in [
            r"Users\p",
            r"C:Users",
            r"\\nas\share\x",
            r"\\?\UNC\nas\share\x",
            r"\\?\Volume{0}\x",
            r"\\.\pipe\x",
            r"C:\a\..\b",
        ] {
            assert!(chain(Path::new(refused)).is_none(), "{refused}");
        }
    }

    /// A folder is one account's own while no other may write in it or rename it or a folder
    /// above it. A folder not made yet is judged at its nearest existing parent, and a junction
    /// by its own folder and by where it leads.
    #[test]
    fn a_folder_is_one_accounts_own_until_another_may_write_or_move_it() {
        let sid = my_sid();
        let base = private_base("own", &sid);
        let own = |p: &Path| only_writable_by(p, &sid);
        let fresh = base.join("fresh");
        std::fs::create_dir(&fresh).unwrap();
        assert!(own(&fresh));
        assert!(own(Path::new(&format!(r"{}\", fresh.display()))));
        assert!(own(&fresh.join(r"missing\deeper")));

        let open = base.join("open");
        std::fs::create_dir(&open).unwrap();
        assert!(icacls(&open, &["/grant", "*S-1-5-11:(OI)(CI)M"]));
        assert!(!own(&open));

        // Leave to add a folder gives no right over the folders already there.
        let adds = base.join("adds");
        std::fs::create_dir_all(adds.join("child")).unwrap();
        assert!(icacls(&adds, &["/grant", "*S-1-5-11:(AD)"]));
        assert!(own(&adds.join("child")));

        // Modify on a parent lets another account rename the folder below it.
        let shared = base.join("shared");
        std::fs::create_dir_all(shared.join("child")).unwrap();
        assert!(icacls(&shared, &["/grant", "*S-1-5-11:M"]));
        assert!(!own(&shared.join("child")));
        assert!(!own(&shared.join("missing")));

        let to_shared = base.join("to-shared");
        junction(&to_shared, &shared.join("child"));
        assert!(!own(&to_shared));
        let to_fresh = base.join("to-fresh");
        junction(&to_fresh, &fresh);
        assert!(own(&to_fresh));
        assert!(own(&to_fresh.join("missing")));

        let _ = std::fs::remove_dir(&to_shared);
        let _ = std::fs::remove_dir(&to_fresh);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A folder another account owns is not this one's, whatever its DACL says. Setting another
    /// owner takes an elevated shell.
    #[test]
    #[ignore = "needs an elevated shell"]
    fn a_folder_another_account_owns_is_not_ones_own() {
        let sid = my_sid();
        let base = private_base("owner", &sid);
        let theirs = base.join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        assert!(only_writable_by(&theirs, &sid));
        assert!(icacls(&theirs, &["/setowner", "*S-1-5-11"]));
        assert!(!only_writable_by(&theirs, &sid));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Above a signed-in account's profile the folders count as fixed, but only on a chain that
    /// runs through the profile with no link on the way.
    #[test]
    fn the_folders_above_a_signed_in_profile_count_as_fixed() {
        let sid = my_sid();
        let base = private_base("profile", &sid);
        let shared = base.join("shared");
        let profile = shared.join("profile");
        let dir = profile.join("AppData");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(icacls(&shared, &["/grant", "*S-1-5-11:M"]));
        assert!(!only_writable_by(&dir, &sid));
        assert!(only_writable_by_signed_in(&dir, &sid, &profile));
        assert!(!only_writable_by_signed_in(
            &dir,
            &sid,
            &base.join("elsewhere")
        ));
        let link = base.join("link");
        junction(&link, &profile);
        assert!(!only_writable_by_signed_in(
            &link.join("AppData"),
            &sid,
            &link
        ));
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The account this test runs as, from `whoami`, as `S-1-…`.
    fn my_sid() -> String {
        let out = std::process::Command::new("whoami")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        let line = String::from_utf8_lossy(&out.stdout);
        let sid = line.trim().rsplit(',').next().unwrap_or_default();
        sid.trim_matches('"').to_string()
    }

    fn icacls(path: &Path, args: &[&str]) -> bool {
        std::process::Command::new("icacls")
            .arg(path)
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        assert!(made, "mklink /J {}", link.display());
    }

    /// A fresh folder only SYSTEM, Administrators and `sid` may reach, so the rows decide.
    fn private_base(tag: &str, sid: &str) -> std::path::PathBuf {
        let base = tempfile_dir(tag);
        let me = format!("*{sid}:(OI)(CI)F");
        let grant = [
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
            &me,
        ];
        assert!(icacls(&base, &grant), "icacls {}", base.display());
        base
    }

    fn tempfile_dir(tag: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir().join(format!("pf-player-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // The path as the OS spells it, so a short `TEMP` name doesn't read as a link.
        dunce(std::fs::canonicalize(&base).unwrap())
    }

    /// `p` without the `\\?\` prefix `canonicalize` adds.
    fn dunce(p: std::path::PathBuf) -> std::path::PathBuf {
        let s = p.to_string_lossy();
        s.strip_prefix(r"\\?\")
            .map_or_else(|| p.clone(), std::path::PathBuf::from)
    }
}
