//! This app's own update, for the console: the automatic check, a check by hand, Later, the
//! switch and the install. A check or an install runs on a thread of its own; what the console
//! shows goes out whole through [`ConsoleShared::set_update`] each time it changes.
//!
//! Under gamescope no admin prompt and no Flatpak dialog can appear, so an install that would
//! ask shows its command instead.

use pf_client_core::update::{self, Action, Applier, Notice, Outcome, Status};
use pf_console_ui::{
    AppUpdate, ConsoleShared, UpdateAsk, UpdateEnd, UpdateHow, UpdateOffer, UpdatePhase,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The first automatic check waits out the console's start.
const FIRST_CHECK: Duration = Duration::from_secs(5);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

pub(super) struct Updater {
    console: ConsoleShared,
    version: &'static str,
    shared: Arc<Mutex<Shared>>,
    next_check: Instant,
    /// A console of an open side streams, as the last tick heard. An install waits it out.
    pub(super) streaming: Arc<AtomicBool>,
}

/// What the service and the threads share.
#[derive(Default)]
struct Shared {
    view: AppUpdate,
    /// The last check that answered: what an install installs.
    status: Option<Status>,
    /// A check runs.
    checking: bool,
    /// A press asked for the running check: it answers whatever it finds.
    by_hand: bool,
}

impl Updater {
    /// Shows the switch, and once how the last install ended.
    pub(super) fn start(console: ConsoleShared, version: &'static str) -> Updater {
        match update::startup_notice(version) {
            Some(Notice::Updated(v)) => console.set_notice(pf_l10n::client::appupdate_updated(v)),
            Some(Notice::Unfinished { version, .. }) => {
                console.set_notice(pf_l10n::client::appupdate_unfinished(version))
            }
            None => {}
        }
        let view = AppUpdate {
            auto_check: update::auto_check(),
            check_locked: update::check_disabled(),
            ..AppUpdate::default()
        };
        console.set_update(view.clone());
        Updater {
            console,
            version,
            shared: Arc::new(Mutex::new(Shared {
                view,
                ..Shared::default()
            })),
            next_check: Instant::now() + FIRST_CHECK,
            streaming: Arc::default(),
        }
    }

    /// One that reads and writes no file and checks nothing until asked.
    #[cfg(test)]
    pub(super) fn idle(console: ConsoleShared) -> Updater {
        Updater {
            console,
            version: "0.0.0",
            shared: Arc::default(),
            next_check: Instant::now() + CHECK_EVERY,
            streaming: Arc::default(),
        }
    }

    /// The automatic check, when it is due and the switch is on. Never over a stream.
    /// `streaming`: a console of an open side streams; a running install waits on it too.
    pub(super) fn tick(&mut self, streaming: bool) {
        self.streaming.store(streaming, Ordering::SeqCst);
        if streaming || Instant::now() < self.next_check {
            return;
        }
        self.next_check = Instant::now() + CHECK_EVERY;
        if update::auto_check() {
            self.check(false);
        }
    }

    pub(super) fn ask(&mut self, ask: UpdateAsk, streaming: bool) {
        match ask {
            UpdateAsk::Check => self.check(true),
            UpdateAsk::Install if !streaming => self.install(),
            UpdateAsk::Install => {}
            UpdateAsk::Later => {
                let mut s = lock(&self.shared);
                if let Some(offer) = &s.view.offer {
                    if let Err(e) = update::set_later(&offer.version) {
                        tracing::warn!(error = %e, "update set aside for this run only");
                    }
                }
                s.view.notice = false;
                self.console.set_update(s.view.clone());
            }
            UpdateAsk::AutoCheck(on) => {
                if let Err(e) = update::set_auto_check(on) {
                    tracing::warn!(error = %e, "update check switch not saved");
                }
                let mut s = lock(&self.shared);
                s.view.auto_check = update::auto_check();
                self.console.set_update(s.view.clone());
            }
        }
    }

    /// A check on its own thread. One runs at a time: a press during an automatic check waits
    /// for that one's answer.
    fn check(&self, by_hand: bool) {
        let mut s = lock(&self.shared);
        if matches!(s.view.phase, UpdatePhase::Installing(_)) {
            return;
        }
        if by_hand {
            s.by_hand = true;
            s.view.phase = UpdatePhase::Checking;
            self.console.set_update(s.view.clone());
        }
        if std::mem::replace(&mut s.checking, true) {
            return;
        }
        drop(s);
        let (shared, console, version) = (self.shared.clone(), self.console.clone(), self.version);
        let spawned = std::thread::Builder::new()
            .name("punktfunk-update-check".into())
            .spawn(move || {
                let status = update::check(version);
                let answer = match &status.error {
                    Some(e) => Err(e.as_str()),
                    None => Ok((offer(&status, gaming_mode()), status.notice())),
                };
                let mut s = lock(&shared);
                let by_hand = std::mem::take(&mut s.by_hand);
                if let Err(e) = answer {
                    tracing::info!(error = %e, by_hand, "update check did not answer");
                }
                checked(&mut s.view, answer, by_hand);
                if status.error.is_none() {
                    s.status = Some(status);
                }
                s.checking = false;
                console.set_update(s.view.clone());
            });
        if spawned.is_err() {
            let mut s = lock(&self.shared);
            let by_hand = std::mem::take(&mut s.by_hand);
            s.checking = false;
            checked(&mut s.view, Err("no thread for the check"), by_hand);
            self.console.set_update(s.view.clone());
        }
    }

    /// The install the offer names, on its own thread. Once it is done the console restarts
    /// into the new version, after every open side's stream ends.
    fn install(&self) {
        let mut s = lock(&self.shared);
        let installs = (s.view.offer.as_ref()).is_some_and(|o| o.how == UpdateHow::Install);
        let Some(status) = s.status.clone().filter(|_| installs) else {
            return;
        };
        if matches!(s.view.phase, UpdatePhase::Installing(_)) {
            return;
        }
        s.view.phase = UpdatePhase::Installing(None);
        self.console.set_update(s.view.clone());
        drop(s);
        let (shared, console) = (self.shared.clone(), self.console.clone());
        let streaming = self.streaming.clone();
        let spawned = std::thread::Builder::new()
            .name("punktfunk-update".into())
            .spawn(move || {
                let show = |phase: UpdatePhase| {
                    let mut s = lock(&shared);
                    if s.view.phase != phase {
                        s.view.phase = phase;
                        console.set_update(s.view.clone());
                    }
                };
                let progress = |done: u64, total: Option<u64>| {
                    show(UpdatePhase::Installing(percent(done, total)));
                    // The Windows installer, which ends this app and its stream, runs once the
                    // last report returns.
                    if cfg!(windows) && total.is_some_and(|t| done >= t) {
                        wait_for_stream(&streaming);
                    }
                };
                let outcome = update::install(&status, &progress);
                tracing::info!(?outcome, "update install ended");
                show(match ended(outcome) {
                    Some(end) => UpdatePhase::Ended(end),
                    None => restart(&streaming),
                });
            });
        if let Err(e) = spawned {
            let mut s = lock(&self.shared);
            s.view.phase = UpdatePhase::Ended(UpdateEnd::Failed(format!("start the install: {e}")));
            self.console.set_update(s.view.clone());
        }
    }
}

fn wait_for_stream(streaming: &AtomicBool) {
    while streaming.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Restarts into the installed version, after any stream ends. Returns when it could not.
#[cfg(target_os = "linux")]
fn restart(streaming: &AtomicBool) -> UpdatePhase {
    wait_for_stream(streaming);
    let e = update::restart();
    tracing::warn!(error = %e, "console did not restart into the update");
    UpdatePhase::Ended(UpdateEnd::Installed)
}

/// The installer ends this app and starts the console again, so the install still runs.
#[cfg(windows)]
fn restart(_: &AtomicBool) -> UpdatePhase {
    UpdatePhase::Installing(None)
}

fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn gaming_mode() -> bool {
    pf_client_core::gamescope::under_gamescope()
}

/// The version a check found, and how this device gets it. `None` when nothing newer is out.
fn offer(status: &Status, gaming_mode: bool) -> Option<UpdateOffer> {
    status.update_available.then(|| UpdateOffer {
        version: status.latest.clone(),
        notes: plain(&status.notes),
        how: how(status, gaming_mode),
        restarts_host: status.restarts_host,
    })
}

/// How this device gets the update. Under gamescope an install that would ask for a password
/// or a Flatpak permission shows its command: neither prompt can appear there. A member of
/// the update group installs without a prompt.
fn how(status: &Status, gaming_mode: bool) -> UpdateHow {
    route(
        status.action,
        status.applier,
        gaming_mode,
        &status.command,
        status.download_url(),
    )
}

fn route(
    action: Action,
    applier: Applier,
    gaming_mode: bool,
    command: &str,
    url: &str,
) -> UpdateHow {
    match action {
        Action::Install if !gaming_mode || applier == Applier::Helper => UpdateHow::Install,
        Action::Install | Action::Command => UpdateHow::Command(command.into()),
        Action::Download => UpdateHow::Download(url.into()),
        Action::None => UpdateHow::Elsewhere,
    }
}

/// The view after a check answered: what it found and its notice, else why it could not
/// tell. A check by hand always answers; an automatic one that could not tell changes nothing.
/// An install's progress or end stays.
fn checked(view: &mut AppUpdate, answer: Result<(Option<UpdateOffer>, bool), &str>, by_hand: bool) {
    let installing = matches!(
        view.phase,
        UpdatePhase::Installing(_) | UpdatePhase::Ended(_)
    );
    match answer {
        Err(why) if by_hand && !installing => view.phase = UpdatePhase::CheckFailed(why.into()),
        Err(_) => {}
        Ok((offer, notice)) => {
            view.notice = notice;
            if !installing {
                view.phase = match offer {
                    Some(_) => UpdatePhase::Idle,
                    None => UpdatePhase::UpToDate,
                };
            }
            view.offer = offer;
        }
    }
}

/// How the console shows an install's end. `None`: the app restarts into the new version.
fn ended(outcome: Outcome) -> Option<UpdateEnd> {
    match outcome {
        Outcome::Restart | Outcome::AlreadyInstalled => None,
        Outcome::RestartComputer => Some(UpdateEnd::RestartComputer),
        Outcome::NotYetAvailable => Some(UpdateEnd::NotYetAvailable),
        Outcome::Command(cmd) => Some(UpdateEnd::Command(cmd)),
        Outcome::Failed { detail, .. } => Some(UpdateEnd::Failed(detail)),
    }
}

fn percent(done: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|t| *t > 0)?;
    Some((done.min(total) * 100 / total) as u8)
}

/// Release notes as plain lines: bullets become `•`, bold loses its stars.
fn plain(notes: &str) -> Vec<String> {
    notes
        .trim()
        .lines()
        .map(|line| {
            let line = line.trim().replace("**", "");
            match line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                Some(item) => format!("\u{2022} {item}"),
                None => line,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(how: UpdateHow) -> Option<UpdateOffer> {
        Some(UpdateOffer {
            version: "1.2.0".into(),
            notes: Vec::new(),
            how,
            restarts_host: false,
        })
    }

    #[test]
    fn gamescope_shows_the_command_for_an_install_that_would_ask() {
        let cmd = "sudo apt install punktfunk-client";
        let url = "https://example.invalid/release";
        let at = |action, applier, gaming| route(action, applier, gaming, cmd, url);
        assert_eq!(
            at(Action::Install, Applier::None, false),
            UpdateHow::Install
        );
        assert_eq!(
            at(Action::Install, Applier::None, true),
            UpdateHow::Command(cmd.into())
        );
        assert_eq!(
            at(Action::Install, Applier::Flatpak, true),
            UpdateHow::Command(cmd.into())
        );
        assert_eq!(
            at(Action::Install, Applier::Helper, true),
            UpdateHow::Install
        );
        assert_eq!(
            at(Action::Download, Applier::None, false),
            UpdateHow::Download(url.into())
        );
        assert_eq!(at(Action::None, Applier::None, false), UpdateHow::Elsewhere);
    }

    #[test]
    fn a_check_by_hand_always_answers() {
        let mut view = AppUpdate::default();
        checked(&mut view, Err("offline"), true);
        assert_eq!(view.phase, UpdatePhase::CheckFailed("offline".into()));
        checked(&mut view, Ok((None, false)), true);
        assert_eq!(view.phase, UpdatePhase::UpToDate);
        checked(&mut view, Ok((found(UpdateHow::Install), true)), true);
        assert_eq!(view.phase, UpdatePhase::Idle);
        assert!(view.notice);
    }

    #[test]
    fn an_automatic_check_stays_quiet_and_never_interrupts_an_install() {
        let mut view = AppUpdate::default();
        checked(&mut view, Err("offline"), false);
        assert_eq!(view, AppUpdate::default());
        view.phase = UpdatePhase::Installing(Some(40));
        checked(&mut view, Ok((found(UpdateHow::Install), true)), false);
        assert_eq!(view.phase, UpdatePhase::Installing(Some(40)));
    }

    #[test]
    fn every_outcome_has_its_end() {
        assert_eq!(ended(Outcome::Restart), None);
        assert_eq!(ended(Outcome::AlreadyInstalled), None);
        assert_eq!(
            ended(Outcome::RestartComputer),
            Some(UpdateEnd::RestartComputer)
        );
        assert_eq!(
            ended(Outcome::NotYetAvailable),
            Some(UpdateEnd::NotYetAvailable)
        );
        assert_eq!(
            ended(Outcome::Command("x".into())),
            Some(UpdateEnd::Command("x".into()))
        );
        let failed = Outcome::Failed {
            detail: "disk full".into(),
            log: None,
        };
        assert_eq!(ended(failed), Some(UpdateEnd::Failed("disk full".into())));
        assert_eq!(percent(512, Some(1024)), Some(50));
        assert_eq!(percent(5, None), None);
    }

    /// An install waits while the service's flag says a console streams, and goes on once it
    /// clears.
    #[test]
    fn an_install_waits_until_no_console_streams() {
        let streaming = Arc::new(AtomicBool::new(true));
        let flag = streaming.clone();
        let wait = std::thread::spawn(move || wait_for_stream(&flag));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!wait.is_finished(), "the install went on over a stream");
        streaming.store(false, Ordering::SeqCst);
        wait.join().unwrap();
    }

    #[test]
    fn notes_lose_their_markdown() {
        let notes = "**Pairing**\n- Faster **pairing**\n* Fixed a crash\n";
        assert_eq!(
            plain(notes),
            [
                "Pairing",
                "\u{2022} Faster pairing",
                "\u{2022} Fixed a crash"
            ]
        );
    }
}
