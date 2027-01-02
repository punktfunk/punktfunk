//! `punktfunk-session` — the Vulkan session binary: the power-user / gamescope stream client.
//!
//! One stream session per invocation: `--connect host[:port]` (+ `--fp HEX`,
//! `--launch id`, `--as profile`, `--as-name "its name"`, `--fullscreen`), exits when the session
//! ends. Reads the same identity / known-hosts / settings stores as the desktop shell on each
//! OS — the GTK client (`punktfunk-client`) on Linux, the WinUI client on Windows — so pairing
//! on either side makes the other connect silently. `--pair - --connect host` runs the ceremony
//! here, with no window and no toolkit, for machines that have only a shell.
//! `--controller --connect host` opens no window either: this device's controllers play on
//! the host and no picture is streamed back. `--sound` plays the host's sound here too.
//!
//! Stdout is the machine interface (the shell↔session contract): one JSON message a line,
//! each `{"name":{…}}`. `hello` comes first, `ready` after the first presented frame (or once
//! the host took the controllers), `stats` once a second, one `error` or `ended` on the way
//! out. Logs go to stderr. Exit codes:
//! 0 clean end, 2 connect failed, 3 trust rejected / pairing required, 4 presenter init failed.
//! `--unlock-stdin` reads one profile unlock frame from stdin before the dial, then EOF, or
//! with `--ctl-stdin` its commands.
//! `--ctl-stdin` reads commands from stdin for the session's whole life
//! (`pf_client_core::session_control`), and stdin closing ends the session.
// `deny`, not `forbid`: edition 2024 makes this bin's startup env writes unsafe, and they
// sit under localized `#[allow(unsafe_code)]` with SAFETY comments. `forbid` cannot be
// overridden there and refuses the file. Do not name the env APIs here — the unsafe-hygiene
// gate counts mentions against this file's baseline.
#![deny(unsafe_code)]

#[cfg(all(any(target_os = "linux", windows), feature = "ui"))]
mod console;
#[cfg(all(any(target_os = "linux", windows), feature = "ui"))]
mod pairing;
#[cfg(any(target_os = "linux", windows))]
mod version;

/// The session control socket: a line-per-connection unix socket other same-user
/// processes use to poke the RUNNING stream — two verbs, `guide` and `qam`, which press
/// the HOST's system buttons (the Decky panel's "Steam menu on host" and "Quick access on
/// host" buttons; see `GamepadService::tap_guide`). Plain text, no JSON: `<verb>\n` in,
/// `ok\n` / `err\n` back.
///
/// The path is `$XDG_RUNTIME_DIR/punktfunk-session-ctl.sock` — inside the flatpak app
/// runtime dir (`…/app/$FLATPAK_ID/`) when sandboxed, the ONE runtime path a flatpak and
/// the host see identically, which is what lets the Decky backend (outside the sandbox)
/// reach a flatpak-run session.
#[cfg(all(unix, any(target_os = "linux", windows)))]
mod ctl_socket {
    use pf_client_core::gamepad::GamepadService;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    fn path() -> Option<PathBuf> {
        let mut p = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
        if let Ok(id) = std::env::var("FLATPAK_ID") {
            p.push("app");
            p.push(id);
        }
        Some(p.join("punktfunk-session-ctl.sock"))
    }

    /// Bind + serve on a background thread, once per process (later calls no-op). Any
    /// failure just logs at debug — the socket is a convenience surface, never worth
    /// failing a stream over.
    pub(crate) fn spawn(gamepad: GamepadService) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(move || {
            let Some(path) = path() else { return };
            // Bind FIRST. Unlinking on sight would hand the socket to whichever session starts
            // last and leave the running one holding an unreachable inode, so the Decky
            // panel's guide/qam would reach only the newest stream.
            let listener = match UnixListener::bind(&path) {
                Ok(l) => l,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                    // Held, or left behind by a session that died? A live socket accepts;
                    // only a stale one is ours to replace.
                    if UnixStream::connect(&path).is_ok() {
                        tracing::debug!(path = %path.display(), "session ctl socket held by another session");
                        return;
                    }
                    let _ = std::fs::remove_file(&path);
                    match UnixListener::bind(&path) {
                        Ok(l) => l,
                        Err(e) => {
                            tracing::debug!(error = %e, path = %path.display(), "session ctl socket unavailable");
                            return;
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!(error = %e, path = %path.display(), "session ctl socket unavailable");
                    return;
                }
            };
            let spawned = std::thread::Builder::new()
                .name("pf-session-ctl".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        // A peer that connects and says nothing must not hold the one thread
                        // that serves this socket.
                        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                        let mut line = String::new();
                        if BufReader::new(&s).read_line(&mut line).is_err() {
                            continue;
                        }
                        let ok = match line.trim() {
                            "guide" => {
                                gamepad.tap_guide();
                                true
                            }
                            "qam" => {
                                gamepad.tap_qam();
                                true
                            }
                            _ => false,
                        };
                        let _ = s.write_all(if ok { b"ok\n" } else { b"err\n" });
                    }
                });
            if let Err(e) = spawned {
                tracing::debug!(error = %e, "spawning the session ctl thread");
            }
        });
    }
}

#[cfg(any(target_os = "linux", windows, test))]
fn resolve_hdr_enabled(
    setting: bool,
    output_hdr: bool,
    presentable: impl FnOnce() -> bool,
) -> bool {
    setting && output_hdr && presentable()
}

/// `LD_PRELOAD` without Steam's overlay library, or `None` when it names none. The loader
/// splits the list on colons and spaces.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn preload_without_steam_overlay(preload: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    let entries: Vec<&[u8]> = preload
        .as_bytes()
        .split(|b| matches!(b, b':' | b' '))
        .filter(|entry| !entry.is_empty())
        .collect();
    let kept: Vec<&[u8]> = entries
        .iter()
        .copied()
        .filter(|entry| {
            std::path::Path::new(OsStr::from_bytes(entry)).file_name()
                != Some(OsStr::new("gameoverlayrenderer.so"))
        })
        .collect();
    (kept.len() < entries.len()).then(|| OsString::from_vec(kept.join(&b':')))
}

#[cfg(any(target_os = "linux", windows))]
mod session_main {
    use pf_client_core::connect::HostTarget;
    use pf_client_core::gamepad::GamepadService;
    use pf_client_core::orchestrate::{self, emit, exit, ResolvedSpec, SessionLine};
    use pf_client_core::session::{Dial, Join, Probes, SessionParams};
    use pf_client_core::session_control;
    use pf_client_core::sides::SideId;
    use pf_client_core::trust;
    use punktfunk_core::client::Joined;
    use punktfunk_core::config::{GamepadPref, Mode};
    use punktfunk_core::error::InviteError;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// The value of `flag` in argv: `--flag=value`, or the element after `--flag` unless that
    /// is another flag. The first element naming the flag decides, either way.
    pub(crate) fn arg_value(flag: &str) -> Option<String> {
        arg_value_in(std::env::args(), flag)
    }

    /// [`arg_value`] over `args`, so the rule is testable without the process argv.
    pub(crate) fn arg_value_in(
        args: impl IntoIterator<Item = String>,
        flag: &str,
    ) -> Option<String> {
        let mut args = args.into_iter();
        while let Some(a) = args.next() {
            if a == flag {
                return args.next().filter(|v| !v.starts_with("--"));
            }
            if let Some(v) = a.strip_prefix(flag).and_then(|r| r.strip_prefix('=')) {
                return Some(v.to_string());
            }
        }
        None
    }

    pub(crate) fn arg_flag(flag: &str) -> bool {
        std::env::args().any(|a| a == flag)
    }

    /// The stats-overlay tier a session starts on: the resolved setting, except that
    /// `--stats` (tooling/debug runs) forces the overlay VISIBLE without demoting an
    /// explicitly chosen richer tier.
    ///
    /// One helper because three callers need the identical rule — both run modes' presenter
    /// options and the per-launch [`session_params`] — and a fourth reading of it would be
    /// the bug this is here to prevent.
    pub(crate) fn stats_tier(settings: &trust::Settings) -> trust::StatsVerbosity {
        stats_tier_with(settings.stats_verbosity(), arg_flag("--stats"))
    }

    /// [`stats_tier`]'s rule, with argv lifted out so it is testable.
    pub(crate) fn stats_tier_with(
        chosen: trust::StatsVerbosity,
        stats_flag: bool,
    ) -> trust::StatsVerbosity {
        match chosen {
            trust::StatsVerbosity::Off if stats_flag => trust::StatsVerbosity::Normal,
            v => v,
        }
    }

    /// Running under Gaming Mode (a Deck, or any gamescope session): the environment
    /// where the local Steam UI owns the physical Steam/QAM buttons — the system-button
    /// "auto" policy keys off this. Gaming Mode means gamescope is really there, which is
    /// not what the bare env vars say — see [`pf_client_core::gamescope`].
    pub(crate) fn gaming_mode() -> bool {
        pf_client_core::gamescope::under_gamescope()
    }

    /// The shortcuts these settings stream with, as a blob: the player's, or this desktop's
    /// defaults, where the old *Hold Select for guide* value decides the Hold Select row.
    pub(crate) fn shortcuts_blob(settings: &trust::Settings) -> String {
        use pf_client_core::shortcuts::{resolve, Client};
        let legacy = settings.guide_gesture.as_str();
        resolve(&settings.shortcuts, Client::Desktop, gaming_mode(), legacy).to_json()
    }

