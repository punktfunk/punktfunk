//! In-app updates: the notice under Home's page, the update dialog, and the check in About.
//!
//! [`pf_client_core::update`] checks and installs; this module shows it. A worker checks a few
//! seconds after start and every six hours, while the switch is on and no stream runs. The
//! installer closes this app and starts the new version, so a healthy install ends on
//! "Installing…". The Store and a cargo build update elsewhere and show none of this.

use super::style::*;
use super::{AsyncSetState, Msg, Shell};
use crate::release_notes::{self, Paragraph};
use pf_client_core::update::{self, Action, Notice, Outcome, Status};
use pf_fluent::Palette;
use pf_l10n::{client, common, desktop};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use windows_reactor::*;

const FIRST_CHECK: Duration = Duration::from_secs(5);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// How often a check or an install that waits looks again whether the stream has ended.
const STREAM_POLL: Duration = Duration::from_secs(10);
/// The installer ends every one of these.
const SESSION_EXE: &str = "punktfunk-session.exe";

pub(crate) type UpdateEdit = Box<dyn FnOnce(&mut UpdateUi) + Send>;

/// The update state the shell draws from. Workers change it through [`UpdateEdit`]s.
pub(crate) struct UpdateUi {
    /// The newest check's answer that offers an update.
    found: Option<Arc<Status>>,
    /// Home's notice shows `found`: Later did not set it aside.
    notice: bool,
    /// The dialog is up. `true`: it says that the running stream ends.
    dialog: Option<bool>,
    /// The answer of the check the user asked for in About, `None` before one.
    asked: Option<Asked>,
    /// The install under way or how it ended, with its version.
    install: Option<(String, Step)>,
    /// How the update before this start ended, until closed.
    start: Option<Notice>,
    /// The Check for updates switch.
    auto: bool,
    /// The command shown in the dialog was copied.
    copied: bool,
}

impl UpdateUi {
    pub(crate) fn new() -> Self {
        Self {
            found: None,
            notice: false,
            dialog: None,
            asked: None,
            install: None,
            start: None,
            auto: update::auto_check(),
            copied: false,
        }
    }

    fn installing(&self) -> bool {
        matches!(&self.install, Some((_, s)) if !matches!(s, Step::Ended(_)))
    }
}

/// What the check the user asked for answered.
#[derive(Clone, Debug, PartialEq)]
enum Asked {
    Checking,
    Found,
    UpToDate,
    /// Why the check could not tell, in technical English.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    /// A stream started that the dialog did not speak of. The update goes on when it ends.
    Waiting,
    /// The download's percent.
    Downloading(u8),
    /// Checking the download and running the installer, which closes this app.
    Installing,
    Ended(Outcome),
}

/// One line of update news, in Home's notice or in About.
#[derive(Debug, PartialEq)]
struct Line {
    text: String,
    /// Technical English under the sentence, or empty.
    detail: String,
    /// A bar under the line: its percent, or `None` for one without an end.
    progress: Option<Option<u8>>,
    act: Option<Act>,
    /// Home's notice offers to close the line.
    closes: bool,
}

#[derive(Debug, PartialEq)]
enum Act {
    /// Opens the dialog.
    Show,
    OpenLog(PathBuf),
    Copy(String),
}

/// What the dialog's Update button says, and the facts above it.
#[derive(Debug, PartialEq)]
struct Offer {
    /// Empty: the dialog has no Update button.
    button: &'static str,
    facts: Vec<&'static str>,
}

fn line(text: impl Into<String>) -> Line {
    Line {
        text: text.into(),
        detail: String::new(),
        progress: None,
        act: None,
        closes: false,
    }
}

fn offer(action: Action, restarts_host: bool, stream: bool) -> Offer {
    match action {
        Action::Install => {
            let mut facts = vec![client::appupdate_restarts_app()];
            facts.extend(restarts_host.then(client::appupdate_restarts_host));
            facts.extend(stream.then(client::appupdate_ends_stream));
            let button = match stream {
                true => client::appupdate_end_stream(),
                false => client::appupdate_now(),
            };
            Offer { button, facts }
        }
        Action::Download => Offer {
            button: client::appupdate_download(),
            facts: Vec::new(),
        },
        Action::Command | Action::None => Offer {
            button: "",
            facts: Vec::new(),
        },
    }
}

