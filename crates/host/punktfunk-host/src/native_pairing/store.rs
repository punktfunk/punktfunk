//! Persistent paired-client store: `punktfunk1-paired.json` under the config dir.
//!
//! Owns the paired-clients [`Mutex`] and atomic-replace persistence. GameStream
//! pairing is a separate store. Pending knocks live in [`super::approval`].
//! Persist failures roll back in-memory state so RAM never diverges from disk.
//!
//! Pin this via [`TrustStore`]. Grant masks are stored as written; every reader goes
//! through [`stored_grants`]. Expiry is host wall clock, re-evaluated at each check.
//! A seat host opens the box's store read-only and re-reads it when it changes.

use anyhow::Result;
use punktfunk_core::quic::{lift_pre_manage, normalize_legacy_full, GRANT_ALL};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Paired punktfunk/1 clients. GameStream pairing uses a different store.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct PairedClients {
    pub clients: Vec<PairedClient>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct PairedClient {
    pub name: String,
    /// Hex SHA-256 of the client's certificate.
    pub fingerprint: String,
    /// `GRANT_*` mask. `None` (pre-grants stores) is full control. Read it through
    /// [`stored_grants`], never directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<u32>,
    /// [`GRANTS_REV`] once a host that knows `GRANT_DISPLAY` wrote `grants`. Without it, a
    /// stored `0xFF` is an older host's Full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants_rev: Option<u8>,
    /// Host wall-clock unix seconds. `None` is permanent. Re-evaluate at each check;
    /// do not cache against a monotonic offset — an NTP step must move the deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_unix: Option<i64>,
    /// Grant time, unix seconds. Display/audit only; never enforced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_unix: Option<i64>,
    /// Drop this record once the device's last session ends and stays ended. Not an
    /// authorization input — while the record is here, `grants` and `expires_unix` govern
    /// exactly as they always do. Older stores read as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub until_disconnect: bool,
    /// The friend invite this access lasts as long as. `expires_unix`, the invite's end, then
    /// refuses a new session and spares a live one ([`super::NativePairing::effective`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
    /// That invite is gone, so its device opens no new session
    /// ([`super::NativePairing::admits`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invite_over: bool,
    /// A friend invite let the device in, whatever its access lasts as long as. An edit of the
    /// access keeps it, an ordinary pairing or approval clears it
    /// ([`super::NativePairing::by_invite`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invited: bool,
    /// Player slot this device's pads take, 0-based, or `None` for the lazy claim.
    /// Not an authorization input: it places controllers, it never widens access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_pad_slot: Option<u8>,
    /// The page a browser paired or last authenticated from, when it had none. Makes that page
    /// familiar, so its next device's knock may be approved. Never an authorization input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// When this device last opened a session, unix seconds. Display only; never an
    /// authorization input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_unix: Option<i64>,
    /// The OS the device last said it runs (`macos`, `android`, `web`). Display only; the
    /// client states it, so never an authorization input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Hex SHA-256 of the credential the device proves itself with once it moved off the one
    /// `fingerprint` names: a device's ML-DSA-87 certificate, a browser's P-384 or ML-DSA-87
    /// key. `fingerprint` stays the record's name, and its credential proves nothing from then on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// Hex SHA-256 of a credential the device offered over a session it proved. Its first proof
    /// makes it `pin`. Until then the credential the device moves off proves it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_pin: Option<String>,
    /// The host held `next_pin` on proof that the device has its key. A read drops a next pin
    /// without it: an older host held offers nobody proved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub next_pin_proven: bool,
    /// The algorithm of the browser key the device last proved itself with, as an id
    /// ([`crate::https::KeyAlgorithm`]). Display only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_algorithm: Option<String>,
}

/// What a credential a device presents is to the store ([`TrustStore::device`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    /// A record's live credential or its next pin. Holds the record's name, the key every other
    /// store uses.
    Known(String),
    /// The name of a record that has a pin: that credential proves nothing.
    Retired,
    /// No record names or pins it.
    Unknown,
}

/// The vocabulary this host writes `grants` in, where [`GRANT_ALL`] is `0x1FF`.
pub const GRANTS_REV: u8 = 1;

