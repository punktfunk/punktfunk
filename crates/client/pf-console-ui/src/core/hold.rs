//! The launch hold: one screen from the press on a title to the title.
//!
//! The cover leaves its shelf tile and holds, through the dial and then over the stream, until the
//! host says the title is up. Every launch begins with the launcher's own window, which nobody
//! asked to see. The host tells `launching` from `running` per lease and a paired client may read
//! it, so the hold asks until that changes. It is raised at the press, because only then is the
//! shelf on screen for the cover to fly from.
//!
//! On this device's own host nothing dials: the host's answer stands in for the dial, and once the
//! title is up the console lets go of the screen until the title ends.

use super::connect::Connect;
use super::{Effect, Timer};
use crate::anim::Spring;
use crate::library::LibraryGame;
use crate::model::ConsoleCmd;
use pf_client_core::library::{DownloadProgress, LaunchVerdict, LocalLaunch};
use pf_client_core::menu_nav::MenuPulse;

/// Seconds from one question after the title to the next, once the answer is there.
pub(crate) const LAUNCH_POLL: f64 = 1.0;
/// Seconds after which an answer is taken for lost and the host is asked again.
pub(crate) const LAUNCH_POLL_STALL: f64 = 5.0;
/// The host lists nothing for the title: the launch did not resolve
/// (no recipe, launcher missing). The hold says so and waits for the player's press. Over a stream
/// this and [`LAUNCH_HOLD_MAX`] count from [`Launching::limits`].
/// Three [`LAUNCH_POLL_STALL`] retries, so a lost answer or two cannot end the hold.
pub(crate) const LAUNCH_NO_LEASE: f64 = 15.0;
/// A game still `launching`, or `running` without its window, this long is one
/// the player wants to see for themselves: a cold Steam boot with shader work
/// runs to minutes, and the host waits `START_GRACE` (`game::gamelease`) for it.
pub(crate) const LAUNCH_HOLD_MAX: f64 = 120.0;
/// Seconds a launcher holds once the host lists it. A host that can't see the launcher's window
/// says all it will at once; the cover has landed by then, and the desktop is not hidden for long.
pub(crate) const LAUNCHER_HOLD_MIN: f64 = 2.5;
/// A title on this device the host lists no more for this long is gone: three polls at
/// [`LAUNCH_POLL`], so one late answer does not end it.
pub(crate) const LOCAL_GONE: f64 = 3.0;

/// Where the hold asks after its title: the shelf's host, on the
/// management lane the shelf already reads `/status` from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LaunchHost {
    pub(crate) id: String,
    pub(crate) addr: String,
    pub(crate) mgmt: u16,
    pub(crate) fp_hex: String,
}

impl LaunchHost {
    fn read(&self) -> Effect {
        Effect::Send(ConsoleCmd::RefreshRunning {
            addr: self.addr.clone(),
            mgmt: self.mgmt,
            fp_hex: self.fp_hex.clone(),
        })
    }
}

/// Where a cover stands, in the shell's layout space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Tile {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

/// What the host's last `/status` read says of the held title.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TitleStatus {
    /// Its state word, and whether the host will report `window` next. `None` when the host lists
    /// nothing for it.
    pub(crate) row: Option<(String, bool)>,
    /// Why a launch on the host's own screen stopped.
    pub(crate) outcome: Option<LaunchVerdict>,
    pub(crate) download: Option<DownloadProgress>,
}

/// Where the question after the title stands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Poll {
    /// Asked, and neither the answer nor the next question's time has come.
    #[default]
    Asked,
    /// The answer is there; the next question waits for [`LAUNCH_POLL`].
    Answered,
    /// [`LAUNCH_POLL`] is over; the next question waits for the answer.
    Late,
}

/// The limits of the wait that are over.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Over {
    /// [`LAUNCH_NO_LEASE`].
    pub(crate) no_lease: bool,
    /// [`LAUNCH_HOLD_MAX`].
    pub(crate) longest: bool,
    /// [`LAUNCHER_HOLD_MIN`].
    pub(crate) shortest: bool,
}