/// The install's step from its download progress. A download of unknown length shows
/// Installing throughout: there is no percent to show.
fn step(done: u64, total: Option<u64>) -> Step {
    match total {
        Some(t) if done < t => Step::Downloading((done.saturating_mul(100) / t) as u8),
        _ => Step::Installing,
    }
}

fn step_line(version: &str, step: &Step) -> Line {
    let ended = |l: Line| Line { closes: true, ..l };
    match step {
        Step::Waiting => line(client::appupdate_waits_for_stream()),
        Step::Downloading(p) => Line {
            progress: Some(Some(*p)),
            ..line(client::appupdate_downloading(p))
        },
        // Windows: the installer runs and closes this app.
        Step::Installing | Step::Ended(Outcome::Restart) => Line {
            progress: Some(None),
            ..line(client::appupdate_installing())
        },
        Step::Ended(Outcome::Failed { detail, log }) => ended(Line {
            detail: detail.clone(),
            act: log.clone().map(Act::OpenLog),
            ..line(client::appupdate_failed())
        }),
        Step::Ended(Outcome::Command(command)) => ended(Line {
            detail: command.clone(),
            act: Some(Act::Copy(command.clone())),
            ..line(client::appupdate_run_command())
        }),
        Step::Ended(Outcome::NotYetAvailable) => ended(line(client::appupdate_not_yet(version))),
        Step::Ended(Outcome::AlreadyInstalled) => ended(line(client::appupdate_installed(version))),
        Step::Ended(Outcome::RestartComputer) => ended(line(client::appupdate_restart_computer())),
    }
}

fn start_line(notice: &Notice) -> Line {
    let l = match notice {
        Notice::Updated(v) => line(client::appupdate_updated(v)),
        Notice::Unfinished { version, log } => Line {
            act: log.clone().map(Act::OpenLog),
            ..line(client::appupdate_unfinished(version))
        },
    };
    Line { closes: true, ..l }
}

fn found_line(latest: &str) -> Line {
    Line {
        act: Some(Act::Show),
        ..line(client::appupdate_available(latest))
    }
}

fn asked_line(asked: &Asked, latest: &str) -> Line {
    match asked {
        Asked::Checking => line(client::appupdate_checking()),
        Asked::Found => found_line(latest),
        Asked::UpToDate => line(client::appupdate_up_to_date()),
        Asked::Failed(why) => Line {
            detail: why.clone(),
            ..line(client::appupdate_check_failed())
        },
    }
}

/// Home's notice: the install, else how the update before this start ended, else an update.
fn home_line(u: &UpdateUi) -> Option<Line> {
    if let Some((version, step)) = &u.install {
        return Some(step_line(version, step));
    }
    if let Some(notice) = &u.start {
        return Some(start_line(notice));
    }
    (u.found.as_ref())
        .filter(|_| u.notice)
        .map(|s| found_line(&s.latest))
}

/// Whether this install takes its updates from the app. The Store and a cargo build do not,
/// so they show no notice and no check. The ids are the ones `--check-update` prints.
fn updates_here() -> bool {
    static HERE: OnceLock<bool> = OnceLock::new();
    *HERE.get_or_init(|| {
        let (kind, _) = update::detect_install(crate::version::get());
        !matches!(kind.as_str(), "ms-store" | "source")
    })
}

