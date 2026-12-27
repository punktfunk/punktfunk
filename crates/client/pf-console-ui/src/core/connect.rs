//! One connect, from the press to the stream, one phase at a time.
//!
//! This file asks who plays: it reads the host's list of profiles, and joins the side that plays
//! there, opens the picker, or hands the connect to the seat (`seat.rs`). `hold.rs` keeps a launched
//! title's screen up until the title is.

use super::hold::{LaunchHost, Launching, PlayingHere};
use super::seat::SeatWait;
use super::{Effect, Takeover, Timer};
use crate::model::{ConsoleCmd, HostRow, ProfilesAnswer};
use crate::screens::{ConnectIntent, ProfileAsk, Seated};
use pf_client_core::profiles::{self, Ask, ListedProfile, ProfilePick, Relisted};
use pf_client_core::sides::SideId;
use pf_client_core::trust::KnownHost;

#[derive(Default)]
pub(crate) enum Connect {
    #[default]
    Idle,
    /// Waiting on the host's list of profiles; `card` is the connect card a slow list puts up.
    Asking {
        ask: Box<Asking>,
        card: Option<Connecting>,
    },
    SeatWait(SeatWait),
    /// Dialed, until the stream or a failure.
    Connecting(Connecting),
    /// Dialed for a title: the hold stays up over the stream until the game is. On this
    /// device's own host nothing dials: the host's answer stands in for the dial.
    Launching(Launching),
    /// A launch on this device whose hold Back took down: still asked after, with nothing on
    /// screen, until the title is up, refused or gone.
    Watching(Launching),
    /// A title this device's own host started is up.
    PlayingHere(PlayingHere),
}

/// A connect waiting on its host's list of profiles before it dials.
#[derive(Clone, Debug)]
pub(crate) struct Asking {
    pub(crate) intent: ConnectIntent,
    pub(crate) ask: ProfileAsk,
    /// The ask reads the list again for the profile the host just refused as unknown; this
    /// is the refusal's line, said when the list can't settle it.
    pub(crate) relist: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Connecting {
    /// The host's name; `None` for a redial no connect raised, which the card words without it.
    pub(crate) title: Option<String>,
    pub(crate) appear: f64,
    /// The host is asking its operator about this device, and the connect waits on that
    /// answer: the card says "Waiting for approval", not "Connecting".
    pub(crate) approval: bool,
    /// The host holds a dial that carries an unlock while the profile's desktop starts: this
    /// progress line instead of the approval wait.
    pub(crate) starting: Option<String>,
    /// The title this card dials for, which its shelf does not list yet: once it does, the
    /// title's hold takes the card's place.
    pub(crate) unlisted: Option<LaunchHost>,
}

impl Connecting {
    /// The card for `title`, `appear` of the way up.
    pub(crate) fn new(title: Option<String>, appear: f64) -> Connecting {
        Connecting {
            title,
            appear,
            approval: false,
            starting: None,
            unlisted: None,
        }
    }
}

/// Seconds a connect waits for the profile list before it dials with the remembered pick.
/// Long enough for a slow host to answer, short enough that a dead one does not hold the press.
pub(crate) const PROFILES_WAIT: f64 = 3.0;
/// A list slower than this puts the connect card up; a fast one shows nothing.
pub(crate) const ASKING_CARD_AFTER: f64 = 0.25;

impl Connect {
    /// The takeover this phase raises.
    pub(crate) fn takeover(&self) -> Option<Takeover> {
        match self {
            Connect::Idle | Connect::Watching(_) => None,
            Connect::Asking { .. } => Some(Takeover::Asking),
            Connect::SeatWait(_) => Some(Takeover::SeatWait),
            Connect::Connecting(_) => Some(Takeover::Connecting),
            Connect::Launching(_) => Some(Takeover::Launching),
            Connect::PlayingHere(_) => Some(Takeover::PlayingHere),
        }
    }

