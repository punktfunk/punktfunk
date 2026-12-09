//! Cross-process ownership guards for pf-vdisplay management.
//!
//! A host claims one scope: `punktfunk-vdisplay-manager` for the console, or
//! `punktfunk-vdisplay-manager-seat-<slot>` for a reserved seat connector. Distinct slots
//! coexist; a second owner of one scope fails. The claim is a mutex in the private namespace
//! `punktfunk-vdisplay`. Only a token with Administrators enabled at High integrity or above
//! (SYSTEM, an elevated administrator) can create or open that namespace, so no other account
//! can take or block the claim.
//!
//! The host also holds the scope's `Global\` name, so an older host, which knows only that
//! name, refuses. A `Global\` name another account holds is skipped with a warning. When the
//! namespace can't be made, the host takes the strict `Global\` claim alone. Every claim lasts
//! for the process lifetime and the OS releases it on exit. Failed claims are not memoized.

use super::*;
use pf_paths_win::SecurityAttributes;
use std::os::windows::io::AsRawHandle;
use windows::core::{Owned, HSTRING, PCWSTR};
use windows::Win32::Foundation::{E_ACCESSDENIED, HLOCAL};
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::System::Threading::{
    AddIntegrityLabelToBoundaryDescriptor, AddSIDToBoundaryDescriptor, CreateBoundaryDescriptorW,
    CreatePrivateNamespaceW, DeleteBoundaryDescriptor, OpenPrivateNamespaceW,
};

/// The private namespace's name, which is also its prefix in object names.
const NAMESPACE: &str = "punktfunk-vdisplay";
/// Full access for SYSTEM and Administrators only, on the namespace and on every mutex.
const SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)";

/// Process-global claim (`None` until claimed). The serve path claims its console or
/// fixed-seat scope before a session opens the backend.
static INSTANCE: Mutex<Option<Claim>> = Mutex::new(None);

/// True once this process holds the namespace. Kernelbase resolves the prefix through the
/// namespace handle for the process lifetime, so that handle is never closed and the prefix
/// is never registered twice.
static NAMESPACE_OPEN: Mutex<bool> = Mutex::new(false);

/// A held scope. `_scope` is the namespaced mutex, or the `Global\` one when `namespaced` is
/// false; `_legacy` is the `Global\` mutex beside a namespaced claim, when this host took it.
struct Claim {
    _scope: OwnedHandle,
    _legacy: Option<OwnedHandle>,
    namespaced: bool,
}

/// The scope name, with neither the namespace nor the `Global\` prefix.
fn instance_name_for(plan: crate::identity::WindowsSlotPlan) -> String {
    match plan.seat_slot() {
        Some(slot) => format!("punktfunk-vdisplay-manager-seat-{slot}"),
        None => "punktfunk-vdisplay-manager".to_string(),
    }
}

fn instance_name() -> Result<String> {
    process_slot_plan()
        .map(instance_name_for)
        .map_err(anyhow::Error::new)
}

/// Claims this process's scope once. A failed claim is retried on the next call.
pub(super) fn claim_instance() -> Result<()> {
    let mut g = INSTANCE.lock().unwrap();
    if g.is_none() {
        let scope = instance_name()?;
        let claim = acquire(&scope)?;
        tracing::info!(scope = %scope, namespaced = claim.namespaced, "pf-vdisplay scope claimed");
        *g = Some(claim);
    }
    Ok(())
}

/// Claims early so a duplicate console or seat owner loses before a client
/// arrives. Failure stays visible and the later backend open fails again.
pub fn claim_instance_eagerly() {
    if let Err(e) = claim_instance() {
        tracing::warn!("pf-vdisplay instance claim failed at startup: {e:#}");
    }
}

