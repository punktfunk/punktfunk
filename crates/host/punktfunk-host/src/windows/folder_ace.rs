//! A folder's read ACE and its files', with no walk. icacls and `SetNamedSecurityInfoW` rewrite the
//! whole tree below a folder however little changed, so a plugin that reads only a folder's own
//! files goes through `SetKernelObjectSecurity`, which never descends: the folder, then each file
//! in it. A file made there later inherits the folder's ACE. Each DACL is read and written through
//! one handle, and that handle's final path must be the path the caller judged: a folder swapped
//! for a junction after the judgement is refused, not followed. A file with a second name (a hard
//! link) keeps its DACL, since that name may lie outside the folder. A junction or symbolic link
//! gets its ACE through a handle opened on the link itself: one opened through the link reaches
//! the target. Never `TreeSetNamedSecurityInfoW`: it lifts the protection off a child folder.

use super::registry_ace::{allowed_aces, parse_sid, rights_in, sid_trustee};
use crate::hostsys::files::{final_path_of, path_eq};
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::sync::Mutex;
use windows::core::Owned;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    GetSecurityInfo, SetEntriesInAclW, EXPLICIT_ACCESS_W, SET_ACCESS, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    DeleteAce, EqualSid, GetSecurityDescriptorControl, InitializeSecurityDescriptor,
    SetKernelObjectSecurity, SetSecurityDescriptorControl, SetSecurityDescriptorDacl, ACE_FLAGS,
    ACL, DACL_SECURITY_INFORMATION, NO_INHERITANCE, NO_PROPAGATE_INHERIT_ACE, OBJECT_INHERIT_ACE,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_DESCRIPTOR,
    SECURITY_DESCRIPTOR_CONTROL, SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ACCESS_RIGHTS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
    SECURITY_IDENTIFICATION, WRITE_DAC,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `(RX)`: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE.
pub(crate) const READ_MASK: u32 = 0x0012_00A9;

/// Each merge starts from the DACL it read, so two at once would drop one of the ACEs.
static MERGE: Mutex<()> = Mutex::new(());

/// A parsed SID, allocated until its guard drops.
type Sid = (PSID, Owned<HLOCAL>);

/// Each SID may read `dir` and the files directly in it, its earlier ACE there replaced. `dir` is
/// the path the caller judged: a folder that resolves elsewhere now is refused. A file Windows
/// refuses, or one that lies elsewhere now, is logged and skipped.
pub(crate) fn place(dir: &Path, sids: &[&str]) -> Result<()> {
    let parsed = parse(sids)?;
    {
        let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
        let folder = open(dir, false, READ_CONTROL | WRITE_DAC)?;
        if !at(&folder, dir) {
            bail!("{} names another folder now", dir.display());
        }
        let inherit = ACE_FLAGS(OBJECT_INHERIT_ACE.0 | NO_PROPAGATE_INHERIT_ACE.0);
        merge(&folder, dir, &entries(&parsed, inherit))?;
    }
    let own = entries(&parsed, NO_INHERITANCE);
    each_file(dir, false, |file, path| merge(file, path, &own))
}

/// Each SID may read `link` itself: the junction or symbolic link object, nothing it points at.
/// A link has nothing below it, so the ACE inherits nowhere. `link` is the path the caller
/// judged: a link that lies elsewhere now, under a parent swapped for a junction, is refused.
pub(crate) fn place_link(link: &Path, sids: &[&str]) -> Result<()> {
    let parsed = parse(sids)?;
    let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
    let file = open(link, true, READ_CONTROL | WRITE_DAC)?;
    if !at(&file, link) {
        bail!("{} names another link now", link.display());
    }
    merge(&file, link, &entries(&parsed, NO_INHERITANCE))
}

/// Every ACE of each SID comes off `dir` and the files directly in it, inherited ones too: a file
/// made after the grant holds only that. A folder that is gone has nothing to remove. `false`
/// when `dir` resolves elsewhere now, and nothing was changed.
pub(crate) fn take(dir: &Path, sids: &[&str]) -> Result<bool> {
    if !dir.exists() {
        return Ok(true);
    }
    let parsed = parse(sids)?;
    let psids = psids(&parsed);
    {
        let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
        let folder = open_to_strip(dir, false, FILE_ACCESS_RIGHTS(0))?;
        if !at(&folder, dir) {
            return Ok(false);
        }
        strip(&folder, dir, &psids)?;
    }
    each_file(dir, true, |file, path| strip(file, path, &psids))?;
    Ok(true)
}

