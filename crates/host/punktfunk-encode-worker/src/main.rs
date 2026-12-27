//! Linux helper spawned by `punktfunk-host`: one PyroWave session ([`pf_encode::worker`]), or
//! with `zerocopy-worker` first, one capture's GPU import and fused convert
//! ([`pf_zerocopy::worker`]). Both want the elevated Vulkan queue only this file may hold.
//! The parent `dup2`s the socket onto fd 3 (`--fd` overrides).
//!
//! Only this file may carry `cap_sys_nice=ep`. A hardlink or host subcommand
//! shares the inode and the capability — see this crate's Cargo.toml.
//!
//! Anyone may run this file, so it trusts none of its caller's environment: before either
//! subcommand it re-executes itself with only the variables `clean_env` keeps.

// `forbid`, not `deny`: an `#[allow]` below cannot reopen it.
#![forbid(unsafe_code)]

#[cfg(any(target_os = "linux", all(test, unix)))]
use std::{ffi::OsString, path::Path};

/// Kept as they are: logging, and GPU selectors and filters. A selector or filter names or
/// narrows the device, driver or layer the worker gets, never a path, so the worker lands on the
/// device the host probed.
#[cfg(any(target_os = "linux", all(test, unix)))]
const KEEP: &[&str] = &[
    "RUST_LOG",
    "RUST_BACKTRACE",
    "CUDA_VISIBLE_DEVICES",
    "CUDA_DEVICE_ORDER",
    "MESA_VK_DEVICE_SELECT",
    "DRI_PRIME",
    "__NV_PRIME_RENDER_OFFLOAD",
    "__VK_LAYER_NV_optimus",
    "AMD_VULKAN_ICD",
    "GRANITE_VULKAN_DEVICE_INDEX",
    "VK_LOADER_DEVICE_SELECT",
    "VK_LOADER_DRIVERS_SELECT",
    "VK_LOADER_DRIVERS_DISABLE",
    "VK_LOADER_LAYERS_DISABLE",
    "NODEVICE_SELECT",
];

/// GPU loader path lists, kept with only the entries [`root_only`] accepts.
#[cfg(any(target_os = "linux", all(test, unix)))]
const ROOT_PATHS: &[&str] = &[
    "XDG_DATA_DIRS",
    "__EGL_VENDOR_LIBRARY_DIRS",
    "__EGL_VENDOR_LIBRARY_FILENAMES",
    "__EGL_EXTERNAL_PLATFORM_CONFIG_DIRS",
    "__EGL_EXTERNAL_PLATFORM_CONFIG_FILENAMES",
    "VK_ICD_FILENAMES",
    "VK_DRIVER_FILES",
    "VK_ADD_DRIVER_FILES",
    "LIBGL_DRIVERS_PATH",
    "GBM_BACKENDS_PATH",
];

/// Where a kept loader path may lie. A user can mount a file system that reports any owner
/// (FUSE, udisks), but only on a directory of their own, and these roots hold none unless root
/// hands one over.
/// `/run/opengl-driver` is NixOS's link to the GPU drivers in the store.
#[cfg(any(target_os = "linux", all(test, unix)))]
const SYSTEM_ROOTS: &[&str] = &[
    "/usr",
    "/etc",
    "/opt",
    "/run/opengl-driver",
    "/run/opengl-driver-32",
    "/run/current-system",
];

/// The worker's own knobs pass, except a name that holds a program, a path or a command.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn keep(name: &str) -> bool {
    const PATHS: &[&str] = &[
        "_BIN", "_CMD", "_DIR", "_ENV", "_EXE", "_FILE", "_FILES", "_PATH", "_ROOT", "_ROOTS",
        "_LAYER",
    ];
    match name.strip_prefix("PUNKTFUNK_") {
        Some("ENCODE_WORKER" | "SCRIPTING") => false,
        Some(rest) => !PATHS.iter().any(|s| rest.ends_with(s)),
        None => KEEP.contains(&name),
    }
}

