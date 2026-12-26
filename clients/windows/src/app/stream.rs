//! The stream status page: streams run in the spawned `punktfunk-session` child's own window,
//! so the shell shows a status card in the app's card language — host header, the child's live
//! stats window as a chip row + stage lines, the in-window shortcuts, and a Disconnect. A pad
//! session opens no window, and its card says how to leave.

use super::style::{card, edges, host_tile, hstack, icon_button, muted, pill, text};
use super::style::{uniform, vstack, Pill, Tile};
use pf_client_core::overlay_actions::SlotId;
use pf_client_core::shortcuts::{Action, Device};
use pf_fluent::{Palette, Token};
use pf_l10n::{client, common, desktop};
use std::sync::Arc;
use std::time::Duration;
use windows_reactor::*;

/// How long a pad session has to tell the host it leaves before it is killed.
const DISCONNECT_GRACE: Duration = Duration::from_secs(2);

/// What the session child last reported, held in root state and passed down as a prop. Each
/// spawn starts it empty.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct HudSample {
    /// `None` before the child's first stats window.
    pub(crate) stats: Option<punktfunk_core::hud::StatsSnapshot>,
    /// Whether the host's sound is off here. `None` unless a pad session's host can send it.
    pub(crate) muted: Option<bool>,
}

/// The card's head: the host's tile, then `title` over one line of detail.
fn header(pal: &Palette, host: &str, title: &str, line: &str) -> View {
    Grid::new()
        .children((
            // No OS mark: the request carries no OS chain, so the tile shows the host's initial.
            host_tile(pal, host, "", Tile::Lit, 44.0)
                .grid_column(0)
                .vertical_alignment(VerticalAlignment::Center),
            vstack((
                text(title)
                    .font_size(18.0)
                    .font_weight(FontWeight::SEMI_BOLD),
                muted(pal, line).font_size(12.0),
            ))
            .spacing(2.0)
            .grid_column(1)
            .vertical_alignment(VerticalAlignment::Center)
            .margin(edges(12.0, 0.0, 0.0, 0.0)),
        ))
        .columns([GridLength::Auto, GridLength::STAR])
        .into()
}

/// A pad session's sound switch, drawn as a settings row. A flip asks the child, and `on` is what
/// the child last reported: the page sets the switch back to it at the next draw.
fn sound_row(pal: &Palette, ctx: &Arc<super::AppCtx>, on: bool) -> View {
    let ctx = ctx.clone();
    let switch = ToggleSwitch::new()
        .is_on(on)
        .on_content(common::common_on())
        .off_content(common::common_off())
        .automation_name(client::controller_sound())
        .on_toggled(move |on: bool| ctx.shared.session.lock().unwrap().mute(!on));
    let hint = client::controller_sound_hint();
    super::settings::described_labeled(pal, client::controller_sound(), switch, hint)
}

/// `body` over Disconnect, in one centred card. Disconnect ends the child; its exit event (the
/// reader thread) navigates to the host list, exactly like the session window closing. The card
/// is sized like the app's dialogs — Stretch + max_width (the `page` pattern) instead of a fixed
/// width, so a narrow window shrinks it instead of clipping it.
fn status_card(ctx: &Arc<super::AppCtx>, mut body: Vec<View>) -> View {
    let ctx = ctx.clone();
    let end = move || {
        let session = ctx.shared.session.lock().unwrap();
        session.terminate(DISCONNECT_GRACE);
    };
    body.push(
        icon_button("x", common::common_disconnect())
            .on_click(end)
            .margin(edges(0.0, 6.0, 0.0, 0.0))
            .into(),
    );
    Border::new()
        .content(card(vstack(body).spacing(12.0)))
        .max_width(520.0)
        .margin(uniform(24.0))
        .vertical_alignment(VerticalAlignment::Center)
        .into()
}

