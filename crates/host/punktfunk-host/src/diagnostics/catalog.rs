//! Check catalog: owning-crate verdicts mapped to [`HostCheck`]s.
//!
//! English fallback, impact, and remedy strings live here. Probes stay in `pf-vdisplay` /
//! `pf-inject` / [`crate::detect`] so those crates never depend on host wire types.
//!
//! Two traps the mapping must not collapse:
//!
//! * User-database membership (`id -nG <user>`) and this process's groups (`id -nG`) are
//!   different questions. `usermod -aG` updates the first immediately and the second only
//!   after a restart (a lingering `systemd --user` outlives a log-out), so they need
//!   different remedies.
//! * `usermod` does not persist on an atomic OS. Universal Blue images want
//!   `ujust add-user-to-input-group`; everywhere else, `usermod -aG input`.

use super::{ids, CheckStatus, Diagnostics, HostCheck, Remedy, Severity};
use crate::inject::{UinputVerdict, VhciVerdict};
use crate::vdisplay::{DriverHealth, TakeoverInapplicable, TakeoverVerdict};
use std::process::Command;

/// Privilege-helper allowlist and vhci attach-node owner — one group, two gates.
const PUNKTFUNK_GROUP: &str = "punktfunk";
/// udev grants uinput/uhid here; not the same group as the vhci nodes.
const INPUT_GROUP: &str = "input";

/// Tests pass an isolated registry; the process-wide one is [`super::registry`]. The door opens
/// no device and runs no plugin, and sits outside the device groups on purpose: it probes only
/// the box's own checks, since any other would say nothing about it and its remedy would undo
/// the separation.
pub(crate) fn register_all(reg: &Diagnostics, door: bool) {
    let local = |id: &'static str, probe: fn() -> HostCheck, why: (&'static str, &'static str)| {
        if door {
            reg.register(move || HostCheck::inapplicable(id, why.1).worded(why.0, None, None));
        } else {
            reg.register(probe);
        }
    };
    let no_device = (
        "diag_door_no_device_summary",
        "This check runs in your own session, which isn't running right now.",
    );
    let device = |id, probe| local(id, probe, no_device);
    device(ids::TAKEOVER_PRIVILEGE, takeover_privilege);
    device(ids::VIRTUAL_DECK_VHCI, virtual_deck_vhci);
    device(ids::UINPUT_ACCESS, uinput_access);
    reg.register(server_conflict);
    device(ids::HYPRLAND_PERMISSIONS, hyprland_permissions);
    device(ids::NIRI_VIRTUAL_OUTPUTS, niri_virtual_outputs);
    reg.register(omarchy_updates);
    device(ids::VDISPLAY_DRIVER, vdisplay_driver);
    device(ids::PAD_AUDIO, pad_audio);
    device(ids::PAD_DRIVER, pad_driver);
    device(ids::ENCODER_SHARING, encoder_sharing);
    device(ids::OUTGOING_PACKETS, outgoing_packets);
    device(ids::GPU_FIRMWARE, gpu_firmware);
    device(ids::SESSION_GPU, session_gpu);
    device(ids::SCREEN_RECORDING, screen_recording);
    device(ids::INPUT_CONTROL, input_control);
    device(ids::VIRTUAL_CONTROLLERS, virtual_controllers);
    reg.register(local_network);
    let no_plugins = (
        "diag_plugin_sandbox_door_summary",
        "Plugins run in your own session, which isn't running right now.",
    );
    local(ids::PLUGIN_SANDBOX, plugin_sandbox, no_plugins);
    reg.register(restart_pending);
}

/// Host settings changed that only a restart applies. Pushed again after every settings write.
pub(crate) fn restart_pending() -> HostCheck {
    let id = ids::RESTART_PENDING;
    let pending = pf_host_config::restart_pending();
    let names: Vec<&str> = pending
        .iter()
        .map(|&id| pf_host_config::registry::find(id).map_or(id, |s| s.title))
        .collect();
    if names.is_empty() {
        return HostCheck::ok(id, "Every host setting is in effect.").worded(
            "diag_restart_pending_ok_summary",
            None,
            None,
        );
    }
    HostCheck::problem(
        id,
        CheckStatus::Warn,
        Severity::Warning,
        format!("Restart the host to apply: {}", names.join(", ")),
        "The host keeps using its old settings until it restarts.",
    )
    .with_remedy(Remedy {
        text: "Restart it from the Host page of the web console.".into(),
        command: None,
        relogin_required: false,
    })
    .with_param("settings", names.join(", "))
    // `settings` holds English titles; an app words `setting_<id>` for each of these.
    .with_param("setting_ids", pending.join(","))
    .worded(
        "diag_restart_pending_summary",
        Some("diag_restart_pending_impact"),
        Some("diag_restart_pending_remedy"),
    )
}

/// The runner's own refusal, unless it runs again since. Its probe runs inside its unit, which
/// can refuse what this process may do, so the file it leaves is the only way to hear of it.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn runner_refusal(status: &crate::plugins::RuntimeStatus) -> Option<String> {
    if status.running {
        return None;
    }
    crate::plugins::sandbox_refusal()
}

/// The runner stopped rather than run a plugin unsandboxed. `why` is its reason, `start` the
/// command that starts it again on this platform.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn runner_stopped(id: &str, why: &str, start: &str) -> HostCheck {
    let (cause, impact_id) = if why.is_empty() {
        (String::new(), "diag_plugin_sandbox_stopped_impact")
    } else {
        (
            format!(": {why}"),
            "diag_plugin_sandbox_stopped_error_impact",
        )
    };
    HostCheck::problem(
        id,
        CheckStatus::Fail,
        Severity::Critical,
        "The plugin runner has stopped",
        format!(
            "It couldn't build a plugin sandbox when it started, so no plugin runs and the game \
             library stays empty{cause}"
        ),
    )
    .with_remedy(Remedy {
        text: "Fix what the error names, then start the plugin runner again.".into(),
        command: Some(start.into()),
        relogin_required: false,
    })
    .with_param("error", why)
    .worded(
        "diag_plugin_sandbox_stopped_summary",
        Some(impact_id),
        Some("diag_plugin_sandbox_stopped_remedy"),
    )
}

/// Plugins run in their own sandbox, or the runner stops: a box that can't build one says so
/// here rather than quietly running third-party code with the operator's whole account. A network
/// plugin also needs `unshare` and pasta ([`network_plugins`]).
#[cfg(target_os = "linux")]
fn plugin_sandbox() -> HostCheck {
    let id = ids::PLUGIN_SANDBOX;
    let status = crate::plugins::runtime_status();
    if !status.installed {
        return HostCheck::inapplicable(id, "The plugin runner is not installed on this host.")
            .worded("diag_plugin_sandbox_na_not_installed", None, None);
    }
    if crate::plugins::runner_sandbox_off() {
        return HostCheck::problem(
            id,
            CheckStatus::Warn,
            Severity::Critical,
            "Plugin sandboxing is turned off",
            "Every installed plugin runs with your account's access: your files, your session, \
             and the host's own credentials."
                .to_string(),
        )
        .with_remedy(Remedy {
            text: "Remove PUNKTFUNK_PLUGIN_SANDBOX from the plugin runner's override file, then restart the plugin runner."
                .into(),
            command: Some("systemctl --user edit punktfunk-scripting".into()),
            relogin_required: false,
        })
        .worded(
            "diag_plugin_sandbox_off_summary",
            Some("diag_plugin_sandbox_off_impact"),
            Some("diag_plugin_sandbox_off_remedy"),
        );
    }
    let start = "systemctl --user restart punktfunk-scripting";
    let (reason, fix, keys, error) = match bwrap_probe() {
        Ok(()) => {
            return match runner_refusal(&status) {
                Some(why) => runner_stopped(id, &why, start),
                None => {
                    let network: Vec<String> = crate::plugins::manifest::runner_plugins()
                        .into_iter()
                        .filter(|(_, m)| m.network)
                        .map(|(id, _)| id)
                        .collect();
                    network_plugins(id, &network, |name| on_path(name).is_some(), start)
                }
            }
        }
        Err(None) => (
            "bubblewrap (bwrap) is not installed".to_string(),
            "Install bubblewrap (bwrap) with your package manager, then start the plugin runner \
             again.",
            (
                "diag_plugin_sandbox_no_bwrap_impact",
                "diag_plugin_sandbox_no_bwrap_remedy",
            ),
            None,
        ),
        Err(Some(why)) => (
            format!(
                "The plugin runner won't run plugins without a sandbox, so it stops and the game \
                 library stays empty. bubblewrap couldn't create the sandbox — {why}"
            ),
            "Allow unprivileged user namespaces and use bubblewrap 0.8 or newer, then start the \
             plugin runner again.",
            (
                "diag_plugin_sandbox_bwrap_refused_impact",
                "diag_plugin_sandbox_bwrap_refused_remedy",
            ),
            Some(why),
        ),
    };
    let check = HostCheck::problem(
        id,
        CheckStatus::Fail,
        Severity::Critical,
        "Plugins can't be sandboxed here",
        format!(
            "The plugin runner stops instead of running a plugin unsandboxed, so the game \
             library stays empty: {reason}"
        ),
    )
    .with_remedy(Remedy {
        text: fix.into(),
        command: Some(start.into()),
        relogin_required: false,
    });
    let check = match error {
        Some(why) => check.with_param("error", why),
        None => check,
    };
    check.worded(
        "diag_plugin_sandbox_unavailable_summary",
        Some(keys.0),
        Some(keys.1),
    )
}

