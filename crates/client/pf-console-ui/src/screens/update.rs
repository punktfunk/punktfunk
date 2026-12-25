//! This app's update: the About row's words, and the screen the row and the home tile open.
//! The screen shows how far an install got, what installing does, and what the version
//! changes, and reads [`crate::Device::update`] each frame, so progress shows as it happens.

use crate::glyphs::{Hint, HintKey};
use crate::model::{AppUpdate, ConsoleCmd, UpdateAsk, UpdateEnd, UpdateHow, UpdatePhase};
use crate::pointer::Pointer;
use crate::screens::licenses::wrap;
use crate::screens::{Ctx, Outbox, Screen, ScreenView};
use crate::theme::{Fonts, Tone, Type};
use crate::widgets::{bleed_view, soft_scroll, Flick};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use pf_l10n::{client as m, common, console};
use skia_safe::{Canvas, Rect};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Style {
    /// Where the install stands.
    Status,
    Body,
    /// What installing does.
    Fact,
    /// A command or an address to type elsewhere.
    Code,
    /// Why an install failed.
    Fine,
    Heading,
}

impl Style {
    fn look(self) -> (Type, Tone) {
        match self {
            Style::Status | Style::Heading => (Type::STRONG, Tone::FULL),
            Style::Body => (Type::BODY, Tone::TEXT),
            Style::Fact => (Type::BODY, Tone::SECOND),
            Style::Code => (Type::VALUE, Tone::FULL),
            Style::Fine => (Type::FINE, Tone::THIRD),
        }
    }

    fn line_height(self, k: f64) -> f64 {
        self.look().0.size * 1.45 * k
    }
}

/// What a host with no updater, or none yet, reads as.
static IDLE: AppUpdate = AppUpdate {
    auto_check: false,
    check_locked: false,
    phase: UpdatePhase::Idle,
    offer: None,
    notice: false,
};

/// The updater as `device` last heard it.
pub(crate) fn view(device: &crate::Device) -> &AppUpdate {
    device.update.as_ref().unwrap_or(&IDLE)
}

/// The Update row's label and the note under it: where the updater stands. The screen
/// tells the rest.
pub(crate) fn row_text(u: &AppUpdate) -> (String, Option<String>) {
    let version = u.offer.as_ref().map(|o| o.version.as_str());
    let label = match (&u.phase, version) {
        (UpdatePhase::Installing(Some(p)), _) => m::appupdate_downloading(p),
        (UpdatePhase::Installing(None), _) => m::appupdate_installing().into(),
        (UpdatePhase::Checking, _) => m::appupdate_checking().into(),
        (UpdatePhase::Ended(UpdateEnd::Installed), Some(v)) => m::appupdate_installed(v),
        (UpdatePhase::Ended(UpdateEnd::RestartComputer), _) => {
            m::appupdate_restart_computer().into()
        }
        (UpdatePhase::Ended(UpdateEnd::NotYetAvailable), Some(v)) => m::appupdate_not_yet(v),
        (UpdatePhase::Ended(UpdateEnd::Failed(why)), _) => {
            return (m::appupdate_failed().into(), Some(why.clone()))
        }
        (_, Some(v)) => m::appupdate_available(v),
        (UpdatePhase::UpToDate, _) => m::appupdate_up_to_date().into(),
        (UpdatePhase::CheckFailed(why), _) => {
            return (m::appupdate_check_failed().into(), Some(why.clone()))
        }
        _ => m::appupdate_check_now().into(),
    };
    (label, None)
}

/// What OK on the Update row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowPress {
    /// Opens the update screen on the version a check found.
    Open,
    Check,
    /// A check is running.
    Wait,
}

pub(crate) fn row_press(u: &AppUpdate) -> RowPress {
    match (&u.phase, &u.offer) {
        (UpdatePhase::Checking, _) => RowPress::Wait,
        (_, Some(_)) => RowPress::Open,
        _ => RowPress::Check,
    }
}

