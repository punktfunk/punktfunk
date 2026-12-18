//! The Windows-only halves of the host: the SCM service, the per-user tray, the installer
//! work (`driver`, `web`), the interactive-session spawn, and the process entry hooks
//! ([`entry`]). `main.rs` re-imports the flat modules so `crate::install::*`
//! keeps its historic path; `entry` is the one seam `main` calls through.

// The Windows-only devtests; the cross-platform ones stay in `crate::devtest`.
pub(crate) mod devtest;
pub(crate) mod entry;
// The IDD-push manager's session touch points; every other OS gets the no-op twin in `main.rs`.
pub(crate) mod idd;
// Pause NVIDIA Instant Replay while it shares the encoder with a stream; resume after.
pub(crate) mod instant_replay;
// One AppContainer per plugin: its profile, its package SID, and the spawn inside it.
pub(crate) mod app_container;
// GameInput's background-input quirk for each app a seat starts (`seat_background_input`).
pub(crate) mod background_input;
pub(crate) mod capture_worker;
// Take-turns profiles: which account holds the console, and the `tscon` switch to another.
pub(crate) mod console;
pub(crate) mod folder_ace;
// WM_CLOSE on the interactive desktop, then TerminateProcess.
pub(crate) mod game_term;
pub(crate) mod install;
pub(crate) mod interactive;
// A seat's person asks its host for a console ticket here.
pub(crate) mod person_pipe;
pub(crate) mod plugin_pipe;
pub(crate) mod registry_ace;
// The plugin runner's scheduled task, read without PowerShell.
pub(crate) mod sched_task;
pub(crate) mod service;
// The console user's theme values, read for `mgmt::theme` — which forbids the `unsafe` they need.
pub(crate) mod theme;
// Per-user tray start/stop/status, and the watch that restarts a tray that dies.
pub(crate) mod tray;

/// A secret the host did not write is not a credential. Only Windows can be pre-planted:
/// `%ProgramData%` grants Users create, while the Unix config dir is 0700 from birth.
pub(crate) mod planted {
    pub(crate) use pf_paths_win::quarantine_planted_secret;
}