/// True when only root can change what `path` names: a path under [`SYSTEM_ROOTS`] without
/// `..` whose every prefix, followed through symlinks, is root's and not group- or
/// world-writable. A symlink there is root's choice, so its target's parents go unchecked.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn root_only(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    SYSTEM_ROOTS.iter().any(|r| path.starts_with(r))
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        && path
            .ancestors()
            .all(|p| std::fs::metadata(p).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0))
}

/// The environment the worker runs with. Applying it twice changes nothing, so the re-exec
/// runs once.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn clean_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    vars.filter_map(|(k, v)| {
        let name = k.to_str()?;
        if keep(name) {
            return Some((k, v));
        }
        if !ROOT_PATHS.contains(&name) {
            return None;
        }
        let paths = std::env::split_paths(&v).filter(|p| root_only(p));
        let v = std::env::join_paths(paths).ok()?;
        (!v.is_empty()).then_some((k, v))
    })
    .collect()
}

/// Replaces this process with the same inode, its arguments and `env`; returns only on error.
/// fd 3 has no close-on-exec and the pid stays, so the host's socket and child handle hold.
#[cfg(target_os = "linux")]
fn reexec(env: Vec<(OsString, OsString)>) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let mut args = std::env::args_os();
    let mut cmd = std::process::Command::new("/proc/self/exe");
    if let Some(arg0) = args.next() {
        cmd.arg0(arg0);
    }
    cmd.args(args).env_clear().envs(env).exec()
}

/// Ask the kernel to kill this process with the host. The host asks for that at the fork, but
/// Linux forgets it at every exec that grants this file its capability, so the worker asks again
/// after its last one. The socket's end stops an idle worker, not one hung in a driver call.
#[cfg(target_os = "linux")]
fn die_with_host() {
    use rustix::process::{set_parent_process_death_signal, Signal};
    if let Err(e) = set_parent_process_death_signal(Some(Signal::KILL)) {
        tracing::warn!(error = %e, "worker would outlive a crashed host");
    }
}

/// False when the host that passed its pid as `--parent` died before [`die_with_host`]: another
/// process is the parent by then. A starter that passes no pid is not checked.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn host_lives(args: &[String], parent: u32) -> bool {
    let host = args.iter().skip_while(|a| *a != "--parent").nth(1);
    host.is_none_or(|pid| pid.parse().ok() == Some(parent))
}