/// Claims `scope` in the private namespace, then its `Global\` name for older hosts. Any
/// namespace error, and any namespaced create error but "exists" or ACCESS_DENIED, falls back
/// to the strict `Global\` claim.
fn acquire(scope: &str) -> Result<Claim> {
    let global = format!(r"Global\{scope}");
    let global_only = |global: &str| -> Result<Claim> {
        Ok(Claim {
            _scope: acquire_single_instance(global)?,
            _legacy: None,
            namespaced: false,
        })
    };
    if let Err((stage, e)) = open_namespace() {
        if stage == "open" && e.code() == E_ACCESSDENIED {
            tracing::warn!(
                error = %e,
                "pf-vdisplay private namespace exists but opening it was denied"
            );
        } else {
            tracing::warn!(stage, error = %e, "pf-vdisplay private namespace unavailable");
        }
        return global_only(&global);
    }

    let name = format!(r"{NAMESPACE}\{scope}");
    let sa = security_attributes()?;
    let scope_mutex = match create_mutex(&sa, &name) {
        Ok((handle, false)) => handle,
        Ok((_, true)) => anyhow::bail!(in_use(&name)),
        Err(e) if e.code() == E_ACCESSDENIED => anyhow::bail!(in_use(&name)),
        Err(e) => {
            tracing::warn!(
                name = %name,
                error = %e,
                "pf-vdisplay namespaced scope mutex not created"
            );
            return global_only(&global);
        }
    };
    let (seen, held) = match create_mutex(&sa, &global) {
        Ok((handle, false)) => (LegacySeen::Created, Some(handle)),
        Ok((handle, true)) => (
            LegacySeen::Existed(object_owner_sid(HANDLE(handle.as_raw_handle()))),
            None,
        ),
        Err(_) => (LegacySeen::Failed, None),
    };
    let legacy = match legacy_verdict(seen) {
        Legacy::Held => held,
        Legacy::Sibling => anyhow::bail!(in_use(&global)),
        Legacy::Squat => {
            tracing::warn!(name = %global, "pf-vdisplay global scope name held by another account");
            None
        }
    };
    Ok(Claim {
        _scope: scope_mutex,
        _legacy: legacy,
        namespaced: true,
    })
}

/// What creating the `Global\` mutex of a scope met.
enum LegacySeen {
    Created,
    /// A mutex was there. Its owner SID as SDDL, `None` when unreadable.
    Existed(Option<String>),
    /// Any error: a DACL that denies this host, or another object type under the name.
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
enum Legacy {
    Held,
    Sibling,
    Squat,
}

/// Reads the `Global\` name beside a namespaced claim. A host's mutex grants SYSTEM and
/// Administrators full access, so a host token always opens it and reads a privileged owner.
/// A failed open or another owner is a squat, which the claim skips.
fn legacy_verdict(seen: LegacySeen) -> Legacy {
    match seen {
        LegacySeen::Created => Legacy::Held,
        LegacySeen::Existed(None) => Legacy::Sibling,
        LegacySeen::Existed(Some(owner)) if is_privileged_sid(&owner) => Legacy::Sibling,
        LegacySeen::Existed(Some(_)) | LegacySeen::Failed => Legacy::Squat,
    }
}

/// Holds the `punktfunk-vdisplay` namespace in this process: creates it, or opens the one a
/// running host made. Three tries 50 ms apart cover a dying host's namespace vanishing between
/// the create and the open. The error names the failed stage: "boundary", "create" or "open".
fn open_namespace() -> std::result::Result<(), (&'static str, windows::core::Error)> {
    let mut open = NAMESPACE_OPEN.lock().unwrap();
    if *open {
        return Ok(());
    }
    let boundary = Boundary::new().map_err(|e| ("boundary", e))?;
    let sa = SecurityAttributes::new(SDDL).map_err(|e| ("create", e))?;
    let prefix = HSTRING::from(NAMESPACE);
    let mut attempt = 1;
    loop {
        // SAFETY: `sa`, `boundary` and `prefix` outlive the call. The returned handle stays open
        // on purpose (see `NAMESPACE_OPEN`), and `from_thread` reads the error right after.
        let created = unsafe {
            CreatePrivateNamespaceW(
                Some(sa.as_ptr()),
                boundary.handle.0,
                PCWSTR(prefix.as_ptr()),
            )
        };
        if !created.is_invalid() {
            *open = true;
            return Ok(());
        }
        let e = windows::core::Error::from_thread();
        if e.code() != ERROR_ALREADY_EXISTS.to_hresult() {
            return Err(("create", e));
        }
        // SAFETY: `boundary` and `prefix` outlive the call. The returned handle stays open on
        // purpose (see `NAMESPACE_OPEN`), and `from_thread` reads the error right after.
        let opened = unsafe { OpenPrivateNamespaceW(boundary.handle.0, PCWSTR(prefix.as_ptr())) };
        if !opened.is_invalid() {
            *open = true;
            return Ok(());
        }
        let e = windows::core::Error::from_thread();
        if e.code() == E_ACCESSDENIED || attempt == 3 {
            return Err(("open", e));
        }
        attempt += 1;
        thread::sleep(Duration::from_millis(50));
    }
}

/// The namespace's boundary descriptor: its name, Administrators and the High integrity label.
/// A token joins only with Administrators enabled and at High integrity or above.
struct Boundary {
    handle: HANDLE,
}

impl Boundary {
    fn new() -> windows::core::Result<Self> {
        let name = HSTRING::from(NAMESPACE);
        // SAFETY: `name` is NUL-terminated and outlives the call.
        let handle = unsafe { CreateBoundaryDescriptorW(PCWSTR(name.as_ptr()), 0) };
        if handle.is_invalid() {
            return Err(windows::core::Error::from_thread());
        }
        let mut boundary = Self { handle };
        let admins = sid("S-1-5-32-544")?;
        let high = sid("S-1-16-12288")?;
        // SAFETY: `boundary.handle` is the live descriptor, and a call that grows it stores the new
        // one there. Both SIDs are valid and outlive the calls, which copy them.
        unsafe {
            AddSIDToBoundaryDescriptor(&mut boundary.handle, PSID(admins.0))?;
            AddIntegrityLabelToBoundaryDescriptor(&mut boundary.handle, PSID(high.0))?;
        }
        Ok(boundary)
    }
}

impl Drop for Boundary {
    fn drop(&mut self) {
        // SAFETY: `self.handle` is the descriptor `CreateBoundaryDescriptorW` returned, as the last
        // `Add*` call left it. Nothing else frees it.
        unsafe { DeleteBoundaryDescriptor(self.handle) }
    }
}

/// `text`, a SID in string form, in a block the returned guard frees.
fn sid(text: &str) -> windows::core::Result<Owned<HLOCAL>> {
    let wide = HSTRING::from(text);
    let mut psid = PSID::default();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `psid` is a live out-parameter.
    unsafe { ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut psid)? };
    // SAFETY: ConvertStringSidToSidW allocates with LocalAlloc; `Owned` frees it once.
    Ok(unsafe { Owned::new(HLOCAL(psid.0)) })
}

