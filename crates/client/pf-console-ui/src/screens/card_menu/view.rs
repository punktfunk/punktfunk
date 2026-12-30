//! What a host's page and its menu look like. The page has its sections at the left, the rows of the
//! current one in cards, and what the row in focus does; its Overview has the title that runs with
//! the main actions, over the facts. The menu is one card of rows.

use super::page::{Explains, Named, Runs};
use super::{Action, CardMenu, Msg, RUNS_H};
use crate::icons;
use crate::render::Tree;
use crate::screens::Ctx;
use crate::theme::{size, space, Tone, Type};
use crate::view::kit::{
    Blocks, Button, Card, Cover, End, ExplainerProps, Facts, Heading, ListPage, Pairs, Row,
    SectionsPage, Title,
};
use crate::view::{prelude::*, Drawn};
use crate::widgets::framed::{Badge, Front, Words, WIDE};
use crate::widgets::RowSpec;
use pf_client_core::menu_nav::MenuDir;
use std::cell::Cell;
use std::rc::Rc;

/// The least room in which the actions stand beside the picture of what runs. In less they stand
/// under it.
const BESIDE: f64 = 760.0;
/// Between the picture and what stands beside it, and between two actions.
const BESIDE_GAP: f64 = 32.0;
const ACTION_GAP: f64 = 12.0;
/// From what runs, or from the actions alone, to the facts.
const FACTS_AIR: f64 = 44.0;

/// The sections of a host's page ([`SectionsPage`]) by their name in the tree.
pub(super) const SECTIONS: &str = "sections";

/// A row, and what stands at its end.
#[derive(Clone, PartialEq)]
pub(crate) struct Line {
    action: Action,
    spec: RowSpec,
    end: End,
}

/// What a host's page shows beside its rows.
#[derive(Clone, PartialEq)]
pub(crate) struct Page {
    sections: Vec<String>,
    at: usize,
    /// Focus is on the sections.
    on_tabs: bool,
    /// The Overview: what runs, and the facts in their groups. Any other section has rows alone.
    overview: Option<(Runs, Vec<(String, Named)>)>,
    /// The row in focus.
    on: Option<Action>,
    explains: Option<Explains>,
}

#[component]
pub(crate) fn View(
    /// What the menu says over its rows.
    words: String,
    page: Option<Page>,
    rows: Vec<Line>,
) -> Element {
    let first = page.as_ref().map(|page| page.at);
    let anew = use_hook(|| Rc::new(Cell::new(first)));
    let Some(page) = page else {
        return rsx! {
            ListPage {
                if !words.is_empty() {
                    text { style: Type::BODY, tone: Tone::SECOND, "{words}" }
                }
                Rows { rows, leads: true }
            }
        };
    };
    let leads = !page.on_tabs;
    // Rows that take the place of another section's arrive one after the other.
    anew.set(anew.get().filter(|first| *first == page.at));
    let anew = anew.get().is_none();
    let explains = page.explains.map(|e| {
        let facts = (!e.facts.is_empty()).then(|| rsx! { Pairs { pairs: e.facts } });
        ExplainerProps {
            title: e.title,
            words: e.words,
            foot: false,
            children: rsx! { {facts} },
        }
    });
    rsx! {
        SectionsPage {
            id: SECTIONS,
            labels: page.sections,
            at: page.at,
            ontab: |to| send(Msg::Tab(to)),
            onpick: |()| send(Msg::Rows),
            onfocus: |()| send(Msg::OnTabs),
            whole: page.overview.is_some(),
            explains,
            if let Some((runs, facts)) = page.overview {
                Overview { runs, facts, rows, on: page.on, leads }
            } else {
                Rows { rows, on: page.on, leads, anew }
            }
        }
    }
}

