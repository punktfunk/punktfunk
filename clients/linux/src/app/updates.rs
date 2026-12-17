//! The app's own update, over `pf_client_core::update`: the automatic check, the notice under
//! each page's header, the dialog, and the restart into the new version.
//!
//! A stream is its own process. Restarting a Flatpak ends it with the sandbox; a package's
//! restart execs in place and leaves it running but untracked. So the app restarts by itself
//! only while nothing runs, and otherwise offers to end the streams first.

use super::{AppModel, AppMsg, Banners, DISCONNECT_GRACE};
use adw::prelude::*;
use gtk::glib;
use pf_client_core::update::{self as engine, Action, Notice, Outcome, Status};
use pf_l10n::client;
use relm4::ComponentSender;
use std::time::{Duration, Instant};

/// This build's version, the one `--version` prints.
const VERSION: &str = env!("PUNKTFUNK_VERSION");
/// How often the app checks by itself.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// The first automatic check comes this long after start.
const FIRST: Duration = Duration::from_secs(5);
/// How often the app looks whether a check is due. A check a stream held back runs at the
/// first look after the stream.
const LOOK: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum UpdateMsg {
    /// The timer: checks when a check is due, nothing runs and the switch is on.
    Tick,
    /// Check now, from the menu or Preferences. Opens the dialog.
    Check,
    Checked(Box<Status>),
    /// The notice's button.
    Show,
    /// The dialog's suggested button.
    Go,
    Later,
    Progress(u64, Option<u64>),
    Done(Outcome),
    /// Start the new version now, whatever runs.
    Restart,
    Closed,
}

#[derive(Debug, Default)]
enum Stage {
    #[default]
    Idle,
    Checking,
    /// [`Updates::status`] is the answer.
    Checked,
    /// The last progress report: the work done and its total.
    Installing(Option<(u64, Option<u64>)>),
    Done(Outcome),
}

/// What the app does after a message.
#[derive(Debug, PartialEq)]
enum Next {
    Stay,
    Restart,
    /// End every stream, then restart.
    EndStreams,
}

/// Where the app's update stands, and the dialog showing it.
pub(super) struct Updates {
    banner: Banners,
    /// When the next automatic check is due.
    next: Instant,
    status: Option<Box<Status>>,
    stage: Stage,
    dialog: Option<Dialog>,
}

impl Updates {
    /// The notice under each page's header, below the banners already there, and the timer.
    pub(super) fn new(pages: &[adw::ToolbarView], sender: &ComponentSender<AppModel>) -> Self {
        let show = sender.input_sender().clone();
        let banner = Banners::new(pages, move || show.emit(AppMsg::Update(UpdateMsg::Show)));
        if crate::shots::shot_scene().is_none() {
            let tick = || {
                let input = sender.input_sender().clone();
                move || input.emit(AppMsg::Update(UpdateMsg::Tick))
            };
            glib::timeout_add_local_once(FIRST, tick());
            let look = tick();
            glib::timeout_add_local(LOOK, move || {
                look();
                glib::ControlFlow::Continue
            });
        }
        Self {
            banner,
            next: Instant::now(),
            status: None,
            stage: Stage::Idle,
            dialog: None,
        }
    }