fn main() -> std::process::ExitCode {
    // Stderr is inherited from the host, so these lines land in the same journal, coloured
    // only on a terminal.
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let fmt = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        fmt.init();
    } else {
        fmt.with_ansi(false).init();
    }

    #[cfg(target_os = "linux")]
    {
        let env: Vec<_> = std::env::vars_os().collect();
        let clean = clean_env(env.iter().cloned());
        if clean != env {
            let e = reexec(clean);
            tracing::error!(error = %e, "worker re-exec with its own environment did not run");
            return std::process::ExitCode::FAILURE;
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        die_with_host();
        if !host_lives(&args, std::os::unix::process::parent_id()) {
            tracing::warn!("worker's host is gone");
            return std::process::ExitCode::FAILURE;
        }
        let run = match args.first().map(String::as_str) {
            Some("zerocopy-worker") => {
                pf_frame::thread_qos::boost_thread_priority(true);
                pf_zerocopy::worker::run_from_args(&args[1..])
            }
            _ => pf_encode::worker::run_from_args(&args),
        };
        match run {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                // The host already saw the socket die; this line is for `journalctl`.
                tracing::error!(error = %format!("{e:#}"), "punktfunk-encode-worker exiting");
                std::process::ExitCode::FAILURE
            }
        }
    }
    // `VK_KHR_global_priority` + `CAP_SYS_NICE` is Linux. Windows uses WDDM
    // (`D3DKMTSetProcessSchedulingPriorityClass`). Stub keeps the workspace green.
    #[cfg(not(target_os = "linux"))]
    {
        tracing::error!(
            "punktfunk-encode-worker is a Linux-only helper and has nothing to do here"
        );
        std::process::ExitCode::FAILURE
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    /// Read back from the kernel, then taken off this test's thread again.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_worker_dies_with_its_host() {
        use rustix::process::{
            parent_process_death_signal, set_parent_process_death_signal, Signal,
        };
        die_with_host();
        assert_eq!(parent_process_death_signal(), Ok(Some(Signal::KILL)));
        set_parent_process_death_signal(None).unwrap();
    }

    #[test]
    fn a_worker_whose_host_is_gone_does_not_run() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let from_host = args(&["--fd", "3", "--parent", "4711"]);
        assert!(host_lives(&from_host, 4711));
        assert!(!host_lives(&from_host, 1));
        let convert = args(&["zerocopy-worker", "--fd", "3", "--parent", "4711"]);
        assert!(host_lives(&convert, 4711) && !host_lives(&convert, 1));
        assert!(host_lives(&args(&["zerocopy-worker", "--fd", "3"]), 1));
    }

    #[test]
    fn keeps_only_the_workers_own_variables() {
        let kept = [
            ("PUNKTFUNK_ZEROCOPY_RENDER_NODE", "/dev/dri/renderD129"),
            ("PUNKTFUNK_PERF", "1"),
            ("RUST_LOG", "debug"),
            ("CUDA_VISIBLE_DEVICES", "0"),
            ("MESA_VK_DEVICE_SELECT", "1002:73bf"),
            ("GRANITE_VULKAN_DEVICE_INDEX", "1"),
            ("VK_LOADER_DRIVERS_DISABLE", "*amdvlk*"),
            ("VK_LOADER_LAYERS_DISABLE", "~implicit~"),
            ("NODEVICE_SELECT", "1"),
        ];
        let dropped = [
            ("PUNKTFUNK_ENCODE_WORKER", "/home/u/w"),
            ("PUNKTFUNK_GAMESCOPE_WSI_LAYER_DIR", "/home/u/layers"),
            ("PUNKTFUNK_HOST_BIN", "/home/u/h"),
            ("PUNKTFUNK_OWNER_ENV", "/home/u/e"),
            ("PUNKTFUNK_SCRIPTING", "/home/u/s"),
            ("GRANITE_VULKAN_LIBRARY", "/home/u/v.so"),
            ("PYROWAVE_QUEUE_PRIORITY", "realtime"),
            ("VK_ADD_LAYER_PATH", "/usr"),
            ("CUDA_INJECTION64_PATH", "/home/u/c.so"),
            ("HOME", "/home/u"),
            ("PATH", "/usr/bin"),
            ("LD_PRELOAD", "/home/u/p.so"),
            ("VK_ICD_FILENAMES", "/tmp/v.json"),
            ("__EGL_VENDOR_LIBRARY_FILENAMES", "relative/v.json"),
        ];
        let mut all = env(&kept);
        all.extend(env(&dropped));
        all.extend(env(&[(
            "XDG_DATA_DIRS",
            "/usr:/var:/tmp:share:/usr/../tmp:",
        )]));
        let mut want = env(&kept);
        want.extend(env(&[("XDG_DATA_DIRS", "/usr")]));
        let clean = clean_env(all.into_iter());
        assert_eq!(clean, want);
        assert_eq!(clean_env(clean.clone().into_iter()), clean);

        assert!(root_only(Path::new("/usr")));
        assert!(root_only(Path::new("/etc")));
        // Root's, but outside the system roots.
        assert!(!root_only(Path::new("/var")));
        assert!(!root_only(Path::new("/tmp")));
        assert!(!root_only(Path::new("usr")));
        assert!(!root_only(Path::new("/usr/../usr")));
        assert!(!root_only(Path::new("/usr/nonexistent-pf-worker-path")));
    }
}