fn security_attributes() -> Result<SecurityAttributes> {
    SecurityAttributes::new(SDDL)
        .context("build the pf-vdisplay single-instance security descriptor")
}

fn in_use(name: &str) -> String {
    format!(
        "another punktfunk-host process already owns pf-vdisplay scope `{name}` — refusing to \
         touch that connector scope until the other process exits"
    )
}

/// Creates the mutex `name` with `sa`, or opens the existing one with full access; `true`
/// means it existed. Every claim's handle comes from here.
fn create_mutex(sa: &SecurityAttributes, name: &str) -> windows::core::Result<(OwnedHandle, bool)> {
    let wide = HSTRING::from(name);
    // SAFETY: `wide` and `sa` outlive the call. `GetLastError` is read right after a successful
    // `CreateMutexW`, and the checked handle gets its one `OwnedHandle` owner.
    unsafe {
        let handle = CreateMutexW(Some(sa.as_ptr()), false, PCWSTR(wide.as_ptr()))?;
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        Ok((OwnedHandle::from_raw_handle(handle.0 as _), existed))
    }
}

/// The strict claim on the `Global\` name `name` alone, for a host without the namespace. It
/// refuses whenever the name exists, and says whether a host or another account holds it.
fn acquire_single_instance(name: &str) -> Result<OwnedHandle> {
    // Any account can create a mutex or an event under `Global\`. Ours grants only SYSTEM and
    // Administrators (`D:P`), and an existing name's owner tells a sibling host from a squat.
    let sa = security_attributes()?;
    let (owned, already) = match create_mutex(&sa, name) {
        Ok(claimed) => claimed,
        // ACCESS_DENIED can be a live host, a squat, or a token without rights on the name.
        Err(e) if e.code() == E_ACCESSDENIED => anyhow::bail!(
            "{}. If no matching punktfunk-host is running, this process lacks rights \
             on `{name}` (run elevated or as the installed service account), or that name is \
             squatted by another process. Sysinternals `handle.exe -a \
             punktfunk-vdisplay-manager` tells a holder from a missing privilege",
            in_use(name)
        ),
        Err(e) => return Err(e).with_context(|| format!("CreateMutexW({name})")),
    };
    if already {
        // DACL access does not identify the creator. An owner outside the
        // privileged host accounts is a squat, not a sibling host.
        if let Some(owner) = object_owner_sid(HANDLE(owned.as_raw_handle())) {
            if !is_privileged_sid(&owner) {
                anyhow::bail!(
                    "pf-vdisplay scope `{name}` is held by a non-administrative process (owner \
                     SID {owner}); treating the name as squatted and refusing driver access"
                );
            }
        }
        anyhow::bail!(in_use(name));
    }
    Ok(owned)
}