/// The namespaces and minimal root of every plugin sandbox: `BASE_ARGV` in `sdk/src/sandbox.ts`,
/// held equal by a test. Without the loader symlinks every exec fails, which reads as a refused
/// namespace.
#[cfg(target_os = "linux")]
const SANDBOX_BASE_ARGV: &[&str] = &[
    "--unshare-all",
    "--unshare-user",
    "--disable-userns",
    "--die-with-parent",
    "--new-session",
    "--clearenv",
    "--proc",
    "/proc",
    "--ro-bind",
    "/proc/sys",
    "/proc/sys",
    "--dev",
    "/dev",
    "--tmpfs",
    "/tmp",
    "--ro-bind",
    "/usr",
    "/usr",
    "--ro-bind-try",
    "/etc/ssl",
    "/etc/ssl",
    "--ro-bind-try",
    "/etc/resolv.conf",
    "/etc/resolv.conf",
    "--symlink",
    "usr/lib",
    "/lib",
    "--symlink",
    "usr/lib64",
    "/lib64",
    "--symlink",
    "usr/bin",
    "/bin",
    "--symlink",
    "usr/sbin",
    "/sbin",
];

/// Probe-only binds: a PATH `true` on NixOS is a store path whose loader lives under /nix;
/// /run/current-system is the profile symlink farm. Not in SANDBOX_BASE_ARGV — plugins do
/// not get the whole store read-only for a diagnostic.
#[cfg(target_os = "linux")]
const PROBE_BINDS: &[&str] = &[
    "--ro-bind-try",
    "/nix",
    "/nix",
    "--ro-bind-try",
    "/run/current-system",
    "/run/current-system",
];

/// A network plugin's sandbox also needs `unshare` and pasta. `network` names the installed
/// network plugins; `found` says whether a program is on PATH.
#[cfg(target_os = "linux")]
fn network_plugins(
    id: &str,
    network: &[String],
    found: impl Fn(&str) -> bool,
    start: &str,
) -> HostCheck {
    let missing = [("unshare", "util-linux"), ("pasta", "passt")]
        .into_iter()
        .find(|(program, _)| !found(program));
    let Some((program, package)) = missing.filter(|_| !network.is_empty()) else {
        return HostCheck::ok(id, "Each plugin runs in its own sandbox.").worded(
            "diag_plugin_sandbox_ok_summary",
            None,
            None,
        );
    };
    let plugins = network.join(", ");
    HostCheck::problem(
        id,
        CheckStatus::Fail,
        Severity::Warning,
        "Plugins that use the network can't start",
        format!("{plugins} can't reach the network without {program}, so they don't start."),
    )
    .with_remedy(Remedy {
        text: format!(
            "Install {package} with your package manager, then start the plugin runner again."
        ),
        command: Some(start.into()),
        relogin_required: false,
    })
    .with_param("plugins", plugins)
    .with_param("program", program)
    .with_param("package", package)
    .worded(
        "diag_plugin_sandbox_no_network_summary",
        Some("diag_plugin_sandbox_no_network_impact"),
        Some("diag_plugin_sandbox_no_network_remedy"),
    )
}

/// `name` on PATH: a file with an exec bit, since a directory or unexecutable entry fails to
/// exec. Not canonicalized: Nix `true` is a symlink onto the coreutils multicall binary.
#[cfg(target_os = "linux")]
fn on_path(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Can bwrap build the sandbox a plugin gets? `Err(None)` when bwrap is missing, else bwrap's
/// own first stderr line.
#[cfg(target_os = "linux")]
fn bwrap_probe() -> Result<(), Option<String>> {
    // `/bin/true` is an FHS path NixOS does not have.
    let true_bin = on_path("true").unwrap_or_else(|| "/bin/true".into());
    let mut cmd = Command::new("bwrap");
    cmd.args(SANDBOX_BASE_ARGV).args(PROBE_BINDS);
    // A `true` under a PATH dir the sandbox does not bind (a ~/bin on FHS) still execs:
    // its parent comes along.
    if let Some(dir) = true_bin
        .parent()
        .filter(|d| *d != std::path::Path::new("/"))
    {
        cmd.arg("--ro-bind-try").arg(dir).arg(dir);
    }
    let out = cmd.arg(&true_bin).output().map_err(|_| None)?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stderr.lines().next().unwrap_or_default().trim();
    Err(Some(if line.is_empty() {
        format!("bwrap exited with {}", out.status)
    } else {
        line.to_string()
    }))
}

/// Each Windows plugin runs in its own AppContainer, unless `host.env` turned that off. A runner
/// that can't build one stops, and its task ends cleanly: only the file it leaves says so.
#[cfg(windows)]
fn plugin_sandbox() -> HostCheck {
    let id = ids::PLUGIN_SANDBOX;
    let status = crate::plugins::runtime_status();
    if !status.installed {
        return HostCheck::inapplicable(id, "The plugin runner is not installed on this host.")
            .worded("diag_plugin_sandbox_na_not_installed", None, None);
    }
    if crate::plugins::runner_sandbox_off() {
        return HostCheck::problem(
            id,
            CheckStatus::Warn,
            Severity::Critical,
            "Plugin sandboxing is turned off",
            "Every installed plugin has the plugin runner's full access: other plugins' files, \
             the game launchers' folders and the host's management port."
                .to_string(),
        )
        .with_remedy(Remedy {
            text: "Remove PUNKTFUNK_PLUGIN_SANDBOX from host.env, then restart the host.".into(),
            command: None,
            relogin_required: false,
        })
        .worded(
            "diag_plugin_sandbox_off_summary",
            Some("diag_plugin_sandbox_off_windows_impact"),
            Some("diag_plugin_sandbox_off_windows_remedy"),
        );
    }
    match runner_refusal(&status) {
        Some(why) => runner_stopped(id, &why, "schtasks /Run /TN PunktfunkScripting"),
        None => HostCheck::ok(id, "Each plugin runs in its own AppContainer.").worded(
            "diag_plugin_sandbox_ok_windows_summary",
            None,
            None,
        ),
    }
}

/// The app's runner, which the host supervises, sandboxes each plugin or stops and says why.
/// host.env turns the sandbox off, as on Windows.
#[cfg(target_os = "macos")]
fn plugin_sandbox() -> HostCheck {
    let id = ids::PLUGIN_SANDBOX;
    let status = crate::plugins::runtime_status();
    if !status.installed {
        return HostCheck::inapplicable(id, "The plugin runner is not installed on this host.")
            .worded("diag_plugin_sandbox_na_not_installed", None, None);
    }
    if crate::plugins::runner_sandbox_off() {
        return HostCheck::problem(
            id,
            CheckStatus::Warn,
            Severity::Critical,
            "Plugin sandboxing is turned off",
            "Every installed plugin runs with your account's access: your files, your session, \
             and the host's own credentials."
                .to_string(),
        )
        .with_remedy(Remedy {
            text: "Remove PUNKTFUNK_PLUGIN_SANDBOX from host.env, then restart the host.".into(),
            command: None,
            relogin_required: false,
        })
        .worded(
            "diag_plugin_sandbox_off_summary",
            Some("diag_plugin_sandbox_off_impact"),
            Some("diag_plugin_sandbox_off_windows_remedy"),
        );
    }
    match runner_refusal(&status) {
        Some(why) => {
            let host = std::env::current_exe().unwrap_or_else(|_| "punktfunk-host".into());
            runner_stopped(id, &why, &format!("\"{}\" plugins enable", host.display()))
        }
        None => HostCheck::ok(id, "Each plugin runs in its own sandbox.").worded(
            "diag_plugin_sandbox_ok_summary",
            None,
            None,
        ),
    }
}

/// A host with no plugin runner.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn plugin_sandbox() -> HostCheck {
    HostCheck::inapplicable(
        ids::PLUGIN_SANDBOX,
        "There is no plugin runner on this host.",
    )
    .worded("diag_plugin_sandbox_na_no_runner", None, None)
}

/// The controller speaker endpoint takes the host's 4-channel open, or DualSense titles fall
/// back to rumble and the pad stays silent. Provisioning settles after the startup reading, so
/// [`push_pad_audio`] re-reads it then.
#[cfg(windows)]
fn pad_audio() -> HostCheck {
    use crate::audio::pad_endpoint::PadAudioHealth;
    let id = ids::PAD_AUDIO;
    match crate::audio::pad_endpoint::health() {
        PadAudioHealth::Off => HostCheck::inapplicable(
            id,
            "Controller audio is turned off on this host.",
        )
        .worded("diag_pad_audio_na_off", None, None),
        PadAudioHealth::Provisioning => HostCheck::ok(
            id,
            "The host is still setting up the controller speaker.",
        )
        .worded("diag_pad_audio_provisioning_summary", None, None),
        PadAudioHealth::NotProvisioned => HostCheck::problem(
            id,
            CheckStatus::Warn,
            Severity::Warning,
            "The controller speaker isn't set up",
            "Games find no DualSense speaker, so haptics fall back to rumble. The host tries \
             again the next time a device connects.",
        )
        .worded(
            "diag_pad_audio_missing_summary",
            Some("diag_pad_audio_missing_impact"),
            None,
        ),
        PadAudioHealth::Ok { slots } => HostCheck::ok(
            id,
            if slots == 1 {
                "The controller speaker is ready for 1 controller.".to_string()
            } else {
                format!("The controller speakers are ready for {slots} controllers.")
            },
        )
        .with_param("count", slots.to_string())
        .worded("diag_pad_audio_ok_summary", None, None),
        PadAudioHealth::Refused { pad } => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Warning,
            "The controller speaker doesn't accept 4-channel audio",
            "Games can't pair the DualSense with its speaker, so haptics fall back to rumble \
             and the pad stays silent.",
        )
        .with_remedy(Remedy {
            text: "Update Steam — its streaming audio driver backs the endpoint — and restart \
                   the Punktfunk host. If it stays, run `punktfunk-host pad-endpoint repair` \
                   as administrator."
                .to_string(),
            command: None,
            relogin_required: false,
        })
        .with_param("pad", pad.to_string())
        .worded(
            "diag_pad_audio_refused_summary",
            Some("diag_pad_audio_refused_impact"),
            Some("diag_pad_audio_refused_remedy"),
        ),
    }
}