/// Shows how the update before this start ended, then checks a few seconds after start and
/// every [`EVERY`], while the switch is on and no stream runs. A failed check only logs.
pub(super) fn watch(set: AsyncSetState<UpdateEdit>) {
    if !updates_here() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("pf-update".into())
        .spawn(move || {
            let version = crate::version::get();
            if let Some(notice) = update::startup_notice(version) {
                set.call(Box::new(move |u| u.start = Some(notice)));
            }
            std::thread::sleep(FIRST_CHECK);
            loop {
                if update::auto_check() {
                    wait_for_stream();
                    let status = update::check(version);
                    if let Some(e) = &status.error {
                        tracing::info!(error = %e, "automatic update check did not complete");
                    } else if status.notice() {
                        let status = Arc::new(status);
                        set.call(Box::new(move |u| {
                            u.found = Some(status);
                            u.notice = true;
                        }));
                    }
                }
                std::thread::sleep(EVERY);
            }
        });
}

/// The check in About. It always answers: found, up to date, or couldn't check.
fn check_now(set: &AsyncSetState<UpdateEdit>) {
    set.call(Box::new(|u| {
        u.asked = Some(Asked::Checking);
        // A failure still on screen would stand where this check's answer goes.
        if !u.installing() {
            u.install = None;
        }
    }));
    let set = set.clone();
    let _ = std::thread::Builder::new()
        .name("pf-update-check".into())
        .spawn(move || {
            let status = update::check(crate::version::get());
            let notice = status.notice();
            let asked = match &status.error {
                Some(e) => Asked::Failed(e.clone()),
                None if status.update_available => Asked::Found,
                None => Asked::UpToDate,
            };
            set.call(Box::new(move |u| {
                if asked == Asked::Found {
                    u.found = Some(Arc::new(status));
                    u.notice = notice;
                }
                u.asked = Some(asked);
            }));
        });
}

/// Update now. The installer ends a stream only when the dialog said so (`stream_said`): one that
/// started since holds the update, before the download and again before the installer runs. An
/// install under way is never started again.
fn install(set: &AsyncSetState<UpdateEdit>, status: Arc<Status>, stream_said: bool) {
    let worker = set.clone();
    set.call(Box::new(move |u| {
        if u.installing() {
            return;
        }
        u.install = Some((status.latest.clone(), Step::Downloading(0)));
        let _ = std::thread::Builder::new()
            .name("pf-update-install".into())
            .spawn(move || {
                let last = std::cell::RefCell::new(Step::Downloading(0));
                let show = |now: Step| {
                    if last.replace(now.clone()) != now {
                        worker.call(Box::new(move |u| {
                            if let Some((_, s)) = &mut u.install {
                                *s = now;
                            }
                        }));
                    }
                };
                let hold = || {
                    if !stream_said && stream_running() {
                        show(Step::Waiting);
                        wait_for_stream();
                    }
                };
                hold();
                let outcome = update::install(&status, &|done, total| {
                    // The engine runs the installer once this last report returns.
                    if total.is_some_and(|t| done >= t) {
                        hold();
                    }
                    show(step(done, total));
                });
                tracing::info!(?outcome, "client update ended");
                show(Step::Ended(outcome));
            });
    }));
}

fn wait_for_stream() {
    while stream_running() {
        std::thread::sleep(STREAM_POLL);
    }
}

/// Whether a `punktfunk-session.exe` runs in this Windows session, whoever started it: the
/// installer ends each one this user owns. Another user's runs in another session, or can't be
/// asked, and never counts.
fn stream_running() -> bool {
    use windows::Win32::handleapi::CloseHandle;
    use windows::Win32::processthreadsapi::ProcessIdToSessionId;
    use windows::Win32::tlhelp32::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::INVALID_HANDLE_VALUE;
    let session = |pid: u32| {
        let mut id = 0;
        // SAFETY: `id` is a live local out-param of this synchronous call.
        unsafe { ProcessIdToSessionId(pid, &mut id) }
            .as_bool()
            .then_some(id)
    };
    let own = session(std::process::id());
    let mut found = false;
    // SAFETY: the snapshot handle is checked before use and closed once, here. `entry` carries
    // its `dwSize` before the first read, and `szExeFile` is read up to its first NUL.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS as u32, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut entry).as_bool();
        while more && !found {
            let name = &entry.szExeFile;
            let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            found = String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case(SESSION_EXE)
                && session(entry.th32ProcessID) == own;
            more = Process32NextW(snap, &mut entry).as_bool();
        }
        let _ = CloseHandle(snap);
    }
    found
}

