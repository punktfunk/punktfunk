//! What Home looks like: the row of tiles, the verbs that hang from the tile it goes by, and the
//! room the games are drawn in. With focus in the games, all that stands over them slides up out
//! of their way.

use super::state::{keys, verb_id, Home, Msg, Spot};
use super::tile::{draw_action_tile, draw_host_tile, ActionTile, TILE_CORNER, TILE_H, TILE_W};
use super::{default_key, group_of, grouping, is_default, no_games, offer, playing_side, slot_at};
use super::{verbs, Slot, Verb, FOCUS_LIFT, GAMES_AIR, GROUP_AIR, ROW_AIR, VERB_AIR};
use crate::anim::{springs, SPRING_C, SPRING_K};
use crate::model::HostRow;
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{space, Fonts, Frame, Tone, Type};
use crate::view::{prelude::*, Drawn};
use crate::widgets::heading::{self, Kind};
use crate::widgets::{self, Pill, Size};
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Canvas, Rect};

/// The node the games are drawn at. Host keys start with no `\0`.
pub(super) const GAMES: &str = "\0games";
/// The most a tile takes of the row, so that a narrow screen shows the next one.
const TILE_SHARE: f64 = 0.8;
/// The verbs reach past the screen's left side, for a plate's outset to show there.
const VERBS_BLEED: f64 = 32.0;

/// A tile of the row.
#[derive(Clone, PartialEq)]
pub(super) struct Entry {
    pub(super) key: String,
    pub(super) face: Painted,
    /// The name of the band it is the first card of.
    pub(super) caption: Option<String>,
}

/// `at` is the place of the tile the row goes by, and `verbs` are its own. `games`: there are
/// titles under it. `line` says why there are none. While a finger has the page (`held`), its verbs
/// show wherever focus is.
#[component]
pub(super) fn View(
    tiles: Vec<Entry>,
    at: usize,
    on: Spot,
    verbs: Vec<(Verb, String)>,
    games: bool,
    line: Option<String>,
    captions: bool,
    held: bool,
) -> Element {
    let row_air = ROW_AIR + if captions { GROUP_AIR } else { 0.0 };
    let under = match verbs.is_empty() {
        true => 0.0,
        false => VERB_AIR + Size::Control.h(),
    };
    let away = on == Spot::Games;
    let fade = |to| To(to, springs::FOCUS.kc());
    let some = !verbs.is_empty();
    // Down always lands on the first verb.
    let down = match (some, games) {
        (true, _) => Some(Spot::Verb(0)),
        (false, true) => Some(Spot::Games),
        (false, false) => None,
    };
    rsx! {
        column {
            grow: true,
            cut: true,
            onsecondary: |_| send(Msg::Options),
            ontertiary: |_| send(Msg::Settings),
            column {
                slides: Slide { way: row_air + TILE_H + under, up: (!held).then_some(away) },
                scroll {
                    sideways: true,
                    follow: Follow::Start,
                    gap: space::CARD_GAP,
                    edge: true,
                    recoil: Recoil::Whole(Axis::Horizontal),
                    onmove: move |e: Event<MenuDir>| {
                        if let (MenuDir::Down, Some(to)) = (*e.data(), down) {
                            send(Msg::Go(to));
                        }
                    },
                    for (i, tile) in tiles.into_iter().enumerate() {
                        column {
                            key: "{tile.key}",
                            width: TILE_W,
                            max_share: TILE_SHARE,
                            paint {
                                height: row_air,
                                painter: Painted::new(Caption(tile.caption)),
                                enter: Enter::Card(i),
                            }
                            paint {
                                id: "{tile.key}",
                                height: TILE_H,
                                focusable: TILE_CORNER,
                                aims: true,
                                painter: tile.face,
                                enter: Enter::Card(i),
                                scale: To(if i == at { 1.0 + FOCUS_LIFT } else { 1.0 }, (SPRING_K, SPRING_C)),
                                onactivate: |_| send(Msg::Open),
                                onfocus: {
                                    let key = tile.key.clone();
                                    move |_| send(Msg::Reached(key.clone()))
                                },
                                onrest: move |_| send(Msg::Rests(tile.key.clone())),
                            }
                        }
                    }
                }
                if some {
                    column { height: VERB_AIR }
                    scroll {
                        sideways: true,
                        hangs: true,
                        bleed: VERBS_BLEED,
                        gap: space::CONTROL_GAP,
                        opacity: fade(if away && !held { 0.0 } else { 1.0 }),
                        onmove: move |e: Event<MenuDir>| match *e.data() {
                            MenuDir::Up => send(Msg::Go(Spot::Tile)),
                            MenuDir::Down if games => send(Msg::Go(Spot::Games)),
                            _ => {}
                        },
                        onback: |_| send(Msg::Go(Spot::Tile)),
                        for (i, (verb, label)) in verbs.into_iter().enumerate() {
                            paint {
                                key: "{i}",
                                id: verb_id(i),
                                focusable: Size::Control.h() / 2.0,
                                painter: Painted::new(Button(label)),
                                onactivate: move |_| send(Msg::Run(verb)),
                                onfocus: move |_| send(Msg::ReachedVerb(i)),
                            }
                        }
                    }
                }
                column { height: GAMES_AIR }
                paint { id: GAMES, height: LINE_H, painter: Painted::new(Line(line)) }
            }
        }
    }
}

