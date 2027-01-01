//! Bare headless gamescope spawn: compositor argv, the nested wrapper script, and the
//! process handle whose drop tears the spawn down.

use super::*;
use std::process::{Child, Stdio};

/// Per-spawn id so two coexisting gamescopes never parse each other's log for a node id.
pub(super) static SPAWN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// This spawn's log under [`crate::session::runtime_dir`]. Never `/tmp`: concurrent spawns must
/// not clobber each other's `stream available on node ID:` line, and `/tmp` is world-writable.
pub(super) fn spawn_log_path(inst: u64) -> std::path::PathBuf {
    let base = crate::session::runtime_dir();
    std::path::Path::new(&base).join(format!("punktfunk-gamescope-{inst}.log"))
}

/// This spawn's runtime dir for a nested Steam ([`steam_runtime_dir_script`]), beside its log.
pub(super) fn steam_runtime_dir(inst: u64) -> std::path::PathBuf {
    let base = crate::session::runtime_dir();
    std::path::Path::new(&base).join(format!("punktfunk-steam-{inst}"))
}

/// Nested refresh: client's rate, capped by `PUNKTFUNK_MAX_FPS` (`HostConfig::game_fps`). This is
/// the game's clamp, not the session — encode still repeats the held frame at the client's rate.
pub(super) fn game_hz(session_hz: u32) -> u32 {
    pf_host_config::config().game_fps(session_hz).max(1)
}

/// The rate a session at `mode` runs on a gamescope this host spawns, in millihertz: the
/// mode's own where the binary runs a fraction, else whole hertz.
pub(super) fn session_mhz(mode: Mode) -> u32 {
    if gamescope_runs_exact_rates() {
        mode.millihz()
    } else {
        mode.refresh_hz.saturating_mul(1000)
    }
}

/// [`game_hz`] in millihertz: the session's fraction, unless a cap moved the game off the
/// session's rate.
pub(super) fn game_mhz(mode: Mode) -> u32 {
    let hz = game_hz(mode.refresh_hz.max(1));
    if hz == mode.refresh_hz {
        session_mhz(mode)
    } else {
        hz.saturating_mul(1000)
    }
}

/// Add the compositor-side arguments shared by every bare gamescope spawn. `steam_mode` belongs
/// before the `--` terminator; [`PUNKTFUNK_GAMESCOPE_APP`](spawn()) configures the nested command
/// after it and therefore cannot enable gamescope's Steam integration itself.
///
/// `-r` is the rate the GAME sees and is clamped to, which is why the frame limiter lives here
/// (see [`game_hz`]) and nowhere near the session: capping it makes the game stop rendering
/// frames nobody asked for, while capture and the wire keep running at the client's own rate.
fn add_bare_gamescope_args(
    command: &mut Command,
    gpu: Option<&pf_gpu::session::SessionGpu>,
    mode: Mode,
    steam_mode: bool,
    grab_cursor: bool,
    hdr: bool,
    mm: Option<(u16, u16)>,
) {
    let hz = mode.refresh_hz.max(1);
    // `60`, or `59.940` for a gamescope that reads a decimal.
    let rate = punktfunk_core::config::hz_decimal(game_mhz(mode));
    command
        .args(["--backend", "headless"])
        .args(["-W", &mode.width.to_string()])
        .args(["-H", &mode.height.to_string()])
        .args(["-r", &rate])
        .args(device_args(gpu));
    if steam_mode {
        command.arg("--steam");
    }
    if grab_cursor {
        command.arg("--force-grab-cursor");
    }
    command.args(our_flags(hdr, game_hz(hz), mm));
    // `-r` is already the reported refresh. This adds the rest of the advertised set.
    command.args(refresh_rate_args(hz));
    command.args(["--xwayland-count", "1", "--"]);
}

/// `--prefer-vk-device` for the session GPU on a box with more than one, so the capture is
/// composited where the encoder reads it and the game inside renders there too. Twin cards share
/// vendor:device, so gamescope takes the first of them.
fn device_args(gpu: Option<&pf_gpu::session::SessionGpu>) -> Vec<String> {
    gpu.filter(|g| g.why != pf_gpu::session::GpuWhy::Only)
        .map(|g| &g.info)
        .map(|g| {
            vec![
                "--prefer-vk-device".to_string(),
                format!("{:04x}:{:04x}", g.vendor_id, g.device_id),
            ]
        })
        .unwrap_or_default()
}

/// [`our_flags`] with the session GPU's pin, for a Game Mode session the host starts.
pub(super) fn managed_flags(
    gpu: Option<&pf_gpu::session::SessionGpu>,
    hdr: bool,
    game_hz: u32,
    mm: Option<(u16, u16)>,
) -> Vec<String> {
    let mut flags = our_flags(hdr, game_hz, mm);
    flags.extend(device_args(gpu));
    flags
}

/// The same pin as gamescope-session-plus takes it. Its script passes `VULKAN_ADAPTER` after our
/// flags and gamescope keeps the last device named, so a value the box sets would win.
pub(super) fn adapter_setenv(gpu: Option<&pf_gpu::session::SessionGpu>) -> Option<String> {
    device_args(gpu)
        .pop()
        .map(|id| format!("--setenv=VULKAN_ADAPTER={id}"))
}

/// Our compositor flags, the set [`verify_managed_spawn_flags`] checks, and the client's screen
/// size `mm`. Every spawn path passes them; the refresh list travels separately (argv or
/// `CUSTOM_REFRESH_RATES`).
pub(super) fn our_flags(hdr: bool, game_hz: u32, mm: Option<(u16, u16)>) -> Vec<String> {
    let mut flags = hdr_args(hdr);
    flags.extend(cursor_args());
    flags.extend(adaptive_sync_args(game_hz));
    flags.extend(size_args(mm, gamescope_takes_output_size()));
    flags
}

/// `--output-size-mm`: the size the picture has on the client's screen. gamescope's display
/// reports it, and Steam scales its interface as it would on that screen. `takes`: this
/// gamescope knows the flag. No whitespace in the value: the managed paths word-split it.
fn size_args(mm: Option<(u16, u16)>, takes: bool) -> Vec<String> {
    match mm.filter(|&(w, h)| takes && w > 0 && h > 0) {
        Some((w, h)) => vec!["--output-size-mm".to_string(), format!("{w}x{h}")],
        None => Vec::new(),
    }
}

/// Shared by all three spawn paths — a kept display is keyed on `hdr`. Headless hardcodes
/// `SupportsHDR() == false`; `--hdr-debug-force-support` is the bypass. SDR nits: see
/// [`SDR_REFERENCE_WHITE_NITS`].
fn hdr_args(hdr: bool) -> Vec<String> {
    if !hdr {
        return Vec::new();
    }
    let nits = pf_host_config::config()
        .gamescope_sdr_nits
        .unwrap_or(SDR_REFERENCE_WHITE_NITS);
    vec![
        "--hdr-enabled".to_string(),
        "--hdr-debug-force-support".to_string(),
        "--hdr-sdr-content-nits".to_string(),
        nits.to_string(),
    ]
}

/// BT.2408 HDR Reference White, the level clients anchor SDR white at. It is the starting value:
/// from `+pfhdr16` the capture follows Steam's SDR brightness setting when Steam changes it.
const SDR_REFERENCE_WHITE_NITS: u32 = 203;

/// Must agree with [`crate::gamescope_composites_cursor`] — both read the same probe.
fn cursor_args() -> Vec<String> {
    let mut args = Vec::new();
    if gamescope_can_composite_cursor() {
        args.push("--pipewire-composite-cursor".to_string());
    }
    // No host-side fallback: the host cannot reconstruct another process's overlay window.
    if gamescope_can_composite_external_overlay() {
        args.push("--pipewire-composite-external-overlay".to_string());
    }
    args
}

/// The box's own MangoHud config, starting hidden: its `toggle_hud` key shows it.
const MANGOAPP_HIDDEN: &str = "read_cfg,no_display";

