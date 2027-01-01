//! UI-agnostic client plumbing for the desktop shells and the Vulkan session binary
//! (Linux and Windows). Apple targets build only the portable modules the console crate
//! needs; `clients/apple` is the client there.
//!
//! Nothing here may depend on a UI toolkit. Frames reach the screen through `session`'s
//! `SessionHandle` channels and `video`'s `DecodedImage`.
//!
//! Audio is the one per-OS swap: `audio.rs` (PipeWire) vs `audio_wasapi.rs` (WASAPI),
//! selected by `#[path]` so the session pump only names `crate::audio`. `keymap` stays
//! Linux; the session path uses pf-presenter's SDL-scancode table.

// The session pump's decoder-input capture, so `session` keeps naming `crate::au_dump`.
#[cfg(desktop)]
use pf_client_video::au_dump;
#[cfg(all(desktop, target_os = "linux"))]
pub mod audio;
#[cfg(all(desktop, windows))]
#[path = "audio_wasapi.rs"]
pub mod audio;
// Playback counters both audio backends publish. Atomics only: the PipeWire callback is the graph's realtime loop.
#[cfg(desktop)]
pub mod audio_vitals;
// Priority for the client's hot threads: the audio feeders (decode, pad-audio, WASAPI) and the
// video path. rtkit / Realtime portal on Linux, MMCSS on Windows.
#[cfg(desktop)]
pub mod audio_rt;
// mDNS browse of `_punktfunk._udp`. Android folds the same events behind its JNI poll.
// Re-exports `host_list`.
#[cfg(all(
    feature = "discovery",
    any(
        target_os = "linux",
        windows,
        target_os = "android",
        all(target_os = "freebsd", target_vendor = "sie"),
        target_os = "horizon"
    )
))]
pub mod discovery;
#[cfg(desktop)]
pub mod gamepad;
// The advert fold and the saved-host match, without mDNS, so every target folds the same way.
#[cfg(portable)]
pub mod host_list;
// The pad decisions without SDL (routing, feedback, menu cues), so their tests run on the Mac too.
#[cfg(all(test, target_vendor = "apple"))]
#[path = "gamepad"]
mod gamepad {
    mod cue;
    mod feedback;
    mod numbers;
    mod route;
}
// Raw DualSense effects packets, for every client whose pads are SDL's.
#[cfg(portable)]
pub mod ds5;
// Player numbers on controllers: the rules every pad stack shares, and the remembered order.
#[cfg(portable)]
pub mod players;
// Sides of a split screen: who owns which part of the window, and who steers which side.
#[cfg(portable)]
pub mod sides;
// Menu-event synthesizer and pad descriptors. Desktop `gamepad` re-exports them; Android feeds the same synthesizer from Kotlin samples (`design/android-skia-console-port.md`).
#[cfg(portable)]
pub mod menu_nav;
#[cfg(portable)]
pub mod menu_sound;
// Audio-format vocabulary (`session` re-exports). Split out so the platform-bound modules stay platform-bound.
#[cfg(portable)]
pub mod audio_format;
// Stored decoder-pref migration, for the Skia settings screen on every target.
#[cfg(portable)]
pub use punktfunk_core::decoder_pref;
// Console actions, pointer input, and session phases. Shared by the Vulkan overlay and the Android GL host.
#[cfg(portable)]
pub mod console;
#[cfg(all(desktop, target_os = "linux"))]
pub mod keymap;
// Library model (`GameEntry`, `Artwork`, running set) is portable; the ureq fetches need `fetch`.
#[cfg(portable)]
pub mod library;
// Library sort/group policy, shared by every Rust shell so the console and the two desktop
// dialogs cannot drift into three orders. Apple and Android port the same file.
#[cfg(portable)]
pub mod collate;
// Per-host catalog cache, so a library screen has titles to show while a sleeping host boots.
#[cfg(desktop)]
pub mod library_cache;
// Poster bytes on disk behind the shells' texture maps, so the cached catalog above has covers.
#[cfg(desktop)]
pub mod art_cache;
/// A network check's findings in words, for every shell.
pub mod findings;
// A file send in words: why one can't start, how far it is, how it ended.
#[cfg(all(portable, not(target_family = "wasm")))]
pub mod file_send;
// Host power actions (`design/host-actions.md`). Android gets the row type and labels; ureq needs `fetch` (Android uses OkHttp).
#[cfg(portable)]
pub mod host_actions;
// A sentence the host sent by the id of its message, worded in this app's language.
#[cfg(portable)]
pub mod host_text;
// Which host screen this device streams (`design/screen-pick.md`); ureq needs `fetch`.
#[cfg(portable)]
pub mod display_targets;
// Log ring (note/render, std only) on every platform. `send_to_host` needs `fetch`;
// Android posts via OkHttp (`SendLogs`).
#[cfg(portable)]
pub mod logring;
// `punktfunk://` grammar (`design/client-deep-links.md`). One parser/emitter, held to the Swift/Kotlin ports by a shared vector file.
#[cfg(portable)]
pub mod deeplink;
// Where a bare launch opens (`design/default-host.md`). One resolver, held to the Swift/Kotlin ports by a shared vector file.
#[cfg(portable)]
pub mod start;
// The connect decisions without a process: dial target, trust and exit routes, outcome, wake cadence.
#[cfg(portable)]
pub mod connect;
// Connect plans, the session spawn + stdout contract, the blocking wake (`design/client-architecture-split.md`). Re-exports `connect`.
#[cfg(desktop)]
pub mod orchestrate;
// What a parent writes to a running session's stdin, and the session's answers.
#[cfg(desktop)]
pub mod session_control;
// Session grant snapshot, overlay chip, and AccessUpdate toast (`design/per-client-access.md`).
// Presentation only; Apple/Android mirror the rules.
#[cfg(fetch)]
pub mod access;
// Host OS-identity from mDNS `os=` TXT: sanitize + icon-walk order. Apple/Android mirror it rather than link it.
pub mod os;
// Real gamescope compositor check. Built everywhere so callers stay cfg-free; off Linux the answer is no.
pub mod gamescope;
// Gamescope overlay-owns-controller signal. SDL's focus gate cannot provide it in Gaming Mode; this drives the gamepad input mask.
#[cfg(all(desktop, target_os = "linux"))]
pub mod overlay_focus;
// The desktop's reduce-motion switch, for the console to follow.
#[cfg(desktop)]
pub mod os_prefs;
// Omarchy theme (state-dir file + palette). GTK recolour and the session follow-system palette both build from it.
#[cfg(all(desktop, target_os = "linux"))]
pub mod omarchy;
// Opt-in Omarchy menu rows (Super+Space), synced from the known-hosts store by every binary that mutates it.
#[cfg(all(desktop, target_os = "linux"))]
pub mod omarchy_menu;
// Lucide path data shared by Skia and GTK so a mark cannot differ between them.
pub mod lucide;
pub mod overlay_actions;
// sRGB mixes and WCAG contrast for every client theme, the console's included.
pub mod rgb;
pub mod ring;
// In-stream shortcuts: the bindings, their engine and the reference rows.
pub mod shortcuts;
// A Switch Pro's rumble reports from the host, paced for SDL's effect call.
#[cfg(portable)]
pub mod switch_rumble;
// The console's haptic cues: how each one feels, and a renderer per kind of actuator.
#[cfg(portable)]
pub mod haptics;
// DualSense voice-coil + speaker on the pad's 4-ch device (0xD1 plane): correlation, per-session renderer, tier-A registry the gamepad worker feeds.
#[cfg(desktop)]
pub mod pad_audio;
// One bounded PipeWire registry query, for the device pickers and the pad-audio graph walks.
#[cfg(all(desktop, target_os = "linux"))]
mod pw_oneshot;
// Raw HID beside an SDL slot: Steam Controller 2 passthrough, the descriptor log, the DualSense Bluetooth audio writer.
#[cfg(desktop)]
mod sc2_capture;
// Override catalog + connect-time resolver (`design/client-settings-profiles.md`). Bindings live on `trust`'s host records.
#[cfg(portable)]
pub mod presets;
// A pad session's dial: this device as a controller for a host, with no picture.
#[cfg(desktop)]
pub mod pad_session;
#[cfg(desktop)]
pub mod session;
// The `Settings` model and the preset resolver; `trust` re-exports them.
#[cfg(portable)]
pub mod settings;
// One decode-less connect and one host burst — the shared half of every "Test network
// speed…" row. The caller names the codecs it decodes; Android measures through its own JNI
// session instead.
#[cfg(fetch)]
pub mod speed;
// The XDG and System32 path rules, as the host's pf-paths applies them.
mod paths;
#[cfg(portable)]
pub mod trust;
// Profiles on a box and the picker rule every shell shares (`design/profiles-and-seats.md` §10).
#[cfg(portable)]
pub mod profiles;
// "Hide for me": a title off the shelf of the profile this device plays as, and back.
#[cfg(portable)]
pub mod hide;
// The unlock of a profile on a person's own account: prompt, device key, refusal.
#[cfg(portable)]
pub mod unlock;
// Terminal unlock prompt for `--as` on Linux, shared by `punktfunk` and `punktfunk-session`.
#[cfg(desktop)]
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "only Linux prompts")
)]
pub mod unlock_prompt;
// The `host_sort` / `host_grouping` order every shell on a device shares.
#[cfg(portable)]
pub mod host_order;
#[cfg(portable)]
pub mod host_status;
// A library's sections, favorites and play captions, shared the same way.
#[cfg(portable)]
pub mod library_layout;
#[cfg(portable)]
pub mod library_rows;
// The wide pictures and logos a console page asks for, answered the same way by every shell.
#[cfg(portable)]
pub mod picture_desk;
// The client's own update check and install, on Linux and Windows. The Mac client updates
// through `clients/apple`.
#[cfg(desktop)]
pub mod update;
// OS clipboard bridge for the session client (`design/clipboard-and-file-transfer.md`): Win32 or SDL3.
#[cfg(desktop)]
pub mod clipboard;
// The refresh rate a Windows monitor shows, Dynamic refresh rate included. Tests run anywhere.
#[cfg(any(all(desktop, windows), test))]
pub mod display_rate;
// The decode ladder lives in pf-client-video; these keep the `video` and `video_*` paths.
#[cfg(desktop)]
pub use pf_client_video as video;
#[cfg(all(desktop, feature = "pyrowave"))]
pub use pf_client_video::video_pyrowave;
#[cfg(all(desktop, target_os = "linux"))]
pub use pf_client_video::video_vaapi_native;
#[cfg(any(desktop, all(feature = "d3d11va", windows)))]
pub use pf_client_video::{video_color, video_csc_spv, video_types, video_upscale, video_vk};
#[cfg(all(feature = "d3d11va", windows))]
pub use pf_client_video::{video_d3d11, video_d3d11_native};

#[cfg(all(desktop, target_os = "linux"))]
pub mod nvidia_flatpak;
#[cfg(all(desktop, target_os = "linux"))]
pub mod screen_hold;
#[cfg(all(desktop, target_os = "linux"))]
pub mod wifi_lock;
pub mod wol;

/// The `PUNKTFUNK_*` switch grammar every process shares.
pub use punktfunk_core::env_on;