#[cfg(not(windows))]
fn pad_audio() -> HostCheck {
    HostCheck::inapplicable(ids::PAD_AUDIO, "This check runs only on Windows.").worded(
        "diag_pad_audio_na_windows_only",
        None,
        None,
    )
}

/// Replace the `pad_audio` row with a fresh reading. Pad audio's listener, so a console that
/// loads after provisioning settles sees the real verdict.
#[cfg(windows)]
pub(crate) fn push_pad_audio() {
    crate::diagnostics::registry().set(pad_audio());
}

/// Another app on the NVENC engine right now. Only NVIDIA reports its sessions.
fn encoder_sharing() -> HostCheck {
    let id = ids::ENCODER_SHARING;
    if !crate::encoder_sessions::available() {
        return HostCheck::inapplicable(
            id,
            "Only NVIDIA graphics cards report which apps use the video encoder.",
        )
        .worded("diag_encoder_sharing_na_not_nvidia", None, None);
    }
    let others = crate::encoder_sessions::foreign();
    if others.is_empty() {
        return HostCheck::ok(id, "No other app is using the video encoder right now.").worded(
            "diag_encoder_sharing_ok_summary",
            None,
            None,
        );
    }
    let who = crate::encoder_sessions::describe(&others);
    HostCheck::problem(
        id,
        CheckStatus::Warn,
        Severity::Warning,
        "Another app is using the video encoder",
        format!(
            "{who} shares the encoder with the stream, so stream frames wait behind its frames \
             and the picture stutters."
        ),
    )
    .with_remedy(Remedy {
        text: "Close or pause the other app, such as NVIDIA Instant Replay, OBS or Discord, while \
               you stream. On Windows, the Pause Instant Replay host setting can pause Instant \
               Replay for you."
            .to_string(),
        command: None,
        relogin_required: false,
    })
    .with_param("sessions", who)
    .worded(
        "diag_encoder_sharing_summary",
        Some("diag_encoder_sharing_impact"),
        Some("diag_encoder_sharing_remedy"),
    )
}

/// Turns the throttle [`network_throttled`] reads off. Windows applies it at the next start.
const THROTTLE_OFF: &str = r#"reg add "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile" /v NetworkThrottlingIndex /t REG_DWORD /d 0xffffffff /f"#;

/// Whether Windows took what the streams sent. The throttle is on in every stock Windows and
/// most hosts stream fine with it, so only packets Windows really refused make this warn.
fn outgoing_packets() -> HostCheck {
    if cfg!(windows) {
        return outgoing_packets_verdict(crate::send_pacing::most_refused(), network_throttled());
    }
    HostCheck::inapplicable(ids::OUTGOING_PACKETS, "This check runs only on Windows.").worded(
        "diag_pad_audio_na_windows_only",
        None,
        None,
    )
}

/// Whether Windows slows network traffic down while sound or video plays. `0xffffffff` is off;
/// no value means the default, which is on.
#[cfg(windows)]
fn network_throttled() -> bool {
    use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile")
        .and_then(|k| k.get_value::<u32, _>("NetworkThrottlingIndex"))
        .map_or(true, |index| index != u32::MAX)
}

#[cfg(not(windows))]
fn network_throttled() -> bool {
    false
}

/// `refused` is the most packets one stream lost to Windows' send queue, `throttled` whether the
/// throttle is on.
fn outgoing_packets_verdict(refused: u64, throttled: bool) -> HostCheck {
    let id = ids::OUTGOING_PACKETS;
    if refused < crate::send_pacing::REFUSED_WARN {
        return HostCheck::ok(id, "Windows sends the streams without trouble.").worded(
            "diag_outgoing_packets_ok_summary",
            None,
            None,
        );
    }
    let (text, remedy_id, command) = if throttled {
        (
            "Windows slows network traffic down while sound plays, which can cause this. Turn that \
             off with this command as administrator, then restart the host computer.",
            "diag_outgoing_packets_throttle_remedy",
            Some(THROTTLE_OFF.to_string()),
        )
    } else {
        (
            "Update the network adapter's driver. If that doesn't help, lower the bitrate in the \
             app.",
            "diag_outgoing_packets_driver_remedy",
            None,
        )
    };
    HostCheck::problem(
        id,
        CheckStatus::Warn,
        Severity::Warning,
        "Windows refused to send part of a stream",
        "Some of the picture never left the host computer, so the stream stuttered.",
    )
    .with_remedy(Remedy {
        text: text.to_string(),
        command,
        relogin_required: false,
    })
    .worded(
        "diag_outgoing_packets_summary",
        Some("diag_outgoing_packets_impact"),
        Some(remedy_id),
    )
}

/// Show the `outgoing_packets` warning the moment a stream crosses its limit, and leave what a
/// report needs in the log.
pub(crate) fn push_outgoing_packets() {
    tracing::warn!(
        refused = crate::send_pacing::most_refused(),
        network_throttled = network_throttled(),
        "Windows refused part of a stream's packets"
    );
    crate::diagnostics::registry().set(outgoing_packets());
}

/// How to update the firmware a graphics card loads.
const GPU_FIRMWARE_DOCS: &str = "https://docs.punktfunk.unom.io/docs/gpu-firmware";

/// The firmware of the video chip Vulkan Video encodes on. Only AMD's is read.
fn gpu_firmware() -> HostCheck {
    gpu_firmware_verdict(crate::encode::resolve().vcn_firmware())
}

/// `firmware` is the video chip's, `None` where none is read. A firmware that converts two
/// colour pairs still streams: SDR goes out at limited range, so this only warns.
fn gpu_firmware_verdict(firmware: Option<crate::encode::VcnFirmware>) -> HostCheck {
    let id = ids::GPU_FIRMWARE;
    let Some(firmware) = firmware else {
        return HostCheck::inapplicable(
            id,
            "Only AMD graphics cards on Linux report their video firmware here.",
        )
        .worded("diag_gpu_firmware_na", None, None);
    };
    let version = firmware.to_string();
    if !firmware.efc_two_pairs() {
        return HostCheck::ok(
            id,
            format!("The graphics card's video firmware ({version}) converts color correctly."),
        )
        .with_param("version", version)
        .worded("diag_gpu_firmware_ok_summary", None, None);
    }
    let (dec, enc, rev) = crate::encode::VcnFirmware::EFC_FIXED;
    let fixed = format!("{dec}.{enc}.{rev}");
    HostCheck::problem(
        id,
        CheckStatus::Warn,
        Severity::Info,
        "The graphics card's video firmware has a color bug",
        format!(
            "Video firmware {version} converts SDR correctly at limited range only, so Punktfunk \
             streams SDR at limited range on this card. HDR isn't affected."
        ),
    )
    .with_remedy(Remedy {
        text: format!(
            "Update the system's firmware package once it includes video firmware {fixed} or \
             newer, then restart the host computer. See {GPU_FIRMWARE_DOCS}"
        ),
        command: None,
        relogin_required: false,
    })
    .with_param("version", version)
    .with_param("fixed", fixed)
    .with_param("url", GPU_FIRMWARE_DOCS)
    .worded(
        "diag_gpu_firmware_summary",
        Some("diag_gpu_firmware_impact"),
        Some("diag_gpu_firmware_remedy"),
    )
}

/// Whether the last stream copied its frames through the CPU because the picture and the encoder
/// sat on different graphics cards. Only a Linux box with two or more can.
fn session_gpu() -> HostCheck {
    #[cfg(target_os = "linux")]
    return session_gpu_verdict(pf_gpu::enumerate().len(), pf_gpu::session::last_cpu_copy());
    #[cfg(not(target_os = "linux"))]
    session_gpu_na()
}

fn session_gpu_na() -> HostCheck {
    HostCheck::inapplicable(
        ids::SESSION_GPU,
        "Only a Linux host with more than one graphics card reports this.",
    )
    .worded("diag_session_gpu_na", None, None)
}

/// `gpus` is how many graphics cards the box has, `copy` why the last capture copied.
#[cfg(target_os = "linux")]
fn session_gpu_verdict(gpus: usize, copy: Option<pf_gpu::session::CpuCopy>) -> HostCheck {
    use pf_gpu::session::CpuCopy;
    let id = ids::SESSION_GPU;
    if gpus < 2 {
        return session_gpu_na();
    }
    let Some(copy) = copy else {
        return HostCheck::ok(
            id,
            "No stream has copied its frames between graphics cards.",
        )
        .worded("diag_session_gpu_ok_summary", None, None);
    };
    let (impact, impact_id) = match copy {
        CpuCopy::OtherGpu => (
            "The picture was drawn on one graphics card and encoded on another, so each frame \
             was copied through the processor. That adds delay.",
            "diag_session_gpu_other_impact",
        ),
        CpuCopy::Unknown => (
            "The desktop didn't say which graphics card it draws on, so each frame was copied \
             through the processor. That adds delay.",
            "diag_session_gpu_unknown_impact",
        ),
    };
    HostCheck::problem(
        id,
        CheckStatus::Warn,
        Severity::Info,
        "The last stream copied each frame through the processor",
        impact,
    )
    .worded("diag_session_gpu_copy_summary", Some(impact_id), None)
}