/// `MANGOHUD_CONFIG` for a spawn's mangoapp, or `None` to leave the env alone. With `--steam` it
/// reads a file instead ([`mangoapp_file_wanted`]). A `MANGOHUD_CONFIG` the box already sets stands.
fn mangoapp_config(
    mangoapp: bool,
    steam_mode: bool,
    box_config: Option<&str>,
) -> Option<&'static str> {
    (mangoapp && !steam_mode && box_config.is_none_or(str::is_empty)).then_some(MANGOAPP_HIDDEN)
}

/// What the mangoapp of a `--steam` spawn reads first. Steam's performance overlay slider, which
/// Steam shows only with `-steamos3`, rewrites it.
const MANGOAPP_FILE_HIDDEN: &str = "no_display\n";

/// Whether a `--steam` spawn gets [`MANGOAPP_FILE_HIDDEN`] as its `MANGOHUD_CONFIGFILE`.
/// Gamescope's own file ends in a NUL that MangoHud cannot parse, so mangoapp would start shown.
/// A file the box names stands.
fn mangoapp_file_wanted(mangoapp: bool, steam_mode: bool, box_file: Option<&str>) -> bool {
    mangoapp && steam_mode && box_file.is_none_or(str::is_empty)
}

/// That file for the spawn that writes `log`, so teardown finds it beside the log.
pub(super) fn mangoapp_file(log: &std::path::Path) -> std::path::PathBuf {
    log.with_extension("mangohud.conf")
}

/// Extra host paths Steam's runtime container shows a game, read-only, separated by colons.
const CONTAINER_SHARES: &str = "PRESSURE_VESSEL_FILESYSTEMS_RO";

/// [`CONTAINER_SHARES`] with `file` after the paths the box already lists. The container shares
/// the home directory, not the runtime directory, and a game's own MangoHud that cannot open
/// its `MANGOHUD_CONFIGFILE` shows the default layout.
fn container_shares(box_shares: Option<&str>, file: &std::path::Path) -> std::ffi::OsString {
    let mut shares = std::ffi::OsString::from(box_shares.unwrap_or_default());
    if !shares.is_empty() {
        shares.push(":");
    }
    shares.push(file);
    shares
}

/// Paint-on-commit + `--framerate-limit` at [`game_hz`], the whole-hertz form of `-r`. The two
/// travel together: VRR stops pacing to the refresh grid, so a FIFO game would otherwise run
/// unbounded. Gated on the probe so argv means what it says. `PUNKTFUNK_GAMESCOPE_VRR=0` opts out.
fn adaptive_sync_args(game_hz: u32) -> Vec<String> {
    if !pf_host_config::config().gamescope_vrr || !gamescope_paints_on_commit() {
        return Vec::new();
    }
    vec![
        "--adaptive-sync".to_string(),
        "--framerate-limit".to_string(),
        game_hz.to_string(),
    ]
}

/// The game cap as the log states it, so an unpaced game can be told from a paced one.
pub(super) fn game_cap(game_hz: u32) -> String {
    if !adaptive_sync_args(game_hz).is_empty() {
        format!("{game_hz} fps")
    } else if !pf_host_config::config().gamescope_vrr {
        "off (PUNKTFUNK_GAMESCOPE_VRR=0)".to_string()
    } else {
        "off (needs punktfunk-gamescope +pfhdr10)".to_string()
    }
}

/// gamescope reads only `XKB_DEFAULT_*`, never `localectl`'s xorg.conf.d. Empty when unconfigured
/// so we do not invent a layout. Headless still needs the stub-keyboard patch or Xwayland stays US.
fn xkb_env() -> Vec<(&'static str, String)> {
    let resolved = pf_host_config::layout::system_layout();
    let pairs = resolved.names.env_pairs();
    if pairs.is_empty() {
        return pairs;
    }
    if gamescope_honours_xkb_env() {
        tracing::info!(
            layout = %resolved.names.describe(),
            source = %resolved.source,
            "gamescope session: handing it the box's keyboard layout"
        );
    } else {
        tracing::warn!(
            layout = %resolved.names.describe(),
            source = %resolved.source,
            "gamescope session: this build ignores XKB_DEFAULT_* (needs punktfunk-gamescope \
             +pfhdr8) — the session will type US characters whatever the box is configured for"
        );
    }
    pairs
}

pub(super) fn xkb_setenv_args() -> Vec<String> {
    xkb_env()
        .into_iter()
        .map(|(name, value)| format!("--setenv={name}={value}"))
        .collect()
}

/// Trailing newline so whatever follows in the drop-in body still parses.
pub(super) fn xkb_unit_lines() -> String {
    environment_lines(&xkb_env())
}

/// One `Environment=` line per pair. Each assignment is quoted: systemd splits an unquoted value at
/// a space, and an options list reads `ctrl:nocaps, compose:ralt`.
fn environment_lines(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("Environment=\"{name}={value}\"\n"))
        .collect()
}

/// Headless advertises one rate unless this is passed. `session_hz` is always in the list.
pub(super) fn refresh_rate_args(session_hz: u32) -> Vec<String> {
    if !gamescope_can_offer_refresh_rates() {
        return Vec::new();
    }
    vec![
        "--custom-refresh-rates".to_string(),
        refresh_rate_list(
            session_hz,
            &pf_host_config::config().gamescope_refresh_rates,
        ),
    ]
}