    fn handle(
        &mut self,
        msg: UpdateMsg,
        streaming: bool,
        window: &adw::ApplicationWindow,
        sender: &ComponentSender<AppModel>,
    ) -> Next {
        match msg {
            UpdateMsg::Tick => {
                let idle = matches!(self.stage, Stage::Idle | Stage::Checked);
                if idle
                    && self.dialog.is_none()
                    && !streaming
                    && Instant::now() >= self.next
                    && engine::auto_check()
                {
                    self.next = Instant::now() + EVERY;
                    self.check(sender);
                }
                return Next::Stay;
            }
            UpdateMsg::Check => {
                if !matches!(self.stage, Stage::Checking | Stage::Installing(_)) {
                    self.check(sender);
                }
                self.present(window, sender);
            }
            UpdateMsg::Checked(status) => {
                // A failed automatic check stays silent. No answer lands over a stream: the
                // first look after it asks again.
                if self.dialog.is_none() && (status.error.is_some() || streaming) {
                    match &status.error {
                        Some(e) => tracing::info!(error = %e, "automatic update check failed"),
                        None => self.next = Instant::now(),
                    }
                    self.stage = match self.status {
                        Some(_) => Stage::Checked,
                        None => Stage::Idle,
                    };
                    return Next::Stay;
                }
                self.status = Some(status);
                self.stage = Stage::Checked;
            }
            UpdateMsg::Show => self.present(window, sender),
            UpdateMsg::Go => match self.view(streaming).button.map(|(go, _)| go) {
                Some(Go::Install) if matches!(self.stage, Stage::Checked) => self.install(sender),
                Some(Go::Download) => {
                    if let Some(s) = &self.status {
                        gtk::UriLauncher::new(s.download_url()).launch(
                            Some(window),
                            gtk::gio::Cancellable::NONE,
                            |_| {},
                        );
                    }
                }
                Some(Go::Restart) if streaming => return Next::EndStreams,
                Some(Go::Restart) => return Next::Restart,
                _ => {}
            },
            UpdateMsg::Later => {
                if let Some(s) = &self.status {
                    if let Err(e) = engine::set_later(&s.latest) {
                        tracing::warn!(error = %e, "update set aside but not saved");
                    }
                }
                if let Some(d) = &self.dialog {
                    d.dialog.close();
                }
            }
            UpdateMsg::Progress(done, total) => {
                if let Stage::Installing(p) = &mut self.stage {
                    *p = Some((done, total));
                }
            }
            UpdateMsg::Done(outcome) => {
                let restart = restart_owed(&outcome) && !streaming;
                self.stage = Stage::Done(outcome);
                if restart {
                    return Next::Restart;
                }
            }
            UpdateMsg::Restart => return Next::Restart,
            UpdateMsg::Closed => {
                self.dialog = None;
                // A shown result is done with, except a restart still owed.
                if matches!(&self.stage, Stage::Done(o) if !restart_owed(o)) {
                    self.stage = Stage::Idle;
                }
            }
        }
        self.sync(streaming);
        Next::Stay
    }

    fn check(&mut self, sender: &ComponentSender<AppModel>) {
        self.stage = Stage::Checking;
        let input = sender.input_sender().clone();
        std::thread::spawn(move || {
            let status = Box::new(engine::check(VERSION));
            input.emit(AppMsg::Update(UpdateMsg::Checked(status)));
        });
    }

    fn install(&mut self, sender: &ComponentSender<AppModel>) {
        let Some(status) = self.status.as_deref().cloned() else {
            return;
        };
        self.stage = Stage::Installing(None);
        let input = sender.input_sender().clone();
        std::thread::spawn(move || {
            let report = input.clone();
            let progress = move |done, total| {
                report.emit(AppMsg::Update(UpdateMsg::Progress(done, total)));
            };
            let outcome = engine::install(&status, &progress);
            input.emit(AppMsg::Update(UpdateMsg::Done(outcome)));
        });
    }

    fn present(&mut self, window: &adw::ApplicationWindow, sender: &ComponentSender<AppModel>) {
        if self.dialog.is_none() {
            let dialog = Dialog::new(sender);
            dialog.dialog.present(Some(window));
            self.dialog = Some(dialog);
        }
    }

    fn view(&self, streaming: bool) -> View {
        view(
            &self.stage,
            self.status.as_deref().map(Answer::from),
            streaming,
        )
    }