/// The update screen over the version on offer, when there is one.
pub(crate) fn open(u: &AppUpdate) -> Option<Screen> {
    let offer = u.offer.as_ref()?;
    Some(Screen::Update(UpdateScreen::new(&offer.version)))
}

/// The screen's lines before wrapping: where an install stands, what installing does, then the
/// notes.
fn lines(u: &AppUpdate) -> Vec<(Style, String)> {
    let mut out = Vec::new();
    let Some(offer) = &u.offer else {
        return out;
    };
    let v = &offer.version;
    let mut push = |style: Style, text: String| out.push((style, text));
    match &u.phase {
        UpdatePhase::Installing(Some(p)) => push(Style::Status, m::appupdate_downloading(p)),
        UpdatePhase::Installing(None) => push(Style::Status, m::appupdate_installing().into()),
        UpdatePhase::Ended(UpdateEnd::Installed) => push(Style::Status, m::appupdate_installed(v)),
        UpdatePhase::Ended(UpdateEnd::RestartComputer) => {
            push(Style::Status, m::appupdate_restart_computer().into())
        }
        UpdatePhase::Ended(UpdateEnd::NotYetAvailable) => {
            push(Style::Status, m::appupdate_not_yet(v))
        }
        UpdatePhase::Ended(UpdateEnd::Command(cmd)) => {
            push(Style::Status, m::appupdate_run_command().into());
            push(Style::Code, cmd.clone());
        }
        UpdatePhase::Ended(UpdateEnd::Failed(why)) => {
            push(Style::Status, m::appupdate_failed().into());
            push(Style::Fine, why.clone());
        }
        _ => {}
    }
    match &offer.how {
        UpdateHow::Install => {
            push(Style::Fact, m::appupdate_restarts_app().into());
            if offer.restarts_host {
                push(Style::Fact, m::appupdate_restarts_host().into());
            }
        }
        UpdateHow::Command(cmd) => {
            push(Style::Body, m::appupdate_run_command().into());
            push(Style::Code, cmd.clone());
        }
        UpdateHow::Download(url) => {
            push(Style::Body, console::console_update_download_page().into());
            push(Style::Code, url.clone());
        }
        UpdateHow::Elsewhere => {}
    }
    if !offer.notes.is_empty() {
        push(Style::Body, String::new());
        push(Style::Heading, m::appupdate_notes().into());
        for line in &offer.notes {
            push(Style::Body, line.clone());
        }
    }
    out
}

/// The command this screen offers to copy: the one an install ended on, else the one the
/// offer names.
fn command(u: &AppUpdate) -> Option<&str> {
    match (&u.phase, &u.offer.as_ref()?.how) {
        (UpdatePhase::Ended(UpdateEnd::Command(cmd)), _) | (_, UpdateHow::Command(cmd)) => {
            Some(cmd)
        }
        _ => None,
    }
}

/// Update now applies: this device installs the offer, and no install runs or has ended in a
/// way a second try cannot change.
fn installs(u: &AppUpdate) -> bool {
    let offered = (u.offer.as_ref()).is_some_and(|o| o.how == UpdateHow::Install);
    offered
        && match &u.phase {
            UpdatePhase::Installing(_) => false,
            UpdatePhase::Ended(end) => {
                matches!(end, UpdateEnd::NotYetAvailable | UpdateEnd::Failed(_))
            }
            _ => true,
        }
}

/// Back sets the offer aside: nothing was installed or tried yet.
fn says_later(u: &AppUpdate) -> bool {
    !matches!(u.phase, UpdatePhase::Installing(_) | UpdatePhase::Ended(_))
}

pub(crate) struct UpdateScreen {
    version: String,
    /// What the lines were laid out from: the update, the width and the scale.
    laid: Option<(AppUpdate, f32, f64)>,
    lines: Vec<(Style, String)>,
    /// Each line's top, plus the total height last, px.
    tops: Vec<f64>,
    flick: Flick,
    /// Update now was pressed and the updater has not answered: a second press does nothing.
    asked: bool,
}