/// `configured` plus `session_hz`, sorted, comma-joined. No whitespace: the managed paths
/// interpolate it unquoted into `${PF_HDR_ARGS}` and `CUSTOM_REFRESH_RATES`.
pub(super) fn refresh_rate_list(session_hz: u32, configured: &[u32]) -> String {
    let mut rates = configured.to_vec();
    if !rates.contains(&session_hz) {
        rates.push(session_hz);
    }
    rates.sort_unstable();
    rates.dedup();
    rates
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// The app `create` frees Steam for and `spawn` runs. Blank cmd falls through to env.
pub(super) fn resolved_spawn_app(cmd: Option<&str>) -> Option<String> {
    cmd.map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        // Read the env fallback under the shared env lock so it can't race a concurrent session's
        // `set_var` of the same key.
        .or_else(|| crate::with_env_lock(|| std::env::var("PUNKTFUNK_GAMESCOPE_APP").ok()))
        .filter(|s| !s.trim().is_empty())
        // Bazzite's Big Picture shortcut is a Steam launch too, and `create` frees the box's Steam.
        .map(|s| without_steam_restart(&s).to_string())
}

/// `None` app is `sleep infinity`. Big Picture gets [`shape_dedicated_command`]'s Game Mode form on
/// a box with a Game Mode session and on a seat in Game Mode. The wrapper relays `LIBEI_SOCKET`,
/// applies the nested environment, and runs the launch value as the shell command its source
/// promises.
/// The WSI layer stays out of gamescope's own Vulkan process. Every launch gets [`GDK_X11`]. Only
/// a direct flatpak launch sees gamescope's Wayland socket ([`shape_flatpak_command`]); a nested
/// Steam sees no Wayland at all ([`steam_runtime_dir_script`]). An installed mangoapp
/// runs hidden ([`mangoapp_config`], [`mangoapp_file_wanted`], [`container_shares`]); with
/// `--steam` ([`wants_steam_mode`]) gamescope tells the nested Steam it is there. Gamescope and
/// the game write to [`spawn_log_path`] of `inst`, kept under [`LOG_CAP`]. Gamescope starts
/// unraised ([`pf_frame::thread_qos::unraised`]): the nested game is its child and takes its nice.
pub(super) fn spawn(
    gpu: Option<&pf_gpu::session::SessionGpu>,
    mode: Mode,
    app: Option<String>,
    inst: u64,
    hdr: bool,
    mm: Option<(u16, u16)>,
    iso: Option<&crate::SessionIsolation>,
) -> Result<Child> {
    let (w, h, hz) = (mode.width, mode.height, mode.refresh_hz.max(1));
    let log = spawn_log_path(inst);
    // Real app vs `sleep infinity` keep-alive: scopes the game-only cursor-grab flag below.
    let game_launch = app.is_some();
    let app = app.unwrap_or_else(|| "sleep infinity".to_string());
    let app = shape_dedicated_command(&app, steam_in_game_mode());
    // A shortcut's launch never rides Steam's command line ([`deferred_shortcut_uri`]).
    let deferred = deferred_shortcut_uri(&app);
    let app = match deferred.as_deref() {
        Some(uri) => without_uri(&app, uri),
        None => app,
    };
    // Isolated: per-session relay so a concurrent spawn cannot overwrite the injector's socket.
    let relay = iso
        .map(|i| i.ei_relay.clone())
        .unwrap_or_else(ei_socket_file);
    let _ = std::fs::remove_file(&relay); // stale socket path from a previous session
    let steam_mode = wants_steam_mode(&app);
    // Default off: forces relative mode, which would break absolute-pointer games/menus.
    let grab_cursor = game_launch && pf_host_config::config().gamescope_grab_cursor;
    // Without a painting client gamescope pushes no capture buffers.
    let splash_exe = pf_host_config::config()
        .gamescope_splash
        .then(std::env::current_exe)
        .and_then(|r| {
            r.map_err(|e| tracing::warn!(error = %e, "gamescope: current_exe failed — no splash"))
                .ok()
        })
        .map(exe_for_children);
    let mut cmd = Command::new(gamescope_bin());
    if let Some(path) = discovery::reaper_path_env() {
        cmd.env("PATH", path);
    }
    // Only the capture patch carries the overlay into the stream.
    let mangoapp = gamescope_can_composite_external_overlay() && discovery::mangoapp_installed();
    if mangoapp {
        cmd.arg("--mangoapp");
    }
    let box_config = crate::with_env_lock(|| std::env::var("MANGOHUD_CONFIG").ok());
    let mangoapp_env = mangoapp_config(mangoapp, steam_mode, box_config.as_deref());
    if let Some(config) = mangoapp_env {
        cmd.env("MANGOHUD_CONFIG", config);
    }
    let box_file = crate::with_env_lock(|| std::env::var("MANGOHUD_CONFIGFILE").ok());
    if mangoapp_file_wanted(mangoapp, steam_mode, box_file.as_deref()) {
        let file = mangoapp_file(&log);
        match std::fs::write(&file, MANGOAPP_FILE_HIDDEN) {
            Ok(()) => {
                cmd.env("MANGOHUD_CONFIGFILE", &file);
                let shared = crate::with_env_lock(|| std::env::var(CONTAINER_SHARES).ok());
                cmd.env(CONTAINER_SHARES, container_shares(shared.as_deref(), &file));
            }
            Err(e) => tracing::warn!(error = %e, "gamescope: mangoapp config not written"),
        }
    }
    add_bare_gamescope_args(&mut cmd, gpu, mode, steam_mode, grab_cursor, hdr, mm);
    let wsi = WsiPlan::resolve();
    if wsi == WsiPlan::DistroDisabled {
        // `hdr` is a field, not a gate: the layer is missing either way, and so is the fix.
        tracing::warn!(
            hdr,
            "gamescope: this box's VkLayer_FROG_gamescope_wsi was built for a different gamescope \
             than the one we run, so it is disabled for this session and no nested game can get \
             an HDR10 swapchain. The punktfunk-gamescope package ships a matching layer."
        );
    }
    let mut nested_env = wsi.env(hdr);
    // GTK stays on Xwayland. A flatpak drops this env; its pin rides its command.
    nested_env.push((GDK_X11.0, GDK_X11.1.to_string()));
    let app = shape_flatpak_command(&app).unwrap_or(app);
    let steam_dir = is_steam_launch(&app).then(|| steam_runtime_dir(inst));
    let mut script = nested_wrapper_script(
        &relay,
        splash_exe.is_some().then_some(steam_mode),
        &nested_env,
        steam_dir.as_deref(),
    );
    // Without `--steam` only mangoapp starts hidden: a game's own MangoHud keeps the box's config.
    if mangoapp_env.is_some() {
        script.insert_str(0, "unset MANGOHUD_CONFIG; ");
    }
    cmd.args(["sh", "-c", &script, "sh"]);
    if let Some(exe) = &splash_exe {
        cmd.arg(exe);
    }
    if let Some(iso) = iso {
        pin_pulse(&mut cmd, iso.sink.as_deref(), iso.mic_source.as_deref());
    }
    // Only with the device: an NVIDIA image on an AMD GPU ships this GLX, and it fails every
    // context on that box's Mesa Xwayland.
    if pf_gpu::nvidia_present() {
        cmd.env("__GLX_VENDOR_LIBRARY_NAME", "nvidia");
    }
    cmd.arg(&app)
        // The box's keyboard layout — see [`xkb_env`]. Empty on an unconfigured box.
        .envs(xkb_env())
        // Distro WSI off on the compositor. Ours is in the nested wrapper, not here.
        .envs(wsi.compositor_env())
        // Headless must not attach. Stale WAYLAND_DISPLAY in the manager env aborts gamescope
        // before its PipeWire node appears. Nested apps get gamescope's own DISPLAY.
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    // The live session's runtime dir, bus and desktop name; the removals above stay.
    pf_host_config::session::export_to(&mut cmd);
    // Append, so [`cap_log`] can empty it under gamescope's own handle.
    let logf = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .and_then(|f| f.set_len(0).map(|()| f));
    if let Ok(logf) = logf {
        if let Ok(log2) = logf.try_clone() {
            cmd.stdout(Stdio::from(logf)).stderr(Stdio::from(log2));
        }
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }
    tracing::info!(
        w, h, hz, steam_mode, hdr, mangoapp, ?wsi,
        bin = %gamescope_bin(),
        game_cap = %game_cap(game_hz(hz)),
        splash = splash_exe.is_some(),
        %app,
        held_launch = deferred.as_deref().unwrap_or("-"),
        log = %log.display(),
        "spawning gamescope (headless)"
    );
    let child = pf_frame::thread_qos::unraised(&mut cmd)
        .spawn()
        .context("spawn gamescope (is it installed? `apt install gamescope`)")?;
    cap_log_while_it_exists(log);
    if let Some(uri) = deferred {
        hand_launch_to_steam_when_up(uri, child.id());
    }
    Ok(child)
}

/// A spawn's log is emptied past this. Gamescope and the nested game write to it for the
/// session's life, on the runtime tmpfs; the lines that matter are the last ones.
const LOG_CAP: u64 = 4 * 1024 * 1024;

const LOG_CAP_POLL: Duration = Duration::from_secs(10);

/// Empty `log` once it passes [`LOG_CAP`]. Every writer holds it `O_APPEND`, so its next line
/// lands at the new end, not past a hole of zeros at its old offset.
fn cap_log(log: &std::path::Path) {
    if std::fs::metadata(log).is_ok_and(|m| m.len() > LOG_CAP) {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(log) {
            let _ = f.set_len(0);
        }
    }
}

/// [`cap_log`] every [`LOG_CAP_POLL`] until the log is gone: [`GamescopeProc`]'s drop removes it.
fn cap_log_while_it_exists(log: std::path::PathBuf) {
    let watch = std::thread::Builder::new()
        .name("punktfunk-gamescope-log".into())
        .spawn(move || {
            while log.exists() {
                cap_log(&log);
                std::thread::sleep(LOG_CAP_POLL);
            }
        });
    if let Err(e) = watch {
        tracing::warn!(error = %e, "gamescope log cap did not start — the log grows unbounded");
    }
}

/// Ended spawns whose logs stay in [`ended_logs_dir`], for a bug report made after the session.
const ENDED_LOGS: usize = 5;

fn ended_logs_dir() -> std::path::PathBuf {
    pf_paths::config_dir().join("logs").join("gamescope")
}

/// Copy an ended spawn's `log` from the runtime tmpfs into `dir`, and drop the oldest there past
/// [`ENDED_LOGS`]. The names sort by age.
fn keep_log(log: &std::path::Path, dir: &std::path::Path) -> std::io::Result<()> {
    pf_paths::create_private_dir(dir)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let ended_ms = now.map_or(0, |d| d.as_millis());
    let name = log.file_name().unwrap_or_default().to_string_lossy();
    std::fs::copy(log, dir.join(format!("{ended_ms:013}-{name}")))?;
    let kept = logs_in(dir);
    for old in kept.iter().take(kept.len().saturating_sub(ENDED_LOGS)) {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

/// The files in `dir`, oldest first.
fn logs_in(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<_> = files.map(|f| f.path()).collect();
    files.sort();
    files
}

/// The logs of the last spawns that ended, then those of the live ones.
pub fn logs() -> Vec<std::path::PathBuf> {
    let mut logs = logs_in(&ended_logs_dir());
    let live = LIVE_SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
    logs.extend(live.iter().map(|spawn| spawn.log.clone()));
    logs
}

/// Builds the nested wrapper. Its first remaining argument is one shell command,
/// kept intact until the inner shell parses quoting and operators. `steam_dir` gives the launch
/// alone a runtime dir without Wayland ([`steam_runtime_dir_script`]); the splash and the relay
/// write keep the session's. `splash` is `None` for no splash, else whether gamescope runs with
/// `--steam`: without it the splash gets [`splash::NO_APP_LIST`].
fn nested_wrapper_script(
    relay: &std::path::Path,
    splash: Option<bool>,
    nested_env: &[(&'static str, String)],
    steam_dir: Option<&std::path::Path>,
) -> String {
    let env_kv = nested_env
        .iter()
        .map(|(k, v)| shell_word(&format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join(" ");
    let relay = shell_word(&relay.to_string_lossy());
    let mut run = steam_dir.map(steam_runtime_dir_script).unwrap_or_default();
    run.push_str("exec");
    if !env_kv.is_empty() {
        run.push_str(&format!(" env {env_kv}"));
    }
    run.push_str(" sh -c \"$1\"");
    if let Some(steam_mode) = splash {
        let env = if env_kv.is_empty() {
            String::new()
        } else {
            format!("env {env_kv} ")
        };
        let flag = if steam_mode {
            String::new()
        } else {
            format!(" {}", splash::NO_APP_LIST)
        };
        format!(
            "printf %s \"$LIBEI_SOCKET\" > {relay}; \
             {env}\"$1\" gamescope-splash{flag} & shift; {run}"
        )
    } else {
        format!("printf %s \"$LIBEI_SOCKET\" > {relay}; {run}")
    }
}

/// Shell that points a nested Steam's `XDG_RUNTIME_DIR` at `dir`: links to every entry of the
/// real one except `wayland-*`. Steam, and the flatpaks and pressure-vessel games it starts, see
/// no Wayland, as in SteamOS Game Mode, and nothing leaves the box's namespaces, so setuid
/// helpers such as an AppImage's `fusermount` still work.
///
/// flatpak mounts onto `.dbus-proxy`, so that one stays real. `.flatpak` and `app` exist first so
/// flatpak's instance records land where its portals read them. A `discord-ipc-N` link waits for
/// a Discord that starts later. If `dir` cannot be made, Steam keeps the real one.
pub(super) fn steam_runtime_dir_script(dir: &std::path::Path) -> String {
    let dir = shell_word(&dir.to_string_lossy());
    format!(
        "real=$XDG_RUNTIME_DIR; rt={dir}; rm -rf \"$rt\"; \
         if [ -d \"$real\" ] && mkdir -m 0700 \"$rt\"; then \
         mkdir -p \"$real/.flatpak\" \"$real/app\"; \
         for e in \"$real\"/* \"$real\"/.[!.]*; do n=${{e##*/}}; \
         case $n in wayland-*|.dbus-proxy|punktfunk-steam-*) continue;; esac; \
         if [ -e \"$e\" ] || [ -L \"$e\" ]; then ln -s \"$e\" \"$rt/$n\"; fi; done; \
         for i in 0 1 2 3 4 5 6 7 8 9; do l=\"$rt/discord-ipc-$i\"; \
         [ -e \"$l\" ] || [ -L \"$l\" ] || ln -s \"$real/discord-ipc-$i\" \"$l\"; done; \
         export XDG_RUNTIME_DIR=\"$rt\"; fi; "
    )
}

/// Quotes one POSIX shell word, including embedded apostrophes.
pub(super) fn shell_word(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(super) struct GamescopeProc {
    pub(super) child: Child,
    pub(super) log: std::path::PathBuf,
    /// The relay file THIS spawn's wrapper wrote — the global path, or the session's per-instance
    /// one when isolated — so teardown clears its own file and never a concurrent session's.
    pub(super) relay: std::path::PathBuf,
    /// The box's home when this spawn nests its Steam, so teardown asks that Steam to quit.
    pub(super) steam_home: Option<std::path::PathBuf>,
    /// That Steam's [`steam_runtime_dir`], removed at teardown.
    pub(super) steam_dir: Option<std::path::PathBuf>,
    /// Held while this spawn's Steam runs, so the desktop's Steam does not start beside it.
    pub(super) desktop_steam: Option<std::sync::Arc<DesktopSteamAway>>,
    pub(super) started: Instant,
}

/// A launch that fails ends within seconds; a game that ran this long logs nothing at teardown.
const EARLY_END: Duration = Duration::from_secs(60);

/// About twenty lines. The host log keeps the first 2048 bytes of an event, and the last lines
/// of a tail are the ones that matter, so the tail fits with room for the event's other fields.
const LOG_TAIL_BYTES: u64 = 1800;

/// A gamescope this host spawned, still live.
#[derive(Clone, Default)]
pub(super) struct LiveSpawn {
    pub(super) pid: u32,
    pub(super) log: std::path::PathBuf,
    /// Its Wayland socket's name.
    pub(super) seat: Option<String>,
    /// Held once the desktop's Steam quit for a launch into this display, as
    /// [`GamescopeProc::desktop_steam`].
    pub(super) desktop_steam: Option<std::sync::Arc<DesktopSteamAway>>,
    /// Gamescope was started around Steam, which can still be starting.
    nests_steam: bool,
    /// The launch that started Steam on this display after the spawn, by pid and start time. That
    /// Steam runs below this launch, not below gamescope.
    pub(super) steam_launch: Option<(u32, Option<u64>)>,
    /// That Steam's [`steam_runtime_dir`], removed at teardown.
    steam_dir: Option<std::path::PathBuf>,
}

impl LiveSpawn {
    /// The runtime dir of a Steam that starts on this display after the spawn.
    pub(super) fn late_steam_dir(&mut self) -> std::path::PathBuf {
        let next = || SPAWN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = self
            .steam_dir
            .get_or_insert_with(|| steam_runtime_dir(next()));
        dir.clone()
    }

    /// `launch` starts Steam on this display. A second launch, made before the first was recorded,
    /// hands over to the first one's Steam and exits, so the first stays recorded while it lives.
    pub(super) fn starts_steam(&mut self, launch: u32) {
        if !self.has_steam() {
            self.steam_launch = Some((launch, crate::proc::start_ticks(launch)));
        }
    }

    /// The pid of [`Self::steam_launch`], unless another process has it by now.
    fn late_steam(&self) -> Option<u32> {
        let (pid, started) = self.steam_launch?;
        (crate::proc::start_ticks(pid) == started).then_some(pid)
    }

    /// Whether Steam runs on this display, or is starting there.
    pub(super) fn has_steam(&self) -> bool {
        self.nests_steam || self.late_steam().is_some_and(crate::proc::pid_alive)
    }

    /// Does `pid` run inside this gamescope?
    fn holds(&self, pid: u32) -> bool {
        let mut roots = [Some(self.pid), self.late_steam()].into_iter().flatten();
        roots.any(|root| descends_from(pid, root))
    }
}

/// Every live spawn. An entry leaves with its [`GamescopeProc`], whose unreaped child keeps the
/// pid from being reused.
static LIVE_SPAWNS: std::sync::Mutex<Vec<LiveSpawn>> = std::sync::Mutex::new(Vec::new());

/// Run `f` on the live spawn whose socket is `seat`. `None` when no spawn has it. A gamescope that
/// exited stays listed until its drop, and a newer one can have its socket name.
pub(super) fn on_live_spawn<T>(seat: &str, f: impl FnOnce(&mut LiveSpawn) -> T) -> Option<T> {
    let mut spawns = LIVE_SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
    let mut on_seat = (spawns.iter_mut()).filter(|s| s.seat.as_deref() == Some(seat));
    on_seat.find(|s| crate::proc::pid_alive(s.pid)).map(f)
}

/// The gamescope this host spawned, still live, that `pid` runs inside.
pub(super) fn live_spawn_of(pid: u32) -> Option<u32> {
    let spawns = LIVE_SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
    spawns.iter().find(|s| s.holds(pid)).map(|s| s.pid)
}

/// Put the end of the log of the spawn `pid` into the host log, then what its processes do. The
/// file goes with the session. The processes are watched on a thread: the caller is the encode loop.
pub(crate) fn log_silent_spawn(pid: u32) {
    let spawns = LIVE_SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(spawn) = spawns.iter().find(|s| s.pid == pid) else {
        return;
    };
    tracing::info!(pid, tail = %log_tail(&spawn.log), "gamescope capture went silent");
    let watch = std::thread::Builder::new().name("gamescope-silent".into());
    let _ = watch.spawn(move || {
        let processes = tree_activity(pid);
        tracing::info!(pid, %processes, "processes under the silent gamescope");
    });
}

/// `name(pid) state cpu runs (busiest thread)` for `root` and every process under it, over one
/// second. The most CPU time used so far comes first, so the game and gamescope are in the part
/// the host log keeps.
///
/// A process that hangs has no runs, one that ended within the second reads `gone`. A gamescope
/// that works runs its `gamescope-xwm` thread at the display's rate, also on a still picture.
fn tree_activity(root: u32) -> String {
    // Not `own_pids`: a binary with file capabilities has a `/proc` entry that root owns.
    let mut before: Vec<_> = crate::proc::pids()
        .filter(|(pid, _)| descends_from(*pid, root))
        .filter_map(|(pid, _)| Some((pid, crate::proc::activity(pid)?.2)))
        .map(|(pid, used)| (pid, used, crate::proc::thread_switches(pid)))
        .collect();
    before.sort_by_key(|(_, used, _)| std::cmp::Reverse(*used));
    std::thread::sleep(Duration::from_secs(1));
    let after = before.iter().map(|(pid, used, threads)| {
        let Some((name, state, now)) = crate::proc::activity(*pid) else {
            return format!("({pid}) gone");
        };
        // Linux counts 100 ticks a second, so the ticks of one second are percent of one core.
        let cpu = now.saturating_sub(*used);
        let runs = crate::proc::thread_switches(*pid).into_iter();
        let runs = runs.map(|(tid, n, thread)| {
            let first = threads.iter().find(|(t, ..)| *t == tid).map_or(0, |t| t.1);
            (n.saturating_sub(first), thread)
        });
        let runs: Vec<_> = runs.collect();
        let total: u64 = runs.iter().map(|(n, _)| n).sum();
        let busiest = runs.iter().max().filter(|(n, _)| *n > 0);
        let busiest = busiest.map_or(String::new(), |(n, thread)| format!(" ({thread} {n})"));
        format!("{name}({pid}) {state} {cpu}% {total} runs{busiest}")
    });
    after.collect::<Vec<_>>().join(", ")
}

impl GamescopeProc {
    /// Keep this spawn findable by its pid and its `seat` until the drop.
    pub(super) fn list(&self, seat: Option<String>) {
        let mut spawns = LIVE_SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
        spawns.push(LiveSpawn {
            pid: self.child.id(),
            log: self.log.clone(),
            seat,
            nests_steam: self.steam_home.is_some(),
            ..LiveSpawn::default()
        });
    }
}

/// The end of `log`, cut at a line start unless its last line alone is longer. Empty when it
/// cannot be read.
fn log_tail(log: &std::path::Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(log) else {
        return String::new();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let from = len.saturating_sub(LOG_TAIL_BYTES);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(from)).is_err() || f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let text = text.trim_end();
    match text.split_once('\n') {
        Some((_, rest)) if from > 0 => rest.to_string(),
        _ => text.to_string(),
    }
}

/// What gamescope logs when the Vulkan loader has no driver it can load: `vkCreateInstance`
/// returned `VK_ERROR_INCOMPATIBLE_DRIVER`. Every spawn on that box ends the same way.
const NO_VULKAN_DRIVER: &str = "vkCreateInstance failed (VkResult: -9)";

/// The box's Vulkan loader has no driver it can load, so gamescope aborts as it starts.
#[derive(Debug)]
pub struct NoVulkanDriver;

impl std::fmt::Display for NoVulkanDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "no Vulkan driver loads on this box, so gamescope can't start — a partial system \
             update is the usual cause; update every package",
        )
    }
}

impl std::error::Error for NoVulkanDriver {}

impl NoVulkanDriver {
    /// The sentence the client shows.
    pub fn user_message(&self) -> &'static str {
        "The host's graphics driver doesn't load, so the host can't start this stream. A full \
         system update on the host usually fixes it."
    }

    /// Whether the spawn that wrote `log` ended for want of a driver.
    pub(super) fn ended(log: &std::path::Path) -> bool {
        log_tail(log).contains(NO_VULKAN_DRIVER)
    }
}

/// What gamescope logs when the driver refuses it a device: `vkCreateDevice` returned
/// `VK_ERROR_INITIALIZATION_FAILED`. NVIDIA answers so after a fault, until the GPU is reset.
const DEVICE_REFUSED: &str = "vkCreateDevice failed (VkResult: -3)";

/// The GPU lets no new program open it, so every gamescope exits as it starts.
#[derive(Debug)]
pub struct GpuNeedsReset;

impl std::fmt::Display for GpuNeedsReset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "the GPU refuses every new Vulkan device, so gamescope can't start — a driver fault \
             is the usual cause (NVIDIA logs an Xid in the kernel log); restart the box",
        )
    }
}

impl std::error::Error for GpuNeedsReset {}

impl GpuNeedsReset {
    /// The sentence the client shows.
    pub fn user_message(&self) -> &'static str {
        "The host's graphics card has stopped responding, so the host can't start this stream. \
         Restarting the host computer usually fixes it."
    }

    /// Whether the spawn that wrote `log` ended because the GPU refused it.
    pub(super) fn ended(log: &std::path::Path) -> bool {
        log_tail(log).contains(DEVICE_REFUSED)
    }
}

