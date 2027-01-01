//! Native-plane host identity: an ECDSA P-256 and an ML-DSA-87 PEM pair, which the QUIC plane
//! and the management API serve together ([`punktfunk_core::tls::HostCerts`]).
//!
//! Clients TOFU-pin the SHA-256 of the leaf DER at pairing and reuse that pin
//! for both planes, so neither identity may rotate under a live pin. A client that offers
//! ECDSA P-256 gets the P-256 certificate; one that offers only ML-DSA gets the other.
//! GameStream keeps its own RSA identity (`gamestream::cert`); Moonlight pairing hashes
//! bind those X.509 signature bytes. P-256, not Ed25519: no mainstream browser
//! accepts an Ed25519 server cert.
//!
//! [`load_or_adopt`] is the identity's only writer. Each pair on disk is used as it is; a missing
//! one is minted and persisted, the other kept. The legacy RSA `cert.pem` is GameStream's alone;
//! native clients that pinned it re-pair. [`browser_key`] writes the browser plane's P-384 key
//! the same way, and only once that plane runs.
//!
//! [`Host`] is the rest of who this machine is to every plane: its name, its persisted uniqueid,
//! and its LAN address ([`primary_local_ip`]).

use anyhow::{Context, Result};
use pf_paths::config_dir;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};

/// PEM pairs both native consumers present.
#[derive(Clone)]
pub struct NativeIdentity {
    pub cert_pem: String,
    pub key_pem: String,
    pub mldsa_cert_pem: String,
    pub mldsa_key_pem: String,
}

impl NativeIdentity {
    /// Both certificates, as the peer planes serve them.
    pub fn certs(&self) -> Result<std::sync::Arc<punktfunk_core::tls::HostCerts>> {
        let certs = punktfunk_core::tls::HostCerts::from_pem(
            (&self.cert_pem, &self.key_pem),
            (&self.mldsa_cert_pem, &self.mldsa_key_pem),
        );
        Ok(std::sync::Arc::new(
            certs.context("load host certificates")?,
        ))
    }
}

/// The ML-DSA-87 pair's files. A seat door carries them with the P-256 pair.
pub const MLDSA_CERT_FILE: &str = "native-mldsa87-cert.pem";
pub const MLDSA_KEY_FILE: &str = "native-mldsa87-key.pem";

/// The browser key's files: an ECDSA P-384 pair that attests the browser plane's certificate.
/// A seat door carries them with the identity.
pub const BROWSER_CERT_FILE: &str = "browser-p384-cert.pem";
pub const BROWSER_KEY_FILE: &str = "browser-p384-key.pem";

/// The browser key, as a PEM pair: certificate, then private key. Minted on the first call and
/// persisted beside the identity, so a host with the browser plane off holds none. Paired
/// browsers pin its certificate, so it never rotates. Call it from one task at a time: two
/// first calls can race the writes.
pub fn browser_key() -> Result<(String, String)> {
    browser_key_in(&config_dir())
}

fn browser_key_in(dir: &Path) -> Result<(String, String)> {
    let files = PairFiles::new(dir, BROWSER_CERT_FILE, BROWSER_KEY_FILE);
    let planted = files.quarantine();
    pf_paths::create_private_dir(dir).ok();
    match files.read(planted)? {
        Some(pair) => Ok(pair),
        None => files.mint(&rcgen::PKCS_ECDSA_P384_SHA384, "ECDSA P-384"),
    }
}

/// Load the native identity, minting what is missing. A seat host keeps its own in its config
/// dir, never the box's: clients reach it through the pin the box's `Redirect` carries, and a
/// game on the seat can't answer as the box. Call once per process, before either plane
/// starts: two concurrent callers can race the first-run file writes.
pub fn load_or_adopt(np: &crate::native_pairing::NativePairing) -> Result<NativeIdentity> {
    load_or_adopt_in(&config_dir(), np)
}

