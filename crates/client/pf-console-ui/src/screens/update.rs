//! This app's update: the About row's words, and the screen the row and the home tile open.
//! The screen shows how far an install got, what installing does, and what the version
//! changes, from [`crate::Device::update`], so progress shows as it happens. [`mod@view`] is what it
//! looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{AppUpdate, ConsoleCmd, UpdateAsk, UpdateEnd, UpdateHow, UpdatePhase};
use crate::screens::{Ctx, Outbox, Screen, ScreenState};
use crate::view::Hosted;
use pf_client_core::menu_nav::MenuPulse;
use pf_l10n::{client as m, common, console};

mod view;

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
    let page = || Screen::Update(Hosted::of(UpdateScreen::default()));
    u.offer.is_some().then(page)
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

#[derive(Default)]
pub(crate) struct UpdateScreen {
    /// Update now was pressed and the updater has not answered: a second press does nothing.
    asked: bool,
}

pub(crate) enum Msg {
    Install,
    Copy,
    Leave,
    /// The updater went on.
    Answered,
}

impl UpdateScreen {
    /// Update now does something.
    fn can_install(&self, ctx: &Ctx) -> bool {
        installs(view(ctx.device)) && !self.asked && !ctx.streaming
    }
}

impl ScreenState for UpdateScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let u = view(ctx.device);
        match msg {
            Msg::Install if self.can_install(ctx) => {
                fx.cmds.push(ConsoleCmd::AppUpdate(UpdateAsk::Install));
                self.asked = true;
                Some(MenuPulse::Confirm)
            }
            Msg::Install => Some(MenuPulse::Boundary),
            Msg::Copy => {
                let Some(cmd) = command(u) else {
                    return Some(MenuPulse::Boundary);
                };
                fx.copy = Some(cmd.into());
                fx.toast = Some(m::appupdate_copied().into());
                Some(MenuPulse::Confirm)
            }
            Msg::Leave => {
                if says_later(u) {
                    fx.cmds.push(ConsoleCmd::AppUpdate(UpdateAsk::Later));
                }
                fx.pop();
                None
            }
            Msg::Answered => {
                self.asked = false;
                None
            }
        }
    }

    /// The page's sentence says it.
    fn title(&self) -> String {
        String::new()
    }

    /// Nothing in it takes focus, so it says its sentence and the line under that. A share that is
    /// downloaded is not read out, as it changes all the time.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let u = view(ctx.device);
        if matches!(u.phase, UpdatePhase::Installing(_)) {
            return Some(m::appupdate_installing().into());
        }
        let said: Vec<_> = (view::lines(u).into_iter().take(2))
            .map(|p| p.words)
            .collect();
        (!said.is_empty()).then(|| said.join(" \u{b7} "))
    }

    /// The verbs come first: a legend with no room for all drops its last ones.
    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let u = view(ctx.device);
        let mut hints = Vec::new();
        if self.can_install(ctx) {
            hints.push(Hint::new(HintKey::Confirm, m::appupdate_now()));
        }
        if command(u).is_some() {
            hints.push(Hint::new(HintKey::Secondary, m::appupdate_copy()));
        }
        hints.push(Hint::new(HintKey::Adjust, console::console_hint_page()));
        let back = match says_later(u) {
            true => m::appupdate_later(),
            false => common::common_done(),
        };
        hints.push(Hint::new(HintKey::Back, back));
        hints
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::UpdateOffer;
    use crate::testbed::Testbed;
    use pf_client_core::menu_nav::MenuEvent;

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
        let got = view::lines(&u);
        assert_eq!(got[0].words, m::appupdate_failed());
        assert_eq!(got[1].words, "disk full");
        assert!(got.iter().any(|l| l.words == "Faster pairing"));
        assert!(!says_later(&u));
    }

    /// The screen over an update that stands like this.
    fn screen(how: UpdateHow, phase: UpdatePhase) -> Testbed<Hosted<UpdateScreen>> {
        let mut bed = Testbed::new(Hosted::of(UpdateScreen::default()), &[]);
        bed.device.update = Some(offered(how, phase));
        bed.frames(1);
        bed
    }

    #[test]
    fn a_command_is_shown_and_copied() {
        let command = "sudo pacman -Syu";
        let mut bed = screen(UpdateHow::Command(command.into()), UpdatePhase::Idle);
        let shown = view::lines(view(&bed.device));
        assert!(shown.iter().any(|l| l.words == command));
        bed.pad(MenuEvent::Secondary);
        assert_eq!(bed.fx.copy.as_deref(), Some(command));
        // Nothing installs here, so OK does nothing and Back sets the version aside.
        let pulse = bed.pad(MenuEvent::Confirm);
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        bed.pad(MenuEvent::Back);
        let later = ConsoleCmd::AppUpdate(UpdateAsk::Later);
        assert_eq!(bed.fx.cmds, [later]);
    }

    /// One title, and what follows it in the statement's measures. The notes scroll into view, whole.
    #[test]
    fn the_notes_are_to_be_read() {
        let mut u = offered(UpdateHow::Install, UpdatePhase::Idle);
        let notes = (1..=30).map(|i| format!("Change {i} says in some words what it does."));
        u.offer.as_mut().unwrap().notes = notes.collect();
        let mut bed = screen(UpdateHow::Install, UpdatePhase::Idle);
        bed.rect.right = 390.0;
        bed.device.update = Some(u.clone());
        bed.settle();
        assert!(
            crate::screens::ScreenView::title(&bed.screen).is_empty(),
            "the sentence is the title"
        );
        for line in &view::lines(&u)[1..] {
            let least = crate::theme::Type::LEAD.size;
            assert!(
                line.words.is_empty() || line.style.size >= least,
                "{}",
                line.words
            );
        }
        let before = bed.screen.tree().runs_on();
        assert!(before.past[1] > 0.0, "more waits below");
        (0..60).for_each(|_| _ = bed.go(pf_client_core::menu_nav::MenuDir::Down));
        bed.settle();
        assert_eq!(
            bed.screen.tree().runs_on().past[1],
            0.0,
            "the last note is in view"
        );
        // The verb outlives the hint that says how to read on, where a legend has room for few.
        assert_eq!(bed.hints()[0], HintKey::Confirm);
    }

    /// Once, until the updater has gone on: a failed install can be tried again.
    #[test]
    fn update_now_asks_once() {
        let mut bed = screen(UpdateHow::Install, UpdatePhase::Idle);
        let install = ConsoleCmd::AppUpdate(UpdateAsk::Install);
        bed.pad(MenuEvent::Confirm);
        bed.pad(MenuEvent::Confirm);
        assert_eq!(bed.fx.cmds, std::slice::from_ref(&install));
        assert!(!bed.hints().contains(&HintKey::Confirm));
        let failed = UpdatePhase::Ended(UpdateEnd::Failed("disk full".into()));
        for phase in [UpdatePhase::Installing(Some(4)), failed] {
            bed.device.update = Some(offered(UpdateHow::Install, phase));
            bed.frames(1);
        }
        bed.pad(MenuEvent::Confirm);
        assert_eq!(bed.fx.cmds, [install.clone(), install]);
    }
}
