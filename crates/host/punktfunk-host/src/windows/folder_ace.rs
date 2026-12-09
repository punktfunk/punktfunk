//! A folder's read ACE and its files', with no walk. icacls and `SetNamedSecurityInfoW` rewrite the
//! whole tree below a folder however little changed, so a plugin that reads only a folder's own
//! files goes through `SetKernelObjectSecurity`, which never descends: the folder, then each file
//! in it. A file made there later inherits the folder's ACE. Each DACL is read and written through
//! one handle, so the write lands on the object that was read even if its name now leads
//! elsewhere. A junction or symbolic link gets its ACE through a handle opened on the link itself:
//! one opened through the link reaches the target. Never `TreeSetNamedSecurityInfoW`: it lifts
//! the protection off a child folder.

use super::registry_ace::{allowed_aces, parse_sid, rights_in, sid_trustee};
use anyhow::{Context, Result};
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
    PSECURITY_DESCRIPTOR, PSID, SECURITY_DESCRIPTOR, SECURITY_DESCRIPTOR_CONTROL,
    SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ACCESS_RIGHTS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL, SECURITY_IDENTIFICATION,
    WRITE_DAC,
};

/// `(RX)`: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE.
pub(crate) const READ_MASK: u32 = 0x0012_00A9;

/// Each merge starts from the DACL it read, so two at once would drop one of the ACEs.
static MERGE: Mutex<()> = Mutex::new(());

/// A parsed SID, allocated until its guard drops.
type Sid = (PSID, Owned<HLOCAL>);

/// Each SID may read `dir` and the files directly in it, its earlier ACE there replaced. A file
/// Windows refuses is logged and skipped.
pub(crate) fn place(dir: &Path, sids: &[&str]) -> Result<()> {
    let parsed = parse(sids)?;
    {
        let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
        let folder = ACE_FLAGS(OBJECT_INHERIT_ACE.0 | NO_PROPAGATE_INHERIT_ACE.0);
        merge(dir, false, &entries(&parsed, folder))?;
    }
    let own = entries(&parsed, NO_INHERITANCE);
    each_file(dir, |file| merge(file, false, &own))
}

/// Each SID may read `link` itself: the junction or symbolic link object, nothing it points at.
/// A link has nothing below it, so the ACE inherits nowhere.
pub(crate) fn place_link(link: &Path, sids: &[&str]) -> Result<()> {
    let parsed = parse(sids)?;
    let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
    merge(link, true, &entries(&parsed, NO_INHERITANCE))
}

/// Every ACE of each SID comes off `dir` and the files directly in it, inherited ones too: a file
/// made after the grant holds only that. A folder that is gone has nothing to remove.
pub(crate) fn take(dir: &Path, sids: &[&str]) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let parsed = parse(sids)?;
    let psids = psids(&parsed);
    {
        let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
        strip(dir, false, &psids)?;
    }
    each_file(dir, |file| strip(file, false, &psids))
}

/// Every ACE of each SID comes off `link` itself. A link that is gone has nothing to remove.
pub(crate) fn take_link(link: &Path, sids: &[&str]) -> Result<()> {
    if std::fs::symlink_metadata(link).is_err() {
        return Ok(());
    }
    let parsed = parse(sids)?;
    let _one = MERGE.lock().unwrap_or_else(|poison| poison.into_inner());
    strip(link, true, &psids(&parsed))
}

/// The access mask `link`'s own DACL gives `sid`, the link not followed.
pub(crate) fn link_rights(link: &Path, sid: &str) -> Result<u32> {
    let file = open(link, true, READ_CONTROL)?;
    let (dacl, _sd) = dacl(&file, link)?;
    rights_in(dacl, sid)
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

/// `act` on each plain file directly in `dir`. A file it fails on is counted and logged, and
/// the rest go on.
fn each_file(dir: &Path, act: impl Fn(&Path) -> Result<()>) -> Result<()> {
    let (mut refused, mut first) = (0u32, None);
    let listed = std::fs::read_dir(dir).with_context(|| format!("list {}", dir.display()))?;
    for entry in listed.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        if let Err(e) = act(&entry.path()) {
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

/// `entries` merged into the DACL of `path`, on it alone, read and written through one handle.
/// With `link`, the link itself.
fn merge(path: &Path, link: bool, entries: &[EXPLICIT_ACCESS_W]) -> Result<()> {
    let file = open(path, link, READ_CONTROL | WRITE_DAC)?;
    let (old, sd) = dacl(&file, path)?;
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
    put(&file, path, new, &sd)
}

/// Every ACCESS_ALLOWED ACE of `sids` off `path` alone, read and written through one handle.
/// With `link`, the link itself. Nothing to take writes nothing, so where Windows refuses the
/// change the handle only reads.
fn strip(path: &Path, link: bool, sids: &[PSID]) -> Result<()> {
    let file = match open(path, link, READ_CONTROL | WRITE_DAC) {
        Err(e) if denied(&e) => open(path, link, READ_CONTROL)?,
        opened => opened?,
    };
    let (dacl, sd) = dacl(&file, path)?;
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
    put(&file, path, dacl, &sd)
}

/// The open failed on access denied.
fn denied(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32))
}

#[cfg(test)]
mod tests {
    /// A revoke on a folder whose DACL it may not change still reads it and, with nothing to
    /// take, writes nothing. Edits ACLs, so `--ignored`.
    #[test]
    #[ignore = "edits ACLs; run on a Windows box"]
    fn a_take_with_nothing_held_needs_no_right_to_change() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("shut");
        std::fs::create_dir(&dir).unwrap();
        // OWNER RIGHTS denied WRITE_DAC: the owner loses its implicit right to change the DACL.
        let deny = std::process::Command::new("icacls")
            .arg(&dir)
            .args(["/deny", "*S-1-3-4:(WDAC)"])
            .output()
            .unwrap();
        assert!(deny.status.success());
        let pkg = "S-1-15-3-1024-1-2-3-4-5-6-7-11";
        super::take(&dir, &[pkg]).unwrap();
    }
}
