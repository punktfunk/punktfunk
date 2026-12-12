//! The attached session's keyboard layout: an autologin gamescope session's Xwayland starts
//! with the `us` layout, and the host sets the box's own layout on it.

/// Explicit-off kill switch for [`sync_session_keyboard_layout`].
const LAYOUT_SYNC_ENV: &str = "PUNKTFUNK_SESSION_LAYOUT";
/// `setxkbmap` talks to a local X server; anything slower than this is a server that is not
/// answering, and the connecting client is waiting on us.
const LAYOUT_SYNC_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// Attach path: autologin Xwayland is born `us`; `spawn::xkb_env` never reaches it.
/// Xwayland only — Wayland-native clients take the compositor keymap (`+pfhdr8`). Off via
/// `PUNKTFUNK_SESSION_LAYOUT`.
pub(super) fn sync_session_keyboard_layout() {
    if pf_host_config::env_on(LAYOUT_SYNC_ENV) == Some(false) {
        return;
    }
    let resolved = pf_host_config::layout::system_layout();
    let Some(layout) = resolved.names.layout.as_deref() else {
        return;
    };
    let targets = super::xwayland_cursor_targets(None);
    if targets.is_empty() {
        return;
    }
    let non_empty = |v: &Option<String>| v.as_deref().filter(|s| !s.is_empty()).map(str::to_owned);
    for (dpy, xauth) in targets {
        let mut cmd = std::process::Command::new("setxkbmap");
        cmd.args(["-display", &dpy, "-layout", layout]);
        if let Some(v) = non_empty(&resolved.names.variant) {
            cmd.args(["-variant", &v]);
        }
        if let Some(m) = non_empty(&resolved.names.model) {
            cmd.args(["-model", &m]);
        }
        // Only when configured: `-option ""` is setxkbmap's CLEAR, not its no-op.
        if let Some(o) = non_empty(&resolved.names.options) {
            cmd.args(["-option", &o]);
        }
        if let Some(xa) = &xauth {
            cmd.env("XAUTHORITY", xa);
        }
        match crate::proc::status_within(&mut cmd, LAYOUT_SYNC_BUDGET) {
            Ok(st) if st.success() => tracing::info!(
                display = %dpy,
                layout = %resolved.names.describe(),
                source = %resolved.source,
                "gamescope: aligned the session's keyboard layout with the box"
            ),
            Ok(st) => tracing::warn!(
                display = %dpy,
                status = ?st.code(),
                "gamescope: setxkbmap rejected the box's layout — the session keeps its own"
            ),
            // Typically "setxkbmap is not installed". Not fatal: only a non-US keyboard notices,
            // and +pfhdr8 gamescope handles that without this path.
            Err(e) => tracing::warn!(
                display = %dpy,
                error = %e,
                layout = %resolved.names.describe(),
                "gamescope: session keyboard layout not set (is setxkbmap installed?)"
            ),
        }
    }
}