    /// The dialog and the notice follow the stage. A check in flight leaves the notice as it
    /// is, so a check by hand never hides and re-shows it.
    fn sync(&self, streaming: bool) {
        let view = self.view(streaming);
        if let Some(d) = &self.dialog {
            d.render(&view, self.status.as_deref());
        }
        let line = match (&self.stage, self.status.as_deref()) {
            (Stage::Checking, _) => return,
            (Stage::Checked, Some(s)) if s.notice() => Some(client::appupdate_available(&s.latest)),
            (Stage::Installing(p), _) => Some(progress_line(*p).0),
            (Stage::Done(_), _) => Some(view.title),
            _ => None,
        };
        match line {
            Some(line) => self.banner.show(&line, Some(client::appupdate_show())),
            None => self.banner.hide(),
        }
    }
}

/// An install that only needs the app started again.
fn restart_owed(o: &Outcome) -> bool {
    matches!(o, Outcome::Restart | Outcome::AlreadyInstalled)
}

impl AppModel {
    /// Says once, at start, how the last update from the app ended.
    pub(super) fn update_startup(&self) {
        let line = match engine::startup_notice(VERSION) {
            Some(Notice::Updated(version)) => client::appupdate_updated(version),
            Some(Notice::Unfinished { version, .. }) => client::appupdate_unfinished(version),
            None => return,
        };
        self.toast(&line);
    }

    pub(super) fn on_update(&mut self, msg: UpdateMsg, sender: &ComponentSender<Self>) {
        let streaming = self.flights.any();
        match self.updates.handle(msg, streaming, &self.window, sender) {
            Next::Stay => {}
            Next::EndStreams => {
                // As Disconnect ends them; the restart follows once the grace has run out.
                self.flights.terminate(None, DISCONNECT_GRACE);
                self.show_streams();
                let input = sender.input_sender().clone();
                glib::timeout_add_local_once(
                    DISCONNECT_GRACE + Duration::from_millis(500),
                    move || input.emit(AppMsg::Update(UpdateMsg::Restart)),
                );
            }
            Next::Restart => {
                // Returns only when the new version did not start.
                let e = engine::restart();
                self.updates.stage = Stage::Done(Outcome::Failed {
                    detail: format!("restart the app: {e}"),
                    log: None,
                });
                self.updates.sync(streaming);
            }
        }
    }
}

/// Which button the dialog suggests.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Go {
    Install,
    Download,
    Restart,
}

/// The parts of a check's answer the dialog reads. Tests build it: a [`Status`] can't be built
/// outside its crate.
#[derive(Debug, Clone, Copy)]
struct Answer<'a> {
    latest: &'a str,
    error: Option<&'a str>,
    available: bool,
    action: Action,
    command: &'a str,
    restarts_host: bool,
}

impl<'a> From<&'a Status> for Answer<'a> {
    fn from(s: &'a Status) -> Self {
        Self {
            latest: &s.latest,
            error: s.error.as_deref(),
            available: s.update_available,
            action: s.action,
            command: &s.command,
            restarts_host: s.restarts_host,
        }
    }
}