/// Every ACE of each SID comes off `link` itself. A link that is gone has nothing to remove.
/// `false` when `link` lies elsewhere now, and nothing was changed.
pub(crate) fn take_link(link: &Path, sids: &[&str]) -> Result<bool> {
    if std::fs::symlink_metadata(link).is_err() {
        return Ok(true);
    }
    let parsed = parse(sids)?;
    let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
    let file = open_to_strip(link, true, FILE_ACCESS_RIGHTS(0))?;
    if !at(&file, link) {
        return Ok(false);
    }
    strip(&file, link, &psids(&parsed))?;
    Ok(true)
}

/// Whether `dir` still resolves to itself: a tree grant asks before icacls walks it by name.
pub(crate) fn still_at(dir: &Path) -> Result<bool> {
    let folder = open(dir, false, FILE_ACCESS_RIGHTS(0))?;
    Ok(at(&folder, dir))
}

/// The access mask `link`'s own DACL gives `sid`, the link not followed.
pub(crate) fn link_rights(link: &Path, sid: &str) -> Result<u32> {
    let file = open(link, true, READ_CONTROL)?;
    let (dacl, _sd) = dacl(&file, link)?;
    rights_in(dacl, sid)
}

/// Whether `link` itself, never followed, is owned by SYSTEM, Administrators, TrustedInstaller or
/// `operator`. `None` when another account owns it and `operator` is unknown. A link whose owner
/// can't be read is not trusted.
pub(crate) fn link_owned(link: &Path, operator: Option<&str>) -> Option<bool> {
    let Ok(file) = open(link, true, READ_CONTROL) else {
        return Some(false);
    };
    if pf_paths_win::object_is_admin_owned(HANDLE(file.as_raw_handle())) {
        return Some(true);
    }
    let Some(owner) = owner_sid(&file) else {
        return Some(false);
    };
    Some(owner.eq_ignore_ascii_case(operator?))
}

/// The operator: the account signed in to this host's session, or the host's own account when
/// the host isn't SYSTEM. `None` while nobody is signed in.
pub(crate) fn operator_sid() -> Option<String> {
    if crate::hooks::running_as_system() {
        return super::theme::session_sid();
    }
    let mut token = HANDLE::default();
    // SAFETY: the current-process pseudo-handle and a live out-param.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
    // SAFETY: the open succeeded, so `token` is a handle this frame alone owns.
    let token = unsafe { Owned::new(token) };
    super::theme::token_sid(*token)
}

/// Whether `e` is access denied, through any context.
pub(crate) fn denied(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32))
}

fn parse(sids: &[&str]) -> Result<Vec<Sid>> {
    sids.iter().map(|s| parse_sid(s)).collect()
}

fn psids(parsed: &[Sid]) -> Vec<PSID> {
    parsed.iter().map(|(psid, _)| *psid).collect()
}

/// One read ACE per SID with `inherit`'s flags.
fn entries(parsed: &[Sid], inherit: ACE_FLAGS) -> Vec<EXPLICIT_ACCESS_W> {
    parsed
        .iter()
        .map(|(psid, _)| EXPLICIT_ACCESS_W {
            grfAccessPermissions: READ_MASK,
            grfAccessMode: SET_ACCESS,
            grfInheritance: inherit,
            Trustee: sid_trustee(*psid),
        })
        .collect()
}

