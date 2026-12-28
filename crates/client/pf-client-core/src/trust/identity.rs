//! This client's mTLS identity: the key pair it presents, the owner-only key file, the
//! label hosts file it under, and the two ways a host is paired, the SPAKE2 PIN ceremony
//! ([`pair_and_save`]) and a request for access ([`request_access_and_save`]), each ending in
//! its save.

use super::{config_dir, same_pin, save_paired, KnownHost, KnownHosts, Paired, StoreLock};
use crate::connect::{CardKey, HostTarget};
use anyhow::{anyhow, Context as _, Result};
use punktfunk_core::client::{NativeClient, PairedHost, PqPin, PqTrust};
use punktfunk_core::quic::endpoint;
use punktfunk_core::PunktfunkError;

/// [`load_or_create_identity_in`] this client's config folder, which is owner-only (0700 on
/// Unix) too: the folder is this client's own.
pub fn load_or_create_identity() -> Result<(String, String)> {
    identity_in(&config_dir()?, P256, Folder::Own)
}

/// [`load_or_create_pq_identity_in`] this client's config folder, read once a process.
pub fn load_or_create_pq_identity() -> Result<&'static (String, String)> {
    static PQ: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
    if let Some(pq) = PQ.get() {
        return Ok(pq);
    }
    let pq = identity_in(&config_dir()?, MLDSA87, Folder::Own)?;
    Ok(PQ.get_or_init(|| pq))
}

/// The persistent mTLS identity in `dir`, generated once and presented on every connect.
///
/// The private key is owner-only wherever the directory is: Unix uses mode 0600, unless its
/// file system has no permission bits. Windows drops inherited ACEs and grants the account this
/// process runs as, including when `PUNKTFUNK_CONFIG_DIR` points outside `%APPDATA%`. `dir` keeps its mode: a
/// TV app's data folder is its install folder, which the launcher reads.
///
/// A missing pair, or one no connect can present (a PEM cut short by a crash or a full disk,
/// a key that does not belong to its certificate), is replaced: it could never have connected.
/// A file that exists but can't be read is an error, and the pair stays. One process at a
/// time reads or writes the pair, so none sees another's half-written key.
pub fn load_or_create_identity_in(dir: &std::path::Path) -> Result<(String, String)> {
    identity_in(dir, P256, Folder::Callers)
}

/// This client's ML-DSA-87 identity in `dir`, made once beside the P-256 pair and kept the
/// same way. A host holds it as this client's pin once it answered the offer. Reads the files
/// on every call.
pub fn load_or_create_pq_identity_in(dir: &std::path::Path) -> Result<(String, String)> {
    identity_in(dir, MLDSA87, Folder::Callers)
}

/// Whose folder an identity lives in: this client's config folder, locked owner-only beside
/// the key, or a folder the caller hands in, which keeps its mode.
#[derive(Clone, Copy, PartialEq)]
enum Folder {
    Own,
    Callers,
}

/// An identity's certificate file, key file, and how a missing pair is made.
type Pair = (
    &'static str,
    &'static str,
    fn() -> endpoint::anyhow_result::Result<(String, String)>,
);
const P256: Pair = (
    "client-cert.pem",
    "client-key.pem",
    endpoint::generate_identity,
);
const MLDSA87: Pair = (
    "client-mldsa87-cert.pem",
    "client-mldsa87-key.pem",
    endpoint::generate_identity_mldsa87,
);

/// This client's ML-DSA-87 identity and the ML-DSA-87 pin it holds for the host named
/// `name`, for a connect ([`punktfunk_core::client::ConnectParams::pq`]). A host with no
/// record here is offered the identity too; the session keeps the host's answer once the
/// record exists ([`keep_pq_pin`]). `Ok(None)` when the identity can't be read and no
/// confirmed pin is held: the connect stays on P-256, and the host answers. With a confirmed
/// pin that is `PairAgain`, because the host admits only the ML-DSA-87 certificate and a
/// pairing starts the record over.
pub fn pq_trust(name: &[u8; 32]) -> Result<Option<PqTrust>, PunktfunkError> {
    let held = KnownHosts::load()
        .find_by_fp(&super::hex(name))
        .and_then(KnownHost::pq);
    pq_trust_of(pq_identity_or_log(), held)
}

