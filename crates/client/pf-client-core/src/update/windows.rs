//! Install the Windows client's own update: download its installer into the client's data folder,
//! check the hash and the signature, run it silently, and leave the restart to its `/RELAUNCH`.
//!
//! The Ed25519-signed manifest binds the file SHA-256 and the signing subject. An empty subject
//! (canary) still needs a valid Authenticode signature, from any root.

use pf_installer_fetch::{
    download, prune_installers, quarantine, verify_authenticode, verify_sha256,
};
use pf_update_check::manifest::WindowsClientAsset;
use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Stdio;

const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ERROR_ACCESS_DENIED: i32 = 5;

const INSTALLER_ARGS: [&str; 4] = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"];

const INSTALLER_PREFIX: &str = "punktfunk-client-setup-";

/// `%LOCALAPPDATA%\punktfunk`, the folder the client's log already lives in.
fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|d| !d.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("punktfunk")
}

/// The version becomes part of a file name. A signed manifest makes it trusted, not harmless.
fn is_file_name_safe(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

/// Where the installer writes its log for `version`.
pub(super) fn log_path(version: &str) -> PathBuf {
    let name: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    data_dir().join("logs").join(format!("update-{name}.log"))
}

/// Blocking: download, verify, run the installer. The install closes this app, so a healthy run
/// never returns. `Err` when the installer does not run, or ends while this app is still open.
/// `Ok` only when the installer runs but cannot be waited on.
pub(super) fn install(
    asset: &WindowsClientAsset,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<(), String> {
    if !is_file_name_safe(&asset.version) {
        return Err(format!(
            "installer version {:?} is not a version",
            asset.version
        ));
    }
    let dir = data_dir().join("updates");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create staging dir: {e}"))?;
    let final_path = dir.join(format!("{INSTALLER_PREFIX}{}.exe", asset.version));
    let part_path = dir.join(format!("{INSTALLER_PREFIX}{}.exe.part", asset.version));

    download(
        &asset.url,
        &part_path,
        "punktfunk-client (update-apply)",
        progress,
    )?;
    verify_sha256(&part_path, &asset.sha256).inspect_err(|_| quarantine(&part_path))?;
    verify_authenticode(
        &part_path,
        &[],
        Some(asset.authenticode_subject.as_str()).filter(|s| !s.is_empty()),
    )
    .inspect_err(|_| quarantine(&part_path))?;
    std::fs::rename(&part_path, &final_path).map_err(|e| format!("stage rename: {e}"))?;
    prune_installers(&dir, INSTALLER_PREFIX, &final_path);

    let log = log_path(&asset.version);
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut installer = std::process::Command::new(&final_path);
    let exe = std::env::current_exe().unwrap_or_default();
    installer
        .args(INSTALLER_ARGS)
        .arg(relaunch(&exe))
        .arg(format!("/LOG={}", log.display()))
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A launcher such as Steam runs this app in a job object that may end the installer with it.
    // A job that forbids breakaway refuses the flag, not the process.
    let mut child = match installer
        .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW)
        .spawn()
    {
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
            installer.creation_flags(CREATE_NO_WINDOW).spawn()
        }
        other => other,
    }
    .map_err(|e| format!("spawn installer: {e}"))?;

    let Ok(status) = child.wait() else {
        return Ok(());
    };
    Err(format!(
        "installer exited ({status}) with this app still running — log: {}",
        log.display()
    ))
}

/// What starts again when the install ends: the console when it asked, else the app. Must match
/// `/RELAUNCH` in `punktfunk-setup`'s `args.rs`.
fn relaunch(exe: &std::path::Path) -> &'static str {
    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    if stem.eq_ignore_ascii_case("punktfunk-session") {
        "/RELAUNCH=CONSOLE"
    } else {
        "/RELAUNCH"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_asks_for_the_console_back() {
        let at = |p: &str| relaunch(std::path::Path::new(p));
        assert_eq!(
            at(r"C:\Punktfunk\punktfunk-session.exe"),
            "/RELAUNCH=CONSOLE"
        );
        assert_eq!(at(r"C:\Punktfunk\punktfunk-client.exe"), "/RELAUNCH");
    }

    #[test]
    fn a_version_that_could_leave_the_folder_is_refused() {
        for ok in ["1.0.56964", "1.0.0-rc1", "1.0.0+build.5"] {
            assert!(is_file_name_safe(ok), "{ok}");
        }
        for bad in ["", r"..\x", "1/2", "1.0 0", "1.0.0:", &"1".repeat(65)] {
            assert!(!is_file_name_safe(bad), "{bad}");
        }
    }

    #[test]
    fn the_log_name_never_leaves_the_logs_folder() {
        let log = log_path(r"..\..\evil");
        assert_eq!(log.parent().unwrap().file_name().unwrap(), "logs");
    }
}
