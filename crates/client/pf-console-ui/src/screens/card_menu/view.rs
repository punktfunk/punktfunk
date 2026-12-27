//! What the card menu looks like: a line that says what it is about, the tabs of a host's sections,
//! and the rows. A title's details are its card: the cover and the facts, and the rows beside or
//! under them.

use super::{Action, CardMenu, Mode, Msg, Section, Subject};
use crate::library::LibraryGame;
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{art_sampling, corner, fill, Fonts, Frame, Tone, Type, HALF_CAP};
use crate::view::kit::{Blurb, List, Tabs};
use crate::view::{prelude::*, Drawn};
use crate::widgets::cover::{crop, draw_poster_placeholder};
use crate::widgets::{RowSpec, LIST_FLOOR};
use skia_safe::canvas::SrcRectConstraint;
use skia_safe::{Canvas, Image, RRect, Rect};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

#[component]
pub(crate) fn View(
    words: String,
    title: Option<Title>,
    /// A host's sections, and the one that shows.
    tabs: Vec<String>,
    tab: usize,
    /// The row that has focus when the rows come: none while focus is on the tabs.
    at: Option<usize>,
    rows: Vec<RowSpec>,
) -> Element {
    let list = rsx! {
        for tab in [tab] {
            List {
                key: "{tab}",
                rows: rows.clone(),
                at,
                onpick: |i| send(Msg::Choose(i)),
                onfocus: |i| send(Msg::On(i)),
            }
        }
    };
    if let Some(title) = title {
        return rsx! { TitleCard { title, {list} } };
    }
    let n = tabs.len();
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            onjump: move |e: Event<isize>| {
                if n > 0 {
                    send(Msg::Tab(tab.wrapping_add_signed(*e.data()).wrapping_add(n) % n));
                }
            },
            Blurb { words }
            if n > 0 {
                Tabs {
                    labels: tabs,
                    at: tab,
                    ontab: |to| send(Msg::Tab(to)),
                    onpick: |()| send(Msg::Rows),
                    onfocus: |()| send(Msg::OnTabs),
                }
            }
            {list}
        }
    }
}

impl Drawn for CardMenu {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let tabs = match self.tabbed() {
            true => self.sections(ctx.store),
            false => Vec::new(),
        };
        let actions = self.actions(ctx.store, ctx.profiles, ctx.device);
        let row = |a: &Action| RowSpec {
            id: Some(a.id()),
            ..self.row(*a, ctx)
        };
        ViewProps {
            words: self.blurb(),
            title: match (&self.subject, self.mode) {
                (Subject::Game { game, cover, .. }, Mode::Details) => {
                    Some(Title::of(game, cover.as_ref()))
                }
                _ => None,
            },
            tab: self.tab.min(tabs.len().saturating_sub(1)),
            tabs: tabs.iter().map(|s: &Section| s.name().into()).collect(),
            at: (!self.on_tabs).then_some(0),
            rows: actions.iter().map(row).collect(),
        }
    }
}

impl CardMenu {
    /// Row `a` as drawn. A destructive row stands in the error tone. The address sits on the
    /// row that edits it; the pick on the row that changes it. A Screen row shows a monitor's
    /// mode as its value and why it is greyed, else the role's hint, under it.
    pub(super) fn row(&self, a: Action, ctx: &Ctx) -> RowSpec {
        let row = RowSpec {
            danger: a.facts().destructive,
            ..RowSpec::action(self.label(a, ctx), self.enabled(a)).with_icon(self.icon(a))
        };
        match (a, &self.subject) {
            (Action::Edit, Subject::Host(h)) => RowSpec {
                value: Some(format!("{}:{}", h.addr, h.port)),
                ..row
            },
            (Action::SwitchProfile, Subject::Host(h)) => RowSpec {
                value: h.profile.as_ref().map(|p| p.display_name.clone()),
                ..row
            },
            (Action::Screen(i), _) => match self.screen(i) {
                Some(s) => RowSpec {
                    value: Some(s.detail).filter(|d| !d.is_empty()),
                    note: s.reason.or(s.hint.map(String::from)),
                    header: s.header,
                    ..row
                },
                None => row,
            },
            _ => row,
        }
    }

    pub(super) fn blurb(&self) -> String {
        match (&self.subject, self.mode) {
            (_, Mode::ConnectWith) => pf_l10n::console::console_card_connect_with_body().into(),
            (Subject::Host(h), _) if h.pin.is_some() => {
                pf_l10n::console::console_card_pinned_card_body().into()
            }
            (Subject::Host(h), _) if !h.saved => pf_l10n::console::console_card_found_body().into(),
            (Subject::Host(_), _) => String::new(),
            (Subject::Game { .. }, Mode::Details) => String::new(),
            (Subject::Game { host, .. }, _) => pf_l10n::client::lib_title_on_host(&host.name),
        }
    }
}

/// The art a title's card shows.
#[derive(Clone)]
pub(crate) struct Cover(pub(crate) Image);

/// What a title's card says.
#[derive(Clone)]
pub(crate) struct Title {
    game: Rc<LibraryGame>,
    cover: Option<Cover>,
    facts: Vec<String>,
}

/// A menu keeps the title it was raised on, and the cover it had then.
impl PartialEq for Title {
    fn eq(&self, other: &Title) -> bool {
        Rc::ptr_eq(&self.game, &other.game) && self.facts == other.facts
    }
}

