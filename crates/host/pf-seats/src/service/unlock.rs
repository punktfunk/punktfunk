//! The commands for a seat on a person's own Linux account. The supervisor decides which device
//! opens the person's desktop; the door never does. The multi-seat contract page lists the
//! commands under "Who opens a person's seat". The rules are in [`crate::unlock`].
//!
//! A password unlock runs in two parts. First, outside `ops`, the password passes the attempt
//! limits and the PAM child checks it. Then, under `ops`, every fact the first part relied on is
//! read again, a stopped session is started the same way `start` starts it, and the device is
//! let on once the session runs.
//!
//! A person who is signed in at the machine keeps their desktop unless the backend gives it to
//! the device ([`PlatformBackend::open`]). It decides that for each unlock, also onto a session
//! that already runs and also for a device that comes back without a proof.
//!
//! A key proof counts only against its own device's allowance and never reaches PAM. Every
//! unlock writes one `punktfunk::audit` log line. No log line, that one included, carries a
//! secret.

use super::{not_found, SeatService};
use crate::attempts::Target;
use crate::backend::{BackendError, Opening, PlatformBackend};
use crate::ipc::{ApiError, CommandResult, Device, ErrorCode, Needs, Proof, UnlockKey};
use crate::model::{RuntimeState, Seat, SeatId};
use crate::unlock::{self, DeviceList};
use rand::TryRng as _;
use std::time::Instant;

/// The answer to a device that must prove the person is there. The door shows its own prompt.
pub(super) fn unlock_required() -> ApiError {
    refusal(
        "unlock_required",
        "This profile needs its account password.",
    )
    .said("unlock_required")
}

fn refusal(code: &str, sentence: &str) -> ApiError {
    ApiError::from(BackendError::new(code, sentence))
}

fn proof_invalid() -> BackendError {
    BackendError::new(
        "proof_invalid",
        "Couldn't confirm it's you on this device. Type the account password.",
    )
    .said("proof_invalid")
}

fn invalid(what: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, what)
}

fn checked_fingerprint(fingerprint: &str) -> Result<[u8; 32], ApiError> {
    unlock::fingerprint_bytes(fingerprint)
        .ok_or_else(|| invalid("device fingerprint is not 64 lowercase hex"))
}

/// The code an answer leads with: a backend refusal's own, else the error's.
fn code_of(error: &ApiError) -> String {
    error.refusal_code().map(str::to_owned).unwrap_or_else(|| {
        serde_json::to_value(error.code)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    })
}

impl<B: PlatformBackend> SeatService<B> {
    /// Lets `device` onto `id` with `proof`, then writes the audit line. `take_over`: the box lets
    /// it have a desktop that is open and unlocked at the machine.
    pub(super) fn unlock(
        &self,
        id: &SeatId,
        device: &Device,
        proof: Proof,
        take_over: bool,
    ) -> Result<CommandResult, ApiError> {
        let kind = proof.kind();
        let answer = self.unlock_with(id, device, proof, take_over);
        self.audit(id, device, kind, &answer);
        answer
    }

    fn unlock_with(
        &self,
        id: &SeatId,
        device: &Device,
        proof: Proof,
        take_over: bool,
    ) -> Result<CommandResult, ApiError> {
        let seat = self.person(id)?;
        let fingerprint = checked_fingerprint(&device.fingerprint)?;
        if !unlock::valid_device_name(&device.name) {
            return Err(invalid("device name is not 1 to 64 printable characters"));
        }
        let ask = Opening {
            proved: true,
            password: None,
            take_over,
        };
        match proof {
            Proof::None => {
                let proved = false;
                self.rejoin(&seat, device, Opening { proved, ..ask })
            }
            Proof::Password {
                password,
                stay_signed_in,
                enroll,
            } => {
                let ask = Opening {
                    password: Some(&password),
                    ..ask
                };
                self.with_password(&seat, device, ask, stay_signed_in, enroll)
            }
            Proof::Key { signature } => self.with_key(&seat, device, ask, fingerprint, &signature),
        }
    }