impl Drawn for Home {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let slot = self.slot(ctx.hosts);
        let verbs = match &slot {
            Slot::Host(h) => verbs(&slot, ctx)
                .into_iter()
                .map(|v| (v, v.label(h)))
                .collect(),
            _ => Vec::new(),
        };
        let line = match self.shelf_live(ctx.hosts) {
            true => None,
            false if ctx.hosts.is_empty() => Some(pf_l10n::client::hosts_empty_body().into()),
            false => no_games(&slot),
        };
        ViewProps {
            tiles: entries(ctx),
            at: self.at(ctx.hosts),
            on: self.on,
            verbs,
            games: self.games(ctx.hosts),
            line,
            captions: grouping(ctx.settings) != "none",
            held: self.held,
        }
    }

    fn on_change(&self, was: &ViewProps, _: &ViewProps) -> Option<Msg> {
        let mut tiles = was.tiles.iter();
        let at = tiles.position(|t| self.key.as_ref() == Some(&t.key));
        let at = at.unwrap_or(was.at);
        Some(Msg::Changed { at })
    }
}

/// What the row shows. The first card of each band carries its name.
fn entries(ctx: &Ctx) -> Vec<Entry> {
    let (default, grouping) = (default_key(ctx.hosts, ctx.settings), grouping(ctx.settings));
    let entry = |(i, key): (usize, String)| {
        let slot = slot_at(i, ctx.hosts);
        let band = |i: usize| ctx.hosts.get(i).and_then(|h| group_of(h, grouping));
        let caption = band(i).filter(|here| i == 0 || band(i - 1).as_ref() != Some(here));
        let face = match slot {
            Slot::Host(h) => Face::Host {
                host: Box::new(h.clone()),
                starred: is_default(h, default),
                side: playing_side(ctx, h),
            },
            Slot::AddHost => Face::Add,
            Slot::Rescan => Face::Rescan,
            Slot::Update => Face::Update(offer(ctx).unwrap_or_default().to_owned()),
        };
        Entry {
            key,
            face: Painted::new(face),
            caption,
        }
    };
    keys(ctx).enumerate().map(entry).collect()
}

/// What a tile shows, whole.
#[derive(Clone, PartialEq)]
pub(super) enum Face {
    Host {
        host: Box<HostRow>,
        /// The default host's card.
        starred: bool,
        /// The other side that plays on the host, by name.
        side: Option<&'static str>,
    },
    Add,
    Rescan,
    /// The version on offer.
    Update(String),
}

impl Painter for Face {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), TILE_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let kind = match self {
            Face::Host {
                host,
                starred,
                side,
            } => return draw_host_tile(canvas, ui, fonts, host, *starred, *side, rect, k),
            Face::Add => ActionTile::AddHost,
            Face::Rescan => ActionTile::Rescan,
            Face::Update(version) => ActionTile::Update(version),
        };
        draw_action_tile(canvas, ui, fonts, rect, k, kind);
    }
}

/// The name of a band over its first card, in the air above the row.
#[derive(PartialEq)]
struct Caption(Option<String>);

impl Painter for Caption {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        if let Some(text) = &self.0 {
            let (x, y) = (f64::from(rect.left), f64::from(rect.bottom) - 10.0 * k);
            heading::draw(canvas, ui, fonts, Kind::Group, None, text, x, y, k);
        }
    }
}

/// A verb's pill.
#[derive(PartialEq)]
struct Button(String);

impl Button {
    fn pill(&self) -> Pill<'_> {
        Pill::new(Size::Control, widgets::Look::Quiet, &self.0)
    }
}

impl Painter for Button {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        (
            (self.pill().measure(fonts, k) / k) as f32,
            Size::Control.h() as f32,
        )
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        self.pill().capsule(canvas, ui, rect, k);
        self.pill().content(canvas, ui, fonts, look.room, k);
    }
}

/// Why there are no games, on the margin at their top.
#[derive(PartialEq)]
struct Line(Option<String>);

/// The line's room, down to under its descenders.
const LINE_H: f64 = 40.0;

impl Painter for Line {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let Some(line) = &self.0 else {
            return;
        };
        let (margin, base) = (ui.edge(k), f64::from(rect.top) + 30.0 * k);
        let (x, w) = (
            f64::from(rect.left) + margin,
            f64::from(rect.width()) - 2.0 * margin,
        );
        let ink = ui.ink(Tone::SECOND);
        (fonts.at(Type::VALUE, k)).draw_clipped(canvas, line, x, base, ink, w);
    }
}