/// What a connect is given ([`PqTrust`]) for this client's ML-DSA-87 identity, `None` when it
/// can't be read, and the pin the host's record holds. Without the identity the connect stays on
/// P-256 and the host answers, except under a confirmed pin: the host admits only the ML-DSA-87
/// certificate there, so that is `PairAgain`.
pub fn pq_trust_of(
    identity: Option<&(String, String)>,
    held: Option<PqPin>,
) -> Result<Option<PqTrust>, PunktfunkError> {
    match (identity, held) {
        (Some(identity), host_pin) => Ok(Some(PqTrust {
            identity: identity.clone(),
            host_pin,
        })),
        (None, Some(PqPin::Confirmed(_))) => Err(PunktfunkError::Rejected(
            punktfunk_core::reject::RejectReason::PairAgain,
            Default::default(),
        )),
        (None, _) => Ok(None),
    }
}

/// [`load_or_create_pq_identity`], with a failure logged and read as no identity.
fn pq_identity_or_log() -> Option<&'static (String, String)> {
    load_or_create_pq_identity()
        .inspect_err(
            |e| tracing::warn!(error = %format!("{e:#}"), "ML-DSA-87 identity unavailable"),
        )
        .ok()
}

/// Keep what a connect to the host named `name` changed of its ML-DSA-87 pin
/// ([`NativeClient::pq_pin`]). `false` when no record here names the host yet. A failed save
/// is logged and reads `true`: the next connect offers again.
pub fn keep_pq_pin(name: &[u8; 32], pin: PqPin) -> bool {
    let name = super::hex(name);
    let kept = KnownHosts::update_if(|known| {
        let named = |h: &&mut KnownHost| same_pin(&h.fp_hex, &name) == Some(true);
        known.hosts.iter_mut().find(named)?.set_pq(Some(pin));
        Some(())
    });
    kept.unwrap_or_else(|e| {
        tracing::warn!(error = %format!("{e:#}"), "host's ML-DSA-87 pin not saved");
        Some(())
    })
    .is_some()
}

/// [`keep_pq_pin`] under `name`, as the hook a connect hands a pin it can't return
/// (`ConnectParams::on_pq_pin`).
pub fn pq_keep(name: [u8; 32]) -> punktfunk_core::client::PqKeep {
    std::sync::Arc::new(move |pin| {
        keep_pq_pin(&name, pin);
    })
}

/// The identity and pin a management call to the host named `name` goes out with: this
/// client's ML-DSA-87 identity and the host's ML-DSA-87 pin once it holds one, else `identity`
/// and `name`. A pin not yet confirmed counts: the host drops the P-256 certificate the
/// moment it sees the ML-DSA-87 one, which can be before this client hears of it.
pub fn mgmt_certs(identity: &(String, String), name: [u8; 32]) -> (&(String, String), [u8; 32]) {
    let held = KnownHosts::load()
        .find_by_fp(&super::hex(&name))
        .and_then(KnownHost::pq);
    let pq = held.and_then(|_| pq_identity_or_log());
    mgmt_certs_of(identity, pq, name, held)
}

/// [`mgmt_certs`] for a record from any store: `pq`, this client's ML-DSA-87 identity or `None`
/// when it can't be read, and the pin held for the host named `name`.
pub fn mgmt_certs_of<'a>(
    identity: &'a (String, String),
    pq: Option<&'a (String, String)>,
    name: [u8; 32],
    held: Option<PqPin>,
) -> (&'a (String, String), [u8; 32]) {
    match (pq, held) {
        (Some(pq), Some(pin)) => (pq, pin.fingerprint()),
        _ => (identity, name),
    }
}

/// This client's ML-DSA-87 identity as a pairing offers it, or `None` when it can't be made:
/// the pairing stays on P-256.
fn pq_offer() -> Option<(&'static str, &'static str)> {
    let pq = pq_identity_or_log()?;
    Some((&pq.0, &pq.1))
}