    /// `id`'s row, when it is on a person's own Linux account.
    fn person(&self, id: &SeatId) -> Result<Seat, ApiError> {
        let seat = self.lock().seat(id).cloned().ok_or_else(|| not_found(id))?;
        if !seat.kind.starts_on_proof() {
            return Err(invalid(
                "only a seat on a person's own Linux account unlocks",
            ));
        }
        Ok(seat)
    }

    /// `checked`'s row as the ledger holds it now, refused if it moved to another account or its
    /// account no longer resolves to the recorded uid. Called before anything starts or is granted.
    fn still(&self, checked: &Seat) -> Result<Seat, ApiError> {
        let seat = self.person(&checked.id)?;
        if seat.kind.uid() != checked.kind.uid() || seat.account != checked.account {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                format!("account {} changed while it was unlocked", checked.account),
            ));
        }
        self.backend.account_owned(&seat)?;
        Ok(seat)
    }

    fn runs(&self, seat: &Seat) -> bool {
        let status = self.backend.status(seat);
        status.is_ok_and(|s| s.state == RuntimeState::Running)
    }

    fn device_list(&self, seat: &Seat) -> Result<DeviceList, ApiError> {
        Ok(self.backend.devices(seat, &mut |_, _| {})?)
    }

    /// No proof: only an admitted device, only onto a running session, and only while the row's
    /// account is still the person it adopted. A device that isn't admitted hears only that. The
    /// answer has the state that `open` returned: `open` may wait for the row's next host, and a
    /// `List` read before that host is up leaves `Starting` in the ledger.
    fn rejoin(
        &self,
        seat: &Seat,
        device: &Device,
        ask: Opening<'_>,
    ) -> Result<CommandResult, ApiError> {
        self.backend.account_owned(seat)?;
        let running = self.runs(seat);
        let mut opened = None;
        if self.device_list(seat)?.needs(&device.fingerprint, running) == Needs::None {
            opened = Some(self.backend.open(seat, ask)?);
        }
        let mut admitted = false;
        self.backend.devices(seat, &mut |list, now| {
            admitted = running && list.rejoin(&device.fingerprint, now);
        })?;
        if !admitted {
            return Err(unlock_required());
        }
        let mut seat = self.person(&seat.id)?;
        if let Some(status) = opened {
            seat.runtime = status;
        }
        Ok(CommandResult::Unlocked {
            seat,
            started: false,
        })
    }

    /// The account's password through the limits and PAM, outside `ops`; then the row read again,
    /// the session started if it is down, and the device let on.
    fn with_password(
        &self,
        checked: &Seat,
        device: &Device,
        ask: Opening<'_>,
        stay: bool,
        enroll: Option<UnlockKey>,
    ) -> Result<CommandResult, ApiError> {
        let password = ask.password.ok_or_else(unlock_required)?;
        if enroll
            .as_ref()
            .is_some_and(|key| unlock::key_bytes(key).is_none())
        {
            return Err(invalid(
                "enroll key is not a P-256 point or a 2048-bit RSA key",
            ));
        }
        let account = format!("uid:{}", checked.kind.uid().unwrap_or_default());
        let target = Target {
            device: Some((checked.id.as_str(), &device.fingerprint)),
            account: Some(&account),
        };
        self.limited(target, || self.backend.check_password(checked, password))?;
        let _op = self.op();
        let seat = self.still(checked)?;
        if !self.device_list(&seat)?.fits(&device.fingerprint) {
            return Err(full());
        }
        let (seat, started) = self.running(seat, ask)?;
        let mut granted = false;
        self.backend.devices(&seat, &mut |list, now| {
            granted = list.grant(device, now, stay, enroll.clone());
        })?;
        if !granted {
            return Err(full());
        }
        Ok(CommandResult::Unlocked { seat, started })
    }

    /// The enrolled key's signature over the live challenge, which this uses up whatever the
    /// outcome. Only the device's allowance pays for a failure.
    fn with_key(
        &self,
        checked: &Seat,
        device: &Device,
        ask: Opening<'_>,
        fingerprint: [u8; 32],
        signature: &str,
    ) -> Result<CommandResult, ApiError> {
        let fp = device.fingerprint.as_str();
        let challenge = self.challenges().take(&checked.id, fp, Instant::now());
        let signature = unlock::signature_bytes(signature)
            .ok_or_else(|| invalid("signature is not 1 to 1024 bytes of lowercase hex"))?;
        let key = self
            .device_list(checked)?
            .key_of(fp)
            .cloned()
            .ok_or_else(unlock_required)?;
        let box_fp = self.box_fingerprint()?;
        let target = Target {
            device: Some((checked.id.as_str(), fp)),
            account: None,
        };
        self.limited(target, || {
            let challenge = challenge.ok_or_else(proof_invalid)?;
            let signed = unlock::message(&challenge, &checked.id, &fingerprint, &box_fp);
            unlock::verify(&key, &signed, &signature)
                .then_some(())
                .ok_or_else(proof_invalid)
        })?;
        let _op = self.op();
        let seat = self.still(checked)?;
        if self.device_list(&seat)?.key_of(fp) != Some(&key) {
            return Err(proof_invalid().into());
        }
        let (seat, started) = self.running(seat, ask)?;
        let mut granted = false;
        self.backend.devices(&seat, &mut |list, now| {
            granted = list.key_of(fp) == Some(&key) && list.grant(device, now, false, None);
        })?;
        if !granted {
            return Err(proof_invalid().into());
        }
        Ok(CommandResult::Unlocked { seat, started })
    }

    /// `seat` as it runs, started for the proved `ask` through the same path as a `start` when it
    /// is down. A session that runs gets no password, and the device joins it as one without a
    /// proof does ([`Self::rejoin`]). The caller holds `ops`. `true` when this started it.
    fn running(&self, mut seat: Seat, ask: Opening<'_>) -> Result<(Seat, bool), ApiError> {
        if self.runs(&seat) {
            let joins = Opening {
                proved: false,
                password: None,
                ..ask
            };
            seat.runtime = self.backend.open(&seat, joins)?;
            return Ok((seat, false));
        }
        Ok((self.change_locked(&seat.id, true, Some(ask))?, true))
    }

    /// The pinned box fingerprint, or the refusal of every key proof while it doesn't match.
    fn box_fingerprint(&self) -> Result<[u8; 32], ApiError> {
        self.backend.box_fingerprint().map_err(|error| {
            tracing::warn!(%error, "key proofs refused: the box certificate");
            refusal(
                "proof_invalid",
                "This machine's identity changed, so this device can't unlock with its key. Type the account password.",
            )
            .said("proof_invalid_identity_changed")
        })
    }

    pub(super) fn unlock_state(
        &self,
        id: &SeatId,
        fingerprint: &str,
    ) -> Result<CommandResult, ApiError> {
        let seat = self.person(id)?;
        checked_fingerprint(fingerprint)?;
        let running = self.runs(&seat);
        let needs = self.device_list(&seat)?.needs(fingerprint, running);
        Ok(CommandResult::UnlockState { needs })
    }

    /// 32 bytes from the OS for `fingerprint`'s key to sign, in place of its last challenge.
    pub(super) fn challenge(
        &self,
        id: &SeatId,
        fingerprint: &str,
    ) -> Result<CommandResult, ApiError> {
        let seat = self.person(id)?;
        checked_fingerprint(fingerprint)?;
        if self.device_list(&seat)?.key_of(fingerprint).is_none() {
            return Err(unlock_required());
        }
        self.box_fingerprint()?;
        let mut bytes = [0_u8; 32];
        rand::rngs::SysRng.try_fill_bytes(&mut bytes).map_err(|e| {
            ApiError::from(BackendError::new(
                "challenge_random",
                format!("draw a challenge: {e}"),
            ))
        })?;
        self.challenges()
            .mint(id, fingerprint, bytes, Instant::now());
        Ok(CommandResult::Challenge {
            challenge: hex::encode(bytes),
            seat: id.clone(),
        })
    }

    pub(super) fn left(&self, id: &SeatId, fingerprint: &str) -> Result<CommandResult, ApiError> {
        let seat = self.person(id)?;
        checked_fingerprint(fingerprint)?;
        self.backend
            .devices(&seat, &mut |list, now| list.left(fingerprint, now))?;
        Ok(CommandResult::Left)
    }

    pub(super) fn sign_out(
        &self,
        id: &SeatId,
        fingerprint: Option<&str>,
    ) -> Result<CommandResult, ApiError> {
        let seat = self.person(id)?;
        if let Some(fingerprint) = fingerprint {
            checked_fingerprint(fingerprint)?;
        }
        self.backend
            .devices(&seat, &mut |list, _| list.sign_out(fingerprint))?;
        self.challenges().forget(id, fingerprint);
        Ok(CommandResult::SignedOut)
    }

    pub(super) fn devices(&self, id: &SeatId) -> Result<CommandResult, ApiError> {
        let seat = self.person(id)?;
        let devices = self.device_list(&seat)?.entries();
        Ok(CommandResult::Devices { devices })
    }

    /// Writes `line`, [`Self::audit_line`]'s, to the journal under `punktfunk::audit`.
    fn audit(
        &self,
        id: &SeatId,
        device: &Device,
        proof: &'static str,
        answer: &Result<CommandResult, ApiError>,
    ) {
        let line = self.audit_line(id, device, proof, answer);
        tracing::info!(target: "punktfunk::audit", "seat unlock {line}");
    }

    /// What the audit line of an unlock of `id` by `device` with a `proof` kind says once it
    /// answered `answer`: the failures are the ones counted then.
    pub(crate) fn audit_line(
        &self,
        id: &SeatId,
        device: &Device,
        proof: &'static str,
        answer: &Result<CommandResult, ApiError>,
    ) -> unlock::AuditLine {
        let seat = self.lock().seat(id).cloned();
        let fp = device.fingerprint.as_str();
        let fp = if unlock::valid_fingerprint(fp) {
            fp
        } else {
            "malformed"
        };
        // A person's uid: an unlock of any other row names none.
        let uid = seat
            .as_ref()
            .filter(|s| s.kind.is_person())
            .and_then(|s| s.kind.uid());
        let key = format!("uid:{}", uid.unwrap_or_default());
        let target = Target {
            device: Some((id.as_str(), fp)),
            account: Some(&key),
        };
        let (device_failures, account_failures) = self.attempts().failures(target, Instant::now());
        unlock::AuditLine {
            seat: id.clone(),
            account: seat.map(|s| s.account).unwrap_or_default(),
            uid,
            device: fp.to_owned(),
            proof,
            result: match answer {
                Ok(_) => "unlocked".to_owned(),
                Err(error) => code_of(error),
            },
            device_failures,
            account_failures,
        }
    }

    fn challenges(&self) -> std::sync::MutexGuard<'_, unlock::Challenges> {
        self.challenges
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

fn full() -> ApiError {
    ApiError::new(
        ErrorCode::Capacity,
        "This profile has too many signed-in devices. Sign one out in the console, then try again.",
    )
    .said("devices_full")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An audit line names a backend refusal by its own code, whether the answer carries it as
    /// a field or only in its message, and any other error by the error's code.
    #[test]
    fn an_audit_line_names_a_backend_refusal_by_its_own_code() {
        let current = ApiError::from(BackendError::new("credential_wrong", "No."));
        assert_eq!(code_of(&current), "credential_wrong");
        let older = ApiError::new(ErrorCode::Backend, "credential_wrong: No.");
        assert_eq!(code_of(&older), "credential_wrong");
        assert_eq!(code_of(&invalid("bad")), "invalid_request");
    }
}