pub(crate) struct Launching {
    pub(crate) host: LaunchHost,
    pub(crate) title: String,
    /// It opens a launcher, not a game. The host waits for a launcher's window and then follows it
    /// no further.
    pub(crate) launcher: bool,
    /// `PC · 2024 · Steam`: where the host filed it, in the order a player scans it.
    pub(crate) facts: String,
    /// `Host: 1080p60 DualSense`: what the host set for this game; empty when nothing.
    pub(crate) host_line: String,
    /// Studio, and the genres joined; either may be empty, and an older host sends neither.
    pub(crate) developer: String,
    pub(crate) genres: String,
    /// Backdrop and copy fade, 0 → 1.
    pub(crate) appear: f64,
    /// How far a takeover's field was up when the hold began. The hold's field starts there:
    /// the shelf never shows between a connect card and the hold.
    pub(crate) ground: f64,
    /// The cover's flight out of its tile, 0 (tile) → 1 (settled).
    pub(crate) flight: Spring,
    /// The tile it leaves. Empty is no tile to leave (a keyboard launch off a culled row), so it
    /// arrives in place.
    pub(crate) from: Tile,
    /// The dial landed. Before it, a press cancels the connect and there is no
    /// session to ask the host about; after it, a press shows the stream.
    pub(crate) connected: bool,
    /// The game is up and the host is waiting for its window.
    pub(crate) window_wait: bool,
    /// The title's files, while the host fetches them before it opens the stream.
    pub(crate) download: Option<DownloadProgress>,
    /// Why the hold gave up, once it has. Latched: the hold holds the screen and says this
    /// instead of sliding away onto a desktop nobody asked for.
    pub(crate) failed: Option<String>,
    /// The title starts on this device's own host: no stream lies under the hold, and
    /// `connected` is the host's answer to [`ConsoleCmd::LaunchLocal`].
    pub(crate) local: bool,
    /// The host's last read since the dial landed; before it, since the press. A read from
    /// before that describes an earlier launch of the same title.
    read: Option<TitleStatus>,
    poll: Poll,
    /// [`LAUNCH_NO_LEASE`] and [`LAUNCH_HOLD_MAX`] run ([`Self::limits`]).
    limited: bool,
    over: Over,
    /// How long the host has listed nothing for the title on this device. A failed `/status` read
    /// lists nothing too, so one alone ends nothing.
    missing: Missing,
    /// The host has listed the title at least once since it took the launch. On this device a
    /// title Steam starts has no row until Steam hands it over, so an empty list before that is
    /// still a start. Kept for a launch on this device and for a launcher.
    seen: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Missing {
    #[default]
    No,
    /// Not long enough yet.
    Waits,
    Gone,
}

/// A title this device's own host started is up. The console draws nothing and holds no pad
/// until the title ends, or until focus comes back after leaving: then `card` offers End
/// game, and the next focus loss lets go again. Focus alone decides nothing; under gamescope
/// it never moves.
pub(crate) struct PlayingHere {
    /// The hold it came from: the host and title it keeps asking after.
    pub(crate) hold: Launching,
    /// Focus left the console while the title ran.
    pub(crate) left: bool,
    /// Focus came back after leaving: the card is up and the pads are the console's.
    pub(crate) card: bool,
}

impl Launching {
    /// The hold for `game`, whose cover leaves the tile `from`. Under a field already up,
    /// `field_up` of the way, no tile is seen for the cover to leave.
    pub(crate) fn new(
        host: LaunchHost,
        game: &LibraryGame,
        from: Tile,
        field_up: f64,
    ) -> Launching {
        let year = game.year.map(|y| y.to_string());
        let facts = [
            game.platform.as_deref(),
            year.as_deref(),
            Some(crate::library::store_label(&game.store)),
        ];
        Launching {
            host,
            title: game.title.clone(),
            launcher: game.launcher,
            facts: Vec::from_iter(facts.into_iter().flatten()).join(" \u{b7} "),
            host_line: (game.overrides.as_ref())
                .and_then(pf_client_core::library::host_line)
                .unwrap_or_default(),
            developer: game.developer.clone().unwrap_or_default(),
            genres: game.genres.join(" \u{b7} "),
            appear: 0.0,
            ground: field_up,
            flight: Spring::rest(0.0),
            from: if field_up > 0.0 {
                Tile::default()
            } else {
                from
            },
            connected: false,
            window_wait: false,
            download: None,
            failed: None,
            local: false,
            read: None,
            poll: Poll::default(),
            limited: false,
            over: Over::default(),
            missing: Missing::default(),
            seen: false,
        }
    }

    /// The host opened the stream, or took the launch on its own screen: from here on what it
    /// lists for the title is this launch's. On this device the limits run at once.
    fn begin(&mut self) -> Vec<Effect> {
        (self.connected, self.read, self.over) = (true, None, Over::default());
        self.limited = false;
        let mut effects = vec![Effect::ReadsFromNow, Effect::After(Timer::LaunchStall, 0.0)];
        if self.local {
            effects.extend(self.limits());
        }
        effects
    }

    /// The limits start, once per launch. Over a stream that is at its first picture, or when the
    /// host first lists the title if that is sooner: the host starts a title only on a display
    /// that shows a picture, and a Steam that updates first keeps it from one for minutes.
    fn limits(&mut self) -> Vec<Effect> {
        if std::mem::replace(&mut self.limited, true) {
            return Vec::new();
        }
        vec![
            Effect::After(Timer::LaunchNoLease, LAUNCH_NO_LEASE),
            Effect::After(Timer::LaunchLimit, LAUNCH_HOLD_MAX),
        ]
    }

    /// Whether Back, or OK without `back`, leaves the hold. The rest of what Back does is the
    /// dial's: before it lands, Back cancels it.
    pub(crate) fn leaves(&self, back: bool) -> bool {
        if self.local {
            back || self.failed.is_some()
        } else {
            self.connected
        }
    }