fn load_or_adopt_in(
    dir: &Path,
    np: &crate::native_pairing::NativePairing,
) -> Result<NativeIdentity> {
    let p256 = PairFiles::new(dir, "native-cert.pem", "native-key.pem");
    let mldsa = PairFiles::new(dir, MLDSA_CERT_FILE, MLDSA_KEY_FILE);
    // Hardening the dir does not disown files already in it. Read the owners first — a pair
    // planted before the first elevated run is the planter's, and adopting it gives them the
    // host's TLS identity. `create_private_dir` re-owns contents, so this must come before it.
    let planted = [p256.quarantine(), mldsa.quarantine()];
    pf_paths::create_private_dir(dir).ok();
    let (cert_pem, key_pem) = match p256.read(planted[0])? {
        Some(pair) => pair,
        None => {
            // A seat's pairings are the box's, and no client pinned the seat before it had a key.
            if !np.list().is_empty() && !pf_paths::seat::role().is_seat_host() {
                tracing::warn!(
                    "native identity minted while native clients are paired — \
                     those that pinned the legacy RSA cert must re-pair"
                );
            }
            p256.mint(&rcgen::PKCS_ECDSA_P256_SHA256, "ECDSA P-256")?
        }
    };
    let (mldsa_cert_pem, mldsa_key_pem) = match mldsa.read(planted[1])? {
        Some(pair) => pair,
        None => mldsa.mint(&rcgen::PKCS_ML_DSA_87, "ML-DSA-87")?,
    };
    Ok(NativeIdentity {
        cert_pem,
        key_pem,
        mldsa_cert_pem,
        mldsa_key_pem,
    })
}

/// In-memory identity for tests; does not touch the config dir.
#[cfg(test)]
pub fn ephemeral() -> Result<NativeIdentity> {
    let (cert_pem, key_pem) = generate(&rcgen::PKCS_ECDSA_P256_SHA256)?;
    let (mldsa_cert_pem, mldsa_key_pem) = generate(&rcgen::PKCS_ML_DSA_87)?;
    Ok(NativeIdentity {
        cert_pem,
        key_pem,
        mldsa_cert_pem,
        mldsa_key_pem,
    })
}

/// An in-memory browser key for tests; does not touch the config dir.
#[cfg(test)]
pub fn ephemeral_browser_key() -> Result<(String, String)> {
    generate(&rcgen::PKCS_ECDSA_P384_SHA384)
}

/// One identity's certificate and key files.
struct PairFiles {
    cert: PathBuf,
    key: PathBuf,
}

impl PairFiles {
    fn new(dir: &Path, cert: &str, key: &str) -> Self {
        Self {
            cert: dir.join(cert),
            key: dir.join(key),
        }
    }

    /// Whether either half was planted and moved aside. Not `||`: both halves are checked.
    fn quarantine(&self) -> bool {
        crate::planted::quarantine_planted_secret(&self.cert)
            | crate::planted::quarantine_planted_secret(&self.key)
    }

    /// Both halves, or `None` for a pair to mint: one half was `planted`, is missing, is
    /// blank or is not text. A half that exists and can't be read is an error. Minting over
    /// it would replace the identity every paired device pinned.
    fn read(&self, planted: bool) -> Result<Option<(String, String)>> {
        use std::io::ErrorKind::{InvalidData, NotFound};
        if planted {
            return Ok(None);
        }
        let half = |path: &Path| match fs::read_to_string(path) {
            Ok(text) => Ok(Some(text).filter(|t| !t.trim().is_empty())),
            Err(e) if matches!(e.kind(), NotFound | InvalidData) => Ok(None),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        };
        Ok(half(&self.cert)?.zip(half(&self.key)?))
    }

    /// A fresh pair on `alg`, persisted. The key is owner-only, written by the same path as
    /// the cert, so the first persist can't leave it world-readable.
    fn mint(
        &self,
        alg: &'static rcgen::SignatureAlgorithm,
        name: &str,
    ) -> Result<(String, String)> {
        let (cert_pem, key_pem) = generate(alg)?;
        pf_paths::write_secret_file(&self.key, key_pem.as_bytes())
            .with_context(|| format!("write {}", self.key.display()))?;
        pf_paths::write_secret_file(&self.cert, cert_pem.as_bytes())
            .with_context(|| format!("write {}", self.cert.display()))?;
        tracing::info!(
            path = %self.cert.display(),
            algorithm = name,
            "generated a host certificate (SANs, key 0600)"
        );
        Ok((cert_pem, key_pem))
    }
}