/// Under this width, dp, the facts stand under the cover, and not beside it.
const STACKS_BELOW: f64 = 600.0;
/// The share of the height that a cover over its facts takes: the rest holds these and the rows.
const STACKED_COVER: f64 = 0.4;
/// The tallest cover, and the air over it, dp.
const COVER_H: f64 = 420.0;
const COVER_TOP: f64 = 8.0;
/// From one line of facts to the next, and from the last one to the rows, dp.
const LINE: f64 = 24.0;

/// Where the parts of a title's card stand, dp.
struct Places {
    cover: Rect,
    /// Where the title's line starts.
    title: (f64, f64),
    /// Where the rows' own space starts: its margin is wider than the air to the cover.
    rows: (f64, f64),
}

impl Title {
    fn of(game: &Rc<LibraryGame>, cover: Option<&Cover>) -> Title {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let store = [Some(game.store.clone()), game.platform.clone()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        let facts = [
            Some(store),
            game.developer.clone(),
            game.year.map(|y| y.to_string()),
            (!game.genres.is_empty()).then(|| game.genres.join(", ")),
            pf_client_core::library::age_line(&game.age_ratings),
            (game.stats.as_ref()).and_then(|s| crate::library::stats_line(s, now)),
        ];
        Title {
            game: game.clone(),
            cover: cover.cloned(),
            facts: (facts.into_iter().flatten())
                .filter(|l| !l.is_empty())
                .collect(),
        }
    }

    /// The facts stand beside the cover, or on a narrow screen under it, where that leaves the rows
    /// two of them ([`LIST_FLOOR`]). The card has the space `room`, and stands `edge` in from its
    /// sides.
    fn places(&self, room: (f64, f64), edge: f64) -> Places {
        let lines = self.facts.len() as f64 * LINE;
        let cap = 2.0 * HALF_CAP * Type::SECTION.size;
        let height = room.1 - LINE;
        let under = LINE + cap + lines + LINE;
        let stacked = room.0 < STACKS_BELOW && height * (1.0 - STACKED_COVER) - under >= LIST_FLOOR;
        let high = (height * if stacked { STACKED_COVER } else { 1.0 }).min(COVER_H);
        let wide = high * 2.0 / 3.0;
        let (left, right) = (edge, edge + wide);
        let title = match stacked {
            true => (left, COVER_TOP + high + LINE + cap),
            false => (right + 28.0, COVER_TOP + 26.0),
        };
        Places {
            cover: Rect::from_xywh(left as f32, COVER_TOP as f32, wide as f32, high as f32),
            title,
            // Under it they have the screen's width, as every menu's.
            rows: (
                if stacked { 0.0 } else { title.0 - 24.0 },
                title.1 + lines + LINE,
            ),
        }
    }
}

/// The card, and `children` where it leaves the rows their space.
#[component]
fn TitleCard(title: Title, children: Element) -> Element {
    let mut room = use_signal(|| None);
    let mut inner = use_signal(|| None);
    let rows = room().zip(inner()).map(|(room, inner): ((f64, f64), f64)| {
        let edge = (room.0 - inner) / 2.0;
        title.places(room, edge).rows
    });
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            onroom: move |e: Event<(f64, f64)>| room.set(Some(*e.data())),
            // How wide it is between the margins that every screen shares.
            column { fill: true, edge: true,
                onroom: move |e: Event<(f64, f64)>| inner.set(Some(e.data().0)),
            }
            paint {
                pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                painter: Painted::new(title),
            }
            if let Some((left, top)) = rows {
                row { fill: true, grow: true, least: 0.0,
                    column { width: left }
                    column { grow: true, least: 0.0,
                        column { height: top }
                        {children}
                    }
                }
            }
        }
    }
}

impl Painter for Title {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// The cover is cropped to 2:3 as the shelf crops it, and drawn at the frame's opacity.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let room = (f64::from(rect.width()) / k, f64::from(rect.height()) / k);
        let at = self.places(room, ui.edge(k) / k);
        let art = at.cover;
        let art = Rect::from_xywh(
            rect.left + (f64::from(art.left) * k) as f32,
            rect.top + (f64::from(art.top) * k) as f32,
            (f64::from(art.width()) * k) as f32,
            (f64::from(art.height()) * k) as f32,
        );
        let round = (corner::BLOCK * k) as f32;
        canvas.save();
        canvas.clip_rrect(RRect::new_rect_xy(art, round, round), None, true);
        match &self.cover {
            Some(Cover(img)) => {
                _ = canvas.draw_image_rect_with_sampling_options(
                    img,
                    Some((&crop(img, art), SrcRectConstraint::Fast)),
                    art,
                    art_sampling(),
                    &fill(ui.ink(Tone::FULL)),
                )
            }
            None => draw_poster_placeholder(canvas, ui, fonts, Some(&self.game), art, k, 1.0),
        }
        canvas.restore();
        let x = f64::from(rect.left) + at.title.0 * k;
        let mut y = f64::from(rect.top) + at.title.1 * k;
        let wide = f64::from(rect.right) - x - ui.edge(k);
        let title = fonts.at(Type::SECTION, k);
        title.draw_clipped(canvas, &self.game.title, x, y, ui.ink(Tone::FULL), wide);
        for line in &self.facts {
            y += LINE * k;
            let fact = fonts.at(Type::BODY, k);
            fact.draw_clipped(canvas, line, x, y, ui.ink(Tone::SECOND), wide);
        }
    }
}
