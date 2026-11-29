//! This client's mTLS identity: the key pair it presents, the owner-only key file, the
//! label hosts file it under, and the two ways a host is paired, the SPAKE2 PIN ceremony
//! ([`pair_and_save`]) and a request for access ([`request_access_and_save`]), each ending in
//! its save.

use super::{config_dir, same_pin, save_paired, KnownHost, KnownHosts, Paired, StoreLock};
use crate::connect::{CardKey, HostTarget};
use anyhow::{anyhow, Context as _, Result};
use punktfunk_core::client::NativeClient;
use punktfunk_core::quic::endpoint;
use punktfunk_core::PunktfunkError;

/// Persistent mTLS identity, generated once and presented on every connect.
///
/// The private key is owner-only wherever the directory is. Unix uses mode 0600.
/// Windows drops inherited ACEs and grants the owner, including when
/// `PUNKTFUNK_CONFIG_DIR` points outside `%APPDATA%`.
///
/// A missing pair, or one whose cert does not parse or whose key PEM has no END line (a
/// write cut short by a crash or a full disk), is replaced: it could never have connected.
/// A file that exists but can't be read is an error, and the pair stays. One process at a
/// time reads or writes the pair, so none sees another's half-written key.
pub fn load_or_create_identity() -> Result<(String, String)> {
    identity_in(&config_dir()?)
}

fn identity_in(dir: &std::path::Path) -> Result<(String, String)> {
    let (cp, kp) = (dir.join("client-cert.pem"), dir.join("client-key.pem"));
    std::fs::create_dir_all(dir)?;
    let _lock = StoreLock::take(&kp);
    if let (Some(c), Some(k)) = (read_pem(&cp)?, read_pem(&kp)?) {
        if endpoint::fingerprint_of_pem(&c).is_ok() && k.contains("-----END ") {
            // Older Unix builds left the key world-readable. Re-lock on load. Best-effort:
            // a read-only store still returns the key it already has. Windows keys only
            // ever lived in the per-user `%APPDATA%`, so nothing there needs a re-lock.
            #[cfg(unix)]
            lock_identity_perms(dir, &kp);
            return Ok((c, k));
        }
        tracing::warn!(cert = %cp.display(), "client identity is incomplete — generating a new one");
    }
    let (c, k) = endpoint::generate_identity().map_err(|e| anyhow!("generate identity: {e}"))?;
    // Unix: the directory is 0700 before the key is written. Windows locks the key
    // file alone in `write_private_key`; the directory keeps the ACL it came with.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    std::fs::write(&cp, &c)?;
    write_private_key(&kp, k.as_bytes())?;
    tracing::info!(cert = %cp.display(), "generated client identity");
    Ok((c, k))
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
/// owner, then writes the bytes. A failed lock removes the file.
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
        if let Err(e) = restrict_to_owner(path) {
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

/// Owner-only ACL on one file. `/reset` runs first because `/inheritance:r`
/// leaves an explicit grant in place.
#[cfg(windows)]
fn restrict_to_owner(path: &std::path::Path) -> Result<()> {
    run_icacls(path, &["/reset"])?;
    run_icacls(path, &["/inheritance:r", "/grant:r", "*S-1-3-4:(F)"])
}

/// Best-effort dir 0700 / key 0600 on an existing store. Errors ignored: this never
/// loosens perms, so a failure leaves what was already there.
#[cfg(unix)]
fn lock_identity_perms(dir: &std::path::Path, key: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let _ = std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600));
}

/// Label a host files this client under. Re-export of `punktfunk_core::client::device_name`.
pub fn device_name() -> String {
    punktfunk_core::client::device_name()
}

/// SPAKE2 PIN ceremony. `device_name` is the label the host stores; 90 s covers a
/// human-typed PIN. Returns the verified host certificate fingerprint.
fn pair_with_host(
    addr: &str,
    port: u16,
    identity: &(String, String),
    pin: &str,
    device_name: &str,
) -> std::result::Result<[u8; 32], punktfunk_core::PunktfunkError> {
    NativeClient::pair(
        addr,
        port,
        (&identity.0, &identity.1),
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
    let fp = pair_with_host(&first.addr, first.port, identity, pin, device_name)?;
    let host = answered_as(at, &punktfunk_core::fp::hex(&fp)).unwrap_or(first);
    Ok(save_target(host, fp))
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
fn save_target(host: &HostTarget, fp: [u8; 32]) -> Paired {
    save_paired(&host.name, &host.addr, host.port, fp, &host.mac)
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
/// by PIN. Setting `cancel` withdraws the request. Returns the host certificate fingerprint.
/// Never streams.
fn request_access_to_host(
    addr: &str,
    port: u16,
    identity: &(String, String),
    pin: [u8; 32],
    device_name: &str,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> std::result::Result<[u8; 32], punktfunk_core::PunktfunkError> {
    NativeClient::request_access(
        addr,
        port,
        (&identity.0, &identity.1),
        pin,
        device_name,
        REQUEST_ACCESS_TIMEOUT,
        cancel,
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
    let fp = request_access_to_host(&host.addr, host.port, identity, pin, device_name, asked)?;
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(PunktfunkError::Timeout);
    }
    Ok(save_target(host, fp))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let first = identity_in(&dir).unwrap();
        assert_eq!(identity_in(&dir).unwrap(), first, "a whole pair is kept");
        std::fs::write(dir.join("client-key.pem"), "").unwrap();
        let second = identity_in(&dir).unwrap();
        assert_ne!(second, first);
        assert_eq!(
            identity_in(&dir).unwrap(),
            second,
            "and the new pair is whole"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A key that exists but can't be read is an error, and the cert beside it stays: a new
    /// pair would need pairing again on every host.
    #[test]
    fn an_unreadable_key_keeps_the_pair() {
        let dir = crate::presets::tests::scratch_dir("identity-unreadable");
        std::fs::create_dir_all(dir.join("client-key.pem")).unwrap();
        std::fs::write(dir.join("client-cert.pem"), "cert").unwrap();
        assert!(identity_in(&dir).is_err());
        let cert = std::fs::read_to_string(dir.join("client-cert.pem")).unwrap();
        assert_eq!(cert, "cert");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The key file is owner-only on create. Unix is mode 0600. Windows is an
    /// owner ACE with inherited access removed.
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
        // `icacls` prints localized account names; `/save` writes SDDL (UTF-16),
        // which does not follow the display language.
        #[cfg(windows)]
        {
            let saved = dir.join("key-acl.txt");
            let out = std::process::Command::new(crate::paths::system32("icacls.exe"))
                .arg(&key)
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
            assert_eq!(dacl.trim(), "D:PAI(A;;FA;;;OW)", "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