/// Mint a self-signed leaf on `alg`. SANs are names a browser or loopback poller
/// actually dials; LAN IPs are omitted because they change and native
/// clients pin the fingerprint rather than verify names.
fn generate(alg: &'static rcgen::SignatureAlgorithm) -> Result<(String, String)> {
    let key = rcgen::KeyPair::generate_for(alg).context("generate host key")?;
    let mut sans = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    let hn = machine_hostname();
    if !hn.is_empty()
        && hn.len() <= 63
        && hn
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        sans.insert(0, hn);
    }
    let mut params = rcgen::CertificateParams::new(sans).context("cert params")?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "punktfunk");
    // Fixed 2020–2040 window, matching the legacy identity: no clock-skew
    // surprises, and clients pin the fingerprint rather than check validity.
    params.not_before = rcgen::date_time_ymd(2020, 1, 1);
    params.not_after = rcgen::date_time_ymd(2040, 1, 1);
    let cert = params.self_signed(&key).context("self-sign cert")?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// This machine as every plane advertises it.
#[derive(Clone)]
pub struct Host {
    pub hostname: String,
    /// Persisted per-host id. Echoed in serverinfo and matched on pairing.
    pub uniqueid: String,
    pub http_port: u16,
    pub https_port: u16,
    /// `windows` | `macos` | `linux[/<family>][/<id>]` — mDNS `os=` and `HostInfo.os`.
    pub os_chain: String,
    /// os-release `PRETTY_NAME`. Surfaced as `HostInfo.os_name` only.
    pub os_name: String,
}

impl Host {
    pub fn detect() -> Result<Host> {
        let os = crate::osinfo::detect();
        Ok(Host {
            hostname: hostname_string(),
            uniqueid: load_or_create_uniqueid()?,
            http_port: crate::gamestream::HTTP_PORT,
            https_port: crate::gamestream::HTTPS_PORT,
            os_chain: os.chain.clone(),
            os_name: os.pretty.clone(),
        })
    }

    /// Best-effort primary LAN IP, re-read every call — not a field.
    ///
    /// [`Host::detect`] runs at process start, often before DHCP. A snapshot taken then
    /// would advertise `127.0.0.1` for the life of the process. A `connect(2)` on an
    /// unconnected UDP socket sends no packets. Loopback here means "still no LAN address".
    pub fn local_ip(&self) -> IpAddr {
        primary_local_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
    }
}

/// Display name for Moonlight's host tile and both mDNS instance names.
/// `PUNKTFUNK_HOST_NAME` wins; otherwise the machine hostname.
fn hostname_string() -> String {
    if let Some(n) = pf_host_config::config().host_name.as_deref() {
        return sanitize_display_name(n);
    }
    machine_hostname()
}

/// Raw machine hostname — no `PUNKTFUNK_HOST_NAME`, no display sanitizing.
/// Certificate SAN and DNS-ish consumers want this, not [`hostname_string`].
/// `punktfunk-host` is the same on every machine: two hosts that fall back to it answer for
/// one mDNS name. A system name can carry the network's domain (`mini.localdomain`). Only its
/// first label is taken, so the mDNS host name is one label under `.local`.
pub(crate) fn machine_hostname() -> String {
    #[cfg(target_os = "windows")]
    if let Some(n) = std::env::var_os("COMPUTERNAME") {
        let s = n.to_string_lossy().trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(punktfunk_core::client::os_hostname)
        .and_then(|name| first_label(&name))
        .unwrap_or_else(|| "punktfunk-host".to_string())
}

/// `mini.localdomain` → `mini`. `None` when nothing stands before the first dot.
fn first_label(name: &str) -> Option<String> {
    name.split('.')
        .next()
        .filter(|label| !label.is_empty())
        .map(str::to_string)
}

/// Make an operator-supplied name safe as an mDNS service instance. `.` splits the
/// instance label (clients take the first label of the fullname), and DNS-SD caps a
/// label at 63 bytes. Control characters go too.
fn sanitize_display_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '.' { '-' } else { c })
        .collect();
    // Truncate on a char boundary so a multi-byte name cannot yield invalid UTF-8.
    let mut out = String::new();
    for c in cleaned.trim().chars() {
        if out.len() + c.len_utf8() > 63 {
            break;
        }
        out.push(c);
    }
    let out = out.trim().to_string();
    if out.is_empty() {
        "punktfunk-host".to_string()
    } else {
        out
    }
}