    fn ask(&mut self) -> Vec<Effect> {
        self.poll = Poll::Asked;
        vec![
            self.host.read(),
            Effect::After(Timer::LaunchPoll, LAUNCH_POLL),
            Effect::After(Timer::LaunchStall, LAUNCH_POLL_STALL),
        ]
    }

    /// What the host's last read leads to on a hold over a stream. `None` waits on.
    ///
    /// Before the dial lands the host may be fetching the title's files, and how far they are is
    /// all there is to read: the lease is the session's, so a title that was already up would
    /// read as `running` and reveal a stream that does not exist.
    fn over_stream(&self) -> Option<End> {
        if !self.connected {
            return None;
        }
        let read = self.read.as_ref();
        let row = read.and_then(|r| r.row.as_ref());
        let word = row.map(|(word, _)| word.as_str());
        // A launch that produced no game ends with a sentence, not by sliding away: a bare
        // desktop reads the same whether the host refused it or the game is merely slow.
        let stopped = read.and_then(|r| r.download.as_ref()?.stopped(&self.title));
        let why = stopped.filter(|_| word.is_none());
        let gave_up = || {
            let why = launch_gave_up(&self.title, word, self.over)?;
            Some(match self.launcher {
                true => pf_l10n::client::lib_hold_gave_up_not_opened(&self.title),
                false => why,
            })
        };
        if let Some(why) = why.or_else(gave_up) {
            return Some(End::Failed(why));
        }
        match row? {
            (word, _) if word == "launching" => None,
            // A Proton prefix or a splash can sit behind a running process for a minute.
            (word, true) if word == "running" && !self.over.longest => None,
            // A launcher no host can see a window of reads `untracked` from the first answer.
            _ if self.launcher && !self.over.shortest => None,
            // window, running, untracked, grace: the host has said all it will.
            _ => Some(End::Up),
        }
    }

    /// The same for a launch on this device, held or watched. A live download keeps it waiting
    /// with no limit.
    fn on_this_device(&self) -> Option<End> {
        let read = self.read.as_ref()?;
        let row = read.row.as_ref().filter(|_| self.connected);
        let word = row.map(|(word, _)| word.as_str());
        let outcome = read.outcome.as_ref().filter(|_| self.connected);
        let live = read.download.as_ref().is_some_and(DownloadProgress::live);
        // The host's outcome, else a download that stopped, else a start too slow to wait out.
        let failed = (outcome.map(|o| o.line(&self.title)))
            .or_else(|| (read.download.as_ref()?.stopped(&self.title)).filter(|_| word.is_none()))
            .or_else(|| {
                let slow = word.filter(|w| *w == "launching" && !live);
                slow.and_then(|w| launch_gave_up(&self.title, Some(w), self.over))
            });
        if let Some(why) = failed {
            return Some(End::Failed(why));
        }
        match row {
            Some((word, _)) if word == "exited" => Some(End::Gone(None)),
            Some((word, true)) if word == "running" && !self.over.longest => None,
            Some((word, _)) if word == "launching" => None,
            Some(_) => Some(End::Up),
            None => (self.missing == Missing::Gone).then_some(End::Gone(None)),
        }
    }

    /// The same for a title that plays here: it ends once the host says so or lists it no more.
    fn while_it_plays(&self) -> Option<End> {
        let read = self.read.as_ref()?;
        let exited = (read.row.as_ref()).is_some_and(|(word, _)| word == "exited");
        (exited || self.missing == Missing::Gone)
            .then(|| End::Gone(read.outcome.as_ref().map(|o| o.line(&self.title))))
    }