impl UpdateScreen {
    pub(crate) fn new(version: &str) -> UpdateScreen {
        UpdateScreen {
            version: version.into(),
            laid: None,
            lines: Vec::new(),
            tops: Vec::new(),
            flick: Flick::default(),
            asked: false,
        }
    }

    fn layout(&mut self, u: &AppUpdate, fonts: &Fonts, width: f32, k: f64) {
        self.lines.clear();
        self.tops.clear();
        let mut y = 0.0;
        for (style, text) in lines(u) {
            let text_at = fonts.at(style.look().0, k);
            for piece in wrap(&text, width, |s| text_at.measure(s)) {
                self.tops.push(y);
                y += style.line_height(k);
                self.lines.push((style, piece));
            }
        }
        self.tops.push(y);
        self.flick.content_h = y;
    }
}

impl ScreenView for UpdateScreen {
    fn title(&self) -> String {
        m::appupdate_title(&self.version)
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let u = view(ctx.device);
        match ev {
            MenuEvent::Confirm if installs(u) && !self.asked && !ctx.streaming => {
                fx.cmds.push(ConsoleCmd::AppUpdate(UpdateAsk::Install));
                self.asked = true;
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Secondary => match command(u) {
                Some(cmd) => {
                    fx.copy = Some(cmd.into());
                    fx.toast = Some(m::appupdate_copied().into());
                    Some(MenuPulse::Confirm)
                }
                None => Some(MenuPulse::Boundary),
            },
            MenuEvent::Back => {
                if says_later(u) {
                    fx.cmds.push(ConsoleCmd::AppUpdate(UpdateAsk::Later));
                }
                fx.pop();
                None
            }
            MenuEvent::Confirm => Some(MenuPulse::Boundary),
            _ => self.flick.menu(ev),
        }
    }

    fn pointer(&mut self, p: Pointer, _ctx: &mut Ctx, _fx: &mut Outbox) -> bool {
        self.flick.pointer(p);
        true
    }

    fn pan(&mut self, p: Pointer) -> bool {
        self.flick.pan(p)
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let u = view(ctx.device);
        let mut hints = vec![Hint::new(HintKey::Adjust, console::console_hint_page())];
        if command(u).is_some() {
            hints.push(Hint::new(HintKey::Secondary, m::appupdate_copy()));
        }
        if installs(u) && !self.asked && !ctx.streaming {
            hints.push(Hint::new(HintKey::Confirm, m::appupdate_now()));
        }
        let back = match says_later(u) {
            true => m::appupdate_later(),
            false => common::common_done(),
        };
        hints.push(Hint::new(HintKey::Back, back));
        hints
    }

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let ui = ctx.ui;
        let (left, right) = (
            f64::from(rect.left) + ui.edge(k),
            f64::from(rect.right) - ui.edge(k),
        );
        let width = (right - left) as f32;
        let u = view(ctx.device);
        let same = |(laid, w, s): &(AppUpdate, f32, f64)| laid == u && *w == width && *s == k;
        if !self.laid.as_ref().is_some_and(same) {
            if self.laid.as_ref().is_some_and(|(laid, ..)| laid != u) {
                self.asked = false;
            }
            self.layout(u, fonts, width, k);
            self.laid = Some((u.clone(), width, k));
        }
        self.flick.view_h = f64::from(rect.height());
        self.flick.step = Style::Body.line_height(k);
        self.flick.reduced = ui.reduce_motion;
        if self.flick.tick(dt) {
            ui.el.set_past_end();
        }

        // As on the licences: under the trays the text runs on and they blur it; without them
        // it fades at its own edges.
        let view = bleed_view(canvas, rect);
        let paint = || {
            let top = f64::from(rect.top) - self.flick.scroll;
            for ((style, text), y) in self.lines.iter().zip(&self.tops) {
                let y = top + y;
                let lh = style.line_height(k);
                if y + lh < f64::from(view.top) || y > f64::from(view.bottom) {
                    continue;
                }
                let (look, tone) = style.look();
                let baseline = y + lh * 0.72;
                fonts
                    .at(look, k)
                    .draw(canvas, text, left, baseline, ui.ink(tone));
            }
        };
        if crate::blur::active() {
            paint();
        } else {
            soft_scroll(canvas, ui, view, view, self.flick.scrolled(), k, paint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::UpdateOffer;

    fn offered(how: UpdateHow, phase: UpdatePhase) -> AppUpdate {
        AppUpdate {
            phase,
            offer: Some(UpdateOffer {
                version: "1.2.0".into(),
                notes: vec!["Faster pairing".into()],
                how,
                restarts_host: false,
            }),
            notice: true,
            ..AppUpdate::default()
        }
    }

    #[test]
    fn the_row_answers_every_check_by_hand() {
        let idle = AppUpdate::default();
        assert_eq!(row_press(&idle), RowPress::Check);
        let checking = AppUpdate {
            phase: UpdatePhase::Checking,
            ..AppUpdate::default()
        };
        assert_eq!(row_press(&checking), RowPress::Wait);
        let current = AppUpdate {
            phase: UpdatePhase::UpToDate,
            ..AppUpdate::default()
        };
        assert_eq!(row_text(&current).0, m::appupdate_up_to_date());
        let failed = AppUpdate {
            phase: UpdatePhase::CheckFailed("dns".into()),
            ..AppUpdate::default()
        };
        assert_eq!(
            row_text(&failed),
            (m::appupdate_check_failed().into(), Some("dns".into()))
        );
        let found = offered(UpdateHow::Install, UpdatePhase::Idle);
        assert_eq!(row_text(&found).0, m::appupdate_available("1.2.0"));
        assert_eq!(row_press(&found), RowPress::Open);
    }

    #[test]
    fn update_now_waits_out_a_running_install_and_offers_a_retry() {
        assert!(installs(&offered(UpdateHow::Install, UpdatePhase::Idle)));
        assert!(!installs(&offered(
            UpdateHow::Install,
            UpdatePhase::Installing(Some(4))
        )));
        let failed = UpdatePhase::Ended(UpdateEnd::Failed("disk full".into()));
        assert!(installs(&offered(UpdateHow::Install, failed)));
        let reboot = UpdatePhase::Ended(UpdateEnd::RestartComputer);
        assert!(!installs(&offered(UpdateHow::Install, reboot)));
        let typed = UpdateHow::Command("sudo apt upgrade".into());
        assert!(!installs(&offered(typed, UpdatePhase::Idle)));
    }

    #[test]
    fn a_failed_install_says_so_then_why() {
        let u = offered(
            UpdateHow::Install,
            UpdatePhase::Ended(UpdateEnd::Failed("disk full".into())),
        );
        let got = lines(&u);
        assert_eq!(got[0], (Style::Status, m::appupdate_failed().into()));
        assert_eq!(got[1], (Style::Fine, "disk full".into()));
        assert!(got.contains(&(Style::Body, "Faster pairing".into())));
        assert!(!says_later(&u));
    }

    #[test]
    fn a_command_is_shown_and_copied() {
        let u = offered(
            UpdateHow::Command("sudo pacman -Syu".into()),
            UpdatePhase::Idle,
        );
        assert!(lines(&u).contains(&(Style::Code, "sudo pacman -Syu".into())));
        let mut settings = pf_client_core::trust::Settings::default();
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            update: Some(u),
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = UpdateScreen::new("1.2.0");
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Secondary, &mut ctx, &mut fx);
        assert_eq!(fx.copy.as_deref(), Some("sudo pacman -Syu"));
        // Nothing installs here, so OK does nothing and Back sets the version aside.
        let pulse = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        s.menu(MenuEvent::Back, &mut ctx, &mut fx);
        assert_eq!(fx.cmds, vec![ConsoleCmd::AppUpdate(UpdateAsk::Later)]);
    }

    #[test]
    fn update_now_asks_once() {
        let mut settings = pf_client_core::trust::Settings::default();
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            update: Some(offered(UpdateHow::Install, UpdatePhase::Idle)),
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = UpdateScreen::new("1.2.0");
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(fx.cmds, vec![ConsoleCmd::AppUpdate(UpdateAsk::Install)]);
    }
}