/// Load the persisted host uniqueid, or mint 16 random bytes as hex and store it.
fn load_or_create_uniqueid() -> Result<String> {
    let path = pf_paths::config_dir().join("uniqueid");
    if let Ok(s) = std::fs::read_to_string(&path) {
        let t = s.trim();
        if !t.is_empty() {
            return Ok(t.to_string());
        }
    }
    let id = hex::encode(rand::random::<[u8; 16]>());
    std::fs::create_dir_all(pf_paths::config_dir()).ok();
    std::fs::write(&path, &id).with_context(|| format!("write {}", path.display()))?;
    Ok(id)
}

/// Best-effort primary LAN IP: the local address of the default route.
///
/// A UDP `connect` is a route lookup and sends nothing. Its target, 192.0.2.1 (RFC 5737), is on
/// no LAN and belongs to no server, so the lookup lands on the default route.
///
/// Returns `None` — never loopback — when the machine has no LAN address yet. The
/// route probe fails on a cold boot before DHCP; then the first non-loopback
/// interface address is used, which the NIC has as soon as it is configured.
pub(crate) fn primary_local_ip() -> Option<IpAddr> {
    let routed = UdpSocket::bind("0.0.0.0:0")
        .and_then(|sock| {
            sock.connect("192.0.2.1:80")?;
            sock.local_addr()
        })
        .ok()
        .map(|a| a.ip())
        .filter(|ip| usable_lan_ip(*ip));
    routed.or_else(first_lan_ipv4)
}

/// First reachable IPv4 an interface holds, ignoring the routing table.
///
/// The route probe needs a default route, which lands after the NIC has its address.
/// Between those moments this is the only answer that is not loopback.
fn first_lan_ipv4() -> Option<IpAddr> {
    if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .map(|i| i.ip())
        .find(|ip| ip.is_ipv4() && usable_lan_ip(*ip))
}

/// Loopback and unspecified are "we don't know yet"; advertising either publishes
/// the host as `127.0.0.1` until restart.
fn usable_lan_ip(ip: IpAddr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified()
}