    /// Whether the host lists the title on this device. A listing starts the count again:
    /// [`LOCAL_GONE`] once it was listed, [`LAUNCH_NO_LEASE`] before.
    fn listed(&mut self, listed: bool) -> Option<Effect> {
        self.seen |= listed;
        if listed {
            self.missing = Missing::No;
            return None;
        }
        if self.missing != Missing::No {
            return None;
        }
        self.missing = Missing::Waits;
        let wait = if self.seen {
            LOCAL_GONE
        } else {
            LAUNCH_NO_LEASE
        };
        Some(Effect::After(Timer::LaunchGone, wait))
    }
}

/// How a wait for a title ends.
enum End {
    /// The title is up: it shows.
    Up,
    /// The sentence why it is not coming.
    Failed(String),
    /// A title on this device is gone, or never came, with what the host says of it.
    Gone(Option<String>),
}

/// Why the hold is giving up, in one sentence, or `None` while it should keep waiting.
///
/// `state` is the host's own `games[]` word for this title, `None` when the host lists nothing
/// for it at all, which is what a refused launch looks like from here. The touch shell's
/// `launchGaveUp` says the same three sentences, so a report quotes one line whichever shell
/// it came from. `running`, `untracked` and `grace` keep waiting or reveal: those launches worked.
pub(crate) fn launch_gave_up(title: &str, state: Option<&str>, over: Over) -> Option<String> {
    match state {
        None if over.no_lease => Some(pf_l10n::client::lib_hold_gave_up_not_started(title)),
        Some("launching") if over.longest => Some(pf_l10n::client::lib_hold_gave_up_slow(title)),
        Some("exited") => Some(pf_l10n::client::lib_hold_gave_up_exited(title)),
        _ => None,
    }
}

pub(crate) enum Event {
    /// A title is launched: its hold goes up, or nothing does for one that needs none.
    Raise(Option<Box<Launching>>),
    /// The host opened the stream.
    Streaming,
    /// The stream's first picture is there.
    Picture,
    /// The host's own sentence for not starting the title of a stream.
    Refused(String),
    /// What the host said to a launch on its own screen.
    Local(LocalLaunch),
    /// A `/status` read, as far as it is about the title.
    Status(TitleStatus),
    /// One of the hold's deadlines.
    Due(Timer),
    /// The window has focus again, or lost it.
    Focus(bool),
    /// Back, or OK on a hold that has nothing more to wait for.
    Leave,
}

pub(crate) fn step(connect: &mut Connect, event: Event) -> Vec<Effect> {
    match event {
        Event::Raise(None) => {
            *connect = Connect::Idle;
            return Vec::new();
        }
        Event::Raise(Some(hold)) => {
            *connect = Connect::Launching(*hold);
            // The first question goes at once.
            return vec![Effect::ReadsFromNow, Effect::After(Timer::LaunchStall, 0.0)];
        }
        // A hold that says why the title did not come has the stream under it all the same.
        Event::Streaming => {
            let Connect::Launching(l) = connect else {
                return Vec::new();
            };
            l.download = None;
            return l.begin();
        }
        Event::Focus(gained) => {
            if let Connect::PlayingHere(p) = connect {
                p.card = gained && (p.left || p.card);
                p.left = !gained;
            }
            return Vec::new();
        }
        Event::Leave => return leave(connect),
        Event::Local(answer) => return local(connect, answer),
        _ => {}
    }
    let plays = matches!(connect, Connect::PlayingHere(_));
    let (Connect::Launching(l)
    | Connect::Watching(l)
    | Connect::PlayingHere(PlayingHere { hold: l, .. })) = connect
    else {
        return Vec::new();
    };
    if l.failed.is_some() {
        return Vec::new();
    }
    let mut ask = false;
    let mut effects = Vec::new();
    match event {
        Event::Refused(why) if !l.local => {
            l.failed = Some(why);
            return vec![Effect::Cue(MenuPulse::Fail)];
        }
        Event::Status(read) => {
            ask = l.poll == Poll::Late;
            l.poll = Poll::Answered;
            let live = read.download.clone().filter(DownloadProgress::live);
            if l.local && l.connected {
                let listed = read.row.is_some() || (live.is_some() && !plays);
                effects.extend(l.listed(listed));
            }
            if l.connected && read.row.is_some() {
                effects.extend(l.limits());
            }
            if l.launcher && l.connected && read.row.is_some() && !l.seen {
                l.seen = true;
                effects.push(Effect::After(Timer::LauncherShown, LAUNCHER_HOLD_MIN));
            }
            if l.local || !l.connected {
                l.download = live;
            }
            l.read = Some(read);
        }
        Event::Due(Timer::LaunchPoll) => {
            ask = l.poll == Poll::Answered;
            if !ask {
                l.poll = Poll::Late;
            }
        }
        Event::Due(Timer::LaunchStall) => ask = true,
        Event::Picture if l.connected => effects.extend(l.limits()),
        // One left from an earlier launch comes before this one's limits run, or before the host
        // lists it.
        Event::Due(Timer::LaunchNoLease) => l.over.no_lease = l.limited,
        Event::Due(Timer::LaunchLimit) => l.over.longest = l.limited,
        Event::Due(Timer::LauncherShown) => l.over.shortest = l.seen,
        Event::Due(Timer::LaunchGone) if l.missing == Missing::Waits => l.missing = Missing::Gone,
        _ => return Vec::new(),
    }
    let end = match (plays, l.local) {
        (true, _) => l.while_it_plays(),
        (false, true) => l.on_this_device(),
        (false, false) => l.over_stream(),
    };
    if let Some(end) = end {
        effects = ended(connect, end);
        // The host is asked on while the title plays.
        if let (true, Connect::PlayingHere(p)) = (ask, connect) {
            effects.extend(p.hold.ask());
        }
        return effects;
    }
    if !plays {
        let row = l
            .read
            .as_ref()
            .filter(|_| l.connected)
            .and_then(|r| r.row.as_ref());
        l.window_wait = matches!(row, Some((word, true)) if word == "running");
    }
    if ask {
        effects.extend(l.ask());
    }
    effects
}

/// The host's answer to a launch on its own screen. With nothing waiting on it a refusal is still
/// said.
fn local(connect: &mut Connect, answer: LocalLaunch) -> Vec<Effect> {
    let refusal = answer.refusal();
    match connect {
        Connect::Launching(l) | Connect::Watching(l) if l.local && l.failed.is_none() => {
            match refusal {
                Some(why) => ended(connect, End::Failed(why)),
                None => l.begin(),
            }
        }
        Connect::Launching(_) | Connect::Watching(_) | Connect::PlayingHere(_) => Vec::new(),
        _ => refusal.map(Effect::error).into_iter().collect(),
    }
}

/// Before the title is up the person leaves the hold: over a stream that shows the stream. On this
/// device a launch still under way goes on with nothing on screen, and one that failed is over.
fn leave(connect: &mut Connect) -> Vec<Effect> {
    match std::mem::take(connect) {
        Connect::Launching(l) if !l.local => return vec![Effect::ShowStream],
        Connect::Launching(l) if l.failed.is_none() => *connect = Connect::Watching(l),
        Connect::Launching(_) => {}
        other => *connect = other,
    }
    Vec::new()
}

/// The hold keeps the screen and says why the title did not come; a watch says it as a toast. A
/// title on this device takes the screen, and once it is gone the shelf asks the host what it has
/// up now.
fn ended(connect: &mut Connect, end: End) -> Vec<Effect> {
    match (std::mem::take(connect), end) {
        (Connect::Launching(l), End::Failed(why)) => {
            *connect = Connect::Launching(Launching {
                failed: Some(why),
                ..l
            });
            vec![Effect::Cue(MenuPulse::Fail)]
        }
        (_, End::Failed(why)) => vec![Effect::error(why)],
        (Connect::Launching(l), End::Up) if !l.local => vec![Effect::ShowStream],
        (Connect::Launching(hold) | Connect::Watching(hold), End::Up) => {
            *connect = Connect::PlayingHere(PlayingHere {
                hold,
                left: false,
                card: false,
            });
            Vec::new()
        }
        (
            Connect::Launching(l)
            | Connect::Watching(l)
            | Connect::PlayingHere(PlayingHere { hold: l, .. }),
            End::Gone(said),
        ) => {
            let said = said.map(Effect::error);
            said.into_iter().chain([l.host.read()]).collect()
        }
        (other, _) => {
            *connect = other;
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "steam:570";

    fn host() -> LaunchHost {
        LaunchHost {
            id: ID.into(),
            addr: "10.0.0.1".into(),
            mgmt: 47990,
            fp_hex: "aa11".into(),
        }
    }

    fn game(launcher: bool) -> LibraryGame {
        LibraryGame {
            id: ID.into(),
            title: "Dota 2".into(),
            launcher,
            ..LibraryGame::default()
        }
    }

    fn raised() -> Launching {
        Launching::new(host(), &game(false), Tile::default(), 0.0)
    }

    /// Over the stream, its limits running, with `f` done to it.
    fn stream(f: impl FnOnce(&mut Launching)) -> Launching {
        let mut l = raised();
        (l.connected, l.limited) = (true, true);
        f(&mut l);
        l
    }

    /// On this device, the launch taken by the host, with `f` done to it.
    fn here(f: impl FnOnce(&mut Launching)) -> Launching {
        let mut l = stream(f);
        l.local = true;
        l
    }

    fn plays(left: bool, card: bool) -> Connect {
        let hold = here(|l| l.seen = true);
        Connect::PlayingHere(PlayingHere { hold, left, card })
    }

    fn row(word: &str, awaits: bool) -> TitleStatus {
        TitleStatus {
            row: Some((word.into(), awaits)),
            ..TitleStatus::default()
        }
    }

    fn unlisted() -> TitleStatus {
        TitleStatus::default()
    }

    fn fetches(state: &str) -> TitleStatus {
        TitleStatus {
            download: Some(download(state)),
            ..TitleStatus::default()
        }
    }

    fn download(state: &str) -> DownloadProgress {
        DownloadProgress {
            app_id: ID.into(),
            state: state.into(),
            ..DownloadProgress::default()
        }
    }

    fn stops() -> LaunchVerdict {
        LaunchVerdict {
            code: "exited".into(),
            ..LaunchVerdict::default()
        }
    }

    fn asks() -> Vec<Effect> {
        vec![
            host().read(),
            Effect::After(Timer::LaunchPoll, LAUNCH_POLL),
            Effect::After(Timer::LaunchStall, LAUNCH_POLL_STALL),
        ]
    }

    fn begins() -> Vec<Effect> {
        vec![Effect::ReadsFromNow, Effect::After(Timer::LaunchStall, 0.0)]
    }

    fn limits() -> Vec<Effect> {
        vec![
            Effect::After(Timer::LaunchNoLease, LAUNCH_NO_LEASE),
            Effect::After(Timer::LaunchLimit, LAUNCH_HOLD_MAX),
        ]
    }

    /// The phase and all a step changes of its hold.
    fn look(c: &Connect) -> String {
        let about = |l: &Launching| {
            let marks = (
                l.connected,
                l.window_wait,
                l.poll,
                l.limited,
                l.over,
                l.missing,
                l.seen,
            );
            format!("{marks:?} {:?} {:?}", l.download, l.failed)
        };
        match c {
            Connect::Launching(l) => format!("held {}", about(l)),
            Connect::Watching(l) => format!("watched {}", about(l)),
            Connect::PlayingHere(p) => format!("plays {:?} {}", (p.left, p.card), about(&p.hold)),
            other => format!("{:?}", other.takeover()),
        }
    }

    #[test]
    fn hold_steps() {
        let fails = || vec![Effect::Cue(MenuPulse::Fail)];
        use Connect::{Idle, Launching as Held, Watching};
        let due = Event::Due;
        let over = |no_lease, longest| Over {
            no_lease,
            longest,
            ..Over::default()
        };
        let failed = |why: String| move |l: &mut Launching| l.failed = Some(why);
        let slow = pf_l10n::client::lib_hold_gave_up_slow("Dota 2");
        let none = pf_l10n::client::lib_hold_gave_up_not_started("Dota 2");
        let quits = pf_l10n::client::lib_hold_gave_up_exited("Dota 2");
        let paused = download("paused").stopped("Dota 2").unwrap();
        let verdict = stops().line("Dota 2");
        let ended = TitleStatus {
            outcome: Some(stops()),
            ..row("exited", false)
        };
        let rows = vec![
            (
                "a launch puts the hold up and asks at once",
                Idle,
                Event::Raise(Some(Box::new(raised()))),
                Held(raised()),
                vec![Effect::ReadsFromNow, Effect::After(Timer::LaunchStall, 0.0)],
            ),
            (
                "a launch with nothing to hold replaces the watch of an earlier one",
                Watching(here(|_| ())),
                Event::Raise(None),
                Idle,
                vec![],
            ),
            (
                "an answer that never comes is asked for again",
                Held(stream(|_| ())),
                due(Timer::LaunchStall),
                Held(stream(|_| ())),
                asks(),
            ),
            (
                "the answer there, the host is asked again when it is time",
                Held(stream(|l| l.poll = Poll::Answered)),
                due(Timer::LaunchPoll),
                Held(stream(|_| ())),
                asks(),
            ),
            (
                "it is not asked twice for one answer",
                Held(stream(|_| ())),
                due(Timer::LaunchPoll),
                Held(stream(|l| l.poll = Poll::Late)),
                vec![],
            ),
            (
                "a late answer has the next question go at once",
                Held(stream(|l| l.poll = Poll::Late)),
                Event::Status(row("launching", false)),
                Held(stream(|_| ())),
                asks(),
            ),
            (
                "before the dial lands a title that is up already shows no stream",
                Held(raised()),
                Event::Status(row("running", false)),
                Held(Launching {
                    poll: Poll::Answered,
                    ..raised()
                }),
                vec![],
            ),
            (
                "how far its files are shows",
                Held(raised()),
                Event::Status(fetches("downloading")),
                Held(Launching {
                    poll: Poll::Answered,
                    download: Some(download("downloading")),
                    ..raised()
                }),
                vec![],
            ),
            (
                "the stream opens, and only what the host says from now on counts",
                Held(Launching {
                    poll: Poll::Answered,
                    download: Some(download("downloading")),
                    ..raised()
                }),
                Event::Streaming,
                Held(stream(|l| {
                    (l.poll, l.limited) = (Poll::Answered, false);
                })),
                begins(),
            ),
            (
                "its first picture starts the limits",
                Held(stream(|l| l.limited = false)),
                Event::Picture,
                Held(stream(|_| ())),
                limits(),
            ),
            (
                "a title listed before that starts them",
                Held(stream(|l| l.limited = false)),
                Event::Status(row("launching", false)),
                Held(stream(|l| l.poll = Poll::Answered)),
                limits(),
            ),
            (
                "they start once",
                Held(stream(|_| ())),
                Event::Picture,
                Held(stream(|_| ())),
                vec![],
            ),
            (
                "a limit left from an earlier launch is not this one's",
                Held(stream(|l| {
                    (l.read, l.limited) = (Some(unlisted()), false);
                })),
                due(Timer::LaunchNoLease),
                Held(stream(|l| l.limited = false)),
                vec![],
            ),
            (
                "the title is up, and the stream shows",
                Held(stream(|_| ())),
                Event::Status(row("running", false)),
                Idle,
                vec![Effect::ShowStream],
            ),
            (
                "a title that starts is waited for",
                Held(stream(|_| ())),
                Event::Status(row("launching", false)),
                Held(stream(|l| l.poll = Poll::Answered)),
                vec![],
            ),
            (
                "so is its window",
                Held(stream(|_| ())),
                Event::Status(row("running", true)),
                Held(stream(|l| (l.poll, l.window_wait) = (Poll::Answered, true))),
                vec![],
            ),
            (
                "a window that never comes shows the stream in the end",
                Held(stream(|l| l.read = Some(row("running", true)))),
                due(Timer::LaunchLimit),
                Idle,
                vec![Effect::ShowStream],
            ),
            (
                "a title that starts for too long is said to",
                Held(stream(|l| l.read = Some(row("launching", false)))),
                due(Timer::LaunchLimit),
                Held(stream(|l| {
                    (l.over, l.failed) = (over(false, true), Some(slow.clone()));
                })),
                fails(),
            ),
            (
                "a title the host does not list yet is waited for",
                Held(stream(|_| ())),
                Event::Status(unlisted()),
                Held(stream(|l| l.poll = Poll::Answered)),
                vec![],
            ),
            (
                "one it never listed did not start",
                Held(stream(|l| l.read = Some(unlisted()))),
                due(Timer::LaunchNoLease),
                Held(stream(|l| {
                    (l.over, l.failed) = (over(true, false), Some(none.clone()));
                })),
                fails(),
            ),
            (
                "one that quit right away is said to",
                Held(stream(|_| ())),
                Event::Status(row("exited", false)),
                Held(stream(|l| {
                    (l.poll, l.failed) = (Poll::Answered, Some(quits.clone()));
                })),
                fails(),
            ),
            (
                "files that stopped coming are why a title does not start",
                Held(stream(|_| ())),
                Event::Status(fetches("paused")),
                Held(stream(|l| {
                    (l.poll, l.failed) = (Poll::Answered, Some(paused.clone()));
                })),
                fails(),
            ),
            (
                "the host's own word for not starting it",
                Held(stream(|_| ())),
                Event::Refused("Nope".into()),
                Held(stream(failed("Nope".into()))),
                fails(),
            ),
            (
                "a hold that gave up asks no more",
                Held(stream(failed("Nope".into()))),
                due(Timer::LaunchStall),
                Held(stream(failed("Nope".into()))),
                vec![],
            ),
            (
                "leaving the hold shows the stream",
                Held(stream(failed("Nope".into()))),
                Event::Leave,
                Idle,
                vec![Effect::ShowStream],
            ),
            (
                "this device's host takes the launch",
                Held(Launching {
                    local: true,
                    ..raised()
                }),
                Event::Local(LocalLaunch::Started),
                Held(here(|_| ())),
                [begins(), limits()].concat(),
            ),
            (
                "or does not",
                Held(Launching {
                    local: true,
                    ..raised()
                }),
                Event::Local(LocalLaunch::Refused("Nope".into())),
                Held(Launching {
                    failed: Some("Nope".into()),
                    ..raised()
                }),
                fails(),
            ),
            (
                "with nothing waiting on it a refusal is a toast",
                Idle,
                Event::Local(LocalLaunch::Refused("Nope".into())),
                Idle,
                vec![Effect::error("Nope".into())],
            ),
            (
                "a watch says it as a toast too",
                Watching(here(|_| ())),
                Event::Local(LocalLaunch::Refused("Nope".into())),
                Idle,
                vec![Effect::error("Nope".into())],
            ),
            (
                "a title up on this device has the screen",
                Held(here(|_| ())),
                Event::Status(row("running", false)),
                Connect::PlayingHere(PlayingHere {
                    hold: here(|l| (l.poll, l.seen) = (Poll::Answered, true)),
                    left: false,
                    card: false,
                }),
                vec![],
            ),
            (
                "a question that was due goes on being asked after it",
                Watching(here(|l| l.poll = Poll::Late)),
                Event::Status(row("window", false)),
                plays(false, false),
                asks(),
            ),
            (
                "why a title on this device stopped",
                Held(here(|_| ())),
                Event::Status(ended.clone()),
                Held(here(|l| {
                    (l.poll, l.seen) = (Poll::Answered, true);
                    l.failed = Some(verdict.clone());
                })),
                fails(),
            ),
            (
                "a title gone from this device leaves the shelf, which reads the host",
                Watching(here(|_| ())),
                Event::Status(row("exited", false)),
                Idle,
                vec![host().read()],
            ),
            (
                "a title this device never listed is given time to start",
                Held(here(|_| ())),
                Event::Status(unlisted()),
                Held(here(|l| {
                    (l.poll, l.missing) = (Poll::Answered, Missing::Waits);
                })),
                vec![Effect::After(Timer::LaunchGone, LAUNCH_NO_LEASE)],
            ),
            (
                "one it listed before is gone sooner",
                Held(here(|l| l.seen = true)),
                Event::Status(unlisted()),
                Held(here(|l| {
                    (l.poll, l.missing, l.seen) = (Poll::Answered, Missing::Waits, true);
                })),
                vec![Effect::After(Timer::LaunchGone, LOCAL_GONE)],
            ),
            (
                "that time over, the shelf is back",
                Held(here(|l| {
                    (l.read, l.missing) = (Some(unlisted()), Missing::Waits);
                })),
                due(Timer::LaunchGone),
                Idle,
                vec![host().read()],
            ),
            (
                "listed again meanwhile, it is not gone",
                Held(here(|l| l.read = Some(row("launching", false)))),
                due(Timer::LaunchGone),
                Held(here(|_| ())),
                vec![],
            ),
            (
                "files that still come have no limit",
                Held(here(|l| {
                    let mut read = fetches("downloading");
                    read.row = Some(("launching".into(), false));
                    l.read = Some(read);
                })),
                due(Timer::LaunchLimit),
                Held(here(|l| l.over = over(false, true))),
                vec![],
            ),
            (
                "Back leaves a launch on this device to go on unseen",
                Held(here(|_| ())),
                Event::Leave,
                Watching(here(|_| ())),
                vec![],
            ),
            (
                "one that failed is over",
                Held(here(failed("Nope".into()))),
                Event::Leave,
                Idle,
                vec![],
            ),
            (
                "the title ends, and the host says why",
                plays(false, false),
                Event::Status(ended),
                Idle,
                vec![Effect::error(verdict), host().read()],
            ),
            (
                "back at the console while the title plays, the card is up",
                plays(true, false),
                Event::Focus(true),
                plays(false, true),
                vec![],
            ),
            (
                "away again, it is not",
                plays(false, true),
                Event::Focus(false),
                plays(true, false),
                vec![],
            ),
            (
                "focus alone, with nobody gone before, shows none",
                plays(false, false),
                Event::Focus(true),
                plays(false, false),
                vec![],
            ),
        ];
        for (name, mut state, event, then, effects) in rows {
            let did = step(&mut state, event);
            assert_eq!(did, effects, "{name}");
            assert_eq!(look(&state), look(&then), "{name}");
        }
    }

    /// A launcher over the stream: the host's `word` for it, whether the host listed it before
    /// (`seen`), and whether [`LAUNCHER_HOLD_MIN`] is over (`shortest`).
    fn launcher(word: Option<&str>, seen: bool, shortest: bool) -> Launching {
        let mut l = Launching::new(host(), &game(true), Tile::default(), 0.0);
        (l.connected, l.limited) = (true, true);
        (l.seen, l.over.shortest) = (seen, shortest);
        l.read = word.map(|w| row(w, false));
        l
    }

    /// A launcher holds while the host waits for its window, and never less than its floor.
    #[test]
    fn a_launcher_holds_for_its_window_and_no_shorter_than_its_floor() {
        use Connect::Launching as Held;
        let floor = || vec![Effect::After(Timer::LauncherShown, LAUNCHER_HOLD_MIN)];
        let shows = || vec![Effect::ShowStream];
        let says = |word| Event::Status(row(word, false));
        let min = || Event::Due(Timer::LauncherShown);
        let rows: Vec<(&str, Launching, Event, bool, Vec<Effect>)> = vec![
            (
                "all it will say, at once",
                launcher(None, false, false),
                says("untracked"),
                true,
                floor(),
            ),
            (
                "the wait counts too",
                launcher(None, false, false),
                says("launching"),
                true,
                floor(),
            ),
            (
                "inside the floor",
                launcher(None, true, false),
                says("untracked"),
                true,
                vec![],
            ),
            (
                "the floor over",
                launcher(Some("untracked"), true, false),
                min(),
                false,
                shows(),
            ),
            (
                "the window is up",
                launcher(Some("launching"), true, true),
                says("untracked"),
                false,
                shows(),
            ),
            (
                "no window yet",
                launcher(Some("launching"), true, false),
                min(),
                true,
                vec![],
            ),
            (
                "an earlier launch's floor",
                launcher(None, false, false),
                min(),
                true,
                vec![],
            ),
        ];
        for (name, hold, event, held, effects) in rows {
            let mut state = Held(hold);
            assert_eq!(step(&mut state, event), effects, "{name}");
            assert_eq!(matches!(state, Held(_)), held, "{name}");
        }
        // A game has no floor.
        let mut game = Held(stream(|_| ()));
        assert_eq!(step(&mut game, says("untracked")), shows());
    }

    /// A launcher that never opens says so in its own words, whichever way it did not.
    #[test]
    fn a_launcher_that_gives_up_names_the_launcher() {
        let line = pf_l10n::client::lib_hold_gave_up_not_opened("Dota 2");
        for (word, event) in [
            (None, Event::Due(Timer::LaunchNoLease)),
            (Some("launching"), Event::Due(Timer::LaunchLimit)),
            (None, Event::Status(row("exited", false))),
        ] {
            let mut state = Connect::Launching(launcher(word, true, true));
            step(&mut state, event);
            let said = state.launching().and_then(|l| l.failed.clone());
            assert_eq!(said.as_deref(), Some(line.as_str()), "{word:?}");
        }
    }
}
