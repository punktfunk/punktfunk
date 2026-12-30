//! What a title's page looks like: the kit's page for a picture, with the title's buttons and three
//! blocks of facts. A fact that the host does not send is left out, and a block without any too.

use super::{flies_as, Large, Msg, Pictures, Seen, Stop, TitlePage};
use crate::art::pictures::Behind;
use crate::art::Pic;
use crate::icons::Icon;
use crate::library::{store_label, LibraryGame};
use crate::model::HostRow;
use crate::render::Tree;
use crate::screens::title_menu::{self, Action};
use crate::screens::{Ctx, Titles};
use crate::theme::{corner, is_short, size, space, Tone, Type, Width};
use crate::view::kit::{Blocks, Button, Facts, Leading, Pairs, PicturePage};
use crate::view::{prelude::*, Drawn};
use crate::widgets::cover::has_mark;
use crate::widgets::framed::Front;
use pf_client_core::library::{age_line, override_value, ArtKind, GameStats};
use pf_client_core::library_layout::played;
use pf_l10n::{client as c, console as m};
use skia_safe::Image;
use std::rc::Rc;

/// The page, by its name in the tree, and its blocks of facts.
const PAGE: &str = "title";
const FACTS: &str = "facts";
/// The most of a description that shows, letters: some eight lines of a block.
const ABOUT: usize = 400;
/// The most genres on the line under the name.
const GENRES: usize = 2;
const HOUR_MS: u64 = 3_600_000;

/// What a page shows of the title that it is about.
#[derive(Clone, PartialEq)]
pub(crate) struct Face {
    pub(crate) behind: Behind,
    pub(crate) name: String,
    pub(crate) logo: Option<Pic>,
    /// The title has a logo, whether that stands on the page or not.
    pub(crate) has_logo: bool,
    /// Where nothing wide is behind it, the title's cover stands on the page.
    pub(crate) cover: Option<Front>,
    /// The mark that a launcher has on its cover while that has no picture.
    pub(crate) mark: Option<String>,
}

impl Large {
    /// What there is of `game`, whose `cover` is here or not yet.
    pub(crate) fn face(&self, game: &LibraryGame, cover: Option<Pic>) -> Face {
        let front = (!self.has_wide(game)).then(|| match cover {
            Some(cover) => Front::Picture(cover),
            None if self.art.borrow().can(game, ArtKind::Cover) => Front::Waits,
            None => Front::Name,
        });
        Face {
            behind: self.room.clone(),
            name: self.line.name(&game.title),
            logo: self.line.logo(),
            has_logo: self.line.high(),
            cover: front,
            mark: has_mark(&game.icon).then(|| game.icon.clone()),
        }
    }
}

/// A button of the page.
#[derive(Clone, PartialEq)]
pub(crate) struct Act {
    pub(super) action: Action,
    pub(super) label: String,
    icon: Option<Icon>,
}

/// What is known of the title.
#[derive(Clone, PartialEq)]
pub(crate) struct Known {
    pub(super) about: String,
    pub(super) details: Vec<(String, String)>,
    /// What the host at hand knows of it, under that host's name.
    pub(super) here: (String, Vec<(String, String)>),
}