/// What the last virtual pad saw of the Windows gamepad driver. A stale package still attaches,
/// so nothing but this row and a log line says the pads run old behaviour.
#[cfg(windows)]
fn pad_driver() -> HostCheck {
    use crate::inject::PadDriverVerdict as V;
    let id = ids::PAD_DRIVER;
    let reinstall = || Remedy {
        text: "Reinstall the host, then reconnect the controller. The installer includes the \
               matching controller drivers."
            .to_string(),
        command: None,
        relogin_required: false,
    };
    match crate::inject::pad_driver_probe() {
        V::Unseen => HostCheck::ok(id, "No controller has connected since the host started.")
            .worded("diag_pad_driver_ok_unseen_summary", None, None),
        V::Current => HostCheck::ok(id, "The virtual controller driver matches this host.")
            .worded("diag_pad_driver_ok_summary", None, None),
        V::Stale {
            driver_rev,
            host_rev,
        } => HostCheck::problem(
            id,
            CheckStatus::Warn,
            Severity::Warning,
            format!("The virtual controller driver is revision {driver_rev}, but this host needs {host_rev}"),
            "Controllers work, but with the old driver's bugs.",
        )
        .with_remedy(reinstall())
        .with_param("driver_rev", driver_rev.to_string())
        .with_param("host_rev", host_rev.to_string())
        .worded(
            "diag_pad_driver_stale_summary",
            Some("diag_pad_driver_stale_impact"),
            Some("diag_pad_driver_remedy"),
        ),
        V::ProtocolMismatch {
            driver_proto,
            host_proto,
        } => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Critical,
            format!(
                "The virtual controller driver uses protocol {driver_proto}, but this host \
                 needs {host_proto}"
            ),
            "Games see the controller, but its input never arrives because the driver doesn't accept this host.",
        )
        .with_remedy(reinstall())
        .with_param("driver_protocol", driver_proto.to_string())
        .with_param("host_protocol", host_proto.to_string())
        .worded(
            "diag_pad_driver_protocol_summary",
            Some("diag_pad_driver_protocol_impact"),
            Some("diag_pad_driver_remedy"),
        ),
        V::WrongIdentity { want, got } => {
            let hex = |(v, p): (u16, u16)| format!("{v:04X}:{p:04X}");
            HostCheck::problem(
                id,
                CheckStatus::Fail,
                Severity::Warning,
                format!("A virtual controller showed up as {}, not {}", hex(got), hex(want)),
                "Games see a different controller than the player picked, so buttons and \
                 prompts can be wrong.",
            )
            .with_remedy(reinstall())
            .with_param("want", hex(want))
            .with_param("got", hex(got))
            .worded(
                "diag_pad_driver_identity_summary",
                Some("diag_pad_driver_identity_impact"),
                Some("diag_pad_driver_remedy"),
            )
        }
        V::NotAttached => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Warning,
            "No driver picked up the last virtual controller",
            "Games get no input from that controller.",
        )
        .with_remedy(reinstall())
        .worded(
            "diag_pad_driver_unattached_summary",
            Some("diag_pad_driver_unattached_impact"),
            Some("diag_pad_driver_remedy"),
        ),
    }
}

#[cfg(not(windows))]
fn pad_driver() -> HostCheck {
    HostCheck::inapplicable(
        ids::PAD_DRIVER,
        "The virtual controller driver is a Windows component.",
    )
    .worded("diag_pad_driver_na_windows_only", None, None)
}

/// A macOS grant row: each field is a message id and its English. `na` is the row off macOS.
struct MacGrant {
    id: &'static str,
    severity: Severity,
    na: (&'static str, &'static str),
    ok: (&'static str, &'static str),
    summary: (&'static str, &'static str),
    impact: (&'static str, &'static str),
    remedy: (&'static str, &'static str),
}

/// Without it the capture refuses to open, so no stream starts.
const SCREEN_RECORDING: MacGrant = MacGrant {
    id: ids::SCREEN_RECORDING,
    severity: Severity::Critical,
    na: (
        "diag_screen_recording_na_not_macos",
        "Screen Recording permission is a macOS feature.",
    ),
    ok: (
        "diag_screen_recording_ok_summary",
        "Punktfunk Host may record the screen.",
    ),
    summary: (
        "diag_screen_recording_summary",
        "Punktfunk Host isn't allowed to record the screen",
    ),
    impact: (
        "diag_screen_recording_impact",
        "No stream can start, because the host can't capture the screen.",
    ),
    remedy: (
        "diag_screen_recording_remedy",
        "In System Settings, open Privacy & Security, allow Punktfunk Host to record the \
         screen, then restart Punktfunk Host.",
    ),
};

/// Posting keyboard and mouse events. macOS 27 renamed its pane, so the remedy names both.
const INPUT_CONTROL: MacGrant = MacGrant {
    id: ids::INPUT_CONTROL,
    severity: Severity::Critical,
    na: (
        "diag_input_control_na_not_macos",
        "Keyboard and mouse permission is a macOS feature.",
    ),
    ok: (
        "diag_input_control_ok_summary",
        "Punktfunk Host is allowed to control the keyboard and mouse.",
    ),
    summary: (
        "diag_input_control_summary",
        "Punktfunk Host isn't allowed to control the keyboard and mouse",
    ),
    impact: (
        "diag_input_control_impact",
        "Streams show the screen, but keyboard and mouse input from devices does nothing.",
    ),
    remedy: (
        "diag_input_control_remedy",
        "In System Settings, open Privacy & Security, turn on Punktfunk Host under \
         Accessibility (Device Control and Data Access on macOS 27 and later), then restart \
         Punktfunk Host.",
    ),
};

/// The HID virtual device entitlement, which only a build signed with its profile carries.
const VIRTUAL_CONTROLLERS: MacGrant = MacGrant {
    id: ids::VIRTUAL_CONTROLLERS,
    severity: Severity::Warning,
    na: (
        "diag_virtual_controllers_na_not_macos",
        "Apple's virtual controller permission is a macOS feature.",
    ),
    ok: (
        "diag_virtual_controllers_ok_summary",
        "This build of Punktfunk Host can create virtual controllers.",
    ),
    summary: (
        "diag_virtual_controllers_summary",
        "This build of Punktfunk Host can't create virtual controllers",
    ),
    impact: (
        "diag_virtual_controllers_impact",
        "Games see no controller from your devices. Keyboard and mouse still work.",
    ),
    remedy: (
        "diag_virtual_controllers_remedy",
        "Install Punktfunk Host from the official disk image. A build signed any other way \
         lacks Apple's permission for virtual controllers.",
    ),
};

/// Multicast on the LAN. Without it the mDNS advert reaches no device.
const LOCAL_NETWORK: MacGrant = MacGrant {
    id: ids::LOCAL_NETWORK,
    severity: Severity::Warning,
    na: (
        "diag_local_network_na_not_macos",
        "Local Network permission is a macOS feature.",
    ),
    ok: (
        "diag_local_network_ok_summary",
        "Punktfunk Host may use the local network.",
    ),
    summary: (
        "diag_local_network_summary",
        "Punktfunk Host isn't allowed to use the local network",
    ),
    impact: (
        "diag_local_network_impact",
        "Devices on your network can't find this host.",
    ),
    remedy: (
        "diag_local_network_remedy",
        "In System Settings, open Privacy & Security, turn on Punktfunk Host under Local \
         Network, then restart Punktfunk Host. If the switch is already on, turn it off and on \
         again.",
    ),
};

/// `granted` is `None` off macOS.
fn mac_grant(row: &MacGrant, granted: Option<bool>) -> HostCheck {
    match granted {
        None => HostCheck::inapplicable(row.id, row.na.1).worded(row.na.0, None, None),
        Some(true) => HostCheck::ok(row.id, row.ok.1).worded(row.ok.0, None, None),
        Some(false) => HostCheck::problem(
            row.id,
            CheckStatus::Fail,
            row.severity,
            row.summary.1,
            row.impact.1,
        )
        .with_remedy(Remedy {
            text: row.remedy.1.into(),
            command: None,
            relogin_required: false,
        })
        .worded(row.summary.0, Some(row.impact.0), Some(row.remedy.0)),
    }
}

/// The probes show nothing on screen: no prompt, no device.
#[cfg(target_os = "macos")]
mod mac_probe {
    pub(super) fn screen_recording() -> Option<bool> {
        Some(pf_capture::screen_capture_access())
    }
    pub(super) fn input_control() -> Option<bool> {
        Some(crate::inject::post_event_access())
    }
    pub(super) fn virtual_controllers() -> Option<bool> {
        Some(crate::inject::hid_device_probe() == crate::inject::HidDeviceVerdict::Ready)
    }
    pub(super) fn local_network() -> Option<bool> {
        Some(!crate::discovery::local_network_refused())
    }
}

#[cfg(not(target_os = "macos"))]
mod mac_probe {
    pub(super) fn screen_recording() -> Option<bool> {
        None
    }
    pub(super) fn input_control() -> Option<bool> {
        None
    }
    pub(super) fn virtual_controllers() -> Option<bool> {
        None
    }
    pub(super) fn local_network() -> Option<bool> {
        None
    }
}

fn screen_recording() -> HostCheck {
    mac_grant(&SCREEN_RECORDING, mac_probe::screen_recording())
}

fn input_control() -> HostCheck {
    mac_grant(&INPUT_CONTROL, mac_probe::input_control())
}

fn virtual_controllers() -> HostCheck {
    mac_grant(&VIRTUAL_CONTROLLERS, mac_probe::virtual_controllers())
}

fn local_network() -> HostCheck {
    mac_grant(&LOCAL_NETWORK, mac_probe::local_network())
}

/// Show the `local_network` verdict the moment macOS starts or stops refusing the advert.
#[cfg(target_os = "macos")]
pub(crate) fn push_local_network() {
    let check = local_network();
    if check.status.needs_attention() {
        tracing::warn!("mDNS advert refused by macOS");
    } else {
        tracing::info!("mDNS advert allowed by macOS");
    }
    crate::diagnostics::registry().set(check);
}