/// One thread at a time in this process: where the file system has no locks (Horizon),
/// [`StoreLock`] holds nothing, and two first calls would each write half a pair.
static MAKING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn identity_in(
    dir: &std::path::Path,
    (cert, key, generate): Pair,
    folder: Folder,
) -> Result<(String, String)> {
    let (cp, kp) = (dir.join(cert), dir.join(key));
    std::fs::create_dir_all(dir)?;
    let _making = MAKING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _lock = StoreLock::take(&kp);
    if let (Some(c), Some(k)) = (read_pem(&cp)?, read_pem(&kp)?) {
        // The client config every connect builds: both PEMs parse, the key is its cert's.
        let verify = punktfunk_core::tls::PinVerify::new(None);
        if punktfunk_core::tls::client_auth_config(verify, (&c, &k)).is_ok() {
            // Re-lock on load, best-effort: a read-only store still returns its key. Older Unix
            // builds left the key world-readable; older Windows builds granted only the file's owner.
            #[cfg(unix)]
            lock_identity_perms((folder == Folder::Own).then_some(dir), &kp);
            #[cfg(windows)]
            grant_user_once(&kp);
            return Ok((c, k));
        }
        tracing::warn!(cert = %cp.display(), "client identity unusable — generating a new one");
    }
    let (c, k) = generate().map_err(|e| anyhow!("generate identity: {e}"))?;
    // Unix: this client's own folder is 0700 before the key is written. Windows locks the key
    // file alone in `write_private_key`; the directory keeps the ACL it came with.
    #[cfg(not(unix))]
    let _ = folder;
    #[cfg(unix)]
    if folder == Folder::Own {
        use std::os::unix::fs::PermissionsExt;
        let owner_only = std::fs::Permissions::from_mode(0o700);
        unless_no_permission_bits(std::fs::set_permissions(dir, owner_only))?;
    }
    std::fs::write(&cp, &c)?;
    write_private_key(&kp, k.as_bytes())?;
    tracing::info!(cert = %cp.display(), "generated client identity");
    Ok((c, k))
}

/// A permission change's result, with a file system that has no permission bits read as
/// done: Horizon's answers `chmod` with ENOSYS, which std reads as `Unsupported`. Every
/// other error stays.
#[cfg(unix)]
fn unless_no_permission_bits(set: std::io::Result<()>) -> std::io::Result<()> {
    match set {
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => Ok(()),
        set => set,
    }
}