/// The mask a record grants: absent is [`GRANT_ALL`], an unmarked older Full (`0x3F`, `0x7F`,
/// `0xFF`) is lifted, and a marked `0xFF` stays "all but the screen choice". Reserved bits a
/// newer writer stored are cleared.
pub fn stored_grants(c: &PairedClient) -> u32 {
    match (c.grants, c.grants_rev) {
        (None, _) => GRANT_ALL,
        (Some(m), None) => normalize_legacy_full(m) & GRANT_ALL,
        (Some(m), Some(_)) => lift_pre_manage(m) & GRANT_ALL,
    }
}

/// Operator access choice. `Option<Access>::None` means no choice: new records get
/// full/permanent, existing records keep their grants and expiry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Access {
    /// `GRANT_*` bits. The store masks reserved bits on read; the management API
    /// must 400 them — never silently clear.
    pub grants: u32,
    /// Host wall-clock unix seconds. `None` is permanent.
    pub expires_unix: Option<i64>,
    /// Remove the record when the device disconnects for good, rather than at a clock time.
    /// Independent of `expires_unix`: a grant may have both, and whichever lands first wins.
    pub until_disconnect: bool,
}

impl PairedClients {
    #[cfg(test)]
    fn contains(&self, fp_hex: &str) -> bool {
        self.clients
            .iter()
            .any(|c| c.fingerprint.eq_ignore_ascii_case(fp_hex))
    }
}

struct PairedState {
    path: PathBuf,
    clients: PairedClients,
    /// The box's store on a seat host: never written, re-read when its mtime moves.
    read_only: bool,
    stamp: Option<std::time::SystemTime>,
    /// The last read of the box's file found a list. False while it is missing or garbled.
    readable: bool,
}