/// What the dialog shows, decided without widgets.
#[derive(Debug, Default, PartialEq)]
struct View {
    title: String,
    /// Technical English, small under the title.
    detail: Option<String>,
    /// The release notes and their link.
    notes: bool,
    facts: Vec<&'static str>,
    /// A command to run by hand, with Copy.
    command: Option<String>,
    /// The progress line, and the done fraction when the total is known. Without one, a
    /// spinner.
    progress: Option<(String, Option<f64>)>,
    button: Option<(Go, &'static str)>,
    later: bool,
}

fn titled(title: impl Into<String>) -> View {
    View {
        title: title.into(),
        ..View::default()
    }
}

fn view(stage: &Stage, answer: Option<Answer>, streaming: bool) -> View {
    let Some(a) = answer else {
        return View {
            progress: Some((String::new(), None)),
            ..titled(client::appupdate_checking())
        };
    };
    match stage {
        Stage::Idle | Stage::Checking => view(stage, None, streaming),
        Stage::Checked => match (a.error, a.available, a.action) {
            (Some(e), ..) => View {
                detail: Some(e.into()),
                ..titled(client::appupdate_check_failed())
            },
            (None, false, _) => titled(client::appupdate_up_to_date()),
            (None, true, Action::None) => titled(client::appupdate_available(a.latest)),
            (None, true, Action::Command) => View {
                command: Some(a.command.into()),
                later: true,
                ..offer(a, streaming)
            },
            (None, true, Action::Download) => View {
                button: Some((Go::Download, client::appupdate_download())),
                later: true,
                ..offer(a, streaming)
            },
            (None, true, Action::Install) => View {
                button: Some((Go::Install, client::appupdate_now())),
                later: true,
                ..offer(a, streaming)
            },
        },
        Stage::Installing(p) => View {
            progress: Some(progress_line(*p)),
            ..offer(a, streaming)
        },
        Stage::Done(o) => done(o, a.latest, streaming),
    }
}

/// The update's title, notes and the facts that apply to it.
fn offer(a: Answer, streaming: bool) -> View {
    let mut facts = Vec::new();
    if a.action == Action::Install {
        // Beside a stream the restart waits until it is asked for.
        if !streaming {
            facts.push(client::appupdate_restarts_app());
        }
        if a.restarts_host {
            facts.push(client::appupdate_restarts_host());
        }
    }
    View {
        notes: true,
        facts,
        ..titled(client::appupdate_title(a.latest))
    }
}

fn done(outcome: &Outcome, latest: &str, streaming: bool) -> View {
    match outcome {
        Outcome::Restart | Outcome::AlreadyInstalled if streaming => View {
            facts: vec![client::appupdate_ends_stream()],
            button: Some((Go::Restart, client::appupdate_end_stream())),
            ..titled(client::appupdate_installed(latest))
        },
        Outcome::Restart | Outcome::AlreadyInstalled => View {
            button: Some((Go::Restart, client::appupdate_restart_app())),
            ..titled(client::appupdate_installed(latest))
        },
        Outcome::RestartComputer => titled(client::appupdate_restart_computer()),
        Outcome::NotYetAvailable => titled(client::appupdate_not_yet(latest)),
        Outcome::Command(command) => View {
            command: Some(command.clone()),
            ..titled(client::appupdate_available(latest))
        },
        // No Linux install writes a log of its own.
        Outcome::Failed { detail, .. } => View {
            detail: Some(detail.clone()),
            ..titled(client::appupdate_failed())
        },
    }
}

/// "Downloading… 42%" with its fraction while the total is known, else "Installing…".
fn progress_line(p: Option<(u64, Option<u64>)>) -> (String, Option<f64>) {
    match p {
        Some((done, Some(total))) if total > 0 => {
            let pct = done.min(total).saturating_mul(100) / total;
            (client::appupdate_downloading(pct), Some(pct as f64 / 100.0))
        }
        _ => (client::appupdate_installing().into(), None),
    }
}

/// Release notes as Pango markup: a line starting `- ` or `* ` is a bullet, a closed `**…**`
/// is bold, and everything else is escaped text. Any input gives valid markup.
fn notes_markup(md: &str) -> String {
    let mut out = String::new();
    // A NUL ends the C string GTK reads, which could cut a `<b>` off from its `</b>`.
    for (i, line) in md.replace('\0', "").lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let trimmed = line.trim_start();
        let text = match trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            Some(item) => {
                out.push_str("•\u{a0}");
                item
            }
            None => line,
        };
        let parts: Vec<&str> = text.split("**").collect();
        // An odd `**` count leaves the last one open: it stays text.
        let open = parts.len() % 2 == 0;
        for (j, part) in parts.iter().enumerate() {
            let part = glib::markup_escape_text(part);
            if open && j == parts.len() - 1 {
                out.push_str("**");
                out.push_str(&part);
            } else if j % 2 == 1 {
                out.push_str("<b>");
                out.push_str(&part);
                out.push_str("</b>");
            } else {
                out.push_str(&part);
            }
        }
    }
    out
}