/// Owner SID of a kernel object as SDDL. `None` when unreadable (handle
/// lacks READ_CONTROL) — treated as unknown, never as fine.
fn object_owner_sid(h: HANDLE) -> Option<String> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::OWNER_SECURITY_INFORMATION;

    let mut owner = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `h` is the live mutex handle; the out-params are live locals; `sd` is the single
    // allocation and is LocalFree'd below.
    let rc = unsafe {
        GetSecurityInfo(
            h,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut sd),
        )
    };
    let out = if rc.is_ok() && !owner.is_invalid() {
        let mut sid_str = windows::core::PWSTR::null();
        // SAFETY: `owner` points into `sd` and is a valid SID; `sid_str` is a live out-param whose
        // LocalAlloc'd string is freed immediately below.
        unsafe {
            if ConvertSidToStringSidW(owner, &mut sid_str).is_ok() && !sid_str.is_null() {
                let text = sid_str.to_string().unwrap_or_default();
                let _ = LocalFree(Some(HLOCAL(sid_str.0 as _)));
                Some(text)
            } else {
                None
            }
        }
    } else {
        None
    };
    // SAFETY: `sd` is the LocalAlloc'd descriptor GetSecurityInfo returned (null when it failed,
    // which LocalFree tolerates).
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
    out
}

/// SYSTEM, BUILTIN\Administrators, or an NT SERVICE SID (`S-1-5-80-…`).
///
/// Narrow on purpose: this decides sibling host vs squat. A `S-1-5-32-`
/// prefix or any `S-1-5-21-…` domain account reclassifies a non-admin
/// squatter as one of ours. LocalService (`S-1-5-19`) and NetworkService
/// (`S-1-5-20`) are excluded: a console host's plugin runner is LocalService,
/// so a name owned by it is a plugin, not a host.
fn is_privileged_sid(sid: &str) -> bool {
    matches!(sid, "S-1-5-18" | "S-1-5-32-544") || sid.starts_with("S-1-5-80-")
}

#[cfg(test)]
mod tests {
    use super::{
        acquire, acquire_single_instance, create_mutex, instance_name_for, is_privileged_sid,
        legacy_verdict, open_namespace, Legacy, LegacySeen,
    };
    use crate::identity::WindowsSlotPlan;
    use pf_paths_win::SecurityAttributes;
    use std::os::windows::io::OwnedHandle;

    #[test]
    fn console_and_seat_owners_have_disjoint_mutex_scopes() {
        let console = "punktfunk-vdisplay-manager";
        assert_eq!(instance_name_for(WindowsSlotPlan::Unreserved), console);
        assert_eq!(
            instance_name_for(WindowsSlotPlan::ReservedConsole(11)),
            console
        );
        assert_eq!(
            instance_name_for(WindowsSlotPlan::Seat(12)),
            "punktfunk-vdisplay-manager-seat-12"
        );
        assert_ne!(
            instance_name_for(WindowsSlotPlan::Seat(12)),
            instance_name_for(WindowsSlotPlan::Seat(13))
        );
    }

    /// Widening is silent: a squat starts reading as a sibling host.
    #[test]
    fn is_privileged_sid_accepts_system_admins_and_service_sids_only() {
        assert!(is_privileged_sid("S-1-5-18"), "SYSTEM");
        assert!(is_privileged_sid("S-1-5-32-544"), "BUILTIN\\Administrators");
        assert!(
            is_privileged_sid("S-1-5-80-3139157870-2983391045-3678747466-658725712-1809340420"),
            "an NT SERVICE\\… per-service SID"
        );

        assert!(!is_privileged_sid("S-1-5-32-545"), "BUILTIN\\Users");
        assert!(
            !is_privileged_sid("S-1-5-21-1004336348-1177238915-682003330-1001"),
            "a local/domain user account"
        );
        assert!(!is_privileged_sid("S-1-5-19"), "LocalService");
        assert!(!is_privileged_sid("S-1-5-20"), "NetworkService");
        assert!(
            !is_privileged_sid(""),
            "an unreadable owner is never 'fine'"
        );
        // `S-1-5-80` without the trailing dash is a different SID string;
        // `S-1-5-8` (Proxy) must not slip in under a loosened prefix.
        assert!(!is_privileged_sid("S-1-5-8"), "Proxy");
        assert!(!is_privileged_sid("S-1-5-800-1"), "not a service SID");
    }