/// A PEM file's text, or `None` when it is missing or not text: a pair that can't connect.
fn read_pem(path: &std::path::Path) -> Result<Option<String>> {
    use std::io::ErrorKind::{InvalidData, NotFound};
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if matches!(e.kind(), NotFound | InvalidData) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

/// Write the mTLS private key owner-only.
///
/// Unix creates it mode 0600. Writing first and then chmod would expose the
/// bytes at the umask default. Windows creates an empty file, locks it to the
/// account this process runs as, then writes the bytes. A failed lock removes the file.
fn write_private_key(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
    }
    #[cfg(windows)]
    {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        std::fs::write(path, [])?;
        if let Err(e) = restrict_to_user(path) {
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

/// One `icacls` call with no console window: the WinUI shell has no console, so a
/// plain spawn would open one. Failure is `restrict client key`.
#[cfg(windows)]
fn run_icacls(path: &std::path::Path, args: &[&str]) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = std::process::Command::new(crate::paths::system32("icacls.exe"))
        .arg(path)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .context("restrict client key")?;
    if status.success() {
        return Ok(());
    }
    anyhow::bail!("restrict client key: {status}");
}

/// A new key file's ACL: [`grant_user`] and nothing else. `/reset` runs first because
/// `/inheritance:r` leaves an explicit grant in place.
#[cfg(windows)]
fn restrict_to_user(path: &std::path::Path) -> Result<()> {
    run_icacls(path, &["/reset"])?;
    grant_user(path)
}

/// Full control for the account this process runs as, inherited access removed; other
/// explicit grants stay. Not OWNER RIGHTS: a file an elevated run makes is owned by
/// Administrators, and the same account's normal runs could not open it.
#[cfg(windows)]
fn grant_user(path: &std::path::Path) -> Result<()> {
    let grant = format!("*{}:(F)", user_sid()?);
    run_icacls(path, &["/inheritance:r", "/grant:r", &grant])
}

/// [`grant_user`] on a key that loaded, once a process for each key, off the connect path. A
/// run that can read a key an older build locked to Administrators opens it to the account.
#[cfg(windows)]
fn grant_user_once(key: &std::path::Path) {
    static DONE: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());
    let mut done = DONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if done.iter().any(|k| k == key) {
        return;
    }
    done.push(key.to_owned());
    let key = key.to_owned();
    std::thread::spawn(move || {
        if let Err(e) = grant_user(&key) {
            tracing::debug!(key = %key.display(), error = %format!("{e:#}"), "key not re-locked");
        }
    });
}

/// The SID of the account this process runs as, from `whoami`. Read once a process.
#[cfg(windows)]
fn user_sid() -> Result<&'static str> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    static SID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(sid) = SID.get() {
        return Ok(sid);
    }
    let out = std::process::Command::new(crate::paths::system32("whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .context("read this account's SID")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let sid = sid_of_whoami(&text).filter(|_| out.status.success());
    let sid = sid.with_context(|| format!("read this account's SID: {}", text.trim()))?;
    Ok(SID.get_or_init(|| sid.to_owned()))
}

/// The SID in `whoami /user /fo csv /nh`'s line, `"name","S-1-…"`. An account name has no comma.
#[cfg(any(windows, test))]
fn sid_of_whoami(text: &str) -> Option<&str> {
    let sid = text.trim().rsplit(',').next()?.trim_matches('"');
    sid.starts_with("S-1-").then_some(sid)
}

/// Best-effort key 0600, and dir 0700 when the folder is this client's own, on an existing
/// store. Errors ignored: this never loosens perms, so a failure leaves what was already there.
#[cfg(unix)]
fn lock_identity_perms(dir: Option<&std::path::Path>, key: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = dir {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let _ = std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600));
}

/// Label a host files this client under. Re-export of `punktfunk_core::client::device_name`.
pub fn device_name() -> String {
    punktfunk_core::client::device_name()
}

/// SPAKE2 PIN ceremony. `device_name` is the label the host stores; 90 s covers a
/// human-typed PIN. Returns the verified host certificate fingerprint and the host's
/// ML-DSA-87 pin.
fn pair_with_host(
    addr: &str,
    port: u16,
    identity: &(String, String),
    pin: &str,
    device_name: &str,
) -> std::result::Result<PairedHost, punktfunk_core::PunktfunkError> {
    NativeClient::pair(
        addr,
        port,
        (&identity.0, &identity.1),
        pq_offer(),
        pin.trim(),
        device_name,
        std::time::Duration::from_secs(90),
    )
}

/// The PIN ceremony at the address the hosts in `at` share, then [`save_paired`] under the
/// name and MACs of the one that answered ([`answered_as`]). A front-end passes the host the
/// player picked; the console passes every host its list shows at that address. `Err` is the
/// ceremony's; a failed save is [`Paired::saved`].
pub fn pair_and_save(
    at: &[HostTarget],
    identity: &(String, String),
    pin: &str,
    device_name: &str,
) -> std::result::Result<Paired, PunktfunkError> {
    let first = at.first().ok_or(PunktfunkError::InvalidArg("host"))?;
    let paired = pair_with_host(&first.addr, first.port, identity, pin, device_name)?;
    let host = answered_as(at, &punktfunk_core::fp::hex(&paired.host)).unwrap_or(first);
    Ok(save_target(host, paired))
}

/// Which of the hosts listed at one address a pairing reached, by the fingerprint that
/// answered: the one pinned to it, else the first with no pin, else the first. Both OS
/// installs of a dual-boot box answer at one address, so the answer picks, not the order.
pub fn answered_as<'a>(at: &'a [HostTarget], fp_hex: &str) -> Option<&'a HostTarget> {
    let pinned = |h: &&HostTarget| same_pin(h.pin_or_empty(), fp_hex) == Some(true);
    (at.iter().find(pinned))
        .or_else(|| at.iter().find(|h| h.pin().is_none()))
        .or_else(|| at.first())
}