/// The Stream screen: the stream runs in the punktfunk-session child's own
/// window, so the shell shows a status card in the app's card language — monogram +
/// host header, the child's live stats window as a chip row + stage lines, the
/// in-window shortcuts, and a Disconnect. A pad session's card reads as the host's own does,
/// says how a controller leaves and has the sound switch where the host can send its sound. This
/// window is up meanwhile, so `status` shows there too: why a link was turned away.
pub(crate) fn session_page(
    pal: &Palette,
    ctx: &Arc<super::AppCtx>,
    hud: &HudSample,
    status: &str,
) -> View {
    let target = ctx.shared.target.lock().unwrap().clone();
    let host = target.host.name.clone();
    // The settings this launch resolved, so a preset's own shortcuts are the ones named.
    let (launched, _) = pf_client_core::settings::effective_settings(
        target.host.asked(),
        &target.host.addr,
        target.host.port,
        target.preset.as_deref(),
        target.launch.as_deref(),
    );
    let sc = super::shortcuts::resolved(&launched);
    let key = |slot: SlotId| sc.hint(&Action::Slot(slot), Device::Keyboard);
    let browse = ctx.shared.browse.load(std::sync::atomic::Ordering::SeqCst);
    // The console leaves the last connect's request in place.
    if target.controller && !browse {
        let line = client::hostcard_status_controller();
        let leave = pf_client_core::pad_session::leave_line(&sc.to_json(), false);
        let said = Some(status.to_string()).filter(|s| !s.is_empty());
        let words = leave.into_iter().chain(said);
        let words = words.map(|s| muted(pal, s).text_wrapping(TextWrapping::Wrap).into());
        let mut body = vec![header(pal, &host, &host, line)];
        body.extend(words);
        body.extend(hud.muted.map(|muted| sound_row(pal, ctx, !muted)));
        return status_card(ctx, body);
    }
    let title = match (browse, host.is_empty()) {
        (true, true) => desktop::desktop_stream_console_library().to_string(),
        (true, false) => desktop::desktop_stream_console_library_host(&host),
        (false, true) => desktop::desktop_stream_streaming().to_string(),
        (false, false) => desktop::desktop_stream_streaming_to(&host),
    };

    // Header: monogram + title + the one thing worth knowing (where the video went).
    let head = header(pal, &host, &title, desktop::desktop_stream_own_window());

    // The child's latest window in the vocabulary the user picked: line one becomes a chip
    // row (the decode path gets the status colour), the rest dim lines.
    let mut body: Vec<View> = vec![head];
    match &hud.stats {
        None => {
            // The child prints stats only while its overlay is on (the Settings tier, or the
            // Statistics shortcut) — say so instead of waiting forever. Browse idles in the
            // library between launches, so no stats there is simply normal: no line.
            let msg = if launched.show_stats {
                Some(desktop::desktop_stream_stats_waiting().to_string())
            } else {
                key(SlotId::Stats)
                    .or_else(|| sc.hint(&Action::Slot(SlotId::Stats), Device::Pad))
                    .map(|keys| desktop::desktop_stream_stats_off(&keys))
            };
            if let Some(msg) = msg.filter(|_| !browse) {
                body.push(
                    text(msg)
                        .font_size(11.0)
                        .foreground(pal.get(Token::SecondaryText))
                        .into(),
                );
            }
        }
        Some(snap) => {
            use punktfunk_core::hud::{format, StatsVerbosity};
            let advanced = ctx.settings.lock().unwrap().advanced_stats;
            let mut lines = format(snap, StatsVerbosity::Detailed, advanced).into_iter();
            if let Some(first) = lines.next() {
                let chips: Vec<View> = first
                    .fields
                    .iter()
                    .map(|c| c.trim())
                    .filter(|c| !c.is_empty())
                    .map(|c| {
                        let kind = match c {
                            _ if c != snap.decoder => Pill::Neutral,
                            "software" => Pill::Info,
                            _ => Pill::Good,
                        };
                        pill(pal, c, kind).into()
                    })
                    .collect();
                body.push(hstack(chips).spacing(6.0).into());
            }
            for line in lines {
                body.push(
                    text(&line.text)
                        .font_size(11.0)
                        .foreground(pal.get(Token::SecondaryText))
                        .into(),
                );
            }
        }
    }

    // The in-window keys as this launch binds them; an action with no key drops out.
    let keys = [
        sc.hint(&Action::Ring, Device::Keyboard)
            .map(|k| desktop::desktop_shortcut_quick_actions(&k)),
        key(SlotId::ReleaseInput).map(|k| desktop::desktop_shortcut_release_input(&k)),
        key(SlotId::EndStream).map(|k| desktop::desktop_capture_disconnect(&k)),
        key(SlotId::Stats).map(|k| desktop::desktop_capture_stats(&k)),
        key(SlotId::Fullscreen).map(|k| desktop::desktop_shortcut_fullscreen(&k)),
    ];
    body.push(
        text(
            keys.into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" \u{00B7} "),
        )
        .font_size(11.0)
        .text_wrapping(TextWrapping::Wrap)
        .foreground(pal.get(Token::SecondaryText))
        .margin(edges(0.0, 4.0, 0.0, 0.0))
        .into(),
    );
    status_card(ctx, body)
}