/// The update dialog's widgets, set from a [`View`] by [`Dialog::render`].
struct Dialog {
    dialog: adw::Dialog,
    title: gtk::Label,
    detail: gtk::Label,
    notes: gtk::ScrolledWindow,
    notes_text: gtk::Label,
    link: gtk::LinkButton,
    facts: gtk::Label,
    command: gtk::Box,
    command_text: gtk::Label,
    spinner: adw::Spinner,
    bar: gtk::ProgressBar,
    progress: gtk::Label,
    later: gtk::Button,
    go: gtk::Button,
}

impl Dialog {
    fn new(sender: &ComponentSender<AppModel>) -> Self {
        let wrapped = |classes: &[&str]| {
            let label = gtk::Label::builder()
                .wrap(true)
                .justify(gtk::Justification::Center)
                .build();
            for c in classes {
                label.add_css_class(c);
            }
            label
        };
        let title = wrapped(&["title-2"]);
        let detail = wrapped(&["caption", "dim-label"]);
        detail.set_selectable(true);
        let notes_text = gtk::Label::builder()
            .use_markup(true)
            .wrap(true)
            .xalign(0.0)
            .valign(gtk::Align::Start)
            .build();
        let notes = gtk::ScrolledWindow::builder()
            .child(&notes_text)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(240)
            .build();
        let link = gtk::LinkButton::with_label("", client::appupdate_notes());
        let facts = wrapped(&["dim-label"]);

        let command_text = gtk::Label::builder()
            .selectable(true)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["monospace"])
            .build();
        let copy = gtk::Button::builder()
            .label(client::appupdate_copy())
            .valign(gtk::Align::Center)
            .build();
        let text = command_text.clone();
        copy.connect_clicked(move |b| {
            b.clipboard().set_text(&text.label());
            b.set_label(client::appupdate_copied());
        });
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&command_text);
        line.append(&copy);
        let command = gtk::Box::new(gtk::Orientation::Vertical, 6);
        command.append(
            &gtk::Label::builder()
                .label(client::appupdate_run_command())
                .wrap(true)
                .xalign(0.0)
                .build(),
        );
        command.append(&line);

        let spinner = adw::Spinner::new();
        let bar = gtk::ProgressBar::new();
        let progress = wrapped(&["dim-label"]);

        let later = gtk::Button::builder()
            .label(client::appupdate_later())
            .css_classes(["pill"])
            .build();
        let go = gtk::Button::builder()
            .css_classes(["pill", "suggested-action"])
            .build();
        let input = sender.input_sender().clone();
        later.connect_clicked(move |_| input.emit(AppMsg::Update(UpdateMsg::Later)));
        let input = sender.input_sender().clone();
        go.connect_clicked(move |_| input.emit(AppMsg::Update(UpdateMsg::Go)));
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.set_halign(gtk::Align::Center);
        buttons.append(&later);
        buttons.append(&go);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_margin_start(24);
        body.set_margin_end(24);
        body.set_margin_bottom(24);
        for w in [
            title.upcast_ref::<gtk::Widget>(),
            detail.upcast_ref(),
            notes.upcast_ref(),
            link.upcast_ref(),
            facts.upcast_ref(),
            command.upcast_ref(),
            spinner.upcast_ref(),
            bar.upcast_ref(),
            progress.upcast_ref(),
            buttons.upcast_ref(),
        ] {
            body.append(w);
        }
        let page = adw::ToolbarView::new();
        page.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        page.set_content(Some(&body));
        let dialog = adw::Dialog::builder()
            .title(client::appupdate_check())
            .content_width(460)
            .child(&page)
            .build();
        let input = sender.input_sender().clone();
        dialog.connect_closed(move |_| input.emit(AppMsg::Update(UpdateMsg::Closed)));
        Self {
            dialog,
            title,
            detail,
            notes,
            notes_text,
            link,
            facts,
            command,
            command_text,
            spinner,
            bar,
            progress,
            later,
            go,
        }
    }

    fn render(&self, v: &View, status: Option<&Status>) {
        let show = |label: &gtk::Label, text: Option<&str>| {
            label.set_visible(text.is_some());
            if let Some(t) = text {
                label.set_label(t);
            }
        };
        show(&self.title, Some(&v.title));
        show(&self.detail, v.detail.as_deref());
        let shown = status.filter(|_| v.notes);
        let notes = shown.map(|s| s.notes.trim()).filter(|n| !n.is_empty());
        self.notes.set_visible(notes.is_some());
        if let Some(markup) = notes.map(notes_markup) {
            // Set again only on a change: a progress report must not scroll the notes back.
            if self.notes_text.label().as_str() != markup {
                self.notes_text.set_markup(&markup);
            }
        }
        let url = shown
            .map(|s| s.notes_url.as_str())
            .filter(|u| !u.is_empty());
        self.link.set_visible(url.is_some());
        if let Some(url) = url {
            self.link.set_uri(url);
        }
        let facts = v.facts.join("\n");
        show(&self.facts, Some(facts.as_str()).filter(|f| !f.is_empty()));
        self.command.set_visible(v.command.is_some());
        if let Some(c) = &v.command {
            self.command_text.set_label(c);
        }
        let fraction = v.progress.as_ref().map(|p| p.1);
        self.spinner.set_visible(fraction == Some(None));
        self.bar.set_visible(matches!(fraction, Some(Some(_))));
        if let Some(Some(f)) = fraction {
            self.bar.set_fraction(f);
        }
        let line = v.progress.as_ref().map(|p| p.0.as_str());
        show(&self.progress, line.filter(|l| !l.is_empty()));
        self.later.set_visible(v.later);
        self.go.set_visible(v.button.is_some());
        if let Some((_, label)) = v.button {
            self.go.set_label(label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(action: Action) -> Answer<'static> {
        Answer {
            latest: "1.1.0",
            error: None,
            available: true,
            action,
            command: "flatpak update --user io.unom.punktfunk",
            restarts_host: false,
        }
    }

    #[test]
    fn a_failed_check_never_reads_as_up_to_date() {
        let a = Answer {
            error: Some("feed unreachable"),
            available: false,
            ..answer(Action::Install)
        };
        let v = view(&Stage::Checked, Some(a), false);
        assert_eq!(v.title, client::appupdate_check_failed());
        assert_eq!(v.detail.as_deref(), Some("feed unreachable"));
        assert_eq!((v.button, v.later), (None, false));

        let current = Answer {
            available: false,
            ..answer(Action::Install)
        };
        let v = view(&Stage::Checked, Some(current), false);
        assert_eq!(v, titled(client::appupdate_up_to_date()));
    }

    #[test]
    fn each_action_offers_its_own_button() {
        let v = view(&Stage::Checked, Some(answer(Action::Install)), false);
        assert_eq!(v.title, client::appupdate_title("1.1.0"));
        assert_eq!(v.button, Some((Go::Install, client::appupdate_now())));
        assert_eq!(v.facts, [client::appupdate_restarts_app()]);
        assert!(v.notes && v.later);

        let v = view(&Stage::Checked, Some(answer(Action::Download)), false);
        assert_eq!(v.button, Some((Go::Download, client::appupdate_download())));
        assert!(v.facts.is_empty());

        let v = view(&Stage::Checked, Some(answer(Action::Command)), false);
        assert_eq!(v.button, None);
        assert_eq!(
            v.command.as_deref(),
            Some("flatpak update --user io.unom.punktfunk")
        );

        let v = view(&Stage::Checked, Some(answer(Action::None)), false);
        assert_eq!(v, titled(client::appupdate_available("1.1.0")));
    }

    /// The host fact shows with the install, and the restart fact only when the app restarts
    /// by itself.
    #[test]
    fn the_facts_follow_the_install() {
        let a = Answer {
            restarts_host: true,
            ..answer(Action::Install)
        };
        let v = view(&Stage::Checked, Some(a), false);
        assert_eq!(
            v.facts,
            [
                client::appupdate_restarts_app(),
                client::appupdate_restarts_host()
            ]
        );
        let v = view(&Stage::Checked, Some(a), true);
        assert_eq!(v.facts, [client::appupdate_restarts_host()]);
    }

    #[test]
    fn an_install_shows_its_progress_and_no_button() {
        let a = Some(answer(Action::Install));
        let v = view(&Stage::Installing(None), a, false);
        assert_eq!(
            v.progress,
            Some((client::appupdate_installing().into(), None))
        );
        assert_eq!((v.button, v.later), (None, false));
        let v = view(&Stage::Installing(Some((50, Some(200)))), a, false);
        assert_eq!(
            v.progress,
            Some((client::appupdate_downloading(25), Some(0.25)))
        );
        let over = progress_line(Some((300, Some(200))));
        assert_eq!(over, (client::appupdate_downloading(100), Some(1.0)));
        assert_eq!(progress_line(Some((5, Some(0)))).1, None);
        assert_eq!(progress_line(Some((5, None))).1, None);
    }

    #[test]
    fn each_outcome_has_its_own_end() {
        let a = Some(answer(Action::Install));
        let at = |o: Outcome, streaming| view(&Stage::Done(o), a, streaming);
        let v = at(Outcome::Restart, false);
        assert_eq!(v.title, client::appupdate_installed("1.1.0"));
        assert_eq!(
            v.button,
            Some((Go::Restart, client::appupdate_restart_app()))
        );
        let v = at(Outcome::AlreadyInstalled, true);
        assert_eq!(
            v.button,
            Some((Go::Restart, client::appupdate_end_stream()))
        );
        assert_eq!(v.facts, [client::appupdate_ends_stream()]);
        assert_eq!(
            at(Outcome::RestartComputer, false),
            titled(client::appupdate_restart_computer())
        );
        assert_eq!(
            at(Outcome::NotYetAvailable, false),
            titled(client::appupdate_not_yet("1.1.0"))
        );
        let v = at(Outcome::Command("sudo apt upgrade".into()), false);
        assert_eq!(v.command.as_deref(), Some("sudo apt upgrade"));
        let v = at(
            Outcome::Failed {
                detail: "apt-get: lock held".into(),
                log: None,
            },
            false,
        );
        assert_eq!(v.title, client::appupdate_failed());
        assert_eq!(v.detail.as_deref(), Some("apt-get: lock held"));
    }

    #[test]
    fn a_check_in_flight_shows_a_spinner() {
        for stage in [Stage::Idle, Stage::Checking] {
            let v = view(&stage, Some(answer(Action::Install)), false);
            assert_eq!(v.title, client::appupdate_checking());
            assert_eq!(v.progress, Some((String::new(), None)));
        }
        assert_eq!(
            view(&Stage::Checked, None, false).title,
            client::appupdate_checking()
        );
    }

    #[test]
    fn notes_keep_bullets_and_bold_only() {
        assert_eq!(
            notes_markup("- **Pairings.** Faster <now> & safer\n* *one* star"),
            "•\u{a0}<b>Pairings.</b> Faster &lt;now&gt; &amp; safer\n•\u{a0}*one* star"
        );
        assert_eq!(notes_markup("**open"), "**open");
        assert_eq!(notes_markup("a **b** c **d"), "a <b>b</b> c **d");
        assert_eq!(notes_markup("plain\r\ntext"), "plain\ntext");
    }

    /// Whatever the feed says, Pango reads the result.
    #[test]
    fn notes_are_always_valid_markup() {
        let pieces = [
            "**", "- ", "* ", "<b>", "</b>", "&", "&amp;", "<", "\0", "\n", "x", "'\"", "\u{1}",
        ];
        let mut inputs: Vec<String> = Vec::new();
        for a in pieces {
            for b in pieces {
                for c in pieces {
                    inputs.push(format!("{a}{b}{c}"));
                    inputs.push(format!("- {a}x{b}**{c}"));
                }
            }
        }
        for input in inputs {
            let markup = notes_markup(&input);
            assert!(
                gtk::pango::parse_markup(&markup, '\0').is_ok(),
                "{input:?} gave {markup:?}"
            );
        }
    }
}