/// `picked`, then every other saved host at its address: the hosts a PIN pairing started from
/// `picked` may reach. Listed, the other OS of a dual-boot box is saved as itself and keeps its
/// name. A fingerprint no listed host holds is saved under `picked`'s name.
pub fn listed_at(known: &KnownHosts, picked: &HostTarget) -> Vec<HostTarget> {
    let key = CardKey::of_target(picked);
    let other =
        |h: &&KnownHost| h.addr == picked.addr && h.port == picked.port && CardKey::of(h) != key;
    let others = known.hosts.iter().filter(other).map(HostTarget::from);
    std::iter::once(picked.clone()).chain(others).collect()
}

/// [`save_paired`] of `host` under its name, address and MACs.
fn save_target(host: &HostTarget, paired: PairedHost) -> Paired {
    let PairedHost { host: fp, pq } = paired;
    save_paired(&host.name, &host.addr, host.port, fp, pq, &host.mac)
}

/// The host waits `PENDING_APPROVAL_WAIT` for its operator to decide; this outlasts it so the
/// client hears the host's own timeout.
pub const REQUEST_ACCESS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(185);

/// The code this device shows while it waits for approval, or `None` for a certificate that
/// does not parse.
pub fn device_code(identity: &(String, String)) -> Option<String> {
    let fp = endpoint::fingerprint_of_pem(&identity.0).ok()?;
    Some(punktfunk_core::fp::device_code(&fp))
}