#[component]
pub(crate) fn View(
    /// The title's cover on every page that shows it.
    picture: String,
    face: Face,
    past: [f64; 4],
    line: Vec<String>,
    acts: Vec<Act>,
    known: Known,
    /// The blocks of facts have focus.
    below: bool,
    menu: Option<title_menu::ViewProps>,
) -> Element {
    use_messages(Msg::Menu);
    let Face {
        behind,
        name,
        logo,
        has_logo,
        cover,
        mark,
    } = face;
    let mut room = use_signal(|| (0.0, 0.0));
    let dark = behind != Behind::Nothing;
    let buttons = acts.into_iter().enumerate().map(|(i, act)| {
        let Act {
            action,
            label,
            icon,
        } = act;
        rsx! {
            Button {
                key: "{action:?}",
                id: "{action:?}",
                label,
                icon,
                first: i == 0,
                large: true,
                on_picture: dark,
                autofocus: i == 0,
                onpress: move |()| send(Msg::Do(action)),
                onfocus: move |()| send(Msg::On(Stop::Button(action))),
            }
        }
    });
    // Where the page is higher than the screen, the facts wait under it, so that the name and the
    // buttons stand on the dark foot of the picture. Focus brings the facts up.
    let (wide, high) = room();
    let cut =
        is_short(high + size::BAR_BAND + size::LEGEND_BAND) || Width::of(wide) == Width::Narrow;
    let facts = rsx! {
        column {
            id: FACTS,
            fill: true,
            label: known.spoken(),
            focusable: cut.then_some(corner::BLOCK),
            onfocus: |_| send(Msg::On(Stop::Facts)),
            Blocks { blocks: known.blocks() }
        }
    };
    let (blocks, rows) = match cut {
        true => (
            None,
            Some(rsx! {
                Leading {
                    {facts}
                    // The focus plate reaches past the facts.
                    column { height: space::CONTROL_GAP }
                }
            }),
        ),
        false => (Some(facts), None),
    };
    rsx! {
        column {
            id: PAGE,
            fill: true,
            grow: true,
            least: 0.0,
            onroom: move |e: Event<(f64, f64)>| room.set(*e.data()),
            onsecondary: |_| send(Msg::Options),
            PicturePage {
                behind,
                past,
                flies_as: picture.clone(),
                name,
                logo,
                has_logo,
                cover,
                mark,
                facts: (!line.is_empty()).then(|| {
                    rsx! { Facts { facts: line, tone: Tone::FULL, flies_as: "{picture}, line" } }
                }),
                actions: rsx! { {buttons} },
                children: blocks,
                rows,
                below,
                in_turn: true,
            }
            if let Some(menu) = menu {
                title_menu::View { ..menu }
            }
        }
    }
}

impl Known {
    fn of(game: &LibraryGame, host: &HostRow, ctx: &Ctx) -> Known {
        let named = |label: &str, value: Option<String>| {
            let value = value.filter(|v| !v.is_empty())?;
            Some((label.to_owned(), value))
        };
        let store = (!game.store.is_empty()).then(|| store_label(&game.store).to_owned());
        let players = game.players.map(|n| c::lib_players_up_to(n.into()));
        let details = [
            named(c::lib_fact_developer(), game.developer.clone()),
            named(c::lib_fact_store(), store),
            named(c::lib_fact_platform(), game.platform.clone()),
            named(c::lib_age_rating(), age_line(&game.age_ratings)),
            named(c::lib_fact_players(), players),
        ];
        let time = game.stats.as_ref().and_then(play_time);
        let preset = (!host.local).then(|| preset_name(game, host, ctx));
        let here = [
            named(c::lib_fact_play_time(), time),
            named(c::lib_fact_preset(), preset),
            named(c::lib_fact_host_sets(), set_by_host(game)),
        ];
        Known {
            about: shortened(game.description.as_deref().unwrap_or_default().trim()),
            details: details.into_iter().flatten().collect(),
            here: (host.name.clone(), here.into_iter().flatten().collect()),
        }
    }

    pub(super) fn blocks(&self) -> Vec<(String, Element)> {
        let pairs = |pairs: &[(String, String)]| {
            let pairs = pairs.to_vec();
            (!pairs.is_empty()).then(|| rsx! { Pairs { pairs } })
        };
        let about = (!self.about.is_empty()).then(|| {
            rsx! { text { style: Type::BODY, tone: Tone::TEXT, "{self.about}" } }
        });
        let all = [
            (m::console_title_about().to_owned(), about),
            (m::console_title_details().to_owned(), pairs(&self.details)),
            (m::console_title_on_host(&self.here.0), pairs(&self.here.1)),
        ];
        let known = all
            .into_iter()
            .filter_map(|(name, block)| Some((name, block?)));
        known.collect()
    }