/// The Windows virtual-display driver answers, or the host has no video at all. A driver whose
/// host process hangs still handshakes and streams audio, so nothing else reports it.
fn vdisplay_driver() -> HostCheck {
    vdisplay_driver_check(crate::vdisplay::driver_health())
}

fn vdisplay_driver_check(health: DriverHealth) -> HostCheck {
    let id = ids::VDISPLAY_DRIVER;
    let reinstall = || Remedy {
        text: "Reinstall Punktfunk Host. Its installer includes the matching driver.".to_string(),
        command: None,
        relogin_required: false,
    };
    match health {
        DriverHealth::Inapplicable => {
            HostCheck::inapplicable(id, "The virtual display driver is a Windows component.")
                .worded("diag_vdisplay_driver_na_windows_only", None, None)
        }
        DriverHealth::Ok { protocol } => HostCheck::ok(
            id,
            format!("The virtual display driver answers (protocol {protocol})."),
        )
        .with_param("protocol", protocol.to_string())
        .with_param("driver_protocol", protocol.to_string())
        .worded("diag_vdisplay_driver_ok_summary", None, None),
        DriverHealth::Installed => HostCheck::ok(
            id,
            "The virtual display driver is installed. It starts with the next stream.",
        )
        .worded("diag_vdisplay_driver_installed_summary", None, None),
        DriverHealth::Wedged => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Critical,
            "The virtual display driver isn't responding",
            "Every stream connects with sound but shows a black screen, because the host can't \
             create a virtual display. The stuck streams also make the host report that it's \
             busy.",
        )
        .with_remedy(Remedy {
            text: "Restart the Punktfunk host. If it happens again, disable and re-enable the \
                   punktfunk Virtual Display adapter in Device Manager, or reboot. RivaTuner \
                   Statistics Server (MSI Afterburner) is a known cause — close it before the \
                   next connect."
                .to_string(),
            command: None,
            relogin_required: false,
        })
        .worded(
            "diag_vdisplay_driver_wedged_summary",
            Some("diag_vdisplay_driver_wedged_impact"),
            Some("diag_vdisplay_driver_wedged_remedy"),
        ),
        DriverHealth::Absent => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Critical,
            "The virtual display driver is not installed",
            "The host can't create a virtual display, so every stream shows a black screen.",
        )
        .with_remedy(reinstall())
        .worded(
            "diag_vdisplay_driver_absent_summary",
            Some("diag_vdisplay_driver_absent_impact"),
            Some("diag_vdisplay_driver_remedy"),
        ),
        DriverHealth::Outdated { driver, host } => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Critical,
            format!("The virtual display driver uses protocol {driver}, but this host needs {host}"),
            "The host won't use a driver with a different protocol, so it can't create a virtual display."
                .to_string(),
        )
        .with_remedy(reinstall())
        .with_param("driver_protocol", driver.to_string())
        .with_param("host_protocol", host.to_string())
        .worded(
            "diag_vdisplay_driver_outdated_summary",
            Some("diag_vdisplay_driver_outdated_impact"),
            Some("diag_vdisplay_driver_remedy"),
        ),
        DriverHealth::NotReady { detail } => HostCheck::problem(
            id,
            CheckStatus::Warn,
            Severity::Warning,
            "The virtual display driver did not open",
            format!(
                "The host retries on every connect, so this may be a driver still starting up. \
                 If it stays, streams have no video. ({detail})"
            ),
        )
        .with_remedy(Remedy {
            text: "Wait a moment, then refresh. If the problem continues, check the punktfunk \
                   Virtual Display adapter in Device Manager or restart the host computer."
                .to_string(),
            command: None,
            relogin_required: false,
        })
        .with_param("error", detail)
        .worded(
            "diag_vdisplay_driver_not_ready_summary",
            Some("diag_vdisplay_driver_not_ready_impact"),
            Some("diag_vdisplay_driver_not_ready_remedy"),
        ),
    }
}

/// Hyprland 0.49+ `ecosystem.enforce_permissions`. Off by default; when on and ungranted,
/// screencopy fails with no error from host or compositor. Only screencopy needs a grant.
fn hyprland_permissions() -> HostCheck {
    let id = ids::HYPRLAND_PERMISSIONS;
    if !cfg!(target_os = "linux") {
        return HostCheck::inapplicable(id, "Hyprland's permission system is a Linux feature.")
            .worded("diag_hyprland_permissions_na_not_linux", None, None);
    }
    // Same Hyprland-session probe as the backend. Missing binary or a different compositor is
    // inapplicable, not a failure.
    let Some(out) = command_output(
        "hyprctl",
        &["-j", "getoption", "ecosystem:enforce_permissions"],
    ) else {
        return HostCheck::inapplicable(
            id,
            "This machine is not running a Hyprland session, so Hyprland's permission system \
             does not apply.",
        )
        .worded("diag_hyprland_permissions_na_no_session", None, None);
    };
    let enforced = serde_json::from_str::<serde_json::Value>(&out)
        .ok()
        .and_then(|j| j.get("int").and_then(|v| v.as_i64()))
        .is_some_and(|v| v != 0);
    if !enforced {
        return HostCheck::ok(
            id,
            "Hyprland isn't enforcing app permissions, so nothing needs to be granted.",
        )
        .worded("diag_hyprland_permissions_ok_summary", None, None);
    }
    HostCheck::problem(
        id,
        CheckStatus::Warn,
        // Warn, not Critical: this probe sees enforcement, not grant. A granted host streams
        // fine; from outside the compositor the two are indistinguishable.
        Severity::Warning,
        "Hyprland enforces app permissions and may be blocking this host".to_string(),
        "Hyprland denies screencopy SILENTLY — the client sees black frames, and neither the host \
         nor the compositor logs an error. If streaming already works, the host is already granted \
         and there is nothing to do."
            .to_string(),
    )
    .with_remedy(Remedy {
        text: "Grant this host screencopy in your Hyprland config, then restart Hyprland, which \
               reads permissions only at startup. On a Lua-era config (Hyprland 4.x / Omarchy) the lines go in hyprland.lua or a \
               module it includes; on hyprlang they are `permission = …` lines."
            .to_string(),
        command: Some(
            "hl.permission(\"/usr/bin/punktfunk-host\", \"screencopy\", \"allow\")\n\
             hl.permission(\"/usr/(lib|libexec|lib64)/xdg-desktop-portal-hyprland\", \
             \"screencopy\", \"allow\")"
                .to_string(),
        ),
        relogin_required: false,
    })
    .worded(
        "diag_hyprland_permissions_summary",
        Some("diag_hyprland_permissions_impact"),
        Some("diag_hyprland_permissions_remedy"),
    )
}

/// Where to get biri, the niri fork that creates virtual outputs.
const BIRI_DOCS: &str = "https://docs.punktfunk.unom.io/docs/niri#get-biri";

/// Only a niri that creates virtual outputs (biri) can give each stream its own display.
fn niri_virtual_outputs() -> HostCheck {
    use crate::vdisplay::Compositor;
    if !matches!(crate::vdisplay::detect(), Ok(Compositor::Niri)) {
        return HostCheck::inapplicable(
            ids::NIRI_VIRTUAL_OUTPUTS,
            "This machine is not running a niri session, so niri's virtual outputs do not apply.",
        )
        .worded("diag_niri_virtual_outputs_na_no_session", None, None);
    }
    niri_verdict(
        crate::vdisplay::probe(Compositor::Niri),
        crate::vdisplay::capture_monitor().is_some(),
    )
}

/// `probe` is the niri capability probe's answer. A pinned monitor still streams on stock niri,
/// so the pin softens the verdict from a failure to a warning.
fn niri_verdict(probe: anyhow::Result<()>, monitor_pinned: bool) -> HostCheck {
    let id = ids::NIRI_VIRTUAL_OUTPUTS;
    let Err(e) = probe else {
        return HostCheck::ok(id, "niri can create a virtual display for each stream.").worded(
            "diag_niri_virtual_outputs_ok_summary",
            None,
            None,
        );
    };
    #[cfg(target_os = "linux")]
    let stock = e
        .downcast_ref::<crate::vdisplay::NoVirtualOutputs>()
        .is_some();
    #[cfg(not(target_os = "linux"))]
    let stock = false;
    if !stock {
        return HostCheck::problem(
            id,
            CheckStatus::Warn,
            Severity::Warning,
            "niri didn't answer the virtual display check",
            format!(
                "Until niri answers, streams may not get a virtual display of their own — {e:#}"
            ),
        )
        .with_param("error", format!("{e:#}"))
        .worded(
            "diag_niri_virtual_outputs_silent_summary",
            Some("diag_niri_virtual_outputs_silent_impact"),
            None,
        );
    }
    let (status, severity, impact, impact_id) = if monitor_pinned {
        (
            CheckStatus::Warn,
            Severity::Warning,
            "The monitor pinned in the console still streams. Without the pin, every connect \
             fails: this niri can't create a display for the stream.",
            "diag_niri_virtual_outputs_pinned_impact",
        )
    } else {
        (
            CheckStatus::Fail,
            Severity::Critical,
            "Every connect fails: this niri can't create a display for the stream. Pinning a \
             physical monitor in the console streams that monitor instead.",
            "diag_niri_virtual_outputs_impact",
        )
    };
    HostCheck::problem(
        id,
        status,
        severity,
        "This version of niri can't create virtual displays",
        impact,
    )
    .with_remedy(Remedy {
        text: format!(
            "Install biri, the niri fork that adds virtual outputs: the AUR package `biri-git` \
             replaces `niri` on Arch. Log in again, then restart the host. See {BIRI_DOCS}"
        ),
        command: None,
        relogin_required: true,
    })
    .with_param("url", BIRI_DOCS)
    .worded(
        "diag_niri_virtual_outputs_summary",
        Some(impact_id),
        Some("diag_niri_virtual_outputs_remedy"),
    )
}

