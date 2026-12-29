//! What opens from the bar: the hosts, and who plays on the host in use. The sheets are the shell's
//! own, so any page can stand under them, and focus goes back to the chip as one closes.

use super::*;
use crate::model::ConsoleCmd;
use crate::screens::add_host::AddHost;
use crate::screens::card_menu::CardMenu;
use crate::screens::pair::{Offer, Pair};
use crate::theme::space;
use crate::view::shell::sheets::{host_row, HostLine, Opened, PersonLine, Pick, Verb};
use crate::view::Hosted;
use pf_client_core::host_status::Status;
use pf_client_core::profiles::{ProfilePick, UnlockNeed};

/// The sheet that is open.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Open {
    /// The hosts. The key of the one whose options stand beside it, and how far down that row is,
    /// design units.
    Hosts(Option<(String, f64)>),
    /// Who plays on the host in use.
    People,
}

/// What a host's row says of it.
fn status(host: &HostRow) -> Status {
    match host.invite_ended {
        Some(ended) => Status::of_invite(ended),
        None => {
            let (wakes, running) = (host.wakes_on_ok(), &host.running);
            Status::from_parts(host.online, host.paired, wakes, running, host.local)
        }
    }
}

/// What the options of `host` offer. One that nobody has saved has none. A host with an invite is only
/// ever joined, and this device's own streams nothing.
fn verbs(host: &HostRow) -> Vec<Verb> {
    if !host.saved {
        return Vec::new();
    }
    let streams = host.paired && !host.local && host.invite_ended != Some(true);
    let sleeps = host.can_wake && !host.online && host.invite_ended.is_none();
    [
        (Verb::Stream, streams),
        (Verb::ConnectWith, streams),
        (Verb::Wake, sleeps),
        (Verb::Details, true),
        (Verb::Remove, true),
    ]
    .into_iter()
    .filter_map(|(verb, there)| there.then_some(verb))
    .collect()
}

impl Shell {
    /// Opens a sheet from its chip, which has focus again once it closes.
    pub(super) fn open_sheet(&mut self, open: Open) -> Option<MenuPulse> {
        self.enter_bar();
        self.picture.go_to(match open {
            Open::Hosts(_) => "host",
            Open::People => "person",
        });
        self.sheet = Some(open);
        Some(MenuPulse::Open)
    }