    /// The connect card on screen: the dial's, or a slow ask's.
    pub(crate) fn card(&self) -> Option<&Connecting> {
        match self {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => Some(c),
            _ => None,
        }
    }

    pub(crate) fn card_mut(&mut self) -> Option<&mut Connecting> {
        match self {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => Some(c),
            _ => None,
        }
    }

    pub(crate) fn asking(&self) -> Option<&Asking> {
        match self {
            Connect::Asking { ask, .. } => Some(ask),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn seat_wait(&self) -> Option<&SeatWait> {
        match self {
            Connect::SeatWait(w) => Some(w),
            _ => None,
        }
    }

    pub(crate) fn launching(&self) -> Option<&Launching> {
        match self {
            Connect::Launching(l) => Some(l),
            _ => None,
        }
    }

    pub(crate) fn playing_here(&self) -> Option<&PlayingHere> {
        match self {
            Connect::PlayingHere(p) => Some(p),
            _ => None,
        }
    }

    /// The hold that asks the host after its title: up, watched, or behind a title playing here.
    /// One that gave up asks no more.
    pub(crate) fn asks_after(&self) -> Option<&Launching> {
        let (Connect::Launching(l)
        | Connect::Watching(l)
        | Connect::PlayingHere(PlayingHere { hold: l, .. })) = self
        else {
            return None;
        };
        Some(l).filter(|l| l.failed.is_none())
    }

    /// A connect waits on the list of profiles of the host pinned `fp`.
    pub(crate) fn waits_on_profiles(&self, fp: &str) -> bool {
        let intent = match self {
            Connect::Asking { ask, .. } => &ask.intent,
            Connect::SeatWait(w) => &w.intent,
            _ => return false,
        };
        intent.fp_hex == fp
    }
}

/// What the shell knows around the host a connect goes to.
#[derive(Clone, Debug, Default)]
pub(crate) struct Around<'a> {
    /// The host's card as it stands now.
    pub row: Option<&'a HostRow>,
    /// The other sides that stream from this host, each with the profile it plays as. A launch on
    /// this device's own host dials nothing, so it has none.
    pub others: Vec<(SideId, Option<&'a str>)>,
    /// The profile this run last played as there.
    pub last: Option<&'a str>,
    /// How far a takeover's field is up. The next phase starts from it.
    pub field_up: f64,
}

#[derive(Clone, Debug)]
pub(crate) enum Event {
    /// A connect begins. With `ask` the host's profiles are read first. `relist` has them read
    /// again, for a profile the host just refused with this line.
    Press {
        intent: Box<ConnectIntent>,
        ask: Option<ProfileAsk>,
        relist: Option<String>,
    },
    /// The list the connect waits for; `None` once [`PROFILES_WAIT`] is over.
    Listed(Option<ProfilesAnswer>),
    /// [`ASKING_CARD_AFTER`] is over.
    CardDue,
    /// The connect card is to be up, for a dial or over the ask.
    Card(Box<Connecting>),
    /// The card has done its part: the stream is there, or nothing dials.
    CardOver,
    /// The host holds the dial: it asks its operator, or, with a line, starts a desktop.
    Held(Option<String>),
    /// Everyone on this side moves to that one, and nothing dials here any more.
    Join(SideId),
    /// The dial is over, however it went.
    Ended,
    /// The person takes the connect back.
    Back,
}

pub(crate) fn step(connect: &mut Connect, event: Event, around: &Around) -> Vec<Effect> {
    match event {
        Event::Press {
            intent,
            ask,
            relist,
        } => press(connect, *intent, ask, relist, around),
        Event::Listed(answer) => match std::mem::take(connect) {
            Connect::Asking { ask, .. } => listed(*ask, answer, around),
            other => {
                *connect = other;
                Vec::new()
            }
        },
        Event::CardDue => {
            if let Connect::Asking { ask, card } = connect {
                let title = Some(ask.intent.title.clone());
                card.get_or_insert_with(|| Connecting::new(title, around.field_up));
            }
            Vec::new()
        }
        Event::Card(c) => {
            match connect {
                Connect::Asking { card, .. } => *card = Some(*c),
                _ => *connect = Connect::Connecting(*c),
            }
            Vec::new()
        }
        Event::CardOver => {
            drop_card(connect);
            Vec::new()
        }
        Event::Held(starting) => {
            if let Some(c) = connect.card_mut() {
                c.approval |= starting.is_none();
                c.starting = starting.or(c.starting.take());
            }
            Vec::new()
        }
        Event::Join(side) => vec![join(connect, side)],
        // An ask or a seat wait comes before any dial and stays.
        Event::Ended => {
            drop_card(connect);
            if matches!(connect, Connect::Launching(_)) {
                *connect = Connect::Idle;
            }
            Vec::new()
        }
        // Dropped here, not once the session says so: a dial blocked on the host never says it.
        Event::Back => match connect {
            Connect::Asking { .. } | Connect::SeatWait(_) => {
                *connect = Connect::Idle;
                Vec::new()
            }
            Connect::Connecting(_) | Connect::Launching(_) => {
                *connect = Connect::Idle;
                vec![Effect::CancelDial]
            }
            _ => Vec::new(),
        },
    }
}

fn join(connect: &mut Connect, side: SideId) -> Effect {
    *connect = Connect::Idle;
    Effect::Join(side)
}

/// An ask under the card goes on waiting.
fn drop_card(connect: &mut Connect) {
    match connect {
        Connect::Connecting(_) => *connect = Connect::Idle,
        Connect::Asking { card, .. } => *card = None,
        _ => {}
    }
}

/// A connect that can't ask, to a host another side plays on, joins that side: a host whose
/// profiles this console can't read offers no second seat. The rest that don't ask go to their
/// seat. An ask keeps the card that is up, and after another takeover has its own at once.
fn press(
    connect: &mut Connect,
    intent: ConnectIntent,
    ask: Option<ProfileAsk>,
    relist: Option<String>,
    around: &Around,
) -> Vec<Effect> {
    let Some(ask) = ask else {
        return vec![match around.others.first() {
            Some((side, _)) if intent.seat.is_none() => join(connect, *side),
            _ => Effect::Seat(Box::new(intent)),
        }];
    };
    let up = match std::mem::take(connect) {
        Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => Some(c),
        _ => None,
    };
    let under = around.field_up;
    let card =
        up.or_else(|| (under > 0.0).then(|| Connecting::new(Some(intent.title.clone()), under)));
    let fp_hex = intent.fp_hex.clone();
    let fetch = ConsoleCmd::FetchProfiles {
        addr: intent.addr.clone(),
        mgmt: ask.mgmt,
        fp_hex: fp_hex.clone(),
    };
    let ask = Box::new(Asking {
        intent,
        ask,
        relist,
    });
    *connect = Connect::Asking { ask, card };
    vec![
        // An answer left from an earlier ask is not this one's.
        Effect::DropProfiles(fp_hex),
        Effect::Send(fetch),
        Effect::After(Timer::AskCard, ASKING_CARD_AFTER),
        Effect::After(Timer::AskLimit, PROFILES_WAIT),
    ]
}

/// The list is there, or its time is over. A refused pick is read against it first
/// ([`profiles::relist`]): dialed once more while listed, forgotten once gone. A host another side
/// plays on is joined unless the list offers a second seat ([`profiles::second_seat`]); then the
/// picker opens with no pick applied. Otherwise core's [`profiles::ask`] decides over the card's
/// remembered pick: a late or failed list dials as that pick, and the picker opens where the list
/// leaves the choice open.
fn listed(asking: Asking, answer: Option<ProfilesAnswer>, around: &Around) -> Vec<Effect> {
    let Asking {
        mut intent,
        ask,
        relist,
    } = asking;
    let fetched = match answer {
        Some(ProfilesAnswer::Listed(l)) => Some(Some(l)),
        Some(ProfilesAnswer::NoProfiles) => Some(None),
        Some(ProfilesAnswer::Failed(_)) | None => None,
    };
    let forget = |key: &str| {
        Effect::Send(ConsoleCmd::SetProfile {
            key: key.to_string(),
            profile: None,
        })
    };
    let mut effects = Vec::new();
    if let Some(line) = relist {
        let id = intent.profile.take().unwrap_or_default();
        match profiles::relist(&id, || fetched.clone()) {
            Relisted::Listed(row) => {
                intent.profile = Some(row.id.clone());
                intent.seat = Some(Seated {
                    row: *row,
                    mgmt: ask.mgmt,
                });
                return vec![Effect::LastTry, Effect::Seat(Box::new(intent))];
            }
            Relisted::Gone => effects.extend([Effect::LastTry, forget(&ask.key)]),
            Relisted::Unknown => return vec![Effect::error(line)],
        }
    }
    if let Some((side, _)) = around.others.first() {
        let in_use: Vec<Option<&str>> = around.others.iter().map(|(_, plays)| *plays).collect();
        let rows = fetched.flatten();
        if !profiles::second_seat(rows.as_deref(), &in_use) {
            effects.push(Effect::Join(*side));
            return effects;
        }
        let rows = rows.unwrap_or_default();
        let free = |p: &&ListedProfile| !in_use.contains(&Some(p.id.as_str()));
        let lead = rows.iter().find(free).map(|p| p.id.clone());
        effects.push(Effect::Pick(Box::new(Pick {
            intent,
            ask: ProfileAsk { saved: None, ..ask },
            listed: rows,
            gone: None,
            lead,
        })));
        return effects;
    }
    // The row as it stands now: a shelf's copy predates a pick made since it opened.
    let saved = (around.row).map_or_else(|| ask.saved.clone(), |h| h.profile.clone());
    // Only a remembered pick plays unasked here. An ask exists only for a paired card.
    let record = KnownHost {
        paired: true,
        profile: saved.clone().filter(|p| p.remember),
        ..KnownHost::default()
    };
    match profiles::ask(Some(&record), None, || fetched) {
        // The picker writes the saved pick once the player picks.
        (Ask::Pick { listed, gone }, _) => {
            // An unremembered pick, else this run's last, leads the circles.
            let lead = saved.as_ref().map(|p| p.id.as_str()).or(around.last);
            effects.push(Effect::Pick(Box::new(Pick {
                lead: lead.map(str::to_string),
                intent,
                ask: ProfileAsk { saved, ..ask },
                listed,
                gone,
            })));
        }
        (Ask::Dial { send, row }, after) => {
            // The old seat's profile is the host's word for this device: it stays remembered.
            let keep = after.map(|p| ProfilePick {
                remember: true,
                ..p
            });
            if keep != record.profile {
                effects.push(Effect::Send(ConsoleCmd::SetProfile {
                    key: ask.key,
                    profile: keep,
                }));
            }
            intent.profile = send;
            intent.seat = row.map(|row| Seated {
                row,
                mgmt: ask.mgmt,
            });
            effects.push(Effect::Seat(Box::new(intent)));
        }
    }
    effects
}

/// The picker a connect opens: what it picks from, a saved pick the host no longer lists, and the
/// profile it leads with.
#[derive(Clone, Debug)]
pub(crate) struct Pick {
    pub(crate) intent: ConnectIntent,
    pub(crate) ask: ProfileAsk,
    pub(crate) listed: Vec<ListedProfile>,
    pub(crate) gone: Option<String>,
    pub(crate) lead: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::profiles::Seat;

    fn side() -> SideId {
        pf_client_core::sides::Sides::new(1).keyboard()
    }

    fn row(saved: Option<ProfilePick>) -> HostRow {
        HostRow {
            addr: "10.0.0.1".into(),
            fp_hex: "aa11".into(),
            paired: true,
            mgmt_port: 47990,
            profile: saved,
            ..HostRow::fixture("aa11", "Desk")
        }
    }

    fn ask(saved: Option<ProfilePick>) -> ProfileAsk {
        ProfileAsk::of(&row(saved)).expect("a paired card asks")
    }

    fn intent() -> ConnectIntent {
        ConnectIntent {
            ask: None,
            ..ConnectIntent::to_host(&row(None), None)
        }
    }

    fn pick(id: &str, remember: bool) -> Option<ProfilePick> {
        Some(ProfilePick {
            id: id.into(),
            display_name: id.into(),
            remember,
            ..ProfilePick::default()
        })
    }

    fn person(id: &str) -> ListedProfile {
        ListedProfile {
            id: id.into(),
            display_name: id.into(),
            seat: Some(Seat::default()),
            ..ListedProfile::default()
        }
    }

    /// The profile that this device's own seat on the host became.
    fn seated() -> ListedProfile {
        ListedProfile {
            legacy_seat: true,
            ..person("kid")
        }
    }

    fn list(ids: &[&str]) -> Event {
        let rows = ids.iter().map(|id| person(id)).collect();
        Event::Listed(Some(ProfilesAnswer::Listed(rows)))
    }

    fn press(ask: Option<ProfileAsk>) -> Event {
        Event::Press {
            intent: Box::new(intent()),
            ask,
            relist: None,
        }
    }

    fn asks_with(saved: Option<ProfilePick>, card: Option<Connecting>) -> Connect {
        let ask = Box::new(Asking {
            intent: intent(),
            ask: ask(saved),
            relist: None,
        });
        Connect::Asking { ask, card }
    }

    fn asks(card: Option<Connecting>) -> Connect {
        asks_with(None, card)
    }

    /// Reads the list again for `kid`, which the host just refused.
    fn relists() -> Connect {
        let ask = Box::new(Asking {
            intent: ConnectIntent {
                profile: Some("kid".into()),
                ..intent()
            },
            ask: ask(None),
            relist: Some("Refused".into()),
        });
        Connect::Asking { ask, card: None }
    }

    fn card() -> Connecting {
        Connecting::new(Some("Desk".into()), 0.5)
    }

    fn seat(id: Option<&str>, listed: bool) -> Effect {
        Effect::Seat(Box::new(ConnectIntent {
            profile: id.map(str::to_string),
            seat: id.filter(|_| listed).map(|id| Seated {
                row: person(id),
                mgmt: 47990,
            }),
            ..intent()
        }))
    }

    fn picker(saved: Option<ProfilePick>, ids: &[&str], lead: Option<&str>) -> Pick {
        Pick {
            intent: intent(),
            ask: ask(saved),
            listed: ids.iter().map(|id| person(id)).collect(),
            gone: None,
            lead: lead.map(str::to_string),
        }
    }

    fn picks(p: Pick) -> Vec<Effect> {
        vec![Effect::Pick(Box::new(p))]
    }

    fn saves(profile: Option<ProfilePick>) -> Effect {
        Effect::Send(ConsoleCmd::SetProfile {
            key: ask(None).key,
            profile,
        })
    }

    /// The phase, with what it waits on and its card.
    fn look(c: &Connect) -> String {
        let took = (c.asking(), c.seat_wait(), c.card());
        format!("{:?} {took:?}", c.takeover())
    }

    #[test]
    fn connect_steps() {
        let begins = || {
            vec![
                Effect::DropProfiles("aa11".into()),
                Effect::Send(ConsoleCmd::FetchProfiles {
                    addr: "10.0.0.1".into(),
                    mgmt: 47990,
                    fp_hex: "aa11".into(),
                }),
                Effect::After(Timer::AskCard, ASKING_CARD_AFTER),
                Effect::After(Timer::AskLimit, PROFILES_WAIT),
            ]
        };
        let alone = Around::default;
        let covered = || Around {
            field_up: 0.5,
            ..Around::default()
        };
        let beside = |plays| Around {
            others: vec![(side(), plays)],
            ..Around::default()
        };
        let told = |mut c: Connecting, approval, starting: Option<&str>| {
            (c.approval, c.starting) = (approval, starting.map(str::to_string));
            c
        };
        let row_kid = row(pick("kid", true));
        let rows = vec![
            (
                "a press on a host whose profiles are read shows nothing yet",
                Connect::Idle,
                press(Some(ask(None))),
                alone(),
                asks(None),
                begins(),
            ),
            (
                "a press under another takeover has its card at once",
                Connect::Idle,
                press(Some(ask(None))),
                covered(),
                asks(Some(card())),
                begins(),
            ),
            (
                "a press under a connect card keeps that card",
                Connect::Connecting(told(card(), true, None)),
                press(Some(ask(None))),
                covered(),
                asks(Some(told(card(), true, None))),
                begins(),
            ),
            (
                "a press on a host that is not asked goes to its seat",
                Connect::Idle,
                press(None),
                alone(),
                Connect::Idle,
                vec![seat(None, false)],
            ),
            (
                "or joins the side that plays there",
                Connect::Idle,
                press(None),
                beside(None),
                Connect::Idle,
                vec![Effect::Join(side())],
            ),
            (
                "the card of a connect that joins another side goes",
                Connect::Connecting(card()),
                press(None),
                beside(None),
                Connect::Idle,
                vec![Effect::Join(side())],
            ),
            (
                "a side joined from the question leaves no connect here",
                Connect::Connecting(card()),
                Event::Join(side()),
                alone(),
                Connect::Idle,
                vec![Effect::Join(side())],
            ),
            (
                "a slow list puts the card up",
                asks(None),
                Event::CardDue,
                covered(),
                asks(Some(card())),
                vec![],
            ),
            (
                "a card that is up already stays as it is",
                asks(Some(told(card(), true, None))),
                Event::CardDue,
                alone(),
                asks(Some(told(card(), true, None))),
                vec![],
            ),
            (
                "a list with a choice opens the picker, this run's last one first",
                asks(None),
                list(&["own", "kid"]),
                Around {
                    last: Some("kid"),
                    ..Around::default()
                },
                Connect::Idle,
                picks(picker(None, &["own", "kid"], Some("kid"))),
            ),
            (
                "a pick that is not remembered leads it",
                asks_with(pick("own", false), None),
                list(&["own", "kid"]),
                Around {
                    last: Some("kid"),
                    ..Around::default()
                },
                Connect::Idle,
                picks(picker(pick("own", false), &["own", "kid"], Some("own"))),
            ),
            (
                "a remembered pick plays unasked",
                asks_with(pick("kid", true), None),
                list(&["own", "kid"]),
                alone(),
                Connect::Idle,
                vec![seat(Some("kid"), true)],
            ),
            (
                "the card's pick as it is now counts, not the one of the press",
                asks_with(pick("own", true), None),
                list(&["own", "kid"]),
                Around {
                    row: Some(&row_kid),
                    ..Around::default()
                },
                Connect::Idle,
                vec![seat(Some("kid"), true)],
            ),
            (
                "a list that takes too long dials as the remembered pick",
                asks_with(pick("kid", true), None),
                Event::Listed(None),
                alone(),
                Connect::Idle,
                vec![seat(Some("kid"), false)],
            ),
            (
                "so does one that failed",
                asks_with(pick("kid", true), None),
                Event::Listed(Some(ProfilesAnswer::Failed("busy".into()))),
                alone(),
                Connect::Idle,
                vec![seat(Some("kid"), false)],
            ),
            (
                "a host with no profiles dials as nobody, and the card keeps its pick",
                asks_with(pick("kid", true), None),
                Event::Listed(Some(ProfilesAnswer::NoProfiles)),
                alone(),
                Connect::Idle,
                vec![seat(None, false)],
            ),
            (
                "a remembered pick the host no longer lists opens the picker, which names it",
                asks_with(pick("kid", true), None),
                list(&["own", "ada"]),
                alone(),
                Connect::Idle,
                picks(Pick {
                    gone: Some("kid".into()),
                    ..picker(pick("kid", true), &["own", "ada"], Some("kid"))
                }),
            ),
            (
                "the profile this device had a seat as plays, and is remembered",
                asks(None),
                Event::Listed(Some(ProfilesAnswer::Listed(vec![person("own"), seated()]))),
                alone(),
                Connect::Idle,
                vec![
                    saves(pick("kid", true)),
                    Effect::Seat(Box::new(ConnectIntent {
                        profile: Some("kid".into()),
                        seat: Some(Seated {
                            row: seated(),
                            mgmt: 47990,
                        }),
                        ..intent()
                    })),
                ],
            ),
            (
                "with no second seat to offer, the side that plays there is joined",
                asks(None),
                list(&["own"]),
                beside(Some("own")),
                Connect::Idle,
                vec![Effect::Join(side())],
            ),
            (
                "with one, the picker opens on who is free, whatever was saved",
                asks_with(pick("own", true), None),
                list(&["own", "kid"]),
                beside(Some("own")),
                Connect::Idle,
                picks(picker(None, &["own", "kid"], Some("kid"))),
            ),
            (
                "a refused profile that is still listed is dialed once more",
                relists(),
                list(&["own", "kid"]),
                alone(),
                Connect::Idle,
                vec![Effect::LastTry, seat(Some("kid"), true)],
            ),
            (
                "one that is gone is forgotten, and the picker opens",
                relists(),
                list(&["own", "ada"]),
                alone(),
                Connect::Idle,
                vec![
                    Effect::LastTry,
                    saves(None),
                    Effect::Pick(Box::new(picker(None, &["own", "ada"], None))),
                ],
            ),
            (
                "with no list to settle it the refusal is said",
                relists(),
                Event::Listed(None),
                alone(),
                Connect::Idle,
                vec![Effect::error("Refused".into())],
            ),
            (
                "a list nobody asked for changes nothing",
                Connect::Connecting(card()),
                list(&["own", "kid"]),
                alone(),
                Connect::Connecting(card()),
                vec![],
            ),
            (
                "a dial puts its card up",
                Connect::Idle,
                Event::Card(Box::new(card())),
                alone(),
                Connect::Connecting(card()),
                vec![],
            ),
            (
                "over an ask the card is the ask's",
                asks(None),
                Event::Card(Box::new(card())),
                alone(),
                asks(Some(card())),
                vec![],
            ),
            (
                "the stream is there, and the card goes",
                Connect::Connecting(card()),
                Event::CardOver,
                alone(),
                Connect::Idle,
                vec![],
            ),
            (
                "the host asks its operator",
                Connect::Connecting(card()),
                Event::Held(None),
                alone(),
                Connect::Connecting(told(card(), true, None)),
                vec![],
            ),
            (
                "the host starts a desktop",
                Connect::Connecting(card()),
                Event::Held(Some("Starting".into())),
                alone(),
                Connect::Connecting(told(card(), false, Some("Starting"))),
                vec![],
            ),
            (
                "a dial that ends takes its card down",
                Connect::Connecting(card()),
                Event::Ended,
                alone(),
                Connect::Idle,
                vec![],
            ),
            (
                "an ask under the card goes on",
                asks(Some(card())),
                Event::Ended,
                alone(),
                asks(None),
                vec![],
            ),
            (
                "Back takes a dial back",
                Connect::Connecting(card()),
                Event::Back,
                alone(),
                Connect::Idle,
                vec![Effect::CancelDial],
            ),
            (
                "Back on an ask has no dial to take back",
                asks(Some(card())),
                Event::Back,
                alone(),
                Connect::Idle,
                vec![],
            ),
        ];
        for (name, mut state, event, around, then, effects) in rows {
            let did = step(&mut state, event, &around);
            assert_eq!(did, effects, "{name}");
            assert_eq!(look(&state), look(&then), "{name}");
        }
    }
}