/// Omarchy has no console apply button; updates are `omarchy update`. This row exists so the
/// diagnostics page says so instead of looking like the button is missing.
fn omarchy_updates() -> HostCheck {
    let id = ids::OMARCHY_UPDATES;
    if !crate::osinfo::is_omarchy() {
        return HostCheck::inapplicable(id, "This machine is not running Omarchy.").worded(
            "diag_omarchy_updates_na",
            None,
            None,
        );
    }
    let version = command_output("omarchy-version", &[]).unwrap_or_default();
    let pretty = &crate::osinfo::detect().pretty;
    let version = if version.is_empty() {
        pretty.clone()
    } else {
        version
    };
    HostCheck::ok(id, format!("{version}: update with `omarchy update`"))
        .with_param("update_command", "omarchy update")
        .with_param("version", version)
        .worded("diag_omarchy_updates_ok_summary", None, None)
}

/// Hyprland and Omarchy have no owning-crate probe, so these two rows shell out. Other catalog
/// checks must not grow a third.
fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let out = pf_host_config::session::export_to(Command::new(program).args(args))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn takeover_privilege() -> HostCheck {
    let id = ids::TAKEOVER_PRIVILEGE;
    match crate::vdisplay::takeover_privilege_verdict() {
        TakeoverVerdict::Inapplicable { why } => {
            let (key, why) = takeover_inapplicable_reason(why);
            HostCheck::inapplicable(id, why).worded(key, None, None)
        }
        TakeoverVerdict::Ok { user, group } => {
            HostCheck::ok(id, format!("User “{user}” is in the “{group}” group."))
                .with_param("user", user)
                .with_param("group", group)
                .worded("diag_takeover_privilege_ok_summary", None, None)
        }
        TakeoverVerdict::MissingMembership {
            user,
            dm,
            helper,
            group,
        } => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Critical,
            format!("User “{user}” is not in the “{group}” group"),
            format!(
                "Streams that need the managed takeover can't stop {dm}, so every one of them \
                 degrades to mirroring this machine's own session instead. With the panel off that \
                 looks like a black screen on every connect, and nothing else reports it."
            ),
        )
        .with_remedy(Remedy {
            text: format!(
                "Add the user to the “{group}” group, then restart the computer. The same group \
                 gates the USB/IP pads' nodes, which can present arbitrary emulated USB devices \
                 — join it only on a machine you trust."
            ),
            command: Some(format!("sudo usermod -aG {group} {user}")),
            // Helper reads the user database and is satisfied at once; this process keeps the
            // group set it started with. One restart covers both.
            relogin_required: true,
        })
        .with_param("user", user)
        .with_param("group", group)
        .with_param("dm", dm)
        .with_param("helper", helper)
        .worded(
            "diag_takeover_privilege_summary",
            Some("diag_takeover_privilege_impact"),
            Some("diag_takeover_privilege_remedy"),
        ),
    }
}

/// The message id and English of why the takeover does not apply.
fn takeover_inapplicable_reason(why: TakeoverInapplicable) -> (&'static str, &'static str) {
    match why {
        TakeoverInapplicable::Root => (
            "diag_takeover_privilege_na_root",
            "The host runs as root, so it can stop the display manager itself and needs no group.",
        ),
        TakeoverInapplicable::NoDisplayManager => (
            "diag_takeover_privilege_na_no_dm",
            "No display manager handles sign-in on this host, so there's nothing to stop.",
        ),
        TakeoverInapplicable::NoManagedSession => (
            "diag_takeover_privilege_na_no_session",
            "This host has no gamescope session to start, so it never takes over the display \
             manager.",
        ),
        TakeoverInapplicable::NoPackagedHelper => (
            "diag_takeover_privilege_na_unpackaged",
            "This host wasn't installed from a package, so there's no group to check. It uses the \
             polkit rule from the documentation instead.",
        ),
        TakeoverInapplicable::UnknownUser => (
            "diag_takeover_privilege_na_unknown_user",
            "The host couldn't look up its user name, so it didn't check group membership.",
        ),
        TakeoverInapplicable::NotLinux => (
            "diag_takeover_privilege_na_not_linux",
            "The display-manager takeover is a Linux feature.",
        ),
    }
}

/// What a player loses while USB/IP pads can't attach.
const USBIP_PAD_IMPACT: &str = "USB/IP pads can't attach. Steam Input then never sees a virtual \
     Steam Deck or Steam Controller, so nothing in Game Mode can be navigated with a pad, and \
     Switch 2 pads fall back to the Switch Pro.";

/// The same with the Steam and DualSense gates off: only a Switch 2 pad still asks for USB/IP.
const SWITCH2_ONLY_IMPACT: &str = "Switch 2 pads fall back to the Switch Pro. USB/IP is off for \
     Steam and DualSense pads, so nothing else changes.";

/// Whether a gate still asks for a USB/IP pad: the Steam gate (on by default) or the DualSense
/// row. A client can always ask for a Switch 2 pad, which degrades instead.
#[cfg(target_os = "linux")]
fn usbip_gate_open() -> bool {
    pf_inject::steam_usbip::usbip_preferred() || pf_inject::dualsense_usbip::usbip_preferred()
}

#[cfg(not(target_os = "linux"))]
fn usbip_gate_open() -> bool {
    false
}

fn virtual_deck_vhci() -> HostCheck {
    let id = ids::VIRTUAL_DECK_VHCI;
    let group = PUNKTFUNK_GROUP;
    match crate::inject::vhci_probe() {
        // pf-inject's only inapplicable verdict is a host that isn't Linux.
        VhciVerdict::Inapplicable { why } => HostCheck::inapplicable(id, why).worded(
            "diag_virtual_deck_vhci_na_not_linux",
            None,
            None,
        ),
        VhciVerdict::Ok => HostCheck::ok(id, "USB/IP pads can attach.").worded(
            "diag_virtual_deck_vhci_ok_summary",
            None,
            None,
        ),
        VhciVerdict::ModuleMissing => {
            // Both gates off leaves only the Switch 2 fallback: a note, not a warning.
            let (severity, impact, impact_id) = if usbip_gate_open() {
                (
                    Severity::Warning,
                    USBIP_PAD_IMPACT,
                    "diag_virtual_deck_vhci_pads_impact",
                )
            } else {
                (
                    Severity::Info,
                    SWITCH2_ONLY_IMPACT,
                    "diag_virtual_deck_vhci_switch2_impact",
                )
            };
            HostCheck::problem(
                id,
                CheckStatus::Fail,
                severity,
                "The vhci_hcd kernel module is not loaded",
                impact,
            )
            .with_remedy(Remedy {
                text: "Load the vhci_hcd module. The Punktfunk packages load it at boot. If you \
                       installed without them, load it by hand."
                    .to_string(),
                command: Some("sudo modprobe vhci-hcd".to_string()),
                relogin_required: false,
            })
            .worded(
                "diag_virtual_deck_vhci_no_module_summary",
                Some(impact_id),
                Some("diag_virtual_deck_vhci_no_module_remedy"),
            )
        }
        // Node exists, not writable. The three causes need different remedies; only userdb vs
        // process groups can tell them apart.
        VhciVerdict::NotWritable { path } => not_writable_check(id, group, path),
    }
}

fn not_writable_check(id: &str, group: &str, path: String) -> HostCheck {
    let user = current_user();
    let in_userdb = user.as_deref().and_then(|u| user_in_group_userdb(u, group));
    let in_process = process_in_group(group);

    let base = |summary: &str, impact: &str| {
        HostCheck::problem(id, CheckStatus::Fail, Severity::Warning, summary, impact)
            .with_param("group", group)
            .with_param("path", path.clone())
    };
    let pad_impact = USBIP_PAD_IMPACT;

    match (in_userdb, in_process) {
        (Some(true), Some(false)) => session_predates(
            id,
            group,
            &path,
            Severity::Warning,
            ("diag_virtual_deck_vhci_pads_impact", pad_impact),
        ),

        (Some(false), _) => {
            let user = user.unwrap_or_default();
            base(
                &format!("User “{user}” is not in the “{group}” group"),
                pad_impact,
            )
            .with_remedy(Remedy {
                text: format!(
                    "Add the user to the “{group}” group, then restart the computer. This group \
                     can present arbitrary emulated USB devices — join it only on a machine you \
                     trust."
                ),
                command: Some(format!("sudo usermod -aG {group} {user}")),
                relogin_required: true,
            })
            .with_param("user", user)
            .worded(
                "diag_virtual_deck_vhci_not_member_summary",
                Some("diag_virtual_deck_vhci_pads_impact"),
                Some("diag_virtual_deck_vhci_not_member_remedy"),
            )
        }

        // Member in userdb and in this process: the udev rule never chgrp'd the node. Do not
        // send the operator back through `usermod`.
        (Some(true), Some(true)) => base(
            "The vhci attach node belongs to the wrong group",
            pad_impact,
        )
        .with_remedy(Remedy {
            text: format!(
                "Install the udev rule that lets the “{group}” group use the vhci nodes \
                 (scripts/60-punktfunk.rules), then reload the rules or restart the computer. \
                 The Punktfunk packages install this rule."
            ),
            command: Some("sudo udevadm control --reload && sudo udevadm trigger".to_string()),
            relogin_required: false,
        })
        .worded(
            "diag_virtual_deck_vhci_node_group_summary",
            Some("diag_virtual_deck_vhci_pads_impact"),
            Some("diag_virtual_deck_vhci_node_group_remedy"),
        ),

        // User database unreachable. Do not guess a cause; a wrong remedy costs more than a
        // vague one.
        _ => base("The USB/IP pads' attach node is not writable", pad_impact)
            .with_remedy(Remedy {
                text: format!(
                "Check that this machine's user is in the “{group}” group and that the udev rule \
                 granting it access to the vhci nodes is installed, then restart the computer."
            ),
                command: None,
                relogin_required: true,
            })
            .worded(
                "diag_virtual_deck_vhci_unwritable_summary",
                Some("diag_virtual_deck_vhci_pads_impact"),
                Some("diag_virtual_deck_vhci_unwritable_remedy"),
            ),
    }
}