/// The rows in a card for each group, the first of which may have no heading. `on` has focus, and
/// with `leads` that starts on the first one. They take the place of others where they come `anew`.
#[component]
fn Rows(
    rows: Vec<Line>,
    #[props(default)] on: Option<Action>,
    leads: bool,
    #[props(default)] anew: bool,
) -> Element {
    let last = rows.last().map(|row| row.action);
    // The current section can lie lower than the last row, and is a step aside from it.
    let step = move |e: Event<MenuDir>| {
        if *e.data() == MenuDir::Down && on.is_some() && on == last {
            e.prevent_default();
        }
    };
    let mut groups: Vec<Vec<(usize, Line)>> = Vec::new();
    for row in rows.into_iter().enumerate() {
        match groups.last_mut().filter(|_| row.1.spec.header.is_none()) {
            Some(group) => group.push(row),
            None => groups.push(vec![row]),
        }
    }
    let first = groups.first().map(|g| g[0].1.action);
    rsx! {
        column { fill: true, gap: space::CARD_GAP, onmove: step,
            for group in groups {
                column { key: "{group[0].1.action.id()}", fill: true,
                    if let Some(words) = group[0].1.spec.header {
                        Heading { words }
                    }
                    Card {
                        for (i, Line { action, spec, end }) in group {
                            Row {
                                key: "{action.id()}",
                                id: action.id(),
                                label: spec.label,
                                icon: spec.icon.and_then(icons::by_name),
                                value: spec.value,
                                off: !spec.enabled,
                                note: spec.note,
                                end,
                                low: true,
                                danger: spec.danger,
                                autofocus: leads && first == Some(action),
                                enter: anew.then_some(Enter::Anew(i)),
                                onpick: move |()| send(Msg::Choose(action)),
                                onfocus: move |()| send(Msg::On(action)),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Overview(
    runs: Runs,
    facts: Vec<(String, Named)>,
    rows: Vec<Line>,
    /// The action in focus.
    on: Option<Action>,
    leads: bool,
) -> Element {
    let mut width = use_signal(|| 0.0);
    let beside = width() >= BESIDE;
    let running = || pf_l10n::client::lib_badge_running().to_owned();
    let named = !runs.name.is_empty();
    // Its frame is there before it is, so that it moves nothing as it comes.
    let picture = (runs.pictured && width() > 0.0).then(|| {
        let high = RUNS_H.min(width() / WIDE);
        let badge = Badge {
            words: running(),
            icon: None,
            runs: true,
        };
        rsx! {
            column { width: high * WIDE, height: high,
                if let Some(wide) = runs.wide {
                    Cover {
                        id: "runs",
                        title: Title { name: runs.name.clone(), badge: Some(badge), ..Title::default() },
                        front: Front::Waits,
                        wide,
                        height: high,
                        open: true,
                        words: Words::Never,
                    }
                } else {
                    Card { height: high }
                }
            }
        }
    });
    let (at_left, over) = match beside {
        true => (picture, None),
        false => (None, picture),
    };
    let tall = at_left.is_some().then_some(RUNS_H);
    let first = rows.first().map(|row| row.action);
    let last = rows.last().map(|row| row.action);
    // A row of buttons keeps a step aside to itself, and only facts lie under the buttons.
    let step = move |e: Event<MenuDir>| match *e.data() {
        MenuDir::Left if on.is_some() && on == first => {
            e.prevent_default();
            send(Msg::Sections);
        }
        MenuDir::Down if beside || (on.is_some() && on == last) => e.prevent_default(),
        _ => {}
    };
    let blocks = facts.into_iter();
    let blocks = blocks.map(|(heading, pairs)| (heading, rsx! { Pairs { pairs } }));
    // The actions keep their place in the tree in every layout: they have focus.
    rsx! {
        column { fill: true, onroom: move |e: Event<(f64, f64)>| width.set(e.data().0),
            if let Some(picture) = over {
                {picture}
                column { height: space::CARD_GAP }
            }
            row { fill: true, height: tall,
                if let Some(picture) = at_left {
                    {picture}
                    column { width: BESIDE_GAP }
                }
                column { grow: true, least: 0.0, onmove: step,
                    if named {
                        text { style: Type::NAME, tone: Tone::FULL, "{runs.name}" }
                        if !runs.pictured {
                            column { height: space::CONTROL_GAP }
                            Facts { facts: vec![running()] }
                        }
                        column { height: space::CARD_GAP }
                    }
                    if tall.is_some() {
                        column { grow: true }
                    }
                    // Side by side they do not all fit in a narrow page, so there they stand in a column.
                    scroll {
                        sideways: beside,
                        height: beside.then_some(size::BUTTON_LARGE_H),
                        gap: ACTION_GAP,
                        follow: Follow::Current,
                        beyond: BESIDE_GAP,
                        for (i, Line { action, spec, .. }) in rows.into_iter().enumerate() {
                            Button {
                                key: "{action.id()}",
                                id: action.id(),
                                label: spec.label,
                                icon: spec.icon.and_then(icons::by_name),
                                first: i == 0,
                                large: true,
                                autofocus: leads && i == 0,
                                onpress: move |()| send(Msg::Choose(action)),
                                onfocus: move |()| send(Msg::On(action)),
                            }
                        }
                    }
                }
            }
            column { height: FACTS_AIR }
            Blocks { blocks: blocks.collect::<Vec<_>>() }
        }
    }
}

impl Drawn for CardMenu {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let actions = self.actions(ctx.store, ctx.profiles, ctx.device);
        let page = self.is_page().then(|| {
            let all = self.every_row(ctx.store, ctx.profiles, ctx.device);
            let sections = self.sections(&all);
            let at = self.tab.min(sections.len().saturating_sub(1));
            let first = sections.get(at) == Some(&super::Section::Overview);
            let row = self.at(ctx).filter(|_| !first);
            Page {
                sections: sections.iter().map(|s| s.name().into()).collect(),
                at,
                on_tabs: self.on_tabs,
                overview: first.then(|| (self.runs.clone(), self.facts(&all, ctx))),
                on: self.at(ctx),
                explains: row.map(|a| self.explains(a, ctx)),
            }
        });
        let line = |a: &Action| {
            let mut spec = self.row(*a, ctx);
            if *a == Action::Screen(0) {
                let screen = pf_l10n::client::hostcard_section_screen();
                spec.header = spec.header.or(Some(screen));
            }
            Line {
                action: *a,
                spec,
                end: self.end(*a),
            }
        };
        ViewProps {
            words: self.blurb(),
            page,
            rows: actions.iter().map(line).collect(),
        }
    }

    fn on_frame(&self, k: f64, _: &Tree) -> Option<Msg> {
        self.is_page().then_some(Msg::Frame(k))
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
        let h = &self.host;
        let set = |on: bool| RowSpec {
            value: Some(super::page::on_off(on).into()),
            ..row.clone()
        };
        match a {
            Action::Clipboard => set(h.clipboard_sync),
            Action::KeepAddress => set(h.keep_addr),
            Action::Pin(i) => {
                let preset = ctx.store.presets().get(i).map(|p| p.id.clone());
                set(preset.is_some_and(|id| self.pinned(ctx.store).contains(&id)))
            }
            Action::BindPreset => RowSpec {
                value: h.bound_preset.as_ref().map(|p| p.name.clone()),
                ..row
            },
            Action::Edit => RowSpec {
                value: Some(format!("{}:{}", h.addr, h.port)),
                ..row
            },
            Action::SwitchProfile => RowSpec {
                value: h.profile.as_ref().map(|p| p.display_name.clone()),
                ..row
            },
            Action::Host(i) => RowSpec {
                note: (h.actions.get(i))
                    .filter(|act| !act.available)
                    .map(super::refusal),
                ..row
            },
            Action::Screen(i) => match self.screen(i) {
                Some(s) => {
                    let decided = self.screen_note().filter(|_| !s.pickable);
                    RowSpec {
                        value: Some(s.detail).filter(|d| !d.is_empty()),
                        note: s.reason.or(decided).or(s.hint.map(String::from)),
                        header: s.header,
                        ..row
                    }
                }
                None => row,
            },
            _ => row,
        }
    }

    /// The mark at the end of row `a`. A pick that nobody can change has a lock.
    pub(super) fn end(&self, a: Action) -> End {
        match a {
            Action::Screen(i) => match self.screen(i) {
                Some(s) if s.checked && !s.pickable => End::Locked,
                Some(s) if s.checked => End::Check,
                _ => End::None,
            },
            _ if self.is_page() && Self::opens(a) => End::Opens,
            _ => End::None,
        }
    }

    pub(super) fn blurb(&self) -> String {
        match self.mode {
            super::Mode::ConnectWith => pf_l10n::console::console_card_connect_with_body().into(),
            _ if self.host.pin.is_some() => {
                pf_l10n::console::console_card_pinned_card_body().into()
            }
            _ if !self.host.saved => pf_l10n::console::console_card_found_body().into(),
            _ => String::new(),
        }
    }
}
