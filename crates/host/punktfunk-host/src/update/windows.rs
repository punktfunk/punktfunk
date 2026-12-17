//! Windows update apply: download the installer, verify it, persist intent, and spawn it
//! outside the service's kill-on-close job. Boot reconciliation records the outcome.
//!
//! The Ed25519-signed manifest binds the file SHA-256. Stable releases also require the
//! per-artifact signing-leaf pin, a trusted Authenticode chain, and the expected publisher
//! subject. Canary and local builds still need a valid signature and any pins the manifest
//! supplies.
//!
//! Download and the hash and signature checks are `pf_installer_fetch`'s, shared with the client.

#![cfg(target_os = "windows")]

use super::jobs::{self, IntentRecord};
use super::manifest::WindowsHostAsset;
use pf_installer_fetch::{
    download, prune_installers, quarantine, verify_authenticode, verify_sha256,
};
use std::path::PathBuf;

const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Must match `packaging/winget/unom.PunktfunkHost.installer.yaml`.
const SILENT_ARGS: [&str; 4] = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"];

fn staging_dir() -> PathBuf {
    pf_paths::config_dir().join("updates")
}

pub(super) fn log_path(version: &str) -> PathBuf {
    pf_paths::config_dir()
        .join("logs")
        .join(format!("update-{version}.log"))
}

/// Blocking-thread pipeline. Progress and stage go through the callbacks so this
/// file never takes the runtime-state lock.
pub(super) fn run_apply(
    asset: &WindowsHostAsset,
    target_version: &str,
    serial: u64,
    progress: &dyn Fn(u64, Option<u64>),
    stage: &dyn Fn(&'static str),
) -> Result<(), (&'static str, String)> {
    let dir = staging_dir();
    // Not `create_dir_all`: the installer runs from here as SYSTEM, and a pre-planted
    // `updates\` keeps whoever made it as owner until it is re-owned.
    pf_paths::create_private_dir(&dir)
        .map_err(|e| ("downloading", format!("create staging dir: {e}")))?;

    let final_path = dir.join(format!("punktfunk-host-setup-{target_version}.exe"));
    let part_path = dir.join(format!("punktfunk-host-setup-{target_version}.exe.part"));

    download(
        &asset.url,
        &part_path,
        &format!("punktfunk-host/{} (update-apply)", crate::version::get()),
        progress,
    )
    .map_err(|e| ("downloading", e))?;

    stage("verifying");
    verify_sha256(&part_path, &asset.sha256).map_err(|e| {
        quarantine(&part_path);
        ("verifying", e)
    })?;
    verify_authenticode(
        &part_path,
        &asset.authenticode_sha256,
        Some(&asset.authenticode_subject)
            .filter(|s| !s.is_empty())
            .map(String::as_str),
    )
    .map_err(|e| {
        quarantine(&part_path);
        ("verifying", e)
    })?;
    std::fs::rename(&part_path, &final_path)
        .map_err(|e| ("verifying", format!("stage rename: {e}")))?;
    prune_installers(&dir, "punktfunk-host-setup-", &final_path);

    stage("applying");
    let log = log_path(target_version);
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // After this record exists, boot reconciliation owns the outcome.
    jobs::write_json_atomic(
        &jobs::intent_path(),
        &IntentRecord {
            from: crate::version::get().into(),
            to: target_version.into(),
            serial,
            started_unix: crate::clock::unix_secs_u64(),
            installer_sha256: asset.sha256.to_ascii_lowercase(),
            log_path: log.display().to_string(),
            source_build: false,
        },
    )
    .map_err(|e| ("applying", format!("write intent record: {e}")))?;

    // 2 s: the 202 and the console's next status poll must leave before the
    // installer stops this service.
    std::thread::sleep(std::time::Duration::from_secs(2));

    // Last look before SYSTEM executes from here: the hardening above is best-effort.
    crate::install::ensure_admin_only_source(&dir).map_err(|e| {
        let _ = std::fs::remove_file(jobs::intent_path());
        ("applying", format!("staging dir {}: {e:#}", dir.display()))
    })?;

    let spawned = {
        use std::os::windows::process::CommandExt as _;
        std::process::Command::new(&final_path)
            .args(SILENT_ARGS)
            .arg(format!("/LOG={}", log.display()))
            .current_dir(&dir)
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW)
            .spawn()
    };
    match spawned {
        Ok(mut child) => {
            stage("restarting");
            // The installer stops this service, waited, before it exits. Outliving it means
            // the upgrade did not replace this host, and no restart will reconcile the intent.
            let Ok(status) = child.wait() else {
                return Ok(());
            };
            let _ = std::fs::remove_file(jobs::intent_path());
            Err((
                "restarting",
                format!(
                    "installer exited ({status}) with this host still running — log: {}",
                    log.display()
                ),
            ))
        }
        Err(e) => {
            let _ = std::fs::remove_file(jobs::intent_path());
            Err((
                "applying",
                format!(
                    "spawn installer (CREATE_BREAKAWAY_FROM_JOB — if this is ACCESS_DENIED, \
                     the service job object no longer permits breakaway): {e}"
                ),
            ))
        }
    }
}