/// Granted in the user database, not in this process: `systemd --user` keeps the group set it
/// started with, and under linger it outlives a log-out. Only a restart applies the grant.
fn session_predates(
    id: &str,
    group: &str,
    path: &str,
    severity: Severity,
    (impact_id, impact): (&str, &str),
) -> HostCheck {
    HostCheck::problem(
        id,
        CheckStatus::Fail,
        severity,
        format!("The “{group}” group was granted after Punktfunk started"),
        impact,
    )
    .with_remedy(Remedy {
        text: "Restart the computer. The membership is already recorded, but the host's services \
               started before it and keep their old groups until a restart — logging out is not \
               enough."
            .to_string(),
        command: None,
        relogin_required: true,
    })
    .with_param("group", group)
    .with_param("path", path)
    .with_param("user", current_user().unwrap_or_default())
    .worded(
        "diag_group_predates_summary",
        Some(impact_id),
        Some("diag_group_predates_remedy"),
    )
}

fn uinput_access() -> HostCheck {
    let id = ids::UINPUT_ACCESS;
    match crate::inject::uinput_probe() {
        UinputVerdict::Inapplicable => HostCheck::inapplicable(
            id,
            "This system creates virtual controllers with its own drivers, not uinput.",
        )
        .worded("diag_uinput_access_na_platform", None, None),
        UinputVerdict::Ok => HostCheck::ok(id, "The host can create virtual controllers.").worded(
            "diag_uinput_access_ok_summary",
            None,
            None,
        ),

        // Node exists, open denied. Already granted → restart; else the remedy depends on
        // whether this OS persists `usermod`.
        UinputVerdict::PermissionDenied { path } => {
            let impact = "Every virtual controller fails to be created, so games see no gamepad \
                          at all — and the pen and tablet input paths are dead with it.";
            let in_userdb = current_user()
                .as_deref()
                .and_then(|u| user_in_group_userdb(u, INPUT_GROUP));
            if in_userdb == Some(true) && process_in_group(INPUT_GROUP) == Some(false) {
                let impact = ("diag_uinput_access_denied_impact", impact);
                return session_predates(id, INPUT_GROUP, path, Severity::Critical, impact);
            }
            let (remedy_id, remedy) = input_group_remedy();
            HostCheck::problem(
                id,
                CheckStatus::Fail,
                Severity::Critical,
                format!("No permission to open {path}"),
                impact,
            )
            .with_remedy(remedy)
            .with_param("path", path)
            .with_param("group", INPUT_GROUP)
            .worded(
                "diag_uinput_access_denied_summary",
                Some("diag_uinput_access_denied_impact"),
                Some(remedy_id),
            )
        }

        // Node missing: a group-membership remedy is the wrong turn.
        UinputVerdict::Missing { path } => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Critical,
            format!("{path} does not exist"),
            "Every virtual controller fails to be created, so games see no gamepad at all."
                .to_string(),
        )
        .with_remedy(Remedy {
            text: format!(
                "Load the kernel module that provides {path} and install the udev rule that grants \
                 the “{INPUT_GROUP}” group access to it (scripts/60-punktfunk.rules — the packages \
                 install both)."
            ),
            command: None,
            relogin_required: false,
        })
        .with_param("path", path)
        .worded(
            "diag_uinput_access_missing_summary",
            Some("diag_uinput_access_missing_impact"),
            Some("diag_uinput_access_missing_remedy"),
        ),

        UinputVerdict::Error { path, message } => HostCheck::problem(
            id,
            CheckStatus::Fail,
            Severity::Critical,
            format!("{path} couldn't be opened: {message}"),
            "Virtual controllers may fail to be created, so games can see no gamepad.".to_string(),
        )
        .with_remedy(Remedy {
            text: format!("Check the state of {path} on this machine."),
            command: None,
            relogin_required: false,
        })
        .with_param("path", path)
        .with_param("error", message)
        .worded(
            "diag_uinput_access_error_summary",
            Some("diag_uinput_access_error_impact"),
            Some("diag_uinput_access_error_remedy"),
        ),
    }
}

/// On Universal Blue, `usermod -aG input` looks successful and is reverted: `/etc/group` is not
/// writable state. `packaging/bazzite/README.md`. Returns the remedy's message id beside it.
fn input_group_remedy() -> (&'static str, Remedy) {
    let user = current_user().unwrap_or_else(|| "$USER".to_string());
    if is_universal_blue() {
        let remedy = Remedy {
            text:
                "Add the user to the “input” group with ujust, then restart the computer. On this \
                   OS a plain `usermod` does not persist."
                    .to_string(),
            command: Some("ujust add-user-to-input-group".to_string()),
            relogin_required: true,
        };
        ("diag_uinput_access_ublue_remedy", remedy)
    } else {
        let remedy = Remedy {
            text: "Add the user to the “input” group, then restart the host computer. If the user \
                   is already in the group, the udev rule scripts/60-punktfunk.rules may be \
                   missing."
                .to_string(),
            command: Some(format!("sudo usermod -aG {INPUT_GROUP} {user}")),
            relogin_required: true,
        };
        ("diag_uinput_access_remedy", remedy)
    }
}

/// Match the chain's leaf (`ID`), never the `fedora` family. Workstation is mutable and wants
/// `usermod`. Bazzite is `linux/fedora/bazzite`.
fn is_universal_blue() -> bool {
    matches!(
        crate::osinfo::detect().chain.rsplit('/').next(),
        Some("bazzite" | "bluefin" | "aurora")
    )
}

fn server_conflict() -> HostCheck {
    let id = ids::SERVER_CONFLICT;
    // Same cached scan as the tray and Host card. Empty also means "not scanned yet"; treat
    // that as healthy, matching `LocalSummary.conflicts`.
    let labels = crate::detect::summary_labels(crate::detect::snapshot());
    if labels.is_empty() {
        return HostCheck::ok(
            id,
            "No other game-streaming server is active on this machine.",
        )
        .worded("diag_server_conflict_ok_summary", None, None);
    }
    let servers = labels.join(", ");
    HostCheck::problem(
        id,
        CheckStatus::Fail,
        Severity::Critical,
        format!("Another game-streaming server is active: {servers}"),
        "Both servers use the same ports, so pairing and connections may go to the other server \
         while this host looks healthy."
            .to_string(),
    )
    .with_remedy(Remedy {
        text: "Stop the other server and keep it from starting automatically, then restart this \
               host."
            .to_string(),
        command: None,
        relogin_required: false,
    })
    .with_param("servers", servers)
    .worded(
        "diag_server_conflict_summary",
        Some("diag_server_conflict_impact"),
        Some("diag_server_conflict_remedy"),
    )
}

/// This process's login name, resolved the way `pkexec` will (`id -un`).
fn current_user() -> Option<String> {
    capture(Command::new("id").arg("-un"))
}

/// User-database membership (`id -nG <user>`): what a root helper sees and what `usermod -aG`
/// updates immediately. `None` if NSS fails — a false miss sends the operator down the wrong path.
fn user_in_group_userdb(user: &str, group: &str) -> Option<bool> {
    let groups = capture(Command::new("id").args(["-nG", user]))?;
    Some(groups.split_whitespace().any(|g| g == group))
}

/// This process's supplementary groups (`id -nG`, no operand). Frozen at `systemd --user`
/// start; a fresh `usermod` is invisible until that manager restarts.
fn process_in_group(group: &str) -> Option<bool> {
    let groups = capture(Command::new("id").arg("-nG"))?;
    Some(groups.split_whitespace().any(|g| g == group))
}