/// Serializes every test in this crate that overrides `PUNKTFUNK_CONFIG_DIR`.
/// The env var is process-global: parallel tests would share throwaway
/// config dirs. Lock it before installing the override.
#[cfg(test)]
pub(crate) static CONFIG_DIR_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    /// A Mac has a name of its own. Two hosts with the fallback name answer for one mDNS name.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_host_is_named_after_the_machine() {
        assert_ne!(machine_hostname(), "punktfunk-host");
    }

    /// A name with a dot would make an mDNS host name of several labels.
    #[test]
    fn a_system_name_loses_its_domain() {
        assert_eq!(first_label("mini.localdomain").as_deref(), Some("mini"));
        assert_eq!(first_label("mini").as_deref(), Some("mini"));
        assert_eq!(first_label(".localdomain"), None);
    }

    /// Scoped `PUNKTFUNK_CONFIG_DIR` override, restored on drop even if an
    /// assertion panics. These tests write identity files and must never
    /// touch a real config dir.
    struct EnvGuard(Option<std::ffi::OsString>);
    impl EnvGuard {
        fn set(dir: &std::path::Path) -> EnvGuard {
            let prev = std::env::var_os("PUNKTFUNK_CONFIG_DIR");
            // SAFETY: only called by tests that hold CONFIG_DIR_TEST_LOCK, which serializes
            // every test that writes or reads this variable across the whole test binary.
            unsafe { std::env::set_var("PUNKTFUNK_CONFIG_DIR", dir) };
            EnvGuard(prev)
        }
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.0.take() {
                // SAFETY: dropped while the owning test still holds CONFIG_DIR_TEST_LOCK — the
                // same serialization as `EnvGuard::set`.
                Some(v) => unsafe { std::env::set_var("PUNKTFUNK_CONFIG_DIR", v) },
                // SAFETY: as above.
                None => unsafe { std::env::remove_var("PUNKTFUNK_CONFIG_DIR") },
            }
        }
    }

    fn empty_store(dir: &std::path::Path) -> crate::native_pairing::NativePairing {
        crate::native_pairing::NativePairing::load_with(
            Some(dir.join("native-trust.json")),
            None,
            false,
        )
        .unwrap()
    }

    #[test]
    fn adopts_p256_when_no_client_ever_pinned() {
        let _serial = super::CONFIG_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(tmp.path());
        let np = empty_store(tmp.path());
        let id = load_or_adopt(&np).unwrap();
        let (_, pem) = x509_parser::pem::parse_x509_pem(id.cert_pem.as_bytes()).unwrap();
        let x509 = pem.parse_x509().unwrap();
        assert_eq!(
            x509.public_key().algorithm.algorithm.to_id_string(),
            "1.2.840.10045.2.1", // id-ecPublicKey
        );
        assert!(id.cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(tmp.path().join("native-cert.pem").exists());
        assert!(tmp.path().join("native-key.pem").exists());
        let again = load_or_adopt(&np).unwrap();
        assert_eq!(again.cert_pem, id.cert_pem);
    }

    /// A host from before ML-DSA keeps the P-256 pair its clients pin and gains an ML-DSA-87
    /// pair, which then stays.
    #[test]
    fn an_older_identity_keeps_its_p256_pair_and_gains_mldsa87() {
        let tmp = tempfile::tempdir().unwrap();
        let np = empty_store(tmp.path());
        let (cert, key) = generate(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        std::fs::write(tmp.path().join("native-cert.pem"), &cert).unwrap();
        std::fs::write(tmp.path().join("native-key.pem"), &key).unwrap();
        let id = load_or_adopt_in(tmp.path(), &np).unwrap();
        assert_eq!((id.cert_pem.as_str(), id.key_pem.as_str()), (&*cert, &*key));
        let (_, pem) = x509_parser::pem::parse_x509_pem(id.mldsa_cert_pem.as_bytes()).unwrap();
        let x509 = pem.parse_x509().unwrap();
        assert_eq!(
            x509.public_key().algorithm.algorithm.to_id_string(),
            "2.16.840.1.101.3.4.3.19", // id-ml-dsa-87
        );
        assert!(id.certs().is_ok());
        let again = load_or_adopt_in(tmp.path(), &np).unwrap();
        assert_eq!(again.mldsa_cert_pem, id.mldsa_cert_pem);
        assert_eq!(again.cert_pem, cert);
    }

    /// A key that exists and can't be read stops the load: the pair the devices pinned is
    /// not replaced. A folder in the key's place reads as such a failure on every platform.
    #[test]
    fn an_unreadable_identity_is_not_minted_over() {
        let tmp = tempfile::tempdir().unwrap();
        let np = empty_store(tmp.path());
        let (cert, _) = generate(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        std::fs::write(tmp.path().join("native-cert.pem"), &cert).unwrap();
        std::fs::create_dir(tmp.path().join("native-key.pem")).unwrap();
        let refused = load_or_adopt_in(tmp.path(), &np)
            .err()
            .expect("no new identity");
        assert!(
            format!("{refused:#}").contains("native-key.pem"),
            "{refused:#}"
        );
        let kept = std::fs::read_to_string(tmp.path().join("native-cert.pem")).unwrap();
        assert_eq!(kept, cert);
        assert!(!tmp.path().join(MLDSA_CERT_FILE).exists());
    }

    /// The identity alone mints no browser key. The first ask mints a P-384 pair, owner-only,
    /// and every later one reads the same pair back.
    #[test]
    fn the_browser_key_is_minted_on_first_ask_and_stays() {
        let tmp = tempfile::tempdir().unwrap();
        load_or_adopt_in(tmp.path(), &empty_store(tmp.path())).unwrap();
        assert!(!tmp.path().join(BROWSER_KEY_FILE).exists());

        let (cert, key) = browser_key_in(tmp.path()).unwrap();
        let pair = rcgen::KeyPair::from_pem(&key).unwrap();
        assert_eq!(pair.algorithm(), &rcgen::PKCS_ECDSA_P384_SHA384);
        assert!(cert.contains("BEGIN CERTIFICATE"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let meta = std::fs::metadata(tmp.path().join(BROWSER_KEY_FILE)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o077, 0, "owner-only");
        }
        assert_eq!(browser_key_in(tmp.path()).unwrap(), (cert, key));
    }

    #[test]
    fn mints_p256_over_legacy_rsa_while_native_pairings_exist() {
        let _serial = super::CONFIG_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let _env = EnvGuard::set(tmp.path());
        let np = empty_store(tmp.path());
        np.add("old-client", &"ab".repeat(32)).unwrap();
        std::fs::write(tmp.path().join("cert.pem"), "legacy cert pem").unwrap();
        std::fs::write(tmp.path().join("key.pem"), "legacy key pem").unwrap();
        let id = load_or_adopt(&np).unwrap();
        assert!(id.cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(tmp.path().join("native-cert.pem").exists());
        // GameStream keeps its own pair.
        let legacy = std::fs::read_to_string(tmp.path().join("cert.pem")).unwrap();
        assert_eq!(legacy, "legacy cert pem");
    }
}

#[cfg(test)]
mod host_name_tests {
    use super::sanitize_display_name;

    /// Display name rides the mDNS service instance label; a `.` truncates it in every
    /// client list. Split from the env read: `PUNKTFUNK_HOST_NAME` is process-global
    /// and must not race the parallel suite.
    #[test]
    fn display_name_survives_free_text_but_loses_the_label_breakers() {
        assert_eq!(sanitize_display_name("Living Room PC"), "Living Room PC");
        assert_eq!(sanitize_display_name("  Wohnzimmer  "), "Wohnzimmer");
        assert_eq!(sanitize_display_name("Ben's PC v1.2"), "Ben's PC v1-2");
        assert_eq!(sanitize_display_name("Küche ☕"), "Küche ☕");
        assert_eq!(sanitize_display_name("tab\there"), "tabhere");
        // Empty instance names are not registerable.
        assert_eq!(sanitize_display_name("   "), "punktfunk-host");
        // DNS-SD label ceiling is 63 bytes; truncate on a char boundary.
        let long = sanitize_display_name(&"ü".repeat(100));
        assert!(long.len() <= 63, "{} bytes", long.len());
        assert_eq!(long, "ü".repeat(31));
    }
}

#[cfg(test)]
mod local_ip_tests {
    use super::{first_lan_ipv4, primary_local_ip, usable_lan_ip};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    #[test]
    fn loopback_and_unspecified_are_never_advertisable() {
        for unusable in [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        ] {
            assert!(
                !usable_lan_ip(unusable),
                "{unusable} must not be advertised"
            );
        }
        for usable in [
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 173)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
            IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1)),
        ] {
            assert!(usable_lan_ip(usable), "{usable} is reachable and must pass");
        }
    }

    #[test]
    fn probe_reports_no_address_rather_than_loopback() {
        // Either a real LAN address or none. `None` lets `Host::local_ip()` and mDNS retry
        // instead of freezing a wrong answer.
        assert!(primary_local_ip().is_none_or(usable_lan_ip));
    }

    #[test]
    fn interface_fallback_never_offers_loopback() {
        // Cold-boot branch, before the default route exists. Finding nothing is fine;
        // handing back loopback from `get_if_addrs` is not.
        assert!(first_lan_ipv4().is_none_or(usable_lan_ip));
    }
}