    /// A menu event while a sheet is up: all of them are for it.
    pub(super) fn sheet_menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        match ev {
            MenuEvent::Move(_) | MenuEvent::Confirm | MenuEvent::Back | MenuEvent::Secondary => {}
            _ => return None,
        }
        match self.picture.menu(ev) {
            (_, Some(Hit::Sheet(pick))) => self.picked(pick),
            (_, Some(_)) => None,
            (pulse, None) => pulse,
        }
    }

    /// The mouse or a finger while a sheet is up. The right button is Back, and a press that is held
    /// asks for the options of what it is on.
    pub(super) fn sheet_pointer(&mut self, p: Pointer) {
        let hit = match p.kind {
            PointerKind::Back => return self.tap(MenuEvent::Back),
            PointerKind::LongPress => {
                self.picture.touch(Pointer {
                    kind: PointerKind::Move,
                    ..p
                });
                return self.hold();
            }
            _ => self.picture.touch(p),
        };
        let pulse = match hit {
            Some(Hit::Sheet(pick)) => self.picked(pick),
            Some(Hit::Key(key)) => return hint_event(key).into_iter().for_each(|ev| self.tap(ev)),
            _ => None,
        };
        pulse.into_iter().for_each(|pulse| self.cue(pulse));
    }

    fn picked(&mut self, pick: Pick) -> Option<MenuPulse> {
        let mut fx = Outbox::default();
        match pick {
            Pick::Host(key) => {
                let host = self.host(&key)?;
                if host.paired && !host.answers() {
                    return self.picked(Pick::Options(key));
                }
                self.sheet = None;
                match host.paired {
                    true => self.use_host(&host),
                    false => {
                        let pair = Pair::new(&host, &self.device.name, Offer::Any);
                        fx.push(Screen::Pair(Hosted::of(pair)));
                    }
                }
            }
            Pick::Options(key) => {
                let row = self.picture.place(&host_row(&key));
                let offers = self.host(&key).is_some_and(|h| !verbs(&h).is_empty());
                let Some(row) = row.filter(|_| offers) else {
                    return Some(MenuPulse::Boundary);
                };
                let top = f64::from(row.top) / self.last_k - space::LIST_INSET;
                self.sheet = Some(Open::Hosts(Some((key, top))));
                return Some(MenuPulse::Open);
            }
            Pick::Verb(verb) => {
                let Some(Open::Hosts(Some((key, _)))) = self.sheet.take() else {
                    return None;
                };
                let host = self.host(&key)?;
                match verb {
                    Verb::Stream if host.wakes_on_ok() => {
                        fx.cmds.push(ConsoleCmd::wake(&key, true));
                    }
                    Verb::Stream => fx.connect = Some(ConnectIntent::to_host(&host, None)),
                    Verb::ConnectWith => {
                        let menu = CardMenu::connect_with(&host);
                        fx.push(Screen::CardMenu(Hosted::of(menu)));
                    }
                    Verb::Wake => fx.cmds.push(ConsoleCmd::wake(&key, false)),
                    Verb::Details => {
                        let menu = CardMenu::host_details(&host);
                        fx.push(Screen::CardMenu(Hosted::of(menu)));
                    }
                    Verb::Remove => {
                        self.sheet = Some(Open::Hosts(None));
                        fx.toast = Some(pf_l10n::console::console_card_removed(&host.name));
                        fx.cmds.push(ConsoleCmd::ForgetHost { key });
                    }
                }
            }
            Pick::AddHost => {
                self.sheet = None;
                fx.push(Screen::AddHost(Hosted::of(AddHost::new())));
            }
            Pick::Person(id) => {
                self.sheet = None;
                let host = self.host_in_use()?.clone();
                let person = self.profiles.listed(&host.fp_hex)?;
                let person = person.iter().find(|p| p.id == id)?;
                let profile = ProfilePick {
                    remember: true,
                    ..person.pick()
                };
                let name = &profile.display_name;
                fx.toast = Some(pf_l10n::console::console_profile_playing_as(
                    name, &host.name,
                ));
                fx.cmds.push(ConsoleCmd::SetProfile {
                    key: host.key,
                    profile: Some(profile),
                });
            }
            Pick::AlwaysAsk => {
                self.sheet = None;
                let host = self.host_in_use()?.clone();
                fx.toast = Some(pf_l10n::console::console_profile_asks_each_time(&host.name));
                fx.cmds.push(ConsoleCmd::SetProfile {
                    key: host.key,
                    profile: None,
                });
            }
            Pick::Close => {
                self.sheet = match self.sheet.take() {
                    Some(Open::Hosts(Some(_))) => Some(Open::Hosts(None)),
                    _ => None,
                };
                return Some(MenuPulse::Back);
            }
        }
        self.apply(fx);
        Some(MenuPulse::Confirm)
    }

    fn host(&self, key: &str) -> Option<HostRow> {
        self.hosts.iter().find(|h| h.key == key).cloned()
    }

    /// The console is on `host` from here on, and after a restart unless this side's picks are not
    /// stored. Games shows its shelf.
    pub(super) fn use_host(&mut self, host: &HostRow) {
        let split = self.split.as_mut();
        if split.as_ref().is_none_or(|s| s.stores()) {
            self.settings = self.store.load();
            self.settings.default_host.clone_from(&host.id);
            self.store.save(&self.settings);
        }
        if let Some(picks) = split.and_then(|s| s.picks.as_mut()) {
            picks.host.clone_from(&host.id);
        }
        self.ask_who_plays();
        self.show_shelf(host);
    }

    /// Lays this side's own picks over what the device has stored. A host that the side learns of
    /// only now starts as stored, and stays so when another side's pick is stored.
    pub(super) fn keep_picks(&mut self) {
        let used = self.host_in_use().and_then(|h| h.id.clone());
        let Some(picks) = self.split.as_mut().and_then(|s| s.picks.as_mut()) else {
            return;
        };
        picks.host = picks.host.take().or(used);
        for h in self.hosts.iter_mut().filter(|h| h.paired) {
            let person = picks.people.entry(h.fp_hex.clone());
            h.profile
                .clone_from(person.or_insert_with(|| h.profile.clone()));
        }
    }

    /// Notes who plays on the host of row `key`, on a side with picks of its own. `true` where the
    /// device is not to store it.
    pub(super) fn keep_person(&mut self, key: &str, profile: &Option<ProfilePick>) -> bool {
        let fp = self.hosts.iter().find(|h| h.key == key).map(|h| &h.fp_hex);
        let Some(split) = &mut self.split else {
            return false;
        };
        if let (Some(picks), Some(fp)) = (&mut split.picks, fp) {
            picks.people.insert(fp.clone(), profile.clone());
            self.events.read_hosts_again();
        }
        !split.stores()
    }

    /// Closes the sheet where it can't go on: under a card or a stream, on a screen that was `resized`,
    /// as its chip stands elsewhere there, and once what it is about is gone.
    pub(super) fn keep_sheet(&mut self, resized: bool) {
        let covered = self.takeover().is_some() || self.in_stream;
        if resized || covered || self.opened().is_none() {
            self.sheet = None;
        }
    }

    /// What the open sheet shows. `None` once no host is in use, whose chips open them.
    pub(super) fn opened(&self) -> Option<Opened> {
        let used = self.host_in_use()?;
        Some(match self.sheet.as_ref()? {
            Open::Hosts(options) => {
                let of = options.as_ref().map(|(key, _)| key.as_str());
                let line = |h: &HostRow| {
                    let s = status(h);
                    HostLine {
                        key: h.key.clone(),
                        name: h.name.clone(),
                        os: h.os.clone(),
                        state: s.sentence(),
                        tile: match h.saved {
                            true => s.tile(h.paired),
                            false => pf_client_core::host_status::Tile::Outline,
                        },
                        used: used.key == h.key,
                        found: !h.saved,
                        pairs: !h.paired,
                        chosen: of == Some(h.key.as_str()),
                    }
                };
                // A pinned card is its host once more, with a preset.
                let hosts = self.hosts.iter().filter(|h| h.pin.is_none());
                let chosen = match options {
                    Some((key, top)) => {
                        let verbs = verbs(self.hosts.iter().find(|h| h.key == *key)?);
                        Some((Some(verbs).filter(|v| !v.is_empty())?, *top))
                    }
                    None => None,
                };
                Opened::Hosts {
                    rows: hosts.map(line).collect(),
                    options: chosen,
                }
            }
            Open::People => {
                let host = used;
                let on = host.remembered().map(|p| p.id.as_str());
                let listed = self.profiles.listed(&host.fp_hex)?;
                let rows = listed.iter().map(|p| PersonLine {
                    id: p.id.clone(),
                    name: p.display_name.clone(),
                    accent: p.accent.clone(),
                    picture: p.avatar.clone(),
                    plays: on == Some(p.id.as_str()),
                    locked: p.unlock != UnlockNeed::default(),
                });
                Opened::People {
                    host: host.name.clone(),
                    rows: rows.collect(),
                    asks: on.is_none(),
                }
            }
        })
    }
}