/// `path` opened with `access` to its DACL, and with `link` as the link itself, never followed.
/// These rights read and write no data, so the open meets no sharing violation from a file a
/// running game holds. Identification-only QoS: a pipe server reached through a swapped name
/// can't impersonate the caller.
fn open(path: &Path, link: bool, access: FILE_ACCESS_RIGHTS) -> Result<File> {
    let flags = if link {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    } else {
        FILE_FLAG_BACKUP_SEMANTICS
    };
    std::fs::OpenOptions::new()
        .access_mode(access.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags(flags.0)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(path)
        .with_context(|| format!("open {}", path.display()))
}

/// [`open`] with `extra` and the right to change the DACL, or for reading it alone where Windows
/// refuses that: a strip with nothing to take writes nothing.
fn open_to_strip(path: &Path, link: bool, extra: FILE_ACCESS_RIGHTS) -> Result<File> {
    match open(path, link, READ_CONTROL | WRITE_DAC | extra) {
        Err(e) if denied(&e) => open(path, link, READ_CONTROL | extra),
        opened => opened,
    }
}

/// Whether `file` is open on what `judged` names: its final path is `judged`. A handle with no
/// final path (some network and user-mode file systems) passes, with a debug line.
fn at(file: &File, judged: &Path) -> bool {
    match final_path_of(file) {
        Some(real) => path_eq(&real, judged),
        None => {
            tracing::debug!(path = %judged.display(), "no final path to compare");
            true
        }
    }
}

/// `act` on each plain file directly in `dir`, through a handle whose final path lies in `dir`.
/// A file with another name keeps its DACL: that name may lie outside `dir`. A file that lies
/// elsewhere now, or that `act` fails on, is counted and logged, and the rest go on. With
/// `strip`, a file this account may not change is opened to read alone.
fn each_file(dir: &Path, strip: bool, act: impl Fn(&File, &Path) -> Result<()>) -> Result<()> {
    let (mut refused, mut first) = (0u32, None);
    let listed = std::fs::read_dir(dir).with_context(|| format!("list {}", dir.display()))?;
    for entry in listed.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let one = || -> Result<()> {
            let file = match strip {
                true => open_to_strip(&path, false, FILE_READ_ATTRIBUTES)?,
                false => open(
                    &path,
                    false,
                    READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES,
                )?,
            };
            let info = pf_paths_win::file_info(&file)
                .with_context(|| format!("read {}", path.display()))?;
            if info.nNumberOfLinks != 1 {
                tracing::debug!(path = %path.display(), "a file with another name keeps its DACL");
                return Ok(());
            }
            let inside = |real: std::path::PathBuf| real.parent().is_some_and(|p| path_eq(p, dir));
            if !final_path_of(&file).is_none_or(inside) {
                bail!("{} lies outside {} now", path.display(), dir.display());
            }
            act(&file, &path)
        };
        if let Err(e) = one() {
            refused += 1;
            first.get_or_insert(e);
        }
    }
    if let Some(e) = first {
        tracing::warn!(
            dir = %dir.display(),
            refused,
            error = %format!("{e:#}"),
            "folder files kept their old access"
        );
    }
    Ok(())
}

/// The DACL of what `file` is open on, which stays valid until the returned guard frees its
/// descriptor. `path` names it in an error.
fn dacl(file: &File, path: &Path) -> Result<(*mut ACL, Owned<HLOCAL>)> {
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `file` keeps the handle open for the call; both out-params are live locals, and
    // `sd` owns the descriptor `dacl` points into.
    let read = unsafe {
        GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            Some(&mut sd),
        )
    };
    // SAFETY: `sd` is null or the one LocalAlloc'd descriptor the call returned; `Owned`
    // frees it once, after the caller's last use of `dacl`.
    let owned = unsafe { Owned::new(HLOCAL(sd.0)) };
    read.ok()
        .with_context(|| format!("read the DACL of {}", path.display()))?;
    Ok((dacl, owned))
}

/// Who owns what `file` is open on, as `S-1-…`. The handle needs `READ_CONTROL`.
fn owner_sid(file: &File) -> Option<String> {
    let mut owner = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `file` keeps the handle open for the call; both out-params are live locals.
    let read = unsafe {
        GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut sd),
        )
    };
    // SAFETY: `sd` is null or the one LocalAlloc'd descriptor the call returned; `Owned` frees
    // it once, after the last use of `owner`, which points into it.
    let _sd = unsafe { Owned::new(HLOCAL(sd.0)) };
    read.ok().ok()?;
    // SAFETY: `owner` points into the descriptor `_sd` keeps until this returns.
    unsafe { super::theme::sid_string(owner) }
}