fn capture(cmd: &mut Command) -> Option<String> {
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One GPU or none has nothing to report; two report whether the last capture copied.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_session_gpu_row_words_each_copy() {
        use pf_gpu::session::CpuCopy;
        assert_eq!(
            session_gpu_verdict(1, Some(CpuCopy::OtherGpu)).status,
            CheckStatus::Inapplicable
        );
        assert_eq!(session_gpu_verdict(2, None).status, CheckStatus::Ok);
        for (copy, impact) in [
            (CpuCopy::OtherGpu, "diag_session_gpu_other_impact"),
            (CpuCopy::Unknown, "diag_session_gpu_unknown_impact"),
        ] {
            let row = session_gpu_verdict(2, Some(copy));
            assert_eq!(row.status, CheckStatus::Warn);
            assert_eq!(row.impact_id.as_deref(), Some(impact));
        }
    }

    /// The stock throttle alone is no problem. Refused packets are, and the command to turn the
    /// throttle off comes only while it is on.
    #[test]
    fn only_refused_packets_warn_about_the_network_throttle() {
        let limit = crate::send_pacing::REFUSED_WARN;
        assert_eq!(outgoing_packets_verdict(0, true).status, CheckStatus::Ok);
        assert_eq!(
            outgoing_packets_verdict(limit - 1, true).status,
            CheckStatus::Ok
        );
        for (throttled, command) in [(true, Some(THROTTLE_OFF)), (false, None)] {
            let row = outgoing_packets_verdict(limit, throttled);
            assert_eq!(row.status, CheckStatus::Warn);
            assert_eq!(row.remedy.unwrap().command.as_deref(), command);
        }
    }

    /// A door probes only the box's own checks; every other row says why it doesn't apply.
    #[test]
    fn the_door_probes_only_the_box_s_checks() {
        let reg = Diagnostics::new();
        register_all(&reg, true);
        reg.run_all(super::super::CheckSource::Startup);
        let probed = [
            ids::SERVER_CONFLICT,
            ids::OMARCHY_UPDATES,
            ids::RESTART_PENDING,
            ids::LOCAL_NETWORK,
        ];
        for check in reg.report().checks {
            if probed.contains(&check.id.as_str()) {
                continue;
            }
            assert_eq!(check.status, CheckStatus::Inapplicable, "{}", check.id);
            assert!(check.remedy.is_none(), "{}", check.id);
        }
    }

    /// The doctor must probe the sandbox the runner actually builds.
    #[cfg(target_os = "linux")]
    #[test]
    fn sandbox_probe_matches_the_runner() {
        let ts = include_str!("../../../../../sdk/src/sandbox.ts");
        let body = ts
            .split_once("const BASE_ARGV: readonly string[] = [")
            .and_then(|(_, rest)| rest.split_once("];"))
            .expect("BASE_ARGV in sdk/src/sandbox.ts")
            .0;
        let runner: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with('"'))
            .map(|l| l.trim_end_matches(',').trim_matches('"'))
            .collect();
        assert_eq!(runner, SANDBOX_BASE_ARGV);
    }

    /// A network plugin without unshare or pasta fails its own row and names the package; with
    /// no network plugin installed, the missing programs matter to nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn network_plugins_need_unshare_and_pasta() {
        let id = ids::PLUGIN_SANDBOX;
        let net = ["heroic".to_string()];
        let start = "systemctl --user restart punktfunk-scripting";
        let no_pasta = network_plugins(id, &net, |p| p != "pasta", start);
        assert_eq!(no_pasta.status, CheckStatus::Fail);
        assert_eq!(no_pasta.params["package"], "passt");
        assert_eq!(no_pasta.params["plugins"], "heroic");
        assert_eq!(
            no_pasta.summary_id.as_deref(),
            Some("diag_plugin_sandbox_no_network_summary")
        );
        let no_unshare = network_plugins(id, &net, |p| p == "pasta", start);
        assert_eq!(no_unshare.params["package"], "util-linux");
        assert_eq!(
            network_plugins(id, &net, |_| true, start).status,
            CheckStatus::Ok
        );
        assert_eq!(
            network_plugins(id, &[], |_| false, start).status,
            CheckStatus::Ok
        );
    }

    /// Stock niri fails loudly, unless a pinned monitor keeps the host streaming. Either way the
    /// remedy names the package and the page.
    #[cfg(target_os = "linux")]
    #[test]
    fn stock_niri_fails_unless_a_monitor_is_pinned() {
        for (pinned, status, severity) in [
            (false, CheckStatus::Fail, Severity::Critical),
            (true, CheckStatus::Warn, Severity::Warning),
        ] {
            let stock = anyhow::Error::new(crate::vdisplay::NoVirtualOutputs);
            let check = niri_verdict(Err(stock), pinned);
            assert_eq!((check.status, check.severity), (status, severity));
            let remedy = check.remedy.expect("a stock niri row carries a remedy");
            assert!(remedy.text.contains("biri-git") && remedy.text.contains(BIRI_DOCS));
            assert!(!check.impact.is_empty());
        }
    }

    /// VCN 5 firmware 9.13.33 warns and names the fixed version and the guide; a fixed one and
    /// an older chip are fine; no reading is no verdict.
    #[test]
    fn old_vcn_5_firmware_warns_with_the_fixed_version() {
        let fw = |ip_major, revision| crate::encode::VcnFirmware {
            ip_major,
            ip_version: 0,
            dec: 9,
            enc_minor: 13,
            revision,
        };
        let old = gpu_firmware_verdict(Some(fw(5, 33)));
        assert_eq!(
            (old.status, old.severity),
            (CheckStatus::Warn, Severity::Info)
        );
        assert!(old.impact.contains("9.13.33"));
        let remedy = old.remedy.expect("an old firmware row carries a remedy");
        assert!(remedy.text.contains("9.13.38") && remedy.text.contains(GPU_FIRMWARE_DOCS));
        assert_eq!(old.params["fixed"], "9.13.38");

        for fine in [fw(5, 38), fw(4, 33)] {
            assert_eq!(gpu_firmware_verdict(Some(fine)).status, CheckStatus::Ok);
        }
        assert_eq!(gpu_firmware_verdict(None).status, CheckStatus::Inapplicable);
    }

    /// A missing grant fails and names its fix; a held one is fine; off macOS the row says why.
    #[test]
    fn a_missing_mac_grant_fails_with_its_remedy() {
        for row in [
            &SCREEN_RECORDING,
            &INPUT_CONTROL,
            &VIRTUAL_CONTROLLERS,
            &LOCAL_NETWORK,
        ] {
            let missing = mac_grant(row, Some(false));
            assert_eq!(missing.status, CheckStatus::Fail, "{}", row.id);
            assert_eq!(missing.remedy_id.as_deref(), Some(row.remedy.0));
            assert!(!missing.impact.is_empty() && missing.remedy.is_some());
            assert_eq!(mac_grant(row, Some(true)).status, CheckStatus::Ok);
            assert_eq!(mac_grant(row, None).status, CheckStatus::Inapplicable);
        }
    }

    #[test]
    fn niri_that_answers_is_ok_and_one_that_does_not_only_warns() {
        let ok = niri_verdict(Ok(()), false);
        assert_eq!(ok.status, CheckStatus::Ok);

        let silent = niri_verdict(Err(anyhow::anyhow!("no socket")), false);
        assert_eq!(silent.status, CheckStatus::Warn);
        assert!(!silent.impact.is_empty());
    }

    /// This machine may not reach every arm; a `NotWritable` row is still Fail+Warning and
    /// always carries a remedy.
    #[test]
    fn vhci_not_writable_shapes_produce_distinct_remedies() {
        let path = "/sys/devices/platform/vhci_hcd.0/attach".to_string();
        let check = not_writable_check(ids::VIRTUAL_DECK_VHCI, PUNKTFUNK_GROUP, path.clone());
        assert_eq!(check.status, CheckStatus::Fail);
        assert_eq!(check.severity, Severity::Warning);
        assert!(check.remedy.is_some());
        assert!(!check.impact.is_empty());
        assert_eq!(
            check.params.get("group").map(String::as_str),
            Some(PUNKTFUNK_GROUP)
        );
    }

    /// Already granted: re-running `usermod` changes nothing, so the remedy is a restart only.
    #[test]
    fn session_predates_asks_for_a_restart_not_usermod() {
        let check = session_predates(
            ids::UINPUT_ACCESS,
            INPUT_GROUP,
            "/dev/uhid",
            Severity::Critical,
            ("diag_uinput_access_denied_impact", "impact"),
        );
        let remedy = check.remedy.expect("a predates row carries a remedy");
        assert!(remedy.command.is_none());
        assert!(remedy.relogin_required);
        assert!(remedy.text.starts_with("Restart the computer"));
    }

    #[test]
    fn takeover_inapplicable_reasons_are_all_populated() {
        for why in [
            TakeoverInapplicable::Root,
            TakeoverInapplicable::NoDisplayManager,
            TakeoverInapplicable::NoManagedSession,
            TakeoverInapplicable::NoPackagedHelper,
            TakeoverInapplicable::UnknownUser,
            TakeoverInapplicable::NotLinux,
        ] {
            assert!(
                !takeover_inapplicable_reason(why).1.trim().is_empty(),
                "{why:?} needs a reason — an inapplicable row exists to answer \"why not here?\""
            );
        }
    }

    /// Atomic-OS branch: `usermod` looks successful on Bazzite and is gone after reboot.
    #[test]
    fn input_remedy_matches_this_box_flavour() {
        let (_, remedy) = input_group_remedy();
        let command = remedy
            .command
            .expect("the input remedy is always pasteable");
        assert!(remedy.relogin_required, "a group change needs a restart");
        if is_universal_blue() {
            assert_eq!(command, "ujust add-user-to-input-group");
        } else {
            assert!(
                command.starts_with("sudo usermod -aG input "),
                "unexpected remedy: {command}"
            );
        }
    }

    /// Match the leaf. Matching the `fedora` family would send Workstation users to a `ujust`
    /// they do not have.
    #[test]
    fn universal_blue_is_matched_on_the_leaf_not_the_family() {
        fn leaf_is_ublue(chain: &str) -> bool {
            matches!(
                chain.rsplit('/').next(),
                Some("bazzite" | "bluefin" | "aurora")
            )
        }
        assert!(leaf_is_ublue("linux/fedora/bazzite"));
        assert!(leaf_is_ublue("linux/fedora/bluefin"));
        assert!(!leaf_is_ublue("linux/fedora"));
        assert!(!leaf_is_ublue("linux/fedora/fedora"));
        assert!(!leaf_is_ublue("linux/arch/steamos"));
    }

    /// Installed but idle until the first connect is healthy; no adapter at all is not.
    #[test]
    fn vdisplay_driver_installed_is_ok_absent_fails() {
        let check = vdisplay_driver_check(DriverHealth::Installed);
        assert_eq!(check.status, CheckStatus::Ok);
        assert!(check.remedy.is_none());
        let check = vdisplay_driver_check(DriverHealth::Absent);
        assert_eq!(check.status, CheckStatus::Fail);
        assert!(check.remedy.is_some());
    }

    #[test]
    fn server_conflict_is_ok_when_nothing_was_detected() {
        // Test binaries never ran a startup scan; empty matches a clean box.
        let check = server_conflict();
        assert_eq!(check.status, CheckStatus::Ok);
        assert!(check.remedy.is_none());
    }
}