    /// Beside a namespaced claim, only a host's own mutex refuses; a squat never does.
    #[test]
    fn the_global_name_reads_as_held_sibling_or_squat() {
        let owned_by = |sid: &str| legacy_verdict(LegacySeen::Existed(Some(sid.to_string())));
        assert_eq!(legacy_verdict(LegacySeen::Created), Legacy::Held);
        assert_eq!(owned_by("S-1-5-18"), Legacy::Sibling, "SYSTEM");
        assert_eq!(owned_by("S-1-5-32-544"), Legacy::Sibling, "Administrators");
        assert_eq!(
            owned_by("S-1-5-80-3139157870-2983391045-3678747466-658725712-1809340420"),
            Legacy::Sibling,
            "NT SERVICE"
        );
        assert_eq!(
            legacy_verdict(LegacySeen::Existed(None)),
            Legacy::Sibling,
            "an unreadable owner"
        );
        assert_eq!(
            owned_by("S-1-5-21-1004336348-1177238915-682003330-1001"),
            Legacy::Squat,
            "a user account"
        );
        assert_eq!(owned_by("S-1-5-19"), Legacy::Squat, "LocalService");
        assert_eq!(
            legacy_verdict(LegacySeen::Failed),
            Legacy::Squat,
            "a denying DACL or another object type"
        );
    }

    /// A scope no real host uses, unique to this test process.
    fn test_scope(tag: &str) -> String {
        format!("punktfunk-vdisplay-test-{}-{tag}", std::process::id())
    }

    /// Holds a mutex at the `Global\` name of `scope` with the descriptor `sddl`.
    fn hold_global(scope: &str, sddl: &str) -> OwnedHandle {
        let sa = SecurityAttributes::new(sddl).unwrap();
        let (handle, existed) = create_mutex(&sa, &format!(r"Global\{scope}")).unwrap();
        assert!(!existed, "{scope} is already held");
        handle
    }

    #[test]
    #[ignore = "needs SYSTEM or an elevated administrator"]
    fn a_scope_claims_in_the_namespace_once() {
        let a = test_scope("a");
        let first = acquire(&a).unwrap();
        assert!(first.namespaced, "the claim fell back to the global name");
        let Err(e) = acquire(&a) else {
            panic!("a second claim of one scope succeeded")
        };
        let e = format!("{e:#}");
        assert!(e.contains(r"punktfunk-vdisplay\"), "{e}");
        assert!(!e.contains(r"Global\"), "{e}");
        assert!(acquire(&test_scope("b")).unwrap().namespaced);
    }

    #[test]
    #[ignore = "needs SYSTEM or an elevated administrator"]
    fn a_denying_mutex_on_the_global_name_does_not_block_the_claim() {
        let scope = test_scope("c");
        let _squat = hold_global(&scope, "D:P(A;;GA;;;LS)");
        assert!(
            acquire_single_instance(&format!(r"Global\{scope}")).is_err(),
            "the global-only claim refuses the squat"
        );
        assert!(acquire(&scope).unwrap().namespaced);
    }

    #[test]
    #[ignore = "needs SYSTEM or an elevated administrator"]
    fn an_event_on_the_global_name_does_not_block_the_claim() {
        use std::os::windows::io::FromRawHandle;
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::System::Threading::CreateEventW;

        let scope = test_scope("d");
        let global = format!(r"Global\{scope}");
        let wide = HSTRING::from(global.as_str());
        // SAFETY: `wide` outlives the call, and the checked handle gets its one `OwnedHandle`
        // owner.
        let _squat = unsafe {
            let event = CreateEventW(None, true, false, PCWSTR(wide.as_ptr())).unwrap();
            OwnedHandle::from_raw_handle(event.0 as _)
        };
        assert!(
            acquire_single_instance(&global).is_err(),
            "the global-only claim refuses the event"
        );
        assert!(acquire(&scope).unwrap().namespaced);
    }

    #[test]
    #[ignore = "needs SYSTEM or an elevated administrator"]
    fn an_admin_owned_global_mutex_still_refuses() {
        let scope = test_scope("e");
        let _older_host = hold_global(&scope, "O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)");
        let Err(e) = acquire(&scope) else {
            panic!("claimed beside an older host's mutex")
        };
        assert!(format!("{e:#}").contains(r"Global\"), "{e:#}");
    }

    /// Without the namespace, the claim falls back to the strict `Global\` name.
    #[test]
    #[ignore = "needs a token without Administrators enabled, and no host running"]
    fn a_token_without_administrators_cannot_create_the_namespace() {
        let Err((stage, e)) = open_namespace() else {
            panic!("a token without Administrators holds the namespace")
        };
        assert_eq!(stage, "create", "{e}");
        let claim = acquire(&test_scope("f")).unwrap();
        assert!(!claim.namespaced);
    }
}