    /// All of it in one breath, for a screen reader.
    fn spoken(&self) -> String {
        let pairs = self.details.iter().chain(&self.here.1);
        let pairs = pairs.map(|(name, value)| format!("{name} {value}"));
        let about = Some(self.about.clone()).filter(|about| !about.is_empty());
        about
            .into_iter()
            .chain(pairs)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// How long a title was played in all. `None` for one that never was.
pub(super) fn play_time(stats: &GameStats) -> Option<String> {
    match stats.play_time_ms {
        0 => None,
        ms if ms < HOUR_MS => Some(c::lib_played_under_hour().into()),
        ms => Some(c::lib_played_hours_short(ms / HOUR_MS)),
    }
}

/// What the host itself sets for a stream of `game`, over every preset.
fn set_by_host(game: &LibraryGame) -> Option<String> {
    let sets = game.overrides.as_ref()?;
    let fields = ["resolution", "refresh_hz", "hdr_enabled", "gamepad"];
    let values: Vec<String> = fields
        .iter()
        .filter_map(|f| override_value(sets, f))
        .collect();
    Some(values.join(", "))
}

/// The preset that Play streams `game` with: a pinned card's own, else the title's, else the host's.
fn preset_name(game: &LibraryGame, host: &HostRow, ctx: &Ctx) -> String {
    let own = || {
        let id = host.game_presets.get(&game.id)?;
        let presets = ctx.store.presets();
        Some(presets.into_iter().find(|p| p.id == *id)?.name)
    };
    let chip = |chip: &Option<crate::model::PresetChip>| chip.as_ref().map(|p| p.name.clone());
    let name = chip(&host.pin)
        .or_else(own)
        .or_else(|| chip(&host.bound_preset));
    name.unwrap_or_else(|| m::console_preset_bind_default().into())
}

/// `about` up to [`ABOUT`] letters, whole words, with an ellipsis where there is more.
pub(super) fn shortened(about: &str) -> String {
    let Some((end, _)) = about.char_indices().nth(ABOUT) else {
        return about.to_owned();
    };
    let cut = about[..end].rfind(char::is_whitespace).unwrap_or(end);
    format!("{}\u{2026}", about[..cut].trim_end())
}

/// The line under the name: its year, its genres, and how long before `now_ms` it was last played.
fn line(game: &LibraryGame, now_ms: u64) -> Vec<String> {
    let genres: Vec<&str> = game
        .genres
        .iter()
        .take(GENRES)
        .map(String::as_str)
        .collect();
    let last = game.stats.as_ref();
    let last = last.and_then(|s| played(s, now_ms).into_iter().next());
    let facts = [
        game.year.map(|year| year.to_string()),
        (!genres.is_empty()).then(|| genres.join(", ")),
        last,
    ];
    facts.into_iter().flatten().collect()
}

fn icon(action: Action) -> Option<Icon> {
    crate::icons::by_name(match action {
        Action::Play => "play",
        Action::Favorite => "star",
        Action::BindPreset => "settings",
        Action::CopyLink => "link",
        _ => return None,
    })
}

impl Drawn for TitlePage {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let (host, game) = (&self.about.host, &*self.about.game);
        let act = |action| Act {
            action,
            label: self.about.label(action, ctx),
            icon: icon(action),
        };
        ViewProps {
            picture: flies_as(&game.id),
            face: self.large.face(game, self.cover()),
            past: ctx.ui.past.get(),
            line: line(game, ctx.now_ms),
            acts: self.buttons(ctx).into_iter().map(act).collect(),
            known: Known::of(game, host, ctx),
            below: self.on == Stop::Facts,
            menu: self.menu.props(ctx),
        }
    }

    fn on_frame(&self, k: f64, tree: &Tree) -> Option<Msg> {
        let page = tree.room_size();
        Some(Msg::Frame(Seen { k, page }))
    }
}

/// What the shell asks of the title on the page.
impl Titles for TitlePage {
    fn host(&self) -> Option<(&str, u16, &str)> {
        let h = &self.about.host;
        Some((&h.addr, h.mgmt_port, &h.fp_hex))
    }

    fn pictures(&self, _: &str) -> Pictures {
        Pictures {
            art: self.large.art.clone(),
            cover: self.cover(),
        }
    }

    /// The page never lets go of its one cover.
    fn keep_cover(&mut self, _: &str) {}

    fn warm(&mut self, art: &Image) {
        let id = self.about.game.id.clone();
        Rc::make_mut(&mut self.covers.art).insert(id, art.clone());
    }
}