/// Hands a URL or a file to Explorer, which opens it in its default app. Best effort.
fn open(target: impl AsRef<std::ffi::OsStr>) {
    let _ = std::process::Command::new("explorer.exe")
        .arg(target)
        .spawn();
}

/// A line as text, a smaller detail and a bar under it, and its buttons at the end.
fn line_view(pal: &Palette, l: Line, u: &UpdateUi, set: &AsyncSetState<UpdateEdit>) -> View {
    let mut words: Vec<View> = vec![text(&l.text).text_wrapping(TextWrapping::Wrap).into()];
    if !l.detail.is_empty() {
        words.push(
            muted(pal, &l.detail)
                .font_size(12.0)
                .text_wrapping(TextWrapping::Wrap)
                .is_text_selection_enabled(true)
                .into(),
        );
    }
    if let Some(percent) = l.progress {
        let bar = ProgressBar::new()
            .maximum(100.0)
            .value(f64::from(percent.unwrap_or(0)))
            .is_indeterminate(percent.is_none());
        words.push(bar.margin(edges(0.0, 4.0, 0.0, 0.0)).into());
    }
    // Keyed by what each button does: a reused accent button would keep its style.
    let mut end: Vec<KeyedView> = Vec::new();
    match l.act {
        Some(Act::Show) => {
            let set = set.clone();
            let show = button(client::appupdate_show())
                .style(ButtonStyle::Accent)
                .on_click(move || {
                    let stream = stream_running();
                    set.call(Box::new(move |u| {
                        u.dialog = Some(stream);
                        u.copied = false;
                    }));
                });
            end.push(KeyedView::new("show", show));
        }
        Some(Act::OpenLog(log)) => {
            let open_log = button(client::appupdate_open_log()).on_click(move || open(&log));
            end.push(KeyedView::new("log", open_log));
        }
        Some(Act::Copy(command)) => {
            let set = set.clone();
            let label = match u.copied {
                true => client::appupdate_copied(),
                false => client::appupdate_copy(),
            };
            let copy = button(label).on_click(move || {
                pf_client_core::clipboard::set_text(&command);
                set.call(Box::new(|u| u.copied = true));
            });
            end.push(KeyedView::new("copy", copy));
        }
        None => {}
    }
    if l.closes {
        let set = set.clone();
        let close = mark_button("x", common::common_dismiss()).on_click(move || {
            set.call(Box::new(|u| {
                if matches!(&u.install, Some((_, Step::Ended(_)))) {
                    u.install = None;
                } else {
                    u.start = None;
                }
            }))
        });
        end.push(KeyedView::new("close", close));
    }
    Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(16.0)
        .children((
            vstack(words)
                .spacing(2.0)
                .vertical_alignment(VerticalAlignment::Center),
            hstack(())
                .spacing(8.0)
                .keyed_children(end)
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .into()
}

/// Home's notice, in its own row under the page: it never moves the page's content.
pub(super) fn notice(shell: &Shell) -> Border {
    let u = &shell.update;
    match home_line(u) {
        None => Border::new(),
        Some(l) => card(line_view(&shell.pal, l, u, &shell.set(Msg::Update)))
            .margin(edges(GUTTER, 8.0, GUTTER, 16.0)),
    }
}

/// About's update rows: the switch, then the check and its answer. None for an install that
/// updates elsewhere.
pub(super) fn about(shell: &Shell) -> Vec<View> {
    if !updates_here() {
        return Vec::new();
    }
    let (u, pal, set) = (&shell.update, &shell.pal, shell.set(Msg::Update));
    let off = update::check_disabled();
    let switch = {
        let (set, set_status) = (set.clone(), shell.set(Msg::Status));
        ToggleSwitch::new()
            .is_on(u.auto)
            .is_enabled(!off)
            .on_content(common::common_on())
            .off_content(common::common_off())
            .on_toggled(move |on| match update::set_auto_check(on) {
                Ok(()) => set.call(Box::new(move |u| u.auto = on)),
                Err(e) => set_status.call(desktop::desktop_save_failed(e)),
            })
    };
    let busy = u.asked == Some(Asked::Checking) || u.installing();
    let check = {
        let set = set.clone();
        button(desktop::desktop_appupdate_check_now())
            .is_enabled(!off && !busy)
            .on_click(move || check_now(&set))
    };
    let latest = u.found.as_ref().map_or("", |s| s.latest.as_str());
    let answer = match (&u.install, &u.asked) {
        (Some((version, step)), _) => Some(step_line(version, step)),
        (None, Some(asked)) => Some(asked_line(asked, latest)),
        (None, None) => None,
    };
    let mut rows: Vec<View> = vec![
        text(client::appupdate_check()).into(),
        switch.into(),
        check.margin(edges(0.0, 4.0, 0.0, 0.0)).into(),
    ];
    rows.extend(answer.map(|l| line_view(pal, Line { closes: false, ..l }, u, &set)));
    vec![vstack(rows).spacing(6.0).into()]
}

/// The update dialog: what changed, the release notes link, the facts that apply, then Update
/// and Later. Closing it any way but Update is Later.
pub(super) fn dialog(shell: &Shell) -> ContentDialog {
    let u = &shell.update;
    let (Some(status), Some(stream)) = (u.found.clone(), u.dialog) else {
        return ContentDialog::new().is_open(false);
    };
    let offer = offer(status.action, status.restarts_host, stream);
    let mut body: Vec<View> = release_notes::paragraphs(&status.notes)
        .into_iter()
        .map(paragraph)
        .collect();
    if !status.notes_url.is_empty() {
        let url = status.notes_url.clone();
        body.push(
            HyperlinkButton::new()
                .content(client::appupdate_notes())
                .on_click(move || open(&url))
                .into(),
        );
    }
    body.extend((offer.facts.iter()).map(|f| text(f).text_wrapping(TextWrapping::Wrap).into()));
    let set = shell.set(Msg::Update);
    if status.action == Action::Command {
        let command = Line {
            detail: status.command.clone(),
            act: Some(Act::Copy(status.command.clone())),
            ..line(client::appupdate_run_command())
        };
        body.push(line_view(&shell.pal, command, u, &set));
    }
    ContentDialog::new()
        .title(client::appupdate_title(&status.latest))
        .content(vstack(body).spacing(8.0))
        .primary_button_text(offer.button)
        .close_button_text(client::appupdate_later())
        .is_open(true)
        .on_closed(move |r: ContentDialogResult| {
            set.call(Box::new(|u| u.dialog = None));
            if r != ContentDialogResult::Primary {
                if let Err(e) = update::set_later(&status.latest) {
                    tracing::warn!(error = %e, "update set aside for this run only");
                }
                set.call(Box::new(|u| u.notice = false));
                return;
            }
            match status.action {
                Action::Download => open(status.download_url()),
                Action::Install => install(&set, status.clone(), stream),
                Action::Command | Action::None => {}
            }
        })
}

/// One paragraph of the notes. A list item hangs after its bullet.
fn paragraph(p: Paragraph) -> View {
    let runs = p.runs.into_iter().map(|(text, is_bold)| {
        RichTextInline::Run(RichTextRun {
            text,
            is_bold,
            is_italic: false,
        })
    });
    let rich = RichTextBlock::new()
        .text_wrapping(TextWrapping::Wrap)
        .paragraphs(RichText::single_paragraph(runs));
    if !p.bullet {
        return rich.into();
    }
    Grid::new()
        .columns([GridLength::Auto, GridLength::STAR])
        .column_spacing(8.0)
        .children((text("•"), rich.grid_column(1)))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_names_what_the_update_ends() {
        let plain = offer(Action::Install, false, false);
        assert_eq!(plain.button, client::appupdate_now());
        assert_eq!(plain.facts, [client::appupdate_restarts_app()]);

        let busy = offer(Action::Install, true, true);
        assert_eq!(busy.button, client::appupdate_end_stream());
        assert_eq!(
            busy.facts,
            [
                client::appupdate_restarts_app(),
                client::appupdate_restarts_host(),
                client::appupdate_ends_stream(),
            ]
        );

        // A download or a command changes nothing here, so it says nothing it would end.
        let page = offer(Action::Download, true, true);
        assert_eq!(page.button, client::appupdate_download());
        assert!(page.facts.is_empty());
        assert_eq!(offer(Action::Command, false, true).button, "");
    }

    #[test]
    fn the_download_shows_its_percent_then_installing() {
        assert_eq!(step(0, Some(200)), Step::Downloading(0));
        assert_eq!(step(101, Some(200)), Step::Downloading(50));
        assert_eq!(step(200, Some(200)), Step::Installing);
        assert_eq!(step(5, None), Step::Installing);
        let waiting = step_line("1.1.0", &Step::Waiting);
        assert_eq!(waiting.text, client::appupdate_waits_for_stream());
        assert!(!waiting.closes);
    }

    /// Every outcome has its own end. A healthy Windows install never returns: what it leaves on
    /// screen is Installing, which nobody can close.
    #[test]
    fn each_outcome_has_its_own_line() {
        let log = PathBuf::from(r"C:\logs\update-1.1.0.log");
        let failed = step_line(
            "1.1.0",
            &Step::Ended(Outcome::Failed {
                detail: "hash mismatch".into(),
                log: Some(log.clone()),
            }),
        );
        assert_eq!(failed.text, client::appupdate_failed());
        assert_eq!(failed.detail, "hash mismatch");
        assert_eq!(failed.act, Some(Act::OpenLog(log)));
        assert!(failed.closes);

        let running = step_line("1.1.0", &Step::Ended(Outcome::Restart));
        assert_eq!(running, step_line("1.1.0", &Step::Installing));
        assert_eq!(running.progress, Some(None));
        assert!(!running.closes);

        let percent = step_line("1.1.0", &Step::Downloading(42));
        assert_eq!(percent.text, client::appupdate_downloading(42));
        assert_eq!(percent.progress, Some(Some(42)));

        let command = step_line("1.1.0", &Step::Ended(Outcome::Command("winget".into())));
        assert_eq!(command.act, Some(Act::Copy("winget".into())));

        let texts: Vec<String> = [
            Outcome::NotYetAvailable,
            Outcome::AlreadyInstalled,
            Outcome::RestartComputer,
        ]
        .into_iter()
        .map(|o| step_line("1.1.0", &Step::Ended(o)).text)
        .collect();
        assert_eq!(
            texts,
            [
                client::appupdate_not_yet("1.1.0"),
                client::appupdate_installed("1.1.0"),
                client::appupdate_restart_computer().to_string(),
            ]
        );
    }

    #[test]
    fn a_failed_check_never_reads_as_up_to_date() {
        let failed = asked_line(&Asked::Failed("offline".into()), "");
        assert_eq!(failed.text, client::appupdate_check_failed());
        assert_eq!(failed.detail, "offline");
        assert_eq!(
            asked_line(&Asked::Found, "1.1.0").act,
            Some(Act::Show),
            "the check offers an update Later set aside"
        );
    }

    #[test]
    fn an_unfinished_update_opens_its_log() {
        let log = PathBuf::from(r"C:\logs\update-1.1.0.log");
        let l = start_line(&Notice::Unfinished {
            version: "1.1.0".into(),
            log: Some(log.clone()),
        });
        assert_eq!(l.text, client::appupdate_unfinished("1.1.0"));
        assert_eq!(l.act, Some(Act::OpenLog(log)));
        assert!(l.closes);
        assert!(start_line(&Notice::Updated("1.1.0".into())).act.is_none());
    }
}