fn mtime(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn default_path() -> Result<PathBuf> {
    Ok(pf_paths::config_dir().join("punktfunk1-paired.json"))
}

/// A store a non-admin planted before the first elevated run is a pre-trusted device.
fn load(path: &Path) -> PairedClients {
    if crate::planted::quarantine_planted_secret(path) {
        return PairedClients::default();
    }
    read_plain(path)
}

fn read_plain(path: &Path) -> PairedClients {
    try_read(path).unwrap_or_default()
}

/// `None` when the file is missing or doesn't parse. A file with no clients is an answer.
/// A next pin held without proof is dropped; the next write leaves it out of the file.
fn try_read(path: &Path) -> Option<PairedClients> {
    let mut read: PairedClients = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    for c in &mut read.clients {
        if c.next_pin.is_some() && !c.next_pin_proven {
            tracing::info!(device = %c.fingerprint, "dropped a next pin held without proof");
            c.next_pin = None;
        }
    }
    Some(read)
}

/// The record a pairing with the credential `hex` pairs again: the one named `hex`, else the
/// one that holds `hex` as its pin or next pin. A device that moved off its name shows only
/// its pin, and a second record for it would outlive the unpairing of the first.
fn paired_at(all: &[PairedClient], hex: &str) -> Option<usize> {
    let is = |v: &String| v.eq_ignore_ascii_case(hex);
    let holds = |c: &PairedClient| [&c.pin, &c.next_pin].into_iter().flatten().any(is);
    all.iter()
        .position(|c| is(&c.fingerprint))
        .or_else(|| all.iter().position(holds))
}

/// The record whose live credential is `hex`: a name before its record has a pin, else a pin.
/// A name comes first: a store may hold a record named by another record's pin.
fn live(state: &PairedState, hex: &str) -> Option<usize> {
    let all = &state.clients.clients;
    let is = |v: &str| v.eq_ignore_ascii_case(hex);
    all.iter()
        .position(|c| c.pin.is_none() && is(&c.fingerprint))
        .or_else(|| all.iter().position(|c| c.pin.as_deref().is_some_and(is)))
}

/// Owner-only so a local user cannot inject a fingerprint.
fn save(state: &PairedState) -> Result<()> {
    if state.read_only {
        anyhow::bail!("the pairing store is the box's; a seat host never writes it");
    }
    let bytes = serde_json::to_vec_pretty(&state.clients)?;
    pf_paths::replace_secret_file(&state.path, &bytes)?;
    Ok(())
}

pub(super) struct TrustStore {
    paired: Mutex<PairedState>,
}

impl TrustStore {
    pub(super) fn open(store_path: Option<PathBuf>) -> Result<TrustStore> {
        let (path, read_only) = match (store_path, pf_paths::seat::trust_dir()) {
            (Some(p), _) => (p, false),
            (None, Some(dir)) => (dir.join("punktfunk1-paired.json"), true),
            (None, None) => (default_path()?, false),
        };
        Ok(TrustStore::at(path, read_only))
    }

    pub(super) fn at(path: PathBuf, read_only: bool) -> TrustStore {
        // The box host owns its file's planted-secret check; a seat only reads it.
        let found = if read_only {
            try_read(&path)
        } else {
            Some(load(&path))
        };
        TrustStore {
            paired: Mutex::new(PairedState {
                stamp: if read_only { mtime(&path) } else { None },
                path,
                readable: found.is_some(),
                clients: found.unwrap_or_default(),
                read_only,
            }),
        }
    }

    pub(super) fn read_only(&self) -> bool {
        self.paired.lock().unwrap().read_only
    }

    /// Whether the file the store follows holds a list now. A store the host owns always does.
    pub(super) fn readable(&self) -> bool {
        self.lock().readable
    }

    /// The state, re-read first on a seat host when the box's file changed, so a grant
    /// edited in the box console applies to the seat's next check.
    fn lock(&self) -> std::sync::MutexGuard<'_, PairedState> {
        let mut p = self.paired.lock().unwrap();
        if p.read_only {
            let now = mtime(&p.path);
            if now != p.stamp {
                let found = try_read(&p.path);
                p.readable = found.is_some();
                p.clients = found.unwrap_or_default();
                p.stamp = now;
            }
        }
        p
    }

    /// Present in the store, including expired records.
    #[cfg(test)]
    pub(super) fn is_paired(&self, fp_hex: &str) -> bool {
        self.lock().clients.contains(fp_hex)
    }

    /// What `presented_hex`, the credential a device proved, is to the store. A next pin that
    /// shows up becomes the record's pin: the device just proved it. `alg` notes a browser key's
    /// algorithm on the record. A seat host's read-only store writes nothing; the box confirms on
    /// the device's next dial there.
    pub(super) fn device(&self, presented_hex: &str, alg: Option<&str>) -> Device {
        let mut p = self.lock();
        let next = |c: &PairedClient| {
            c.next_pin
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(presented_hex))
        };
        let Some(i) = live(&p, presented_hex).or_else(|| p.clients.clients.iter().position(next))
        else {
            let named = |c: &PairedClient| c.fingerprint.eq_ignore_ascii_case(presented_hex);
            return match p.clients.clients.iter().any(named) {
                true => Device::Retired,
                false => Device::Unknown,
            };
        };
        let c = &p.clients.clients[i];
        let name = c.fingerprint.clone();
        let confirms = next(c);
        let noted = alg.is_none_or(|a| c.key_algorithm.as_deref() == Some(a));
        if p.read_only || (!confirms && noted) {
            return Device::Known(name);
        }
        let before = c.clone();
        let c = &mut p.clients.clients[i];
        if confirms {
            (c.pin, c.next_pin_proven) = (c.next_pin.take(), false);
        }
        if let Some(a) = alg {
            c.key_algorithm = Some(a.to_string());
        }
        match save(&p) {
            Ok(()) if confirms => tracing::info!(device = %name, "device pin confirmed"),
            Ok(()) => {}
            Err(e) => {
                p.clients.clients[i] = before;
                tracing::warn!(error = %format!("{e:#}"), "paired device not saved");
            }
        }
        Device::Known(name)
    }

    /// Hold `pin_hex` as the next pin of the record whose live credential is `proven_hex`, the
    /// one the device just proved. `false`, writing nothing, when no record's live credential is
    /// `proven_hex`, the store is the box's on a seat host, or a record already knows `pin_hex`
    /// as a name, pin or another next pin. Persist failure rolls back RAM.
    pub(super) fn hold_pin(&self, proven_hex: &str, pin_hex: &str) -> Result<bool> {
        let mut p = self.lock();
        let pin_hex = pin_hex.to_ascii_lowercase();
        let Some(i) = live(&p, proven_hex).filter(|_| !p.read_only) else {
            return Ok(false);
        };
        if p.clients.clients[i].next_pin.as_deref() == Some(pin_hex.as_str()) {
            return Ok(true);
        }
        let knows = |c: &PairedClient| {
            [Some(&c.fingerprint), c.pin.as_ref(), c.next_pin.as_ref()]
                .into_iter()
                .flatten()
                .any(|k| k.eq_ignore_ascii_case(&pin_hex))
        };
        if p.clients.clients.iter().any(knows) {
            return Ok(false);
        }
        let before = p.clients.clients[i].clone();
        p.clients.clients[i].next_pin = Some(pin_hex);
        p.clients.clients[i].next_pin_proven = true;
        if let Err(e) = save(&p) {
            p.clients.clients[i] = before;
            return Err(e);
        }
        Ok(true)
    }

    /// Stored record, verbatim: no expiry check and no grant mask.
    pub(super) fn get(&self, fp_hex: &str) -> Option<PairedClient> {
        self.lock()
            .clients
            .clients
            .iter()
            .find(|c| c.fingerprint.eq_ignore_ascii_case(fp_hex))
            .cloned()
    }

    /// Pair with no access choice. A new fingerprint gets full/permanent; an existing
    /// one updates the name only. Widening grants requires [`Self::add_with_access`]
    /// or [`Self::set_access`].
    #[cfg(test)]
    pub(super) fn add(&self, name: &str, fp_hex: &str) -> Result<()> {
        self.add_with_access(name, fp_hex, None).map(drop)
    }

    /// Pair, optionally with [`Access`], and return the record's name. `Some` replaces grants
    /// and expiry and marks the record [`GRANTS_REV`]; `None` matches [`Self::add`]. `fp_hex`
    /// pairs its own record again ([`paired_at`]): a re-pair with the name drops the pins, one
    /// with a pin makes that the pin. Persist failure rolls back RAM. The caller clears any
    /// pending knock ([`super::approval::ApprovalQueue::admit_and_clear`]).
    pub(super) fn add_with_access(
        &self,
        name: &str,
        fp_hex: &str,
        access: Option<Access>,
    ) -> Result<String> {
        self.write_record(name, fp_hex, access, None, true, false)
    }

    /// The name of the record a pairing with the credential `hex` pairs again, if any.
    pub(super) fn paired_as(&self, hex: &str) -> Option<String> {
        let p = self.lock();
        let all = &p.clients.clients;
        paired_at(all, hex).map(|i| all[i].fingerprint.clone())
    }

    /// An operator's approval of the knock the record `fp_hex` names:
    /// [`Self::add_with_access`], with the record's pin kept. A knock is filed under the
    /// record's name whichever credential the device proved, so an approval proves no
    /// credential again: a device that moved to its pin still shows only that. `invited`: the
    /// approval was of a knock at a friend invite. `invite` is the one `access` lasts as long as.
    pub(super) fn approve(
        &self,
        name: &str,
        fp_hex: &str,
        access: Option<Access>,
        invite: Option<&str>,
        invited: bool,
    ) -> Result<()> {
        self.write_record(name, fp_hex, access, invite, false, invited)
            .map(drop)
    }

    /// [`Self::add_with_access`] or [`Self::approve`], and the record's name. `paired` is a
    /// PIN pairing with the credential `fp_hex`, which sets the record's pins over. `invited` is
    /// written whether or not `access` is.
    fn write_record(
        &self,
        name: &str,
        fp_hex: &str,
        access: Option<Access>,
        invite: Option<&str>,
        paired: bool,
        invited: bool,
    ) -> Result<String> {
        let name = super::sanitize_device_name(name, fp_hex);
        let mut p = self.lock();
        let snapshot = p.clients.clients.clone(); // rollback if save fails
        let all = &mut p.clients.clients;
        let named = |c: &PairedClient| c.fingerprint.eq_ignore_ascii_case(fp_hex);
        let found = match paired {
            true => paired_at(all, fp_hex),
            false => all.iter().position(named),
        };
        let record = match found.map(|i| &mut all[i]) {
            Some(existing) => {
                existing.name = name;
                existing.invited = invited;
                if paired {
                    // The algorithm is the next proof's to note.
                    existing.pin = (!named(existing)).then(|| fp_hex.to_ascii_lowercase());
                    (existing.next_pin, existing.key_algorithm) = (None, None);
                    existing.next_pin_proven = false;
                }
                if let Some(a) = access {
                    existing.grants = Some(a.grants);
                    existing.grants_rev = Some(GRANTS_REV);
                    existing.expires_unix = a.expires_unix;
                    existing.until_disconnect = a.until_disconnect;
                    existing.invite = invite.map(str::to_string);
                    existing.invite_over = false;
                    existing.granted_unix = Some(crate::clock::unix_secs());
                }
                existing.fingerprint.clone()
            }
            None => {
                all.push(PairedClient {
                    name,
                    fingerprint: fp_hex.to_string(),
                    grants: access.map(|a| a.grants),
                    grants_rev: access.map(|_| GRANTS_REV),
                    expires_unix: access.and_then(|a| a.expires_unix),
                    granted_unix: access.map(|_| crate::clock::unix_secs()),
                    until_disconnect: access.is_some_and(|a| a.until_disconnect),
                    invite: invite.map(str::to_string),
                    invite_over: false,
                    invited,
                    preferred_pad_slot: None,
                    origin: None,
                    last_seen_unix: None,
                    platform: None,
                    pin: None,
                    next_pin: None,
                    next_pin_proven: false,
                    key_algorithm: None,
                });
                fp_hex.to_string()
            }
        };
        if let Err(e) = save(&p) {
            p.clients.clients = snapshot;
            return Err(e);
        }
        Ok(record)
    }

    /// The access that lasts as long as the friend invite `id` ends now. Returns the names of
    /// its records. Persist failure rolls back RAM.
    pub(super) fn end_invite(&self, id: &str, now_unix: i64) -> Result<Vec<String>> {
        let mut p = self.lock();
        let snapshot = p.clients.clients.clone();
        let mut ended = Vec::new();
        let mut changed = false;
        for c in &mut p.clients.clients {
            if c.invite.as_deref() == Some(id) {
                ended.push(c.fingerprint.clone());
                changed |= !c.invite_over;
                c.invite_over = true;
                if c.expires_unix.is_none_or(|t| now_unix < t) {
                    c.expires_unix = Some(now_unix);
                    changed = true;
                }
            }
        }
        if changed {
            if let Err(e) = save(&p) {
                p.clients.clients = snapshot;
                return Err(e);
            }
        }
        Ok(ended)
    }

    #[cfg(test)]
    pub(super) fn move_invite_end(&self, id: &str, unix: i64) {
        let mut p = self.lock();
        let all = p.clients.clients.iter_mut();
        all.filter(|c| c.invite.as_deref() == Some(id))
            .for_each(|c| c.expires_unix = Some(unix));
        save(&p).unwrap();
    }

    /// Overwrite access on an existing record and mark it [`GRANTS_REV`]. Unknown fingerprint
    /// returns `false` and writes nothing — this is not a pairing path. An edit of the end sets
    /// the record free of its friend invite. Persist failure rolls back RAM.
    pub(super) fn set_access(&self, fp_hex: &str, access: Access) -> Result<bool> {
        let mut p = self.lock();
        let snapshot = p.clients.clients.clone();
        let Some(existing) = p
            .clients
            .clients
            .iter_mut()
            .find(|c| c.fingerprint.eq_ignore_ascii_case(fp_hex))
        else {
            return Ok(false);
        };
        if (existing.expires_unix, existing.until_disconnect)
            != (access.expires_unix, access.until_disconnect)
        {
            existing.invite = None;
            existing.invite_over = false;
        }
        existing.grants = Some(access.grants);
        existing.grants_rev = Some(GRANTS_REV);
        existing.expires_unix = access.expires_unix;
        existing.until_disconnect = access.until_disconnect;
        existing.granted_unix = Some(crate::clock::unix_secs());
        if let Err(e) = save(&p) {
            p.clients.clients = snapshot;
            return Err(e);
        }
        Ok(true)
    }

    /// Place this device's pads on `slot`, or hand them back to the lazy claim with
    /// `None`. Unknown fingerprint returns `false` and writes nothing — a player pick
    /// is not a pairing path. Persist failure rolls back RAM.
    pub(super) fn set_pad_slot(&self, fp_hex: &str, slot: Option<u8>) -> Result<bool> {
        let mut p = self.lock();
        let snapshot = p.clients.clients.clone();
        let Some(existing) = p
            .clients
            .clients
            .iter_mut()
            .find(|c| c.fingerprint.eq_ignore_ascii_case(fp_hex))
        else {
            return Ok(false);
        };
        existing.preferred_pad_slot = slot;
        if let Err(e) = save(&p) {
            p.clients.clients = snapshot;
            return Err(e);
        }
        Ok(true)
    }

    /// Set `origin` on `fp_hex`'s record when it has none. No record, or one that names a page
    /// already, writes nothing. Persist failure rolls back RAM.
    pub(super) fn remember_origin(&self, fp_hex: &str, origin: &str) -> Result<()> {
        let mut p = self.lock();
        let snapshot = p.clients.clients.clone();
        let Some(existing) = p
            .clients
            .clients
            .iter_mut()
            .find(|c| c.fingerprint.eq_ignore_ascii_case(fp_hex))
            .filter(|c| c.origin.is_none())
        else {
            return Ok(());
        };
        existing.origin = Some(origin.to_string());
        if let Err(e) = save(&p) {
            p.clients.clients = snapshot;
            return Err(e);
        }
        Ok(())
    }

    /// Stamp `fp_hex`'s record with `at` as its last session, and the platform it stated, if
    /// any. No record writes nothing. Persist failure rolls back RAM.
    pub(super) fn note_session(&self, fp_hex: &str, at: i64, platform: Option<&str>) -> Result<()> {
        let mut p = self.lock();
        let snapshot = p.clients.clients.clone();
        let Some(existing) = p
            .clients
            .clients
            .iter_mut()
            .find(|c| c.fingerprint.eq_ignore_ascii_case(fp_hex))
        else {
            return Ok(());
        };
        existing.last_seen_unix = Some(at);
        if let Some(platform) = platform {
            existing.platform = Some(platform.to_string());
        }
        if let Err(e) = save(&p) {
            p.clients.clients = snapshot;
            return Err(e);
        }
        Ok(())
    }

    pub(super) fn list(&self) -> Vec<PairedClient> {
        self.lock().clients.clients.clone()
    }

    /// Drop this fingerprint. Persist failure rolls back RAM so it matches disk.
    pub(super) fn remove(&self, fp_hex: &str) -> Result<bool> {
        let mut p = self.lock();
        let before = p.clients.clients.len();
        let snapshot = p.clients.clients.clone();
        p.clients
            .clients
            .retain(|c| !c.fingerprint.eq_ignore_ascii_case(fp_hex));
        let removed = p.clients.clients.len() != before;
        if removed {
            if let Err(e) = save(&p) {
                p.clients.clients = snapshot;
                return Err(e);
            }
        }
        Ok(removed)
    }

    /// Drop every client in one persist. Returns the removed fingerprints so live
    /// sessions can be torn down. Not a loop over [`Self::remove`]: a mid-loop
    /// failure would leave a half-emptied store. Persist failure rolls back RAM.
    pub(super) fn remove_all(&self) -> Result<Vec<String>> {
        let mut p = self.lock();
        if p.clients.clients.is_empty() {
            return Ok(Vec::new());
        }
        // Empty list is what we persist; the taken vec is rollback and the return value.
        let snapshot = std::mem::take(&mut p.clients.clients);
        if let Err(e) = save(&p) {
            p.clients.clients = snapshot;
            return Err(e);
        }
        Ok(snapshot.into_iter().map(|c| c.fingerprint).collect())
    }

    pub(super) fn count(&self) -> u32 {
        self.lock().clients.clients.len() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A seat's copy follows the box's file and refuses every write.
    #[test]
    fn a_read_only_store_follows_the_box_and_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("punktfunk1-paired.json");
        let box_store = TrustStore::at(path.clone(), false);
        box_store.add("TV", "aa").unwrap();
        let seat = TrustStore::at(path.clone(), true);
        assert!(seat.is_paired("aa"));
        assert!(seat.add("Phone", "bb").is_err());
        assert!(seat.remove("aa").is_err());
        assert!(
            seat.is_paired("aa"),
            "a refused write leaves memory as it was"
        );

        box_store.remove("aa").unwrap();
        // A later stamp than the seat read, whatever the filesystem's clock granularity.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let f = std::fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(later).unwrap();
        assert!(
            !seat.is_paired("aa"),
            "a revoke on the box reaches the seat"
        );
    }

    /// A next pin is held, becomes the pin when it proves the device, and then retires the
    /// name. Only a live credential holds a next pin, no record's credential can be held, a
    /// seat's read-only store confirms nothing, an approval keeps the pin, and pairing again
    /// starts over.
    #[test]
    fn a_pin_is_held_then_confirmed_then_retires_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("punktfunk1-paired.json");
        let store = TrustStore::at(path.clone(), false);
        store.add("TV", "aa").unwrap();
        store.add("Phone", "bb").unwrap();
        let known = |n: &str| Device::Known(n.to_string());

        assert!(
            !store.hold_pin("aa", "bb").unwrap(),
            "another record's name"
        );
        assert!(!store.hold_pin("cc", "dd").unwrap(), "no such record");
        assert!(store.hold_pin("aa", "PQ").unwrap());
        assert!(store.hold_pin("aa", "pq").unwrap(), "held already");
        assert!(
            !store.hold_pin("bb", "pq").unwrap(),
            "another record's next pin"
        );
        assert_eq!(
            store.device("aa", None),
            known("aa"),
            "pending: the name still proves"
        );
        assert_eq!(store.device("zz", None), Device::Unknown);

        let seat = TrustStore::at(path.clone(), true);
        assert_eq!(seat.device("pq", None), known("aa"));
        assert_eq!(seat.get("aa").unwrap().pin, None, "a seat confirms nothing");
        assert!(!seat.hold_pin("bb", "qq").unwrap(), "a seat holds nothing");

        assert_eq!(store.device("pq", None), known("aa"));
        let record = store.get("aa").unwrap();
        assert_eq!((record.pin.as_deref(), record.next_pin), (Some("pq"), None));
        assert_eq!(store.device("aa", None), Device::Retired);
        assert!(
            !store.hold_pin("aa", "rr").unwrap(),
            "a retired name holds nothing"
        );

        // A device moves again: its pin proves it until the next pin does.
        assert!(store.hold_pin("pq", "rr").unwrap());
        assert_eq!(store.device("pq", None), known("aa"));
        assert_eq!(store.device("rr", None), known("aa"));
        assert_eq!(store.device("pq", None), Device::Unknown);
        assert_eq!(store.device("aa", None), Device::Retired);

        // An approval answers a knock filed under the name, whichever credential knocked.
        store
            .approve("Television", "aa", None, None, false)
            .unwrap();
        let record = store.get("aa").unwrap();
        assert_eq!(record.name, "Television");
        assert_eq!((record.pin.as_deref(), record.next_pin), (Some("rr"), None));
        assert_eq!(store.device("aa", None), Device::Retired);

        store.add("TV", "aa").unwrap();
        let record = store.get("aa").unwrap();
        assert_eq!((record.pin, record.next_pin), (None, None));
        assert_eq!(store.device("aa", None), known("aa"));
        assert_eq!(store.device("rr", None), Device::Unknown);
    }

    /// A next pin an older host held, with no proof behind it, is gone once the store is read:
    /// a dial on it proves nothing, the record's name still does, and the next write leaves it
    /// out of the file. A next pin held on proof stays.
    #[test]
    fn a_next_pin_held_without_proof_is_dropped_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("punktfunk1-paired.json");
        let file = r#"{"clients":[
            {"name":"Squat","fingerprint":"aa","next_pin":"victim"},
            {"name":"Phone","fingerprint":"bb","next_pin":"cc","next_pin_proven":true}]}"#;
        std::fs::write(&path, file).unwrap();
        let store = TrustStore::at(path.clone(), false);
        let known = |n: &str| Device::Known(n.to_string());
        assert_eq!(store.get("aa").unwrap().next_pin, None);
        assert_eq!(store.device("victim", None), Device::Unknown);
        assert_eq!(store.device("aa", None), known("aa"));
        assert_eq!(store.get("bb").unwrap().next_pin.as_deref(), Some("cc"));
        assert!(store.hold_pin("aa", "dd").unwrap());
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains("victim"), "{written}");
        let reopened = TrustStore::at(path, false);
        assert_eq!(reopened.get("aa").unwrap().next_pin.as_deref(), Some("dd"));
        assert_eq!(reopened.device("cc", None), known("bb"));
    }

    /// Only an unmarked record lifts `0xFF`; both kinds lift the two older Fulls.
    #[test]
    fn a_marked_full_minus_the_screen_choice_reads_as_written() {
        use punktfunk_core::quic::{
            GRANT_ALL_PRE_DISPLAY, GRANT_ALL_PRE_MANAGE, GRANT_ALL_PRE_POWER,
        };
        let record = |grants, grants_rev| PairedClient {
            name: "TV".into(),
            fingerprint: "aa".into(),
            grants,
            grants_rev,
            expires_unix: None,
            granted_unix: None,
            until_disconnect: false,
            invite: None,
            invite_over: false,
            invited: false,
            preferred_pad_slot: None,
            origin: None,
            last_seen_unix: None,
            platform: None,
            pin: None,
            next_pin: None,
            next_pin_proven: false,
            key_algorithm: None,
        };
        let marked = Some(GRANTS_REV);
        assert_eq!(stored_grants(&record(None, None)), GRANT_ALL);
        assert_eq!(stored_grants(&record(None, marked)), GRANT_ALL);
        assert_eq!(
            stored_grants(&record(Some(GRANT_ALL_PRE_DISPLAY), None)),
            GRANT_ALL
        );
        assert_eq!(
            stored_grants(&record(Some(GRANT_ALL_PRE_DISPLAY), marked)),
            GRANT_ALL_PRE_DISPLAY
        );
        for old_full in [GRANT_ALL_PRE_POWER, GRANT_ALL_PRE_MANAGE] {
            assert_eq!(stored_grants(&record(Some(old_full), None)), GRANT_ALL);
            assert_eq!(stored_grants(&record(Some(old_full), marked)), GRANT_ALL);
        }
        assert_eq!(
            stored_grants(&record(Some(GRANT_ALL | 1 << 30), marked)),
            GRANT_ALL
        );
    }

    #[test]
    fn corrupt_store_files_open_empty() {
        let dir = tempfile::tempdir().unwrap();
        let cases: [&[u8]; 3] = [b"", br#"{"clients":["#, b"not json"];

        for (index, contents) in cases.into_iter().enumerate() {
            let path = dir.path().join(format!("{index}.json"));
            std::fs::write(&path, contents).unwrap();

            let store = TrustStore::open(Some(path)).unwrap();

            assert_eq!(store.count(), 0);
            assert!(store.list().is_empty());
        }
    }

    /// A browser key's proof notes its algorithm on the record it proves, also when it confirms
    /// a next pin. A seat's read-only store notes nothing.
    #[test]
    fn a_browser_key_notes_its_algorithm() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("punktfunk1-paired.json");
        let store = TrustStore::at(path.clone(), false);
        store.add("Browser", "aa").unwrap();
        let known = || Device::Known("aa".into());
        let alg = |s: &TrustStore| s.get("aa").unwrap().key_algorithm;
        assert_eq!(store.device("aa", Some("p256")), known());
        assert_eq!(alg(&store).as_deref(), Some("p256"));

        assert!(store.hold_pin("aa", "bb").unwrap());
        assert_eq!(store.device("bb", Some("p384")), known());
        let rec = TrustStore::at(path.clone(), false).get("aa").unwrap();
        assert_eq!(
            (rec.pin.as_deref(), rec.key_algorithm.as_deref()),
            (Some("bb"), Some("p384")),
            "persisted"
        );

        let seat = TrustStore::at(path, true);
        assert_eq!(seat.device("bb", Some("mldsa87")), known());
        assert_eq!(alg(&seat).as_deref(), Some("p384"));

        // Pairing again with the pin pairs the same record: no second one, the pin kept,
        // and the algorithm left for the next proof to note.
        store.add("Browser again", "BB").unwrap();
        assert_eq!(store.paired_as("bb").as_deref(), Some("aa"));
        assert_eq!(store.list().len(), 1);
        let rec = store.get("aa").unwrap();
        assert_eq!(
            (rec.name.as_str(), rec.pin.as_deref()),
            ("Browser again", Some("bb"))
        );
        assert_eq!(rec.key_algorithm, None);
        assert_eq!(store.device("bb", Some("p384")), known());
        assert_eq!(store.device("aa", None), Device::Retired);

        // A held next pin that pairs becomes the pin at once.
        assert!(store.hold_pin("bb", "cc").unwrap());
        store.add("Browser", "cc").unwrap();
        let rec = store.get("aa").unwrap();
        assert_eq!((rec.pin.as_deref(), rec.next_pin), (Some("cc"), None));
        assert_eq!(store.device("bb", None), Device::Unknown);
        assert_eq!(store.paired_as("zz"), None);
    }
}