/// SIGKILL every process of this account at or below `root`, then wait up to a second for them.
fn kill_tree(root: u32) {
    use rustix::process::{kill_process, Pid, Signal};
    let pids = crate::proc::own_pids().map(|(pid, _)| pid);
    let tree: Vec<u32> = pids.filter(|pid| descends_from(*pid, root)).collect();
    for pid in tree.iter().filter_map(|pid| Pid::from_raw(*pid as i32)) {
        let _ = kill_process(pid, Signal::KILL);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while tree.iter().any(|pid| crate::proc::pid_alive(*pid)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Drop for GamescopeProc {
    fn drop(&mut self) {
        // A launch that died at once left its reason only in this log.
        if self.started.elapsed() < EARLY_END {
            tracing::warn!(
                exited = ?self.child.try_wait().ok().flatten(),
                tail = %log_tail(&self.log),
                "gamescope session ended within a minute of its spawn"
            );
        }
        let pid = self.child.id();
        let spawns = || LIVE_SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
        let listed = spawns().iter().find(|s| s.pid == pid).cloned();
        // One that never published its node is not listed.
        let mut listed = listed.unwrap_or(LiveSpawn {
            pid,
            ..LiveSpawn::default()
        });
        let home = self.steam_home.clone().or_else(|| {
            listed.steam_launch?;
            Some(std::env::var_os("HOME")?.into())
        });
        // A Steam that loses its compositor dies mid-write; ask it to quit first.
        if let Some(steam) = home.as_deref().and_then(home_steam_pid) {
            if listed.holds(steam) {
                shut_steam_down(steam, STEAM_STOP_WAIT);
            }
        }
        // A Steam started after the spawn is not gamescope's child, so gamescope's end does not stop
        // it. One without a `steam.pid` yet was not asked to quit above.
        if let Some(launch) = listed.late_steam() {
            kill_tree(launch);
        }
        spawns().retain(|s| s.pid != pid);
        let _ = self.child.kill();
        let _ = self.child.wait();
        drop((self.desktop_steam.take(), listed.desktop_steam.take()));
        // Clear the relayed EIS socket name so an injector can't reconnect to this now-dead
        // session's socket between sessions (the stale path is the "Connection refused").
        let _ = std::fs::remove_file(&self.relay);
        if let Err(error) = keep_log(&self.log, &ended_logs_dir()) {
            tracing::warn!(%error, "gamescope log not kept");
        }
        // Drop this spawn's per-instance log and mangoapp file so `$XDG_RUNTIME_DIR` doesn't
        // accumulate them.
        let _ = std::fs::remove_file(&self.log);
        let _ = std::fs::remove_file(mangoapp_file(&self.log));
        for dir in [&self.steam_dir, &listed.steam_dir].into_iter().flatten() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// The host binary a child may exec. After a package upgrade under a running host,
/// `current_exe` reads `… (deleted)`: that name does not exec, the wrapper's splash never
/// starts, and a gamescope with no painting client pushes no capture buffers. The path
/// without the suffix is the upgraded binary, which paints a splash as well as the old one.
fn exe_for_children(exe: std::path::PathBuf) -> std::path::PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(live) => std::path::PathBuf::from(live),
        None => exe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Steam that started on the display after the spawn does not run under gamescope. The display
    /// takes it along, children included, also before `steam.pid` names it, and also after a second
    /// launch.
    #[test]
    fn a_display_takes_a_late_steam_with_it() {
        let seat = "pf-test-late-steam";
        let spawned = |seat: &str, steam_home: Option<&str>| {
            let spawn = GamescopeProc {
                child: Command::new("sleep").arg("60").spawn().unwrap(),
                log: std::path::PathBuf::from("/nonexistent/log"),
                relay: std::path::PathBuf::from("/nonexistent/relay"),
                steam_home: steam_home.map(Into::into),
                steam_dir: None,
                desktop_steam: None,
                started: Instant::now(),
            };
            spawn.list(Some(seat.into()));
            spawn
        };
        // A gamescope started around Steam has it from the start, before `steam.pid` says so.
        let around_steam = spawned("pf-test-around-steam", Some("/nonexistent"));
        let has = |seat| on_live_spawn(seat, |spawn| spawn.has_steam());
        assert_eq!(has("pf-test-around-steam"), Some(true));
        drop(around_steam);
        let kept = spawned(seat, None);
        assert_eq!(has(seat), Some(false));
        let mut launch = Command::new("sh")
            .args(["-c", "sleep 60 & echo $!; wait"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let out = launch.stdout.take().unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut line).unwrap();
        let below: u32 = line.trim().parse().unwrap();
        let has_steam = |started: Option<u64>| {
            let steam_launch = Some((launch.id(), started));
            let spawn = LiveSpawn {
                steam_launch,
                ..LiveSpawn::default()
            };
            spawn.has_steam()
        };
        assert!(has_steam(crate::proc::start_ticks(launch.id())));
        assert!(!has_steam(Some(1)), "another process has the pid by now");
        let mut second = Command::new("sleep").arg("60").spawn().unwrap();
        for pid in [launch.id(), second.id()] {
            on_live_spawn(seat, |spawn| spawn.starts_steam(pid)).unwrap();
        }
        drop(kept);
        assert!(!crate::proc::pid_alive(launch.id()));
        assert!(!crate::proc::pid_alive(below));
        assert!(crate::proc::pid_alive(second.id()));
        launch.wait().unwrap();
        second.kill().unwrap();
        second.wait().unwrap();
    }

    /// Bazzite's Big Picture shortcut spawns as the Steam launch its script ends in, so the
    /// desktop's Steam is freed first. Any other command stays as written.
    #[test]
    fn bazzites_big_picture_spawns_as_a_steam_launch() {
        let app = resolved_spawn_app(Some("/usr/bin/bazzite-steam-bpm")).unwrap();
        assert_eq!(app, "steam -gamepadui steam://open/bigpicture");
        assert!(is_steam_launch(&app));
        for other in ["/usr/bin/bazzite-steam", "/usr/bin/bazzite-steam-bpm --x"] {
            assert_eq!(resolved_spawn_app(Some(other)).as_deref(), Some(other));
        }
    }

    #[test]
    fn only_the_last_ended_spawns_keep_their_logs() {
        let root = std::env::temp_dir().join(format!("pf-gs-logs-{}", std::process::id()));
        let kept = root.join("kept");
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..ENDED_LOGS + 2 {
            let log = root.join(format!("punktfunk-gamescope-{i}.log"));
            std::fs::write(&log, format!("spawn {i}")).unwrap();
            keep_log(&log, &kept).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let texts: Vec<_> = logs_in(&kept)
            .iter()
            .map(|log| std::fs::read_to_string(log).unwrap())
            .collect();
        assert_eq!(
            texts,
            ["spawn 2", "spawn 3", "spawn 4", "spawn 5", "spawn 6"]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Steam counts as in a spawned gamescope only below one that still lives: a Steam this host
    /// started on a desktop is its child too. The gamescope is a shell here, its Steam a script.
    #[test]
    fn only_a_steam_below_a_live_spawn_is_in_it() {
        let name = "only_a_steam_below_a_live_spawn_is_in_it";
        let (fake, path) = crate::fake::fake_tool(name, "steam", "read -r _\n");
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            std::fs::create_dir(home.join(".steam")).unwrap();
            let steam_is = |pid: u32| {
                std::fs::write(home.join(".steam/steam.pid"), pid.to_string()).unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                while home_steam_pid(&home) != Some(pid) {
                    assert!(Instant::now() < until, "no steam at {pid}");
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            let piped = std::process::Stdio::piped;
            let mut spawn = Command::new("sh")
                .args(["-c", "exec 3<&0; steam <&3 & echo $!; wait"])
                .stdin(piped())
                .stdout(piped())
                .spawn()
                .unwrap();
            let mut said = String::new();
            let out = spawn.stdout.take().unwrap();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut said).unwrap();
            let live = |on: bool| {
                let mut spawns = LIVE_SPAWNS.lock().unwrap();
                spawns.clear();
                spawns.extend(on.then(|| LiveSpawn {
                    pid: spawn.id(),
                    ..LiveSpawn::default()
                }));
            };
            live(true);
            assert!(!super::super::steam_in_spawned_gamescope(), "none runs");
            steam_is(said.trim().parse().unwrap());
            assert!(super::super::steam_in_spawned_gamescope());
            live(false);
            assert!(!super::super::steam_in_spawned_gamescope(), "no such spawn");

            let mut beside = Command::new("steam").stdin(piped()).spawn().unwrap();
            live(true);
            steam_is(beside.id());
            assert!(!super::super::steam_in_spawned_gamescope(), "on a desktop");
            drop((beside.stdin.take(), spawn.stdin.take()));
            beside.wait().unwrap();
            spawn.wait().unwrap();
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    #[test]
    fn the_session_gpu_pins_the_compositor_on_a_box_with_two() {
        use pf_gpu::session::{GpuWhy, SessionGpu};
        let at = |why| SessionGpu {
            info: pf_gpu::GpuInfo {
                id: String::new(),
                name: String::new(),
                vendor_id: pf_gpu::VENDOR_INTEL,
                device_id: 0xe20b,
                occurrence: 0,
                vram_bytes: 0,
                handle: Default::default(),
            },
            why,
        };
        for why in [GpuWhy::Named, GpuWhy::Compositor, GpuWhy::BootVga] {
            assert_eq!(
                device_args(Some(&at(why))),
                ["--prefer-vk-device", "8086:e20b"]
            );
            assert!(managed_flags(Some(&at(why)), false, 60, None)
                .ends_with(&["--prefer-vk-device".to_string(), "8086:e20b".to_string()]));
            assert_eq!(
                adapter_setenv(Some(&at(why))).as_deref(),
                Some("--setenv=VULKAN_ADAPTER=8086:e20b")
            );
        }
        assert!(device_args(Some(&at(GpuWhy::Only))).is_empty());
        assert!(device_args(None).is_empty());
        assert_eq!(adapter_setenv(Some(&at(GpuWhy::Only))), None);
    }

    /// After an in-place upgrade the running host's exe link reads `… (deleted)`; the
    /// wrapper must still find a splash binary to exec.
    #[test]
    fn the_splash_exe_survives_an_upgrade_under_the_running_host() {
        let gone = std::path::PathBuf::from("/usr/bin/punktfunk-host (deleted)");
        assert_eq!(
            exe_for_children(gone),
            std::path::PathBuf::from("/usr/bin/punktfunk-host")
        );
        let live = std::path::PathBuf::from("/usr/bin/punktfunk-host");
        assert_eq!(exe_for_children(live.clone()), live);
    }

    /// Both HDR spawn flags are required: `--hdr-enabled` alone does nothing on the headless
    /// backend, whose connector hardcodes `SupportsHDR() == false`. Their absence is
    /// indistinguishable from a capture negotiation failure.
    #[test]
    fn hdr_spawn_flags_are_both_present_and_absent_for_sdr() {
        assert!(
            hdr_args(false).is_empty(),
            "an SDR spawn takes no HDR flags"
        );
        let args = hdr_args(true);
        assert!(args.iter().any(|a| a == "--hdr-enabled"));
        assert!(
            args.iter().any(|a| a == "--hdr-debug-force-support"),
            "without the force flag the headless connector reports no HDR support, so the WSI \
             layer advertises no HDR surfaces and games render SDR"
        );
    }

    /// A gamescope below the flag's level refuses it and does not start, so the size goes only
    /// to one that takes it. A screen that states no size, or half of one, adds nothing.
    #[test]
    fn the_screen_size_goes_only_to_a_gamescope_that_takes_it() {
        assert_eq!(
            size_args(Some((598, 336)), true),
            ["--output-size-mm", "598x336"]
        );
        assert!(size_args(Some((598, 336)), false).is_empty());
        assert!(size_args(None, true).is_empty());
        assert!(size_args(Some((598, 0)), true).is_empty());
    }

    /// The rate set rides into both managed sessions inside an unquoted `${PF_HDR_ARGS}`, which the
    /// shim's shell word-splits. Whitespace would split one flag into two argv entries and gamescope
    /// would reject the launch. The session rate must also survive: it is the rate the session runs at.
    #[test]
    fn the_refresh_rate_list_is_word_split_safe_and_keeps_the_session_rate() {
        let list = refresh_rate_list(240, &[60, 120]);
        assert_eq!(list, "60,120,240", "sorted, deduped, session rate appended");
        assert!(
            !list.contains(char::is_whitespace),
            "an unquoted ${{PF_HDR_ARGS}} word-splits on whitespace"
        );
        assert_eq!(
            refresh_rate_list(60, &[60]),
            "60",
            "a configured set that already holds the session rate gains no duplicate"
        );
        assert_eq!(
            refresh_rate_list(90, &[]),
            "90",
            "unset, we advertise exactly the rate the client asked for"
        );
    }

    /// The ends of real logs: a Vulkan loader with no driver, then a GPU that refuses devices.
    #[test]
    fn a_spawn_vulkan_refused_is_named() {
        let path = std::env::temp_dir().join(format!("pf-gs-novk-{}.log", std::process::id()));
        std::fs::write(
            &path,
            "[punktfunk-gamescope] [\x1b[0;31mError\x1b[0m] \x1b[0;37mvulkan:\x1b[0m \
             vkCreateInstance failed (VkResult: -9)\n\
             punktfunk-gamescope: ../src/rendervulkan.cpp:372: bool CVulkanDevice::BInit(\
             VkInstance, VkSurfaceKHR): Assertion `instance' failed.\n",
        )
        .unwrap();
        assert!(NoVulkanDriver::ended(&path));
        assert!(!GpuNeedsReset::ended(&path));
        std::fs::write(&path, "vulkan: vkCreateDevice failed (VkResult: -3)\n").unwrap();
        assert!(!NoVulkanDriver::ended(&path));
        assert!(GpuNeedsReset::ended(&path));
        std::fs::remove_file(&path).unwrap();
        assert!(!NoVulkanDriver::ended(&path));
    }

    #[test]
    fn log_tail_keeps_the_end_from_a_line_start() {
        let path = std::env::temp_dir().join(format!("pf-gs-tail-{}.log", std::process::id()));
        std::fs::write(&path, "first\nlast words\n").unwrap();
        assert_eq!(log_tail(&path), "first\nlast words");
        let long: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&path, &long).unwrap();
        let tail = log_tail(&path);
        assert!(
            tail.starts_with("line ") && tail.ends_with("line 1999"),
            "{tail}"
        );
        assert!(tail.len() as u64 <= LOG_TAIL_BYTES);
        std::fs::write(&path, "x".repeat(3000) + "\n").unwrap();
        assert!(!log_tail(&path).is_empty(), "one long last line");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(log_tail(&path), "");
    }

    /// A process that works shows its CPU, its runs and its thread, and comes before one that
    /// only waits.
    #[test]
    fn a_tree_tells_a_busy_process_from_a_waiting_one() {
        let mut pipe = std::process::Command::new("sh")
            .args(["-c", "yes | timeout 4 cat > /dev/null; :"])
            .spawn()
            .unwrap();
        let root = pipe.id();
        let works = |(pid, _)| {
            crate::proc::activity(pid).is_some_and(|(name, _, used)| name == "cat" && used > 5)
                && descends_from(pid, root)
        };
        while !crate::proc::pids().any(works) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let seen = tree_activity(root);
        let seen: Vec<&str> = seen.split(", ").collect();
        assert_eq!(seen.len(), 4, "{seen:?}");
        assert!(
            seen.contains(&&*format!("sh({root}) S 0% 0 runs")),
            "{seen:?}"
        );
        for busy in &seen[..2] {
            let name = &busy[..busy.find('(').unwrap()];
            assert!(["yes", "cat"].contains(&name), "{seen:?}");
            assert!(busy.contains(&format!(" runs ({name} ")), "{seen:?}");
            assert!(!busy.contains(" 0% "), "{seen:?}");
        }
        pipe.wait().unwrap();
    }

    /// Past the cap the log is emptied under the writer's handle, and the writer's next line
    /// starts the file: append mode leaves no hole at its old offset. Under it, nothing moves.
    #[test]
    fn the_log_is_emptied_past_its_cap_and_keeps_its_writer() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("pf-gs-cap-{}.log", std::process::id()));
        let mut writer = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        writer.write_all(b"under the cap\n").unwrap();
        cap_log(&path);
        assert_eq!(std::fs::read(&path).unwrap(), b"under the cap\n");
        writer.write_all(&vec![b'x'; LOG_CAP as usize]).unwrap();
        cap_log(&path);
        writer.write_all(b"last words\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"last words\n");
        std::fs::remove_file(&path).unwrap();
    }

    /// An options list with a space is one assignment, as `PF_HDR_ARGS` is: unquoted, systemd
    /// keeps `ctrl:nocaps,` and drops `compose:ralt`.
    #[test]
    fn an_xkb_options_list_with_a_space_stays_one_assignment() {
        let pairs = [
            ("XKB_DEFAULT_LAYOUT", "de".to_string()),
            (
                "XKB_DEFAULT_OPTIONS",
                "ctrl:nocaps, compose:ralt".to_string(),
            ),
        ];
        assert_eq!(
            environment_lines(&pairs),
            "Environment=\"XKB_DEFAULT_LAYOUT=de\"\n\
             Environment=\"XKB_DEFAULT_OPTIONS=ctrl:nocaps, compose:ralt\"\n"
        );
        assert_eq!(environment_lines(&[]), "");
    }

    /// mangoapp starts hidden on the box's config, except where Steam or the box decides.
    #[test]
    fn mangoapp_starts_hidden_unless_steam_or_the_box_decides() {
        assert_eq!(mangoapp_config(true, false, None), Some(MANGOAPP_HIDDEN));
        assert_eq!(
            mangoapp_config(true, false, Some("")),
            Some(MANGOAPP_HIDDEN)
        );
        assert_eq!(mangoapp_config(true, true, None), None);
        assert_eq!(mangoapp_config(true, false, Some("fps_only")), None);
        assert_eq!(mangoapp_config(false, false, None), None);
    }

    /// A Steam spawn's mangoapp starts hidden from its own file, unless the box names one.
    #[test]
    fn steam_mangoapp_reads_a_hidden_file_unless_the_box_names_one() {
        assert!(mangoapp_file_wanted(true, true, None));
        assert!(mangoapp_file_wanted(true, true, Some("")));
        assert!(!mangoapp_file_wanted(
            true,
            true,
            Some("/etc/mangohud.conf")
        ));
        assert!(!mangoapp_file_wanted(true, false, None));
        assert!(!mangoapp_file_wanted(false, true, None));
        let log = std::path::Path::new("/run/user/1000/punktfunk-gamescope-7.log");
        assert_eq!(
            mangoapp_file(log),
            std::path::Path::new("/run/user/1000/punktfunk-gamescope-7.mangohud.conf")
        );
    }

    /// A Proton game reads the hidden file too, beside the paths the box already shares.
    #[test]
    fn the_hidden_file_is_shared_with_the_runtime_container() {
        let file = std::path::Path::new("/run/user/1000/punktfunk-gamescope-7.mangohud.conf");
        assert_eq!(container_shares(None, file), file.as_os_str());
        assert_eq!(container_shares(Some(""), file), file.as_os_str());
        assert_eq!(
            container_shares(Some("/etc/vkBasalt.conf"), file),
            "/etc/vkBasalt.conf:/run/user/1000/punktfunk-gamescope-7.mangohud.conf"
        );
    }

    #[test]
    fn nested_wrapper_script_shapes() {
        let relay = std::path::Path::new("/run/user/1000/pf-ei");
        // Plain: relay + shell command, no splash machinery.
        let plain = nested_wrapper_script(relay, None, &[], None);
        assert!(plain.contains("/run/user/1000/pf-ei"));
        assert!(plain.ends_with("exec sh -c \"$1\""));
        assert!(!plain.contains("gamescope-splash"));
        // Splash shifts its executable, leaving the command in `$1`.
        let splash = nested_wrapper_script(relay, Some(true), &[], None);
        assert!(splash.contains("\"$1\" gamescope-splash &"));
        assert!(splash.contains("shift; exec sh -c \"$1\""));
        // Without `--steam`, a list the splash seeds would hide menus that name no parent window.
        let no_steam = nested_wrapper_script(relay, Some(false), &[], None);
        assert!(no_steam.contains("\"$1\" gamescope-splash --no-app-list & shift; "));
        let wsi = nested_wrapper_script(
            relay,
            None,
            &[("PUNKTFUNK_GAMESCOPE_WSI", "1".to_string())],
            None,
        );
        assert!(wsi.contains("exec env 'PUNKTFUNK_GAMESCOPE_WSI=1' sh -c \"$1\""));
        assert_eq!(shell_word("a b'c;$HOME"), "'a b'\"'\"'c;$HOME'");

        let env = [("GDK_BACKEND", "x11".to_string())];
        assert_eq!(
            nested_wrapper_script(relay, Some(true), &env, None),
            "printf %s \"$LIBEI_SOCKET\" > '/run/user/1000/pf-ei'; \
             env 'GDK_BACKEND=x11' \"$1\" gamescope-splash & \
             shift; exec env 'GDK_BACKEND=x11' sh -c \"$1\""
        );
        // Steam's runtime dir is the launch's alone: the splash starts before it is exported.
        let steam = nested_wrapper_script(
            relay,
            Some(true),
            &env,
            Some(std::path::Path::new("/run/user/1000/punktfunk-steam-7")),
        );
        let (session, launch) = steam.split_once("shift; ").unwrap();
        assert!(session.ends_with("env 'GDK_BACKEND=x11' \"$1\" gamescope-splash & "));
        assert!(
            launch.starts_with("real=$XDG_RUNTIME_DIR; rt='/run/user/1000/punktfunk-steam-7'; ")
        );
        assert!(launch.ends_with(
            "export XDG_RUNTIME_DIR=\"$rt\"; fi; exec env 'GDK_BACKEND=x11' sh -c \"$1\""
        ));

        let out = std::process::Command::new("sh")
            .args([
                "-c",
                &nested_wrapper_script(std::path::Path::new("/dev/null"), None, &[], None),
                "sh",
            ])
            .arg("printf '%s' 'quoted command stays whole'")
            .env("LIBEI_SOCKET", "test")
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"quoted command stays whole");
    }

    /// The nested Steam's runtime dir, built by the real wrapper over a stand-in runtime dir.
    #[test]
    fn steam_runtime_dir_hides_wayland_and_links_the_rest() {
        let real = std::env::temp_dir().join(format!("pf-steam-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&real);
        for d in ["pulse", ".dbus-proxy", "punktfunk-steam-1"] {
            std::fs::create_dir_all(real.join(d)).unwrap();
        }
        for f in [
            "wayland-0",
            "wayland-0.lock",
            "pipewire-0",
            "bus",
            ".hidden",
            "gamescope-0",
        ] {
            std::fs::write(real.join(f), "").unwrap();
        }
        let dir = real.join("punktfunk-steam-2");
        let run = |runtime: &std::path::Path| {
            let script =
                nested_wrapper_script(std::path::Path::new("/dev/null"), None, &[], Some(&dir));
            std::process::Command::new("sh")
                .args(["-c", &script, "sh"])
                .arg("printf '%s\\n' \"$XDG_RUNTIME_DIR\"; ls -A \"$XDG_RUNTIME_DIR\" || true")
                .env("LIBEI_SOCKET", "test")
                .env("XDG_RUNTIME_DIR", runtime)
                .output()
                .unwrap()
        };
        let out = run(&real);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some(dir.to_str().unwrap()));
        let names: std::collections::BTreeSet<&str> = lines.collect();
        for kept in [
            "pulse",
            "pipewire-0",
            "bus",
            ".hidden",
            "gamescope-0",
            ".flatpak",
            "app",
        ] {
            assert!(names.contains(kept), "{kept} missing from {names:?}");
            let target = std::fs::read_link(dir.join(kept)).unwrap();
            assert_eq!(target, real.join(kept));
        }
        for hidden in [
            "wayland-0",
            "wayland-0.lock",
            ".dbus-proxy",
            "punktfunk-steam-1",
        ] {
            assert!(!names.contains(hidden), "{hidden} leaked into {names:?}");
        }
        // Waits for Discord: dangling until it creates its socket in the real dir.
        assert_eq!(
            std::fs::read_link(dir.join("discord-ipc-0")).unwrap(),
            real.join("discord-ipc-0")
        );
        assert!(real.join(".flatpak").is_dir() && real.join("app").is_dir());

        // A runtime dir that is not there leaves Steam's alone and still runs the launch.
        let gone = real.join("missing");
        let out = run(&gone);
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).starts_with(gone.to_str().unwrap()));
        std::fs::remove_dir_all(&real).unwrap();
    }

    #[test]
    fn game_hz_is_the_session_rate_until_the_limiter_is_set() {
        // The env is process-wide and `config()` is parsed once, so this asserts the default
        // (nothing set): every host must keep handing gamescope the client's own rate. `game_fps`'s
        // own unit test in pf-host-config covers the capping arithmetic without needing the env.
        if pf_host_config::config().max_fps.is_none() {
            for hz in [30, 60, 120, 144, 240] {
                assert_eq!(game_hz(hz), hz);
            }
        }
        // Never zero, whatever the inputs: gamescope would reject `-r 0`.
        assert!(game_hz(0) >= 1);
    }
}