/// `dacl` onto what `file` is open on, that object alone, keeping `old`'s control bits: a write
/// that dropped them would turn a protected DACL into an inheriting one.
fn put(file: &File, path: &Path, dacl: *const ACL, old: &Owned<HLOCAL>) -> Result<()> {
    const KEPT: u16 = SE_DACL_AUTO_INHERITED.0 | SE_DACL_PROTECTED.0;
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
    let (mut bits, mut revision) = (0u16, 0u32);
    // SAFETY: `old` holds a live descriptor; both out-params are locals.
    unsafe { GetSecurityDescriptorControl(PSECURITY_DESCRIPTOR(old.0), &mut bits, &mut revision) }
        .context("read a descriptor's control bits")?;
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = PSECURITY_DESCRIPTOR((&raw mut sd).cast());
    // SAFETY: `psd` points at the live local `sd`, initialized first; `dacl` is live with the
    // caller past the last call, the only one that reads it through `sd`; `file` keeps the
    // handle open for that call.
    unsafe {
        InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION)
            .context("InitializeSecurityDescriptor")?;
        SetSecurityDescriptorDacl(psd, true, Some(dacl), false)
            .context("SetSecurityDescriptorDacl")?;
        SetSecurityDescriptorControl(
            psd,
            SECURITY_DESCRIPTOR_CONTROL(KEPT),
            SECURITY_DESCRIPTOR_CONTROL(bits & KEPT),
        )
        .context("SetSecurityDescriptorControl")?;
        SetKernelObjectSecurity(HANDLE(file.as_raw_handle()), DACL_SECURITY_INFORMATION, psd)
    }
    .with_context(|| format!("write the DACL of {}", path.display()))
}

/// `entries` merged into the DACL of what `file` is open on, that object alone. `path` names it
/// in an error.
fn merge(file: &File, path: &Path, entries: &[EXPLICIT_ACCESS_W]) -> Result<()> {
    let (old, sd) = dacl(file, path)?;
    let mut new: *mut ACL = std::ptr::null_mut();
    // SAFETY: each entry's SID stays allocated with the caller; `old` is null or the DACL `sd`
    // keeps allocated.
    unsafe {
        SetEntriesInAclW(
            Some(entries),
            (!old.is_null()).then_some(old.cast_const()),
            &mut new,
        )
    }
    .ok()
    .context("SetEntriesInAclW")?;
    // SAFETY: `new` is the ACL SetEntriesInAclW just allocated; `Owned` frees it once.
    let _new = unsafe { Owned::new(HLOCAL(new.cast())) };
    put(file, path, new, &sd)
}

/// Every ACCESS_ALLOWED ACE of `sids` off what `file` is open on, that object alone. Nothing to
/// take writes nothing, so a handle that may only read the DACL ([`open_to_strip`]) is enough
/// then.
fn strip(file: &File, path: &Path, sids: &[PSID]) -> Result<()> {
    let (dacl, sd) = dacl(file, path)?;
    let named = |one: PSID| {
        sids.iter().copied().any(|s| {
            // SAFETY: `sids` are live with the caller; `one` lies in the DACL `sd` keeps.
            unsafe { EqualSid(s, one) }.is_ok()
        })
    };
    let held: Vec<u32> = allowed_aces(dacl)?
        .iter()
        .filter(|ace| named(ace.sid))
        .map(|ace| ace.index)
        .collect();
    if held.is_empty() {
        return Ok(());
    }
    for index in held.into_iter().rev() {
        // SAFETY: `dacl` is the writable ACL `sd` owns. Highest index first, so each one still
        // names its ACE.
        unsafe { DeleteAce(dacl, index) }.context("DeleteAce")?;
    }
    put(file, path, dacl, &sd)
}

#[cfg(test)]
mod tests {
    use super::{each_file, place, place_link, take, take_link, READ_MASK};
    use std::path::{Path, PathBuf};

    const PKG: &str = "S-1-15-3-1024-1-2-3-4-5-6-7-11";