/// Request access without a PIN: blocks until the host's operator approves this device or
/// refuses it. `pin` is the fingerprint the host must show: a host that advertised none pairs
/// by PIN. Setting `cancel` withdraws the request. Returns the host certificate fingerprint
/// and the host's ML-DSA-87 pin. Never streams.
fn request_access_to_host(
    addr: &str,
    port: u16,
    identity: &(String, String),
    pin: [u8; 32],
    device_name: &str,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> std::result::Result<PairedHost, punktfunk_core::PunktfunkError> {
    let pq = pq_trust(&pin)?;
    NativeClient::request_access(
        addr,
        port,
        (&identity.0, &identity.1),
        pq.as_ref(),
        pin,
        device_name,
        REQUEST_ACCESS_TIMEOUT,
        cancel,
        None,
    )
}

/// [`request_access_to_host`] for `host`'s pin, then [`save_paired`] under its name and MACs.
/// A host without a pin that parses is refused, as `fingerprint`. An approval that arrives
/// after `cancel` is set ends as the withdrawn request does, unsaved.
pub fn request_access_and_save(
    host: &HostTarget,
    identity: &(String, String),
    device_name: &str,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> std::result::Result<Paired, PunktfunkError> {
    let pin = (host.pin().and_then(punktfunk_core::fp::parse_hex32))
        .ok_or(PunktfunkError::InvalidArg("fingerprint"))?;
    let asked = cancel.clone();
    let paired = request_access_to_host(&host.addr, host.port, identity, pin, device_name, asked)?;
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(PunktfunkError::Timeout);
    }
    Ok(save_target(host, paired))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host is offered the identity with or without a pin held. An identity that can't be
    /// read keeps a connect on P-256, except where the host confirmed it moved off P-256.
    #[test]
    fn an_unreadable_identity_with_a_pin_held_pairs_again() {
        let identity = ("cert".to_string(), "key".to_string());
        let pin = Some(PqPin::Confirmed([7; 32]));
        let offered = pq_trust_of(Some(&identity), None).unwrap().unwrap();
        assert_eq!(offered.host_pin, None);
        let held = pq_trust_of(Some(&identity), pin).unwrap().unwrap();
        assert_eq!(held.host_pin, pin);
        assert!(pq_trust_of(None, None).unwrap().is_none());
        let pending = Some(PqPin::Pending([7; 32]));
        assert!(pq_trust_of(None, pending).unwrap().is_none());
        let again = punktfunk_core::reject::RejectReason::PairAgain;
        match pq_trust_of(None, pin) {
            Err(PunktfunkError::Rejected(reason, _)) => assert_eq!(reason, again),
            other => panic!("{:?}", other.map(|_| ())),
        }
    }

    /// A management call goes out on ML-DSA-87 once any pin is held and the identity reads,
    /// else on P-256 under the host's name.
    #[test]
    fn a_held_pin_moves_management_to_ml_dsa_87() {
        let (p256, pq) = (
            ("p".to_string(), "k".to_string()),
            ("q".to_string(), "k".to_string()),
        );
        let name = [1; 32];
        for held in [PqPin::Pending([2; 32]), PqPin::Confirmed([2; 32])] {
            assert_eq!(
                mgmt_certs_of(&p256, Some(&pq), name, Some(held)),
                (&pq, [2; 32])
            );
            assert_eq!(mgmt_certs_of(&p256, None, name, Some(held)), (&p256, name));
        }
        assert_eq!(mgmt_certs_of(&p256, Some(&pq), name, None), (&p256, name));
    }

    /// The record reads back the pin it was given, and `None` clears both fields.
    #[test]
    fn a_record_keeps_its_pin() {
        let mut host = KnownHost::default();
        assert_eq!(host.pq(), None);
        for pin in [PqPin::Pending([3; 32]), PqPin::Confirmed([4; 32])] {
            host.set_pq(Some(pin));
            assert_eq!(host.pq(), Some(pin));
        }
        host.set_pq(None);
        assert_eq!(
            (host.pq(), host.pq_pin.as_str(), host.pq_confirmed),
            (None, "", false)
        );
    }

    /// A pairing at a dual-boot box's address saves the install that answered: the host pinned
    /// to its fingerprint, else the one with no pin, else the host the player picked.
    #[test]
    fn a_pairing_saves_the_host_that_answered() {
        let (linux, windows) = ("ab".repeat(32), "cd".repeat(32));
        let at = |name: &str, pin: &str| {
            HostTarget::typed(name.into(), "10.0.0.2".into(), 9777).dialing(pin)
        };
        let named = |list: &[HostTarget], fp: &str| answered_as(list, fp).map(|h| h.name.clone());
        let listed = [
            at("Linux", &linux),
            at("Typed", ""),
            at("Windows", &windows),
        ];
        assert_eq!(named(&listed, &windows).as_deref(), Some("Windows"));
        assert_eq!(named(&listed, &"ef".repeat(32)).as_deref(), Some("Typed"));
        let picked = [at("Linux", &linux)];
        assert_eq!(named(&picked, &windows).as_deref(), Some("Linux"));
        assert_eq!(named(&[], &windows), None);
    }

    /// A PIN pairing started from one OS's card of a dual-boot box, while the other OS
    /// answers, saves that other OS under its own name. A fingerprint nobody saved takes the
    /// picked card's name, and a host at another address is never a candidate.
    #[test]
    fn a_pairing_is_handed_every_saved_host_at_its_address() {
        let (linux, windows, den) = ("ab".repeat(32), "cd".repeat(32), "ef".repeat(32));
        let saved = |name: &str, addr: &str, fp: &str| KnownHost {
            name: name.into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: fp.into(),
            ..Default::default()
        };
        let known = KnownHosts {
            hosts: vec![
                saved("Linux", "10.0.0.2", &linux),
                saved("Windows", "10.0.0.2", &windows),
                saved("Den", "10.0.0.5", &den),
            ],
        };
        let picked = HostTarget::from(&known.hosts[0]);
        let at = listed_at(&known, &picked);
        let names: Vec<&str> = at.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Linux", "Windows"]);
        let named = |fp: &str| answered_as(&at, fp).map(|h| h.name.as_str());
        assert_eq!(named(&windows), Some("Windows"));
        assert_eq!(named(&linux), Some("Linux"));
        assert_eq!(named(&"12".repeat(32)), Some("Linux"));
    }

    /// An identity is generated once and kept. A key cut short by a crash is replaced by
    /// a whole pair instead of being returned for every connect to fail on.
    #[test]
    fn a_torn_key_is_replaced_not_returned() {
        let dir = std::env::temp_dir().join(format!("pf-client-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = identity_in(&dir, P256, Folder::Own).unwrap();
        assert_eq!(
            identity_in(&dir, P256, Folder::Own).unwrap(),
            first,
            "a whole pair is kept"
        );
        std::fs::write(dir.join("client-key.pem"), "").unwrap();
        let second = identity_in(&dir, P256, Folder::Own).unwrap();
        assert_ne!(second, first);
        assert_eq!(
            identity_in(&dir, P256, Folder::Own).unwrap(),
            second,
            "and the new pair is whole"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A key from another pair, or one whose PEM is cut short, is replaced by a whole new pair,
    /// for either identity: no host could ever have admitted it.
    #[test]
    fn a_key_that_is_not_its_certificates_is_replaced() {
        let dir = crate::presets::tests::scratch_dir("identity-mismatch");
        let other = crate::presets::tests::scratch_dir("identity-mismatch-other");
        for pair in [P256, MLDSA87] {
            let first = identity_in(&dir, pair, Folder::Own).unwrap();
            std::fs::write(dir.join(pair.1), "-----BEGIN PRIVATE KEY-----\n").unwrap();
            let second = identity_in(&dir, pair, Folder::Own).unwrap();
            assert_ne!(second, first, "{}", pair.0);
            let (_, foreign_key) = identity_in(&other, pair, Folder::Own).unwrap();
            std::fs::write(dir.join(pair.1), &foreign_key).unwrap();
            let third = identity_in(&dir, pair, Folder::Own).unwrap();
            assert_ne!(third.0, second.0, "{}", pair.0);
            assert_ne!(third.1, foreign_key, "{}", pair.0);
            assert_eq!(
                identity_in(&dir, pair, Folder::Own).unwrap(),
                third,
                "{}",
                pair.0
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// The ML-DSA-87 pair has files of its own beside the P-256 pair, and making one leaves the
    /// other as it was: hosts name this client by the P-256 certificate.
    #[test]
    fn the_ml_dsa_pair_lives_beside_the_p256_pair() {
        let dir = crate::presets::tests::scratch_dir("identity-pq");
        let p256 = load_or_create_identity_in(&dir).unwrap();
        let pq = load_or_create_pq_identity_in(&dir).unwrap();
        assert_ne!(pq, p256);
        assert_eq!(load_or_create_identity_in(&dir).unwrap(), p256);
        assert_eq!(load_or_create_pq_identity_in(&dir).unwrap(), pq);
        for file in [
            "client-cert.pem",
            "client-key.pem",
            "client-mldsa87-cert.pem",
            "client-mldsa87-key.pem",
        ] {
            assert!(dir.join(file).exists(), "{file}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder whose file system has no permission bits still gets a key; any other failure
    /// to make it owner-only stops the key from being written.
    #[cfg(unix)]
    #[test]
    fn a_file_system_without_permission_bits_still_gets_a_key() {
        use std::io::{Error, ErrorKind};
        assert!(unless_no_permission_bits(Ok(())).is_ok());
        assert!(unless_no_permission_bits(Err(Error::from(ErrorKind::Unsupported))).is_ok());
        let denied = unless_no_permission_bits(Err(Error::from(ErrorKind::PermissionDenied)));
        assert_eq!(denied.unwrap_err().kind(), ErrorKind::PermissionDenied);
    }

    /// A key that exists but can't be read is an error, and the cert beside it stays: a new
    /// pair would need pairing again on every host.
    #[test]
    fn an_unreadable_key_keeps_the_pair() {
        let dir = crate::presets::tests::scratch_dir("identity-unreadable");
        std::fs::create_dir_all(dir.join("client-key.pem")).unwrap();
        std::fs::write(dir.join("client-cert.pem"), "cert").unwrap();
        assert!(identity_in(&dir, P256, Folder::Own).is_err());
        let cert = std::fs::read_to_string(dir.join("client-cert.pem")).unwrap();
        assert_eq!(cert, "cert");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder the caller hands in keeps its mode, on a first run and on every load after;
    /// the key in it is still owner-only. A TV app's data folder is the folder its launcher
    /// reads the app from.
    #[cfg(unix)]
    #[test]
    fn a_callers_folder_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::presets::tests::scratch_dir("identity-callers-folder");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for _ in 0..2 {
            load_or_create_identity_in(&dir).unwrap();
            load_or_create_pq_identity_in(&dir).unwrap();
            assert_eq!(mode(&dir), 0o755);
            assert_eq!(mode(&dir.join("client-key.pem")), 0o600);
            assert_eq!(mode(&dir.join("client-mldsa87-key.pem")), 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The key file is owner-only on create. Unix is mode 0600. Windows is one ACE for the
    /// account the test runs as, with inherited access removed.
    #[test]
    fn the_private_key_is_owner_only() {
        let dir = std::env::temp_dir().join(format!("pf-client-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("client-key.pem");
        write_private_key(&key, b"secret").unwrap();
        assert_eq!(std::fs::read(&key).unwrap(), b"secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        #[cfg(windows)]
        {
            let dacl = dacl(&key);
            let trustees = full_access_trustees(&dacl);
            assert!(
                matches!(trustees.as_deref(), Some([t]) if is_user(t)),
                "{dacl}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A key an older build locked to OWNER RIGHTS gains a grant for the account, which a
    /// normal run of it needs when an elevated run made the file.
    #[cfg(windows)]
    #[test]
    fn a_key_locked_to_its_owner_is_opened_to_the_account() {
        let dir = std::env::temp_dir().join(format!("pf-client-relock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("client-key.pem");
        std::fs::write(&key, b"secret").unwrap();
        run_icacls(&key, &["/reset"]).unwrap();
        run_icacls(&key, &["/inheritance:r", "/grant:r", "*S-1-3-4:(F)"]).unwrap();
        grant_user(&key).unwrap();
        let dacl = dacl(&key);
        let opened = match full_access_trustees(&dacl).as_deref() {
            Some(["OW", t] | [t, "OW"]) => is_user(t),
            _ => false,
        };
        assert!(opened, "{dacl}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `path`'s DACL in SDDL. `icacls` prints localized account names; `/save` writes SDDL
    /// (UTF-16), which does not follow the display language.
    #[cfg(windows)]
    fn dacl(path: &std::path::Path) -> String {
        let saved = path.with_extension("acl");
        let out = std::process::Command::new(crate::paths::system32("icacls.exe"))
            .arg(path)
            .arg("/save")
            .arg(&saved)
            .output()
            .expect("save key acl");
        assert!(out.status.success(), "{out:?}");
        let raw = std::fs::read(&saved).unwrap();
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        let text = String::from_utf16_lossy(&units);
        let dacl = text.lines().find(|l| l.starts_with("D:")).unwrap_or("");
        dacl.trim().to_owned()
    }

    /// An SDDL trustee naming the account the test runs as: its SID, or the alias SDDL gives
    /// well-known ones (`LA` for Administrator, `SY` for SYSTEM). Never OWNER RIGHTS.
    #[cfg(windows)]
    fn is_user(trustee: &str) -> bool {
        trustee == user_sid().unwrap() || (trustee.len() == 2 && trustee != "OW")
    }

    /// The trustees of a protected DACL's full-access ACEs in the order `icacls` wrote them,
    /// which is not the order they were granted. `None` when an ACE is anything else.
    fn full_access_trustees(dacl: &str) -> Option<Vec<&str>> {
        let aces = dacl.strip_prefix("D:PAI(")?.strip_suffix(')')?;
        aces.split(")(")
            .map(|a| a.strip_prefix("A;;FA;;;"))
            .collect()
    }

    #[test]
    fn a_dacl_lists_its_full_access_trustees() {
        let both = full_access_trustees("D:PAI(A;;FA;;;SY)(A;;FA;;;OW)");
        assert_eq!(both, Some(vec!["SY", "OW"]));
        assert_eq!(full_access_trustees("D:PAI(A;;FA;;;OW)"), Some(vec!["OW"]));
        assert_eq!(
            full_access_trustees("D:PAI(A;;FA;;;OW)(A;;0x1200a9;;;BU)"),
            None
        );
    }

    #[test]
    fn the_account_sid_is_read_from_whoami() {
        let line = "\"desktop\\jcs\",\"S-1-5-21-1-2-3-1001\"\r\n";
        assert_eq!(sid_of_whoami(line), Some("S-1-5-21-1-2-3-1001"));
        assert_eq!(sid_of_whoami("ERROR: Access is denied.\r\n"), None);
    }
}