    /// Run fullscreen: `--fullscreen`, or the Deck/gamescope env as a fallback so a
    /// manual launch under Gaming Mode does the right thing too. (Gated with the `ui`
    /// feature like `mod console`, its one caller.)
    #[cfg(feature = "ui")]
    pub(crate) fn fullscreen_mode() -> bool {
        arg_flag("--fullscreen") || gaming_mode()
    }

    /// `--window-pos X,Y` → the window's top-left in desktop coordinates (a spawning
    /// shell passes its own position so the session opens on the same monitor); absent or
    /// unparsable = centered on the primary display.
    pub(crate) fn window_pos() -> Option<(i32, i32)> {
        let v = arg_value("--window-pos")?;
        let (x, y) = v.split_once(',')?;
        Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
    }

    /// `--pair - --connect host[:port]` — the SPAKE2 PIN ceremony with no window, no GTK
    /// and no console UI, so a machine that has only SSH can be enrolled: an embedded/kiosk
    /// client, a headless box, an image being provisioned. Writes the verified host into the
    /// same known-hosts store `--connect` reads, so pairing here is exactly what makes the
    /// later stream connect silently.
    ///
    /// Prints the same `paired {addr}:{port} fp=…` line as `punktfunk pair`; provisioning
    /// scripts read it. Present in the `--no-default-features` build too: enrolment must not
    /// be the reason an embedded image has to pull in Skia.
    fn headless_pair(pin: &str) -> u8 {
        let Some(target) = arg_value("--connect") else {
            eprintln!("--pair requires --connect host[:port]");
            return exit::CONNECT_FAILED;
        };
        let (addr, port) = parse_host_port(&target);
        // The label the HOST files this client under. A headless box has nobody to ask, so
        // the hostname is the only name that will mean anything in the paired-devices list.
        let name = arg_value("--name").unwrap_or_else(trust::device_name);

        let identity = match trust::load_or_create_identity() {
            Ok(i) => i,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return exit::CONNECT_FAILED;
            }
        };
        let label = arg_value("--host-label").unwrap_or_else(|| addr.clone());
        let host = pf_client_core::connect::HostTarget::typed(label, addr.clone(), port);
        match trust::pair_and_save(&[host], &identity, pin, &name) {
            Ok(paired) => {
                if let Err(e) = paired.saved {
                    eprintln!("couldn't save the host: {e:#}");
                }
                println!("paired {addr}:{port} fp={}", paired.fp_hex);
                0
            }
            Err(e) => {
                eprintln!("{}", trust::pair_error_message(&e));
                exit::TRUST_REJECTED
            }
        }
    }

    /// `host[:port]`, port defaulting to the native 9777. Shared parser: a plain
    /// `rsplit_once(':')` reads the bare IPv6 `::1` as host `:` port `1`, which then both
    /// dials the wrong address and misses the saved record keyed by the right one.
    pub(crate) fn parse_host_port(target: &str) -> (String, u16) {
        pf_client_core::deeplink::parse_addr_port(target).unwrap_or_else(|| {
            eprintln!("unparsable port in '{target}', using default 9777");
            (target.to_string(), pf_client_core::deeplink::DEFAULT_PORT)
        })
    }

    /// The stream window's title: the host, the profile's name, so two windows of one host
    /// differ, and the launched title's id.
    fn window_title(host: &str, profile: Option<&str>, launch: Option<&str>) -> String {
        let parts = [Some("Punktfunk"), Some(host), profile, launch];
        parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }

    /// Whether this process may prompt on a terminal for a profile unlock: never when secrets or
    /// control commands already own stdin (`--unlock-stdin` / `--ctl-stdin`).
    fn prompt_allowed(unlock_stdin: bool, controlled: bool, tty: bool) -> bool {
        !unlock_stdin && !controlled && tty
    }

    /// Outcome of looking up `--as` against the host's profile list.
    struct LookedUpProfile {
        id: String,
        display_name: String,
        unlock: Option<pf_client_core::profiles::UnlockNeed>,
    }

    /// Resolves `--as` to a profile id and, when `will_prompt` is true, its display name and
    /// unlock requirement from the host's profile list (see
    /// [`pf_client_core::unlock_prompt::needs_lookup`]). A name can't be dialed without its id,
    /// so it gets the full `fetch_enumerate` timeout, which reaches the HTTPS fallback. A minted
    /// id only asks for its unlock, within [`pf_client_core::profiles::ASK_BUDGET`].
    fn as_profile(
        addr: &str,
        port: u16,
        host: Option<&trust::KnownHost>,
        identity: &(String, String),
        pin: [u8; 32],
        wanted: String,
        will_prompt: bool,
    ) -> LookedUpProfile {
        as_profile_with(
            addr,
            port,
            host,
            wanted,
            will_prompt,
            |addr, mgmt, stream_port| {
                pf_client_core::profiles::fetch_within(
                    addr,
                    mgmt,
                    stream_port,
                    identity,
                    Some(pin),
                    pf_client_core::profiles::ASK_BUDGET,
                )
                .flatten()
            },
            |addr, mgmt, stream_port| {
                pf_client_core::profiles::fetch_enumerate(
                    addr,
                    mgmt,
                    stream_port,
                    identity,
                    Some(pin),
                )
                .ok()
                .flatten()
            },
        )
    }

    fn as_profile_with(
        addr: &str,
        port: u16,
        host: Option<&trust::KnownHost>,
        wanted: String,
        will_prompt: bool,
        fetch_bounded: impl FnOnce(
            &str,
            u16,
            u16,
        ) -> Option<Vec<pf_client_core::profiles::ListedProfile>>,
        fetch_full: impl FnOnce(&str, u16, u16) -> Option<Vec<pf_client_core::profiles::ListedProfile>>,
    ) -> LookedUpProfile {
        if addr.is_empty() || !pf_client_core::unlock_prompt::needs_lookup(&wanted, will_prompt) {
            return LookedUpProfile {
                display_name: wanted.clone(),
                id: wanted,
                unlock: None,
            };
        }
        let mgmt = host.map_or(pf_client_core::library::DEFAULT_MGMT_PORT, |h| {
            h.effective_mgmt_port()
        });
        let stream_port = host.map_or(port, |h| h.port);
        let listed = match pf_client_core::unlock_prompt::is_minted_id(&wanted) {
            true => fetch_bounded(addr, mgmt, stream_port),
            false => fetch_full(addr, mgmt, stream_port),
        };
        match listed.and_then(|rows| pf_client_core::profiles::find(&rows, &wanted).cloned()) {
            Some(p) => LookedUpProfile {
                id: p.id,
                display_name: p.display_name,
                unlock: Some(p.unlock),
            },
            None => LookedUpProfile {
                display_name: wanted.clone(),
                id: wanted,
                unlock: None,
            },
        }
    }

    /// Resolves `--as` and prompts for a terminal unlock when needed and no unlock arrived over
    /// `--unlock-stdin`. Returns `Err(0)` on cancel (ending without a stdout line, like a closed
    /// window) and `Err(exit::CONNECT_FAILED)` when three invalid entries are exhausted.
    fn resolve_as_unlock(
        wanted: Option<String>,
        existing: Option<punktfunk_core::quic::v2::msg::ProfileUnlock>,
        will_prompt: bool,
        lookup: impl FnOnce(String, bool) -> LookedUpProfile,
        ask: impl FnOnce(
            pf_client_core::profiles::UnlockNeed,
            &str,
        ) -> pf_client_core::unlock_prompt::PromptOutcome,
    ) -> Result<
        (
            Option<String>,
            Option<punktfunk_core::quic::v2::msg::ProfileUnlock>,
        ),
        u8,
    > {
        let looked = wanted.map(|w| lookup(w, will_prompt));
        let profile = looked.as_ref().map(|p| p.id.clone());
        let unlock = match existing {
            Some(u) => Some(u),
            None => match looked.as_ref().and_then(|p| {
                p.unlock
                    .filter(|n| pf_client_core::unlock_prompt::asks(*n))
                    .map(|n| (n, p.display_name.as_str()))
            }) {
                Some((n, name)) if will_prompt => match ask(n, name) {
                    pf_client_core::unlock_prompt::PromptOutcome::Unlocked(u) => Some(u),
                    pf_client_core::unlock_prompt::PromptOutcome::Cancelled => return Err(0),
                    pf_client_core::unlock_prompt::PromptOutcome::Exhausted => {
                        return Err(exit::CONNECT_FAILED)
                    }
                    pf_client_core::unlock_prompt::PromptOutcome::NoTerminal => None,
                },
                _ => None,
            },
        };
        Ok((profile, unlock))
    }

    /// `--preset <id|name>` — the preset this one session runs with, overriding the host's own
    /// binding for this launch only (never rebinding it): the shells' "Connect with ▸ X" and a
    /// `punktfunk://…&preset=` link both land here. Absent = honor the host's binding;
    /// `--preset ""`, `--preset=` or a bare `--preset` forces the global defaults, which is how
    /// "Connect with ▸ Default settings" reaches a bound host. `--profile` is the pre-rename
    /// spelling.
    fn preset_arg() -> Option<String> {
        ["--preset", "--profile"]
            .into_iter()
            .find_map(|flag| arg_value(flag).or_else(|| arg_flag(flag).then(String::new)))
    }

    /// Handshake budget. `--connect-timeout SECS` overrides the default.
    /// Request-access passes a longer budget: the host parks until Approve.
    pub(crate) fn connect_timeout() -> Duration {
        Duration::from_secs(
            arg_value("--connect-timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(pf_client_core::orchestrate::DEFAULT_CONNECT_TIMEOUT_SECS),
        )
    }

    /// Clipboard decision, then [`params_from_spec`] for the stream on `side`.
    ///
    /// `clipboard_override` is the spawner's per-host decision. `None` reads the
    /// record this pin resolves to. The launched game's overrides come from this pin's
    /// library as cached for `profile`, the one the session plays as. `display_hdr` is the
    /// selected output's HDR volume on Windows.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn session_params(
        settings: &trust::Settings,
        preset: Option<String>,
        preset_id: Option<String>,
        clipboard_override: Option<bool>,
        addr: String,
        port: u16,
        (pin, advert_pq): ([u8; 32], Option<[u8; 32]>),
        identity: (String, String),
        (launch, profile): (Option<String>, Option<&str>),
        (gamepad, side): (&GamepadService, SideId),
        native: Mode,
        display_hdr: Option<punktfunk_core::quic::HdrMeta>,
        force_software: Arc<AtomicBool>,
        vulkan: Option<pf_client_core::video::VulkanDecodeDevice>,
    ) -> SessionParams {
        let clipboard = clipboard_override.unwrap_or_else(|| {
            trust::KnownHosts::load()
                .resolve(Some(&trust::hex(&pin)), &addr, port)
                .is_some_and(|h| h.clipboard_sync)
        });
        let overrides = launch.as_deref().and_then(|game| {
            pf_client_core::library_cache::overrides(&trust::hex(&pin), profile, game)
        });
        let spec = ResolvedSpec::new(settings.clone(), clipboard, preset, preset_id, overrides);
        params_from_spec(
            spec,
            addr,
            port,
            (pin, advert_pq),
            identity,
            launch,
            (gamepad, side),
            native,
            display_hdr,
            force_software,
            vulkan,
        )
    }

    /// The controllers of `side` as `settings` want them, for the session that attaches next.
    /// Returns the controller type its Hello names: the chosen one, or the active
    /// controller's under Automatic. The host builds each pad from its arrival, not only
    /// from this default.
    ///
    /// Written on every launch: browse mode reuses one service, so a stream with forwarding
    /// off must undo the side's previous choice before the attach.
    fn pad_settings(
        gamepad: &GamepadService,
        side: SideId,
        settings: &trust::Settings,
    ) -> GamepadPref {
        gamepad.set_forwarding(side, settings.gamepad_forwarding);
        gamepad.set_system_buttons(side, settings.system_buttons_forward(gaming_mode()));
        // The first call binds it, for --connect and for console launches.
        #[cfg(unix)]
        crate::ctl_socket::spawn(gamepad.clone());
        gamepad.set_pad_audio_prefs(
            side,
            settings.pad_haptics,
            pf_client_core::pad_audio::speaker_active(&settings.pad_speaker),
        );
        gamepad.set_pad_speaker_volumes(
            side,
            settings
                .pads
                .iter()
                .filter_map(|(k, p)| p.speaker_volume.map(|v| (k.clone(), v)))
                .collect(),
        );
        gamepad.set_rumble(side, settings.pad_rumble);
        let chosen = GamepadPref::from_name(&settings.gamepad).unwrap_or(GamepadPref::Auto);
        gamepad.set_kind_override(side, chosen);
        match chosen {
            GamepadPref::Auto => gamepad.auto_pref(),
            explicit => explicit,
        }
    }

    /// The controllers of `side` for a pad session: [`pad_settings`], then what a pad session
    /// overrides. It is nothing but forwarding, and keeps only the shortcuts that act with no
    /// picture. Returns the controller type its hello names, and the line that says how a
    /// controller leaves.
    pub(crate) fn pad_session_setup(
        gamepad: &GamepadService,
        side: SideId,
        settings: &trust::Settings,
    ) -> (GamepadPref, Option<String>) {
        use pf_client_core::pad_session::{leave_bindings, leave_line};
        let kind = pad_settings(gamepad, side, settings);
        gamepad.set_forwarding(side, true);
        let (shortcuts, game_mode) = (shortcuts_blob(settings), gaming_mode());
        gamepad.set_shortcuts(side, leave_bindings(&shortcuts, game_mode));
        (kind, leave_line(&shortcuts, game_mode))
    }

    /// The host connected: its record's last-used stamp, which sorts the host list, and the
    /// port it serves its library on, from its own Welcome. `0` is a host that named none,
    /// and records nothing.
    pub(crate) fn note_connected(fingerprint: [u8; 32], mgmt_port: u16) {
        let fp = trust::hex(&fingerprint);
        trust::touch_last_used(&fp);
        trust::learn_mgmt_port_by_fp(&fp, mgmt_port);
    }

    /// How long `--redial` waits before it dials again.
    const REDIAL_PAUSE: Duration = Duration::from_secs(5);

    /// `--sound`: a controller session also plays the host's sound on this device.
    const SOUND_ARG: &str = "--sound";

    /// Whether `--redial` dials again after `failed`. A host whose identity does not match stays
    /// refused, and so does a locked profile whose unlock went out with the first dial.
    fn redials(failed: &pf_client_core::pad_session::Failed, unlocked: bool) -> bool {
        let locked = failed.refused == Some(punktfunk_core::reject::RejectReason::ProfileLocked);
        !(failed.trust_rejected || (unlocked && locked))
    }

    /// `--controller`: this device's controllers play on the host, with no window and no
    /// picture. The host's sound plays here with [`SOUND_ARG`], or once a parent sends
    /// `{"mute":false}`; a redial keeps what was asked last. It runs until the host ends it,
    /// the leave shortcut is held on a controller, the process is told to end, or stdin closes
    /// under `--ctl-stdin`. With `redial` only the last three and what [`redials`] rules out end
    /// it: a failed dial, an ended session and a lost connection are each followed by another
    /// dial. A device with a screen shows the same from its app's host card.
    fn controller(
        mut dial: pf_client_core::pad_session::PadDial,
        settings: &trust::Settings,
        control: Option<std::sync::mpsc::Receiver<session_control::Received>>,
        host: &str,
        redial: bool,
    ) -> u8 {
        use pf_client_core::pad_session;
        use std::time::Instant;
        // No SDL video here: the service polls the controllers on its own thread.
        let gamepad = GamepadService::start();
        let side = SideId::FIRST;
        let leave;
        (dial.gamepad, leave) = pad_session_setup(&gamepad, side, settings);
        let fired = gamepad.shortcut_events();
        // A parent's SIGTERM and a terminal's Ctrl+C leave as the shortcut does.
        let ending = pad_session::end_signals();
        // Commands wait here for the connection, except quit.
        let mut held: Vec<session_control::Received> = Vec::new();
        let asked_to_quit = |held: &mut Vec<session_control::Received>| {
            held.extend(control.iter().flat_map(|c| c.try_iter()));
            let quit = (held.iter()).any(|r| r.command == session_control::Command::Quit);
            quit || ending.load(Ordering::SeqCst)
        };
        // The pause before a redial: `true` when a quit cut it short.
        let quit_within = |pause: Duration, held: &mut Vec<_>| {
            let until = Instant::now() + pause;
            while Instant::now() < until {
                if asked_to_quit(held) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            false
        };
        let mut wants_sound = arg_flag(SOUND_ARG);
        let unlocked = dial.unlock.is_some();
        loop {
            let pending = |code: String| emit(SessionLine::AwaitingApproval(&code));
            let client = match pad_session::connect(dial.again(), ending.clone(), pending) {
                Ok(client) => client,
                Err(_) if ending.load(Ordering::SeqCst) => return 0,
                Err(failed) if redial && redials(&failed, unlocked) => {
                    tracing::warn!(reason = %failed.msg, "pad session did not start, dialing again");
                    if quit_within(REDIAL_PAUSE, &mut held) {
                        return 0;
                    }
                    continue;
                }
                Err(failed) => {
                    emit(SessionLine::Error {
                        msg: &failed.msg,
                        trust_rejected: Some(failed.trust_rejected),
                        refused: failed.refused,
                    });
                    return match failed.trust_rejected {
                        true => exit::TRUST_REJECTED,
                        false => exit::CONNECT_FAILED,
                    };
                }
            };
            note_connected(client.host_fingerprint, client.mgmt_port());
            gamepad.attach(side, client.clone());
            let playing = dial.sound.play(&client);
            emit(SessionLine::Ready);
            eprintln!("{}", pf_l10n::client::controller_connected(host));
            if let Some(leave) = &leave {
                eprintln!("{leave}");
            }
            let takes_asks = client.takes_audio_asks();
            if wants_sound && !takes_asks {
                eprintln!("{}", pf_l10n::client::controller_sound_unavailable());
            }
            let (mut left, mut told, mut sound) = (false, None, None);
            while !client.is_session_ended() {
                let shortcut = std::iter::from_fn(|| fired.try_recv().ok())
                    .any(|(_, _, action, _)| pad_session::leaves(&action));
                left = shortcut || asked_to_quit(&mut held);
                if left {
                    break;
                }
                for r in held.drain(..) {
                    match pad_session::sound_after(r.command, takes_asks) {
                        Ok(on) => wants_sound = on,
                        Err(why) => {
                            let unavailable = session_control::Reason::Unavailable;
                            let rejected =
                                session_control::Rejected::new(&r.line, unavailable, why);
                            emit(SessionLine::Rejected(&rejected));
                        }
                    }
                }
                if sound.is_some() != (wants_sound && takes_asks) {
                    sound = match sound {
                        None => pad_session::HostSound::start(&client),
                        Some(_) => None,
                    };
                }
                // No `state` line toward a host that can't: a parent shows its switch on one.
                let muted = sound.is_none();
                if control.is_some() && takes_asks && told != Some(muted) {
                    session_control::emit_mute(muted);
                    told = Some(muted);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            gamepad.detach(side);
            drop((playing, sound));
            if left {
                client.disconnect_quit();
            } else if let Some(reason) = pf_client_core::session::end_message(&client) {
                emit(SessionLine::Ended(&reason));
            }
            // The service lets go of the session on its next pass. Dropping the last handle
            // then waits until the close has gone to the host.
            let patience = Instant::now() + Duration::from_millis(500);
            while Arc::strong_count(&client) > 1 && Instant::now() < patience {
                std::thread::sleep(Duration::from_millis(10));
            }
            drop(client);
            if left || !redial || quit_within(REDIAL_PAUSE, &mut held) {
                return 0;
            }
        }
    }

    /// The settings of the controllers on `side` ([`pad_settings`]) and the display probes,
    /// then the shared params fill.
    ///
    /// HDR, 4:4:4, and the pad service stay here: the library has no window
    /// and no device. Mode fallback and video caps live in
    /// [`ResolvedSpec::session_params`].
    #[allow(clippy::too_many_arguments)]
    fn params_from_spec(
        spec: ResolvedSpec,
        addr: String,
        port: u16,
        (pin, advert_pq): ([u8; 32], Option<[u8; 32]>),
        identity: (String, String),
        launch: Option<String>,
        (gamepad, side): (&GamepadService, SideId),
        native: Mode,
        display_hdr: Option<punktfunk_core::quic::HdrMeta>,
        force_software: Arc<AtomicBool>,
        vulkan: Option<pf_client_core::video::VulkanDecodeDevice>,
    ) -> SessionParams {
        let settings = &spec.settings;
        let gamepad_pref = pad_settings(gamepad, side, settings);
        // Short-circuit: Full chroma off must not build an HEVC decoder.
        // The probe constructs one to ask about 4:4:4 profiles.
        let hevc_444_hardware = settings.enable_444
            && pf_client_core::video::hevc_444_hardware_decodable(vulkan.as_ref());
        if settings.enable_444 && !hevc_444_hardware {
            tracing::warn!(
                "Full chroma (4:4:4) requested but this device has no 4:4:4 HEVC decode — \
                 HEVC sessions ask for 4:2:0 instead. PyroWave still asks for 4:4:4: it \
                 decodes full chroma on any GPU."
            );
        }
        // Windows: HDR only when the selected output is presenting HDR.
        // `PUNKTFUNK_CLIENT_PEAK_NITS` is the headless bypass.
        #[cfg(windows)]
        let display_hdr = punktfunk_core::client::display_hdr_env_override().or(display_hdr);
        #[cfg(windows)]
        let output_hdr = display_hdr.is_some();
        #[cfg(not(windows))]
        let output_hdr = true;
        let hdr_enabled = super::resolve_hdr_enabled(settings.hdr_enabled, output_hdr, || {
            pf_client_core::video::hdr_presentable(vulkan.as_ref())
        });
        if settings.hdr_enabled && !hdr_enabled {
            tracing::warn!(
                reason = "the selected output or presentation path does not support PQ",
                "HDR request declined"
            );
        }
        let shortcuts = shortcuts_blob(settings);
        let mut params = spec.session_params(
            Dial {
                host: addr,
                port,
                pin,
                advert_pq,
                launch,
                // The caller sets it on the params: only a launch knows its profile.
                profile: None,
                connect_timeout: connect_timeout(),
            },
            Probes {
                mode: native,
                identity,
                vulkan,
                force_software,
                gamepad: gamepad_pref,
                hdr_enabled,
                display_hdr,
                hevc_444_hardware,
                stats_verbosity: stats_tier(settings),
            },
        );
        params.shortcuts = shortcuts;
        params
    }

    /// The window's starting size under Match-window: the persisted last size, so the
    /// first connect's mode already matches the glass; `None` (policy off / never
    /// stored) = the presenter's default.
    pub(crate) fn window_size(settings: &trust::Settings) -> Option<(u32, u32)> {
        (settings.match_window && settings.last_window_w > 0 && settings.last_window_h > 0)
            .then_some((settings.last_window_w, settings.last_window_h))
    }

    /// The Match-window hook: each resize-end's logical size goes out as a `window` line and
    /// the spawner persists it.
    /// `persist_locally` is for a hand-run session, where nobody reads stdout.
    pub(crate) fn on_window_size(persist_locally: bool) -> Box<dyn FnMut(u32, u32)> {
        Box::new(move |w: u32, h: u32| {
            emit(SessionLine::Window { w, h });
            if persist_locally {
                pf_client_core::orchestrate::persist_window_size(w, h);
            }
        })
    }

    /// The PipeWire endpoints the settings pickers offer, as
    /// `sink|source<TAB>node.name<TAB>description` lines — a debug window into the same
    /// enumeration the GTK shell probes.
    #[cfg(target_os = "linux")]
    fn list_audio() -> u8 {
        match pf_client_core::audio::devices() {
            Ok((sinks, sources)) => {
                for d in sinks {
                    println!("sink\t{}\t{}", d.name, d.description);
                }
                for d in sources {
                    println!("source\t{}\t{}", d.name, d.description);
                }
                0
            }
            Err(e) => {
                eprintln!("list-audio: {e:#}");
                exit::RENDERER_FAILED
            }
        }
    }

    /// Drive a tone into a wired pad's coils, or with `--speaker` its speaker (`--coils`
    /// adds the coils back), so "the plane never arrived" separates from "it arrived and
    /// the graph folded the coil pair away". Deliberately blind to the settings, which is
    /// why it says up front when a real session would render nothing.
    #[cfg(target_os = "linux")]
    fn pad_audio_devtest() -> u8 {
        let seconds = arg_value("--seconds")
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);
        // Coils by default: they are the half that silently disappears, so they are the
        // half worth testing. `--speaker` adds (or, with nothing else, selects) the
        // speaker pair.
        let speaker = arg_flag("--speaker");
        let coils = arg_flag("--coils") || !speaker;
        // This drives the pad DIRECTLY and ignores the settings, so say up front when a
        // real session would render nothing: "the tone plays but the game is silent" sends
        // you measuring the host, and the toggle is on the client. Nothing logs it later —
        // the capability is never advertised when the toggle is off.
        {
            let s = trust::Settings::load();
            if speaker && !pf_client_core::pad_audio::speaker_active(&s.pad_speaker) {
                println!(
                    "note: \"Controller speaker\" is OFF in your settings (pad_speaker = \
                     {:?}), so a streaming session will NOT render the pad's speaker even if \
                     the tone below is audible.",
                    s.pad_speaker
                );
            }
            if coils && !s.pad_haptics {
                println!(
                    "note: \"Controller haptics\" is OFF in your settings, so a streaming \
                     session will NOT render the voice coils even if the tone below is felt."
                );
            }
        }
        match pf_client_core::pad_audio::pad_audio_test(seconds, coils, speaker) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("pad-audio-test: {e:#}");
                exit::RENDERER_FAILED
            }
        }
    }

    /// Per-adapter Vulkan Video decode capability, in human words — a triage tool, not a
    /// picker source. That is why it is its own flag: `--list-adapters` is parsed
    /// line-by-line by the desktop shells' GPU picker and must keep printing bare names.
    /// It opens with the presenter backend a session would pick, and why.
    fn probe_decode_report() -> u8 {
        let (backend, why) = pf_presenter::probe_backend();
        println!("presenter backend: {backend} ({why})");
        match pf_presenter::vk::probe_decode() {
            Ok(adapters) => {
                if adapters.is_empty() {
                    println!("no Vulkan physical devices");
                }
                for (i, a) in adapters.iter().enumerate() {
                    // The bracketed number is the PUNKTFUNK_VK_DEVICE value, and the
                    // FIRST listed entry is what
                    // a default run presents on — the decoder shares that device, so
                    // on a hybrid box this line is usually the answer.
                    let kind = if a.discrete { "discrete" } else { "integrated" };
                    let marked = i == 0 && backend == "vulkan";
                    // `a.index`, NOT the loop position: this list is sorted
                    // discrete-first, while PUNKTFUNK_VK_DEVICE indexes the raw
                    // enumeration, which puts the iGPU first on some hybrids. The
                    // `i == 0` marker stays the loop position — sorted-first is what
                    // `pick_device` lands on when nothing overrides it.
                    println!(
                        "[{}] {} ({kind}){}",
                        a.index,
                        a.name,
                        if marked { "  <- default presenter" } else { "" }
                    );
                    println!(
                        "     vulkan video decode: {}",
                        if a.usable { "YES" } else { "no" }
                    );
                    let codecs = a.codec_names();
                    println!(
                        "     driver decode ops:   {}",
                        if codecs.is_empty() {
                            format!("none (0x{:X})", a.codec_ops)
                        } else {
                            format!("{} (0x{:X})", codecs.join(", "), a.codec_ops)
                        }
                    );
                    if !a.usable {
                        // "no" with no reason is the thing this whole flag exists to stop.
                        let why = a.why_not();
                        println!("     why not:             {}", why.join("; "));
                    } else {
                        println!("     extensions:          {}", a.codec_exts.join(", "));
                    }
                    print_video_formats(a);
                }
                if adapters.len() > 1 {
                    // A capable GPU in this list is not the decoder's pick: Vulkan Video
                    // decodes on the PRESENTER's device, and the decoder preference does
                    // not move the presenter.
                    println!();
                    println!(
                        "Vulkan Video decodes on the presenter's device. PUNKTFUNK_DECODER \
                         picks the rung,"
                    );
                    println!(
                        "not the GPU — move the presenter with PUNKTFUNK_VK_DEVICE=<index \
                         above> or"
                    );
                    println!(
                        "PUNKTFUNK_VK_ADAPTER=<name substring>, which is the safer knob \
                         where two"
                    );
                    println!("adapters share a name.");
                }
                0
            }
            Err(e) => {
                eprintln!("probe-decode: {e:#}");
                exit::RENDERER_FAILED
            }
        }
    }

    /// Runs this binary again, same argv, without the parts of its launch only a new process
    /// sheds. Returns when neither applies or the exec fails; the presenter then routes SDL
    /// itself. The new process finds both in place, so it does not restart again.
    ///
    /// Inside gamescope with another compositor's `WAYLAND_DISPLAY` (a flatpak binds the
    /// desktop's `wayland-0`), it gets gamescope's socket name. gamescope's WSI layer stays
    /// off for a process whose `WAYLAND_DISPLAY` is not gamescope's.
    ///
    /// Steam's overlay library leaves `LD_PRELOAD`. Its hook on SDL's X event poll writes a
    /// 36-byte record nine times a second into a 512 KiB shared stream, which nothing reads
    /// under gamescope. Full, 26 minutes in, each write waits 50 ms on the presenter thread.
    #[cfg(target_os = "linux")]
    fn restart_for_launch() {
        use std::os::unix::process::CommandExt as _;
        let socket = pf_client_core::gamescope::foreign();
        let preload = std::env::var_os("LD_PRELOAD")
            .and_then(|list| crate::preload_without_steam_overlay(&list));
        if socket.is_none() && preload.is_none() {
            return;
        }
        tracing::info!(
            wayland_display = ?socket,
            ld_preload = ?preload,
            "restarting on a clean launch"
        );
        let mut argv = std::env::args_os();
        // By its path: the kernel names a process after the file it was started as.
        let exe = std::env::current_exe().unwrap_or_else(|_| "/proc/self/exe".into());
        let mut cmd = std::process::Command::new(exe);
        cmd.arg0(argv.next().unwrap_or_default()).args(argv);
        if let Some(name) = &socket {
            cmd.env("WAYLAND_DISPLAY", name);
        }
        match &preload {
            Some(rest) if rest.is_empty() => {
                cmd.env_remove("LD_PRELOAD");
            }
            Some(rest) => {
                cmd.env("LD_PRELOAD", rest);
            }
            None => {}
        }
        let err = cmd.exec();
        tracing::warn!(error = %err, "restart on a clean launch did not exec");
    }

    /// What Steam's launch hands a title and the session must not carry. The SDL device
    /// filter names every pad Steam Input virtualised, and the Deck's own pad needs it
    /// gone. On Linux under Steam, a game's graphics environment goes too: a Vulkan driver
    /// or layer named by manifest path (Armada's Turnip variants live under `/usr/share`,
    /// a path no sandbox has), Steam's overlay and fossilize layers, Mesa debug switches;
    /// the loader's own search then finds the box's driver. `SDL_*` hints and
    /// `ENABLE_GAMESCOPE_WSI` stay: the pads and the HDR swapchain need them.
    fn steam_foreign_vars() -> Vec<&'static str> {
        const GRAPHICS: [&str; 19] = [
            "VK_DRIVER_FILES",
            "VK_ICD_FILENAMES",
            "VK_ADD_DRIVER_FILES",
            "VK_LOADER_DRIVERS_SELECT",
            "VK_LOADER_DRIVERS_DISABLE",
            "VK_LAYER_PATH",
            "VK_INSTANCE_LAYERS",
            "VK_LOADER_LAYERS_ENABLE",
            "VK_LOADER_LAYERS_DISABLE",
            "ENABLE_VK_LAYER_VALVE_steam_overlay_1",
            "ENABLE_VK_LAYER_VALVE_steam_fossilize_1",
            "TU_DEBUG",
            "FD_MESA_DEBUG",
            "IR3_SHADER_DEBUG",
            "MESA_LOADER_DRIVER_OVERRIDE",
            "MESA_VK_WSI_PRESENT_MODE",
            "LIBGL_ALWAYS_SOFTWARE",
            "vblank_mode",
            "__GL_SYNC_TO_VBLANK",
        ];
        let pads = [
            "SDL_GAMECONTROLLER_IGNORE_DEVICES",
            "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT",
        ];
        let under_steam =
            std::env::var_os("SteamAppId").is_some() || std::env::var_os("SteamGameId").is_some();
        let graphics: &[&str] = if cfg!(target_os = "linux") && under_steam {
            &GRAPHICS
        } else {
            &[]
        };
        pads.into_iter().chain(graphics.iter().copied()).collect()
    }

    /// ANV (Intel) exposes Vulkan Video decode — the `VK_KHR_video_decode_*` extensions AND
    /// the decode-capable queue family — only under `ANV_DEBUG=video-decode`. RADV turns it on
    /// where the VCN firmware can (Mesa 25.0+); `RADV_PERFTEST=video_decode` forces it
    /// elsewhere. Without it the presenter's device advertises no decode queue and `auto` falls
    /// to VAAPI, which chroma-fringes on VanGogh and is unverified on Intel. Every other driver
    /// ignores both, and a driver that already decodes by default no-ops. Appended, never
    /// clobbered, so a user's own flags survive; `PUNKTFUNK_DECODER=native-vaapi` still pins
    /// VAAPI.
    ///
    /// ⚠⚠ Called from the TOP of [`run`], ahead of the `--list-adapters` / `--probe-decode`
    /// early exits. Those create Vulkan instances of their own and Mesa latches these
    /// variables when its ICD initialises, so a later call leaves the triage tools
    /// describing a device that cannot decode while the streaming path decodes on it.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)] // the SAFETY-commented single-threaded-startup env write below
    fn enable_mesa_video_decode() {
        for (var, token) in [
            ("RADV_PERFTEST", "video_decode"),
            ("ANV_DEBUG", "video-decode"),
        ] {
            let Some(value) = with_token(std::env::var(var).ok().as_deref(), token) else {
                continue;
            };
            // SAFETY: called at the very top of `run()`, before this process creates any
            // thread — the Vulkan loader, SDL, and the session runtime all start later.
            unsafe { std::env::set_var(var, &value) };
            tracing::info!(var, value = %value, "opted into Mesa Vulkan Video decode");
        }
    }

    /// `current` with `token` appended to its comma list; `None` when it is already there.
    #[cfg(target_os = "linux")]
    fn with_token(current: Option<&str>, token: &str) -> Option<String> {
        match current {
            Some(v) if v.split(',').any(|t| t == token) => None,
            Some(v) if !v.is_empty() => Some(format!("{v},{token}")),
            _ => Some(token.to_owned()),
        }
    }

    /// The driver's own answers about video images, printed with nothing in front of
    /// them (`--probe-decode`).
    ///
    /// The `vulkan video decode` line (pf-presenter's `video_decode_gate`, five conjuncts)
    /// only says Vulkan Video EXISTS on a device; this says whether the zero-copy pipeline
    /// can be BUILT on it — a different question. Verbatim on purpose: a diagnosis rests on
    /// what the driver said, not on punktfunk's wording of it.
    fn print_video_formats(a: &pf_presenter::vk::AdapterDecode) {
        use pf_presenter::vk::probe::{describe_create_flags, describe_usage};
        for p in &a.formats {
            println!("     {} (wants {:?}):", p.profile, p.wanted);
            for u in &p.usages {
                let answer = match &u.formats {
                    Err(e) => format!("query failed: {e:?}"),
                    Ok(entries) if entries.is_empty() => "no formats offered".to_string(),
                    Ok(entries) => entries
                        .iter()
                        .map(|f| {
                            format!(
                                "{:?} usage={} create={} {:?} {:?}",
                                f.format,
                                describe_usage(f.image_usage),
                                describe_create_flags(f.image_create_flags),
                                f.image_type,
                                f.image_tiling,
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; "),
                };
                println!("       {:<24} {answer}", u.label);
                // The second opinion, printed only where it differs from the video format
                // query. This call does not fully honour the profile list, so it answers
                // "creatable" for combinations the video query rejects; a difference is
                // not the driver contradicting itself.
                let listed = u
                    .wanted_entry(p.wanted)
                    .is_some_and(|f| f.image_usage.contains(u.usage));
                if listed != u.image_format_support.is_ok() {
                    let second = match &u.image_format_support {
                        Ok(()) => "creatable".to_string(),
                        Err(e) => format!("{e:?}"),
                    };
                    println!(
                        "       {:<24} (also asked: \
                         vkGetPhysicalDeviceImageFormatProperties2 says {second} — that \
                         call does not honour the profile list; not authority)",
                        ""
                    );
                }
            }
        }
    }

    pub fn run() -> u8 {
        // Logs to STDERR — stdout is the machine interface (ready/stats/error lines) — plus
        // the ring "Send logs to host" uploads. A shell pipes stderr into its log file, so
        // colour only on a terminal.
        pf_client_core::logring::init_tracing(
            std::io::stderr,
            std::io::IsTerminal::is_terminal(&std::io::stderr()),
        );
        // Also keeps the version slot in every build, the one with no console too: the
        // packer refuses an exe without it.
        tracing::info!(version = crate::version::get(), "punktfunk-session");
        // SEH last-resort: a driver AV otherwise leaves only an exit code in the shell's log.
        #[cfg(windows)]
        punktfunk_core::crash::install();
        // Before any Vulkan instance: gamescope's WSI layer reads WAYLAND_DISPLAY once.
        #[cfg(target_os = "linux")]
        restart_for_launch();
        // Steam's launch variables go before the Vulkan loader or SDL reads them — ahead of
        // the probe flags below too, so triage sees the environment the stream will run on.
        for var in steam_foreign_vars() {
            if let Ok(v) = std::env::var(var) {
                tracing::info!(var, value = %v, "dropping a variable of Steam's launch");
                // SAFETY: the single-threaded top of `run()`, before the Vulkan loader, SDL
                // or any other thread exists — nothing reads the environment concurrently.
                #[allow(unsafe_code)]
                unsafe {
                    std::env::remove_var(var)
                };
            }
        }

        // Runs before ANY Vulkan call, including the probe flags below — hence the top of
        // `run`, ahead of the early exits, so triage answers the same question the streaming
        // path asks. Lets ANV, and RADV where its firmware leaves it off, expose Vulkan Video
        // decode to the decoder's `auto` path. Windows drivers expose theirs already.
        #[cfg(target_os = "linux")]
        enable_mesa_video_decode();

        // Before any text is built: the console's words follow the OS's languages.
        pf_l10n::set_languages(&pf_l10n::os_languages());

        // `--list-adapters`: print the Vulkan physical devices' marketing names (one per
        // line, discrete first) for the desktop shells' GPU picker, then exit.
        if arg_flag("--list-adapters") {
            return match pf_presenter::vk::list_adapters() {
                Ok(names) => {
                    for n in names {
                        println!("{n}");
                    }
                    0
                }
                Err(e) => {
                    eprintln!("list-adapters: {e:#}");
                    exit::RENDERER_FAILED
                }
            };
        }

        if arg_flag("--probe-decode") {
            return probe_decode_report();
        }

        // `--list-audio`: the PipeWire endpoints the settings pickers offer, as
        // `sink|source<TAB>node.name<TAB>description` lines — a debug window into the
        // same enumeration the GTK shell probes.
        #[cfg(target_os = "linux")]
        if arg_flag("--list-audio") {
            return list_audio();
        }

        // `--pad-audio-test [--seconds N] [--speaker] [--coils]`: the controller-audio
        // correlation, printed, then a tone driven into the pad. The one tool that separates
        // "the plane never arrived" from "it arrived and the graph folded the coil pair away"
        // — no host, no game, no pairing needed, just a wired DualSense.
        #[cfg(target_os = "linux")]
        if arg_flag("--pad-audio-test") {
            return pad_audio_devtest();
        }

        // Deprecated compatibility path: stdin only, so the PIN never enters process metadata.
        if let Some(pin_arg) = arg_value("--pair") {
            if pin_arg != "-" {
                eprintln!(
                    "punktfunk-session pairing accepts only `--pair -`; prefer `punktfunk pair`"
                );
                return exit::CONNECT_FAILED;
            }
            let mut pin = String::new();
            if std::io::stdin().read_line(&mut pin).is_err() || pin.trim().is_empty() {
                eprintln!("no pairing PIN on stdin");
                return exit::CONNECT_FAILED;
            }
            return headless_pair(pin.trim());
        }

        // Settings device picks (adapter marketing name, PipeWire node names / WASAPI
        // endpoint ids) → env unless the user already set the var, before any Vulkan
        // call — covers `--connect` and `--browse`. With a spec the values come from the
        // spec's settings, not the store; lenient parsing is safe because `--connect`
        // re-reads the spec authoritatively and errors there.
        {
            let s = arg_value("--resolved-spec")
                .and_then(|p| {
                    pf_client_core::orchestrate::ResolvedSpec::read(std::path::Path::new(&p)).ok()
                })
                .map_or_else(trust::Settings::load, |spec| spec.settings);
            for (var, value) in [
                ("PUNKTFUNK_VK_ADAPTER", &s.adapter),
                ("PUNKTFUNK_AUDIO_SINK", &s.speaker_device),
                ("PUNKTFUNK_AUDIO_SOURCE", &s.mic_device),
            ] {
                if std::env::var_os(var).is_none() && !value.is_empty() {
                    // SAFETY: still the single-threaded startup stretch of `run()` — the
                    // early-exit probes above return out of the process, and everything that
                    // spawns threads (the session, the console, SDL) only starts below.
                    #[allow(unsafe_code)]
                    unsafe {
                        std::env::set_var(var, value)
                    };
                }
            }
        }

        if arg_flag("--browse") {
            // Bare `--browse` opens where the start-screen setting says (the host list by
            // default); `--browse host[:port]` opens a paired host's library.
            let target = arg_value("--browse");
            #[cfg(feature = "ui")]
            return crate::console::run(target.as_deref());
            #[cfg(not(feature = "ui"))]
            {
                let _ = target;
                eprintln!(
                    "--browse needs the console UI — this is the minimal build \
                     (rebuild without --no-default-features)"
                );
                return exit::RENDERER_FAILED;
            }
        }
        // `--fp` names its own record; only a bare address falls back to what it answers with.
        let fp_arg = arg_value("--fp").map(|f| f.to_ascii_lowercase());
        // The host's ML-DSA-87 fingerprint as its advert has it, for a host with no record.
        let advert_pq = arg_value("--pq").and_then(|pq| trust::parse_hex32(&pq));
        let (addr, port) = if let Some(target) = arg_value("--connect") {
            parse_host_port(&target)
        } else if fp_arg.is_some() {
            // A host with an invite has no address to dial: the key of its record names it.
            (String::new(), pf_client_core::deeplink::DEFAULT_PORT)
        } else {
            eprintln!(
                "usage: punktfunk-session --connect host[:port] [--fp HEX] [--launch id] [--preset REF] [--as PROFILE] [--take-over] [--fullscreen] [--all-screens] [--ctl-stdin]\n\
                 \x20      punktfunk-session --controller --connect host[:port] [--fp HEX] [--as PROFILE] [--sound] [--redial] [--ctl-stdin]\n\
                 \x20      punktfunk-session --browse [host[:port]] [--mgmt PORT] [--fullscreen] [--all-screens] [--json-status] [--until-no-controller]\n\
                 \x20      punktfunk-session --pair - --connect host[:port] [--name LABEL]\n\
                 \n\
                 Streams from a paired punktfunk host in a Vulkan window. --browse opens the\n\
                 gamepad console instead: bare --browse is the host list (discovery, PIN\n\
                 pairing, settings, wake-on-LAN); with a target it opens that host's game\n\
                 library; --until-no-controller returns once the last controller is gone\n\
                 and no stream is up. --preset picks a preset by id or name for this session\n\
                 only (\"\" = the global defaults); without it the host's own preset applies.\n\
                 --take-over moves the profile to this device while another one plays as it.\n\
                 --all-screens asks for a host screen per monitor, as the Screens setting does.\n\
                 --ctl-stdin takes commands as JSON lines on stdin and ends the session when\n\
                 stdin closes; the developer docs list them.\n\
                 --controller opens no window: this device's controllers play on the host and\n\
                 no picture is streamed back. It ends when the leave shortcut is held. With\n\
                 --redial it dials again whenever the host is away or ends the session.\n\
                 With --sound the host's sound plays on this device too.\n\
                 --connect never dials a host it has no pinned fingerprint for —\n\
                 enrol with --pair (no display needed), in the console, or from the desktop\n\
                 client."
            );
            return exit::CONNECT_FAILED;
        };

        let controlled = arg_flag(session_control::STDIN_ARG);
        emit(SessionLine::Hello {
            version: crate::version::get(),
            // A controller session has no picture to set.
            commands: match (controlled, arg_flag(orchestrate::CONTROLLER_ARG)) {
                (true, false) => session_control::COMMANDS,
                (true, true) => &["quit", "mute"],
                (false, _) => &[],
            },
        });
        // What the shell passed on stdin only, ahead of any control line: a torn part ends here,
        // so the listener never reads one as a line. A torn or missing part dials nothing.
        let (from_shell, unlock) = match orchestrate::read_secrets_from_stdin(
            arg_flag(orchestrate::INVITE_STDIN_ARG),
            arg_flag(orchestrate::UNLOCK_STDIN_ARG),
            controlled,
        ) {
            Ok(secrets) => secrets,
            Err(e) => {
                tracing::error!(error = %e, "reading the dial's secrets");
                emit(SessionLine::Error {
                    msg: match arg_flag(orchestrate::UNLOCK_STDIN_ARG) {
                        true => pf_l10n::desktop::desktop_session_unlock_failed(),
                        false => pf_l10n::client::dial_stream_start_failed(),
                    },
                    trust_rejected: None,
                    refused: None,
                });
                return exit::CONNECT_FAILED;
            }
        };
        let control = match controlled {
            false => None,
            true => {
                let reject =
                    |rejected: session_control::Rejected| emit(SessionLine::Rejected(&rejected));
                match session_control::listen(std::io::stdin(), reject) {
                    Ok(commands) => Some(commands),
                    Err(e) => {
                        tracing::error!(error = %e, "control thread did not start");
                        emit(SessionLine::Error {
                            msg: pf_l10n::client::dial_stream_start_failed(),
                            trust_rejected: None,
                            refused: None,
                        });
                        return exit::CONNECT_FAILED;
                    }
                }
            }
        };

        let identity = match trust::load_or_create_identity() {
            Ok(i) => i,
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "loading the client identity");
                emit(SessionLine::Error {
                    msg: pf_l10n::desktop::desktop_session_identity_failed(),
                    trust_rejected: None,
                    refused: None,
                });
                return exit::CONNECT_FAILED;
            }
        };
        // `--resolved-spec <path>`: the spawner resolved settings, preset and clipboard, so
        // this process loads no Settings and no preset catalog. It still reads the saved-hosts
        // store below, for the pin and the window's name. Without a spec (a hand-run
        // `--connect`, an old Decky script) it resolves through the same helper.
        let spec = arg_value("--resolved-spec").map(std::path::PathBuf::from);
        let resolved = match &spec {
            Some(path) => match ResolvedSpec::read(path) {
                Ok(s) => {
                    tracing::info!(path = %path.display(), "running from a resolved spec");
                    Some(s)
                }
                Err(e) => {
                    tracing::error!(error = %e, path = %path.display(), "reading the resolved spec");
                    emit(SessionLine::Error {
                        msg: pf_l10n::desktop::desktop_session_settings_failed(),
                        trust_rejected: None,
                        refused: None,
                    });
                    return exit::CONNECT_FAILED;
                }
            },
            None => None,
        };
        let (settings, preset_name, preset_id) = match &resolved {
            Some(s) => (s.settings.clone(), s.preset.clone(), s.preset_id.clone()),
            None => {
                let (settings, preset) = trust::effective_settings(
                    fp_arg.as_deref(),
                    &addr,
                    port,
                    preset_arg().as_deref(),
                    arg_value("--launch").as_deref(),
                );
                let id = preset.as_ref().map(|p| p.id.clone());
                (settings, preset.map(|p| p.name), id)
            }
        };
        if let Some(name) = &preset_name {
            tracing::info!(preset = %name, "streaming with a settings preset");
        }

        // Trust follows the GTK client's `--connect` rules: a stored (or `--fp`) pin
        // connects silently; an unknown host is REFUSED — there is no dialog here, and a
        // silent TOFU would defeat the pinning model. Pair via the desktop client.
        let known = trust::KnownHosts::load();
        let known_host = known.resolve(fp_arg.as_deref(), &addr, port);

        // A shell that sent the invite saves what a join leaves, unless it was closed during the
        // wait: then this process saves it, as it does for a saved host's own invite.
        let join = match from_shell {
            Some(invite) => {
                let held = Box::new(invite.clone());
                let told = move |end: Result<&Joined, InviteError>| {
                    let Ok(joined) = end else { return };
                    if !orchestrate::delivered(SessionLine::Joined(joined)) {
                        let mut host = HostTarget::default();
                        host.name = joined.host_name.clone();
                        host.invite = Some(held.clone());
                        trust::end_join(&host, end);
                    }
                };
                Some(Join::new(invite, Arc::new(told)))
            }
            None => known_host.and_then(|h| Join::saved(h.into())),
        };
        if addr.is_empty() && join.is_none() {
            emit(SessionLine::Error {
                msg: pf_l10n::client::link_host_not_saved(),
                trust_rejected: None,
                refused: None,
            });
            return exit::CONNECT_FAILED;
        }
        let pin = (join.as_ref().map(Join::pin))
            .or_else(|| fp_arg.as_deref().and_then(trust::parse_hex32))
            .or_else(|| known_host.and_then(|h| trust::parse_hex32(&h.fp_hex)));
        let Some(pin) = pin else {
            emit(SessionLine::Error {
                msg: &pf_l10n::client::link_unpaired_host(format!("{addr}:{port}")),
                trust_rejected: Some(true),
                refused: None,
            });
            return exit::TRUST_REJECTED;
        };
        // A client never streams this device's own host: on a Game Mode box the dial takes
        // over the session it runs in. Loopback test rigs opt in.
        let self_stream = std::env::var_os("PUNKTFUNK_ALLOW_SELF_STREAM").is_some_and(|v| v == "1");
        let here = |fp: &str| {
            trust::local::look_once(port, fp);
            trust::local::is_this_device(fp)
        };
        let named = known_host.and_then(|h| h.p256_pin());
        if !self_stream && here(named.unwrap_or(&trust::hex(&pin))) {
            emit(SessionLine::Error {
                msg: pf_l10n::client::error_local_nothing_to_stream(),
                trust_rejected: None,
                refused: None,
            });
            return exit::CONNECT_FAILED;
        }

        let host_label = arg_value("--host-label")
            .filter(|n| !n.is_empty())
            .or_else(|| known_host.map(|h| h.name.clone()).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| addr.clone());
        let will_prompt = prompt_allowed(
            arg_flag(orchestrate::UNLOCK_STDIN_ARG),
            controlled,
            pf_client_core::unlock_prompt::terminal_ready(),
        );
        let (profile, unlock) = match resolve_as_unlock(
            arg_value("--as"),
            unlock,
            will_prompt,
            |wanted, prompts| as_profile(&addr, port, known_host, &identity, pin, wanted, prompts),
            |need, name| pf_client_core::unlock_prompt::ask_terminal(need, name, &host_label),
        ) {
            Ok(resolved) => resolved,
            Err(code) => return code,
        };
        if arg_flag(orchestrate::CONTROLLER_ARG) {
            let dial = pf_client_core::pad_session::PadDial {
                host: addr,
                port,
                pin,
                advert_pq,
                identity,
                profile,
                // `controller` asks the controllers themselves.
                gamepad: GamepadPref::Auto,
                sound: pf_client_core::pad_session::PadSound::of(&settings),
                join,
                unlock,
                timeout: connect_timeout(),
            };
            let redial = arg_flag("--redial");
            return controller(dial, &settings, control, &host_label, redial);
        }
        let launch = arg_value("--launch");
        let as_name = arg_value(orchestrate::PROFILE_NAME_ARG);

        // `--fullscreen` carries the client's own `fullscreen_on_stream`, so the env may only
        // ADD to it under a real gamescope — a loose env read would make every flatpak
        // stream fullscreen no matter what the setting said.
        let fullscreen = arg_flag("--fullscreen") || gaming_mode();

        let opts = pf_presenter::SessionOpts {
            window_title: window_title(&host_label, as_name.as_deref(), launch.as_deref()),
            fullscreen,
            window_pos: window_pos(),
            stats_verbosity: stats_tier(&settings),
            touch_mode: settings.touch_mode(),
            mouse_mode: settings.mouse_mode(),
            invert_scroll: settings.invert_scroll,
            shortcuts: shortcuts_blob(&settings),
            present_priority: settings.present_priority(),
            vsync: settings.vsync,
            allow_vrr: settings.allow_vrr,
            upscale: settings.upscale,
            json_status: true,
            control,
            on_connected: Some(Box::new(note_connected)),
            // The Skia console UI (stats OSD, capture HUD) — compiled out of the
            // power-user build (`--no-default-features` drops the `ui` feature).
            #[cfg(feature = "ui")]
            overlay: Some(Box::new(pf_console_ui::SkiaOverlay::new())),
            #[cfg(not(feature = "ui"))]
            overlay: None,
            window_size: window_size(&settings),
            // A spawned session (spec mode) reports its window; a hand-run one persists it.
            on_window_size: on_window_size(spec.is_none()),
            video_fit: punktfunk_core::video_fit::VideoFit::from_name(&settings.video_fit),
            until_no_pads: false,
        };

        let all_screens = arg_flag("--all-screens");
        let prompts_unlock = arg_flag(orchestrate::PROMPTS_UNLOCK_ARG);
        let take_over = arg_flag(pf_client_core::profiles::TAKE_OVER_ARG);
        // Straight into a stream: one controller plays at once, several each wait for a press.
        let pads = pf_client_core::gamepad::GamepadService::pumped(false);
        let outcome = pf_presenter::run_session(
            opts,
            pads,
            move |gamepad, native, hdr, force_software, vulkan| {
                let mut params = match resolved {
                    Some(spec) => params_from_spec(
                        spec,
                        addr,
                        port,
                        (pin, advert_pq),
                        identity,
                        launch,
                        (gamepad, SideId::FIRST),
                        native,
                        hdr,
                        force_software,
                        vulkan,
                    ),
                    None => session_params(
                        &settings,
                        preset_name,
                        preset_id,
                        None,
                        addr,
                        port,
                        (pin, advert_pq),
                        identity,
                        (launch, profile.as_deref()),
                        (gamepad, SideId::FIRST),
                        native,
                        hdr,
                        force_software,
                        vulkan,
                    ),
                };
                params.profile = profile;
                params.shows_screens |= all_screens;
                params.prompts_unlock = prompts_unlock;
                params.unlock = Arc::new(std::sync::Mutex::new(unlock));
                params.take_over = Arc::new(AtomicBool::new(take_over));
                if let Some(join) = join {
                    params.join_through(join);
                }
                params
            },
        );

        match outcome {
            Ok(pf_presenter::Outcome::Ended(None)) => 0,
            Ok(pf_presenter::Outcome::Ended(Some(reason))) => {
                // The host ending the session (game quit, host shutdown) is a normal end
                // for a one-shot stream binary — report the reason, exit clean.
                emit(SessionLine::Ended(&reason));
                0
            }
            Ok(pf_presenter::Outcome::ConnectFailed {
                msg,
                trust_rejected,
                refused,
            }) => {
                emit(SessionLine::Error {
                    msg: &msg,
                    trust_rejected: Some(trust_rejected),
                    refused,
                });
                if trust_rejected {
                    exit::TRUST_REJECTED
                } else {
                    exit::CONNECT_FAILED
                }
            }
            Ok(pf_presenter::Outcome::JoinFailed { msg, why }) => {
                emit(SessionLine::JoinFailed { msg: &msg, why });
                exit::CONNECT_FAILED
            }
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "running the presenter");
                emit(SessionLine::Error {
                    msg: pf_l10n::client::dial_session_not_started(),
                    trust_rejected: None,
                    refused: None,
                });
                exit::RENDERER_FAILED
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use trust::StatsVerbosity as V;

        /// A value rides in its flag's element, so a dash-led value stays the value. The
        /// first element naming the flag decides.
        #[test]
        fn a_flag_led_value_stays_the_value() {
            let value =
                |args: &[&str], flag: &str| arg_value_in(args.iter().map(|a| a.to_string()), flag);
            assert_eq!(
                value(&["--launch=--browse"], "--launch").as_deref(),
                Some("--browse")
            );
            assert_eq!(value(&["--preset="], "--preset").as_deref(), Some(""));
            assert_eq!(
                value(&["--launch", "steam:570"], "--launch").as_deref(),
                Some("steam:570")
            );
            assert_eq!(value(&["--launch", "--browse"], "--launch"), None);
            assert_eq!(value(&["--launch", "--x", "--launch=y"], "--launch"), None);
            assert_eq!(value(&["--assume=x"], "--as"), None);
            let spec = ["--connect=--resolved-spec=/x:9777"];
            assert_eq!(value(&spec, "--resolved-spec"), None);
        }

        #[test]
        fn a_window_names_its_host_profile_and_title() {
            let title = |profile, launch| window_title("Desk", profile, launch);
            assert_eq!(title(None, None), "Punktfunk · Desk");
            assert_eq!(title(Some("Kid"), None), "Punktfunk · Desk · Kid");
            assert_eq!(
                title(None, Some("steam:570")),
                "Punktfunk · Desk · steam:570"
            );
            let both = title(Some("Kid"), Some("steam:570"));
            assert_eq!(both, "Punktfunk · Desk · Kid · steam:570");
        }

        /// `--stats` is a floor, never a ceiling: it lifts Off to Normal and leaves every
        /// richer chosen tier alone. Both run modes' presenter options AND the per-launch
        /// params read this one rule, which is the point of having it.
        #[test]
        fn the_stats_flag_lifts_off_and_demotes_nothing() {
            assert_eq!(stats_tier_with(V::Off, true), V::Normal);
            assert_eq!(stats_tier_with(V::Off, false), V::Off);
            for chosen in [V::Compact, V::Normal, V::Detailed] {
                assert_eq!(stats_tier_with(chosen, true), chosen);
                assert_eq!(stats_tier_with(chosen, false), chosen);
            }
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn a_mesa_switch_is_appended_once_and_keeps_the_users_own() {
            assert_eq!(
                with_token(None, "video-decode").as_deref(),
                Some("video-decode")
            );
            assert_eq!(
                with_token(Some(""), "video-decode").as_deref(),
                Some("video-decode")
            );
            assert_eq!(
                with_token(Some("sync"), "video-decode").as_deref(),
                Some("sync,video-decode")
            );
            assert_eq!(with_token(Some("sync,video-decode"), "video-decode"), None);
        }

        /// The console reads the file ONCE for its window, so a tier changed between streams
        /// can only reach the overlay by riding the launch. Each tier stored in the settings
        /// comes back unchanged through the rule the launch's params read.
        #[test]
        fn a_launch_carries_the_tier_its_settings_resolved() {
            let mut s = trust::Settings::default();
            for chosen in [V::Off, V::Compact, V::Normal, V::Detailed] {
                s.set_stats_verbosity(chosen);
                assert_eq!(stats_tier_with(s.stats_verbosity(), false), chosen);
            }
        }

        /// Terminal prompting is forbidden whenever stdin already carries `--unlock-stdin` or
        /// `--ctl-stdin`, and otherwise follows `terminal_ready()`.
        #[test]
        fn prompt_is_gated_off_when_stdin_is_owned() {
            assert!(prompt_allowed(false, false, true));
            assert!(!prompt_allowed(true, false, true));
            assert!(!prompt_allowed(false, true, true));
            assert!(!prompt_allowed(false, false, false));
        }

        /// A name gets the full lookup timeout, on a terminal too. A minted id is looked up only
        /// for its unlock, within `ASK_BUDGET`.
        #[test]
        fn a_name_gets_the_full_lookup_and_an_id_the_bounded_one() {
            use pf_client_core::profiles::{ListedProfile, UnlockNeed};
            let rows = || {
                Some(vec![ListedProfile {
                    id: "0123456789ab".into(),
                    display_name: "Alice".into(),
                    accent: None,
                    avatar: None,
                    owner: false,
                    seat: None,
                    legacy_seat: false,
                    unlock: UnlockNeed::Password,
                    person: true,
                }])
            };

            for on_tty in [false, true] {
                let named = as_profile_with(
                    "192.168.1.50",
                    9777,
                    None,
                    "Alice".into(),
                    on_tty,
                    |_, _, _| panic!("a name must keep the full lookup timeout"),
                    |_, _, _| rows(),
                );
                assert_eq!(named.id, "0123456789ab");
                assert_eq!(named.display_name, "Alice");
            }

            let minted = as_profile_with(
                "192.168.1.50",
                9777,
                None,
                "0123456789ab".into(),
                true,
                |_, _, _| rows(),
                |_, _, _| panic!("an id must use the bounded lookup"),
            );
            assert_eq!(minted.id, "0123456789ab");
            assert_eq!(minted.display_name, "Alice");
            assert_eq!(minted.unlock, Some(UnlockNeed::Password));
        }

        /// A locked profile is asked for once, by its display name. An unlock from
        /// `--unlock-stdin` is kept and never asked again. A cancel ends with 0, and three
        /// invalid entries with `CONNECT_FAILED`.
        #[test]
        fn a_locked_profile_is_asked_for_once() {
            use pf_client_core::profiles::UnlockNeed;
            use pf_client_core::unlock_prompt::PromptOutcome;

            let make = |pw: &[u8]| {
                let pw = punktfunk_core::quic::v2::msg::Zeroizing::new(pw.to_vec());
                pf_client_core::unlock::prompt_unlock(pw, false, None).unwrap()
            };
            let found = |unlock: UnlockNeed| LookedUpProfile {
                id: "0123456789ab".into(),
                display_name: "Alice".into(),
                unlock: Some(unlock),
            };
            let alice = || Some("Alice".to_string());
            let sent = |r: Result<(Option<String>, Option<_>), u8>| {
                r.map(
                    |(id, u): (_, Option<punktfunk_core::quic::v2::msg::ProfileUnlock>)| {
                        (id.unwrap(), u.unwrap().secret.to_vec())
                    },
                )
            };

            let typed = resolve_as_unlock(
                alice(),
                None,
                true,
                |_, prompts| {
                    assert!(prompts);
                    found(UnlockNeed::Password)
                },
                |need, name| {
                    assert_eq!((need, name), (UnlockNeed::Password, "Alice"));
                    PromptOutcome::Unlocked(make(b"pw"))
                },
            );
            assert_eq!(sent(typed), Ok(("0123456789ab".into(), b"pw".to_vec())));

            let from_stdin = resolve_as_unlock(
                alice(),
                Some(make(b"from-stdin")),
                false,
                |_, _| found(UnlockNeed::Password),
                |_, _| panic!("must not prompt when the unlock arrived on stdin"),
            );
            assert_eq!(
                sent(from_stdin),
                Ok(("0123456789ab".into(), b"from-stdin".to_vec()))
            );

            for (outcome, code) in [
                (PromptOutcome::Cancelled, 0),
                (PromptOutcome::Exhausted, exit::CONNECT_FAILED),
            ] {
                let ended = resolve_as_unlock(
                    alice(),
                    None,
                    true,
                    |_, _| found(UnlockNeed::Pin),
                    |_, _| outcome,
                );
                assert_eq!(sent(ended), Err(code));
            }
        }

        /// A redial carries no unlock, so a profile this process unlocked once and finds locked
        /// again ends the loop. One it never unlocked may open on the host, and is dialed again.
        #[test]
        fn a_redial_ends_on_a_profile_that_locked_again() {
            use punktfunk_core::reject::RejectReason;
            let failed = |refused, trust_rejected| pf_client_core::pad_session::Failed {
                msg: String::new(),
                trust_rejected,
                refused,
            };
            let locked = || failed(Some(RejectReason::ProfileLocked), false);
            assert!(!redials(&locked(), true));
            assert!(redials(&locked(), false));
            assert!(redials(&failed(None, false), true));
            assert!(!redials(&failed(None, true), false));
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(session_main::run())
}

/// This stub keeps `cargo build --workspace` green elsewhere (the Mac client lives in
/// clients/apple).
#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
    eprintln!(
        "punktfunk-session runs on Linux and Windows — the macOS client lives in clients/apple"
    );
    std::process::exit(2);
}

#[cfg(test)]
mod tests {
    use super::resolve_hdr_enabled;

    // The stored preference cannot advertise HDR through an SDR Windows output.
    // Presentation support remains a separate required device fact.
    #[test]
    fn hdr_requires_the_setting_output_and_presenter() {
        assert!(resolve_hdr_enabled(true, true, || true));
        assert!(!resolve_hdr_enabled(false, true, || panic!()));
        assert!(!resolve_hdr_enabled(true, false, || panic!()));
        assert!(!resolve_hdr_enabled(true, true, || false));
    }

    // Steam names its overlay once per word size. Whatever else is preloaded stays.
    #[cfg(unix)]
    #[test]
    fn only_steams_overlay_leaves_the_preload_list() {
        use std::ffi::{OsStr, OsString};
        let strip = |list: &str| super::preload_without_steam_overlay(OsStr::new(list));
        assert_eq!(
            strip("/s/steamrt64/gameoverlayrenderer.so:/s/steamrt32/gameoverlayrenderer.so"),
            Some(OsString::new())
        );
        assert_eq!(
            strip("/usr/lib/libgamemode.so /s/gameoverlayrenderer.so:/opt/libfoo.so"),
            Some(OsString::from("/usr/lib/libgamemode.so:/opt/libfoo.so"))
        );
        assert_eq!(strip("/usr/lib/libgamemode.so"), None);
        assert_eq!(strip(""), None);
    }
}