    /// A scratch folder by its real path: TEMP may be spelled `ADMINI~1`, which no final path is.
    /// Without `\\?\`, which `mklink` does not take.
    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap();
        let root = PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        (tmp, root)
    }

    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// What `path`'s own DACL gives [`PKG`].
    fn rights(path: &Path) -> u32 {
        use windows::Win32::Security::Authorization::SE_FILE_OBJECT;
        let name = path.to_string_lossy();
        crate::windows::registry_ace::rights(&name, SE_FILE_OBJECT, PKG).unwrap()
    }

    /// A revoke on a folder whose DACL it may not change still reads it and, with nothing to
    /// take, writes nothing. Edits ACLs, so `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_take_with_nothing_held_needs_no_right_to_change() {
        let (_tmp, root) = scratch();
        let dir = root.join("shut");
        std::fs::create_dir(&dir).unwrap();
        // OWNER RIGHTS denied WRITE_DAC: the owner loses its implicit right to change the DACL.
        let deny = std::process::Command::new("icacls")
            .arg(&dir)
            .args(["/deny", "*S-1-3-4:(WDAC)"])
            .output()
            .unwrap();
        assert!(deny.status.success());
        assert!(take(&dir, &[PKG]).unwrap());
    }

    /// A folder renamed away and replaced by a junction is refused by `place` and by `take`, and
    /// the folder the junction leads to keeps its DACL. Files listed through a junction lie
    /// elsewhere and get nothing. Edits ACLs, so `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_folder_swapped_for_a_junction_is_refused() {
        let (_tmp, root) = scratch();
        let (judged, other) = (root.join("a"), root.join("b"));
        for dir in [&judged, &other] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("f"), b"x").unwrap();
        }
        std::fs::rename(&judged, root.join("a.old")).unwrap();
        junction(&judged, &other);
        assert!(place(&judged, &[PKG]).is_err());
        assert_eq!(rights(&other) & READ_MASK, 0);
        assert_eq!(rights(&other.join("f")) & READ_MASK, 0);

        place(&other, &[PKG]).unwrap();
        assert!(!take(&judged, &[PKG]).unwrap());
        assert_eq!(
            rights(&other) & READ_MASK,
            READ_MASK,
            "the target keeps its ACE"
        );

        let acted = std::cell::Cell::new(0);
        each_file(&judged, false, |_, _| {
            acted.set(acted.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(acted.get(), 0);
    }

    /// A file with a second name gets no ACE from `place`, and keeps one it holds through `take`.
    /// Edits ACLs, so `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_hard_linked_file_keeps_its_dacl() {
        let (_tmp, root) = scratch();
        let dir = root.join("lib");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("plain"), b"x").unwrap();
        std::fs::write(root.join("outside"), b"x").unwrap();
        std::fs::hard_link(root.join("outside"), dir.join("twin")).unwrap();
        place(&dir, &[PKG]).unwrap();
        assert_eq!(rights(&dir.join("plain")) & READ_MASK, READ_MASK);
        assert_eq!(rights(&dir.join("twin")) & READ_MASK, 0);

        let grant = std::process::Command::new("icacls")
            .arg(root.join("outside"))
            .args(["/grant:r", &format!("*{PKG}:(RX)")])
            .output()
            .unwrap();
        assert!(grant.status.success());
        assert!(take(&dir, &[PKG]).unwrap());
        assert_eq!(rights(&dir.join("plain")) & READ_MASK, 0);
        assert_eq!(rights(&root.join("outside")) & READ_MASK, READ_MASK);
    }

    /// A link whose parent was swapped for a junction lies elsewhere: `place_link` refuses it and
    /// `take_link` changes nothing. Edits ACLs, so `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_link_under_a_swapped_parent_is_refused() {
        let (_tmp, root) = scratch();
        let (parent, other) = (root.join("p"), root.join("q"));
        let target = root.join("t");
        for dir in [&parent, &other, &target] {
            std::fs::create_dir(dir).unwrap();
        }
        junction(&parent.join("link"), &target);
        junction(&other.join("link"), &target);
        std::fs::rename(&parent, root.join("p.old")).unwrap();
        junction(&parent, &other);
        let link = parent.join("link");
        assert!(place_link(&link, &[PKG]).is_err());
        assert_eq!(super::link_rights(&other.join("link"), PKG).unwrap(), 0);
        assert!(!take_link(&link, &[PKG]).unwrap());
    }
}
