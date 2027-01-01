//! What Controllers looks like: a column per controller, then the one that adds one. On a split screen
//! the controllers of each side stand under a heading.

use super::{
    face, group, in_order, in_use, missing, pad_line, row_id, sides, steam_in_front, told, Face,
    Msg, PlayersScreen, Row, ADD, MISSING,
};
use crate::glyphs::{device_icon, pad_icon};
use crate::icons::{self, Icon};
use crate::model::BtAdapter;
use crate::screens::add_controller::{self as add, AddHead};
use crate::screens::map::{side_name, Plays};
use crate::screens::Ctx;
use crate::theme::{corner, size, space, CardState};
use crate::view::kit::{
    self, ColumnNotes, ColumnSays, ColumnWaits, ColumnsPage, End, PadColumn, PadName, PadRow,
    SideHead,
};
use crate::view::{prelude::*, Drawn};
use crate::widgets::Tag;
use pf_client_core::menu_nav::{MenuDir, PadBattery, PadInfo};
use punktfunk_core::config::GamepadPref;

/// How far a turn of the wheel takes a page that is higher than its screen.
const NOTCH: f64 = 80.0;

/// The page.
#[derive(Clone, PartialEq)]
pub(crate) struct Board {
    /// On a split screen each side that has a controller, and the controllers on none.
    heads: Vec<Head>,
    pads: Vec<Pad>,
    add: Add,
    /// The key device that drives a console without a controller.
    keys: Icon,
    adapter: BtAdapter,
}

/// The heading over the next `columns`.
#[derive(Clone, PartialEq)]
struct Head {
    columns: usize,
    name: &'static str,
    plays: Option<Plays>,
}

#[derive(Clone, PartialEq)]
struct Pad {
    ident: String,
    name: String,
    /// Its line, and which parts of that warn.
    line: Vec<(String, bool)>,
    pref: GamepadPref,
    number: Option<u8>,
    battery: Option<PadBattery>,
    /// It takes a number with its next press.
    resting: bool,
    state: CardState,
    rows: Vec<Line>,
    /// The first of what focus can stand on is in it.
    first: bool,
    current: bool,
}

/// A row of a controller.
#[derive(Clone, PartialEq)]
struct Line {
    row: Row,
    id: String,
    label: &'static str,
    value: Option<String>,
}

/// The column that adds a controller.
#[derive(Clone, PartialEq)]
struct Add {
    head: AddHead,
    open: bool,
    howto: Vec<String>,
    found: Vec<Found>,
    notes: Vec<String>,
    missing: bool,
    first: bool,
    current: bool,
}

/// A controller that the search found.
#[derive(Clone, PartialEq)]
struct Found {
    id: String,
    name: String,
    pref: GamepadPref,
    line: &'static str,
    busy: bool,
}

fn view(board: Board) -> Element {
    let Board {
        heads,
        pads,
        add,
        keys,
        ..
    } = board;
    let open = add.open;
    let none = pads.is_empty().then(|| {
        use pf_l10n::console as c;
        let (name, line) = (c::console_pad_none_title(), c::console_pad_none_line());
        let of = rsx! {
            PadColumn { state: CardState::Resting,
                column { grow: true }
                ColumnSays { icon: keys, name, line }
                column { grow: true }
            }
        };
        ("no-pads".to_owned(), of)
    });
    let most = pads.iter().map(|pad| pad.rows.len()).max();
    let lines: Vec<_> = pads.iter().map(|pad| pad.line.clone()).collect();
    let pads = pads.into_iter().map(|pad| {
        let fewer = most.unwrap_or(0) - pad.rows.len();
        let beside = lines.clone();
        (pad.ident.clone(), rsx! { OnePad { pad, beside, fewer } })
    });
    let columns: Vec<(String, Element)> = (none.into_iter())
        .chain(pads)
        .chain([(ADD.to_owned(), rsx! { AddOne { add } })])
        .collect();
    let heads: Vec<(usize, Element)> = heads.into_iter().map(over).collect();
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            wheel: NOTCH,
            recoil: Recoil::Drawn,
            onmove: |e: Event<MenuDir>| send(Msg::Go(*e.data())),
            onjump: |e: Event<isize>| send(Msg::Jump { last: *e.data() > 0 }),
            onback: move |_| if open { send(Msg::CloseAdd) },
            ColumnsPage { columns, heads }
        }
    }
}

fn over(head: Head) -> (usize, Element) {
    use pf_l10n::console as c;
    let plays = head.plays.map(|p| match p.profile {
        Some(name) => (c::console_board_plays_as(&name, &p.host), Some(name)),
        None => (c::console_board_plays_on(&p.host), None),
    });
    let (plays, person) = plays.map_or((None, None), |(line, who)| (Some(line), who));
    let of = rsx! { SideHead { name: head.name, person, plays } };
    (head.columns, of)
}

/// It has `fewer` rows than the controller with the most, and keeps the room of those at its foot. So
/// every drawing, name and first row stands at the height of those `beside` it.
#[component]
fn OnePad(pad: Pad, beside: Vec<Vec<(String, bool)>>, fewer: usize) -> Element {
    let Pad {
        ident,
        name,
        line,
        pref,
        number,
        battery,
        resting,
        state,
        rows,
        first,
        current,
    } = pad;
    let alone = rows.is_empty().then(|| ident.clone());
    let pick = ident.clone();
    rsx! {
        PadColumn {
            player: number.map(Tag::player),
            open: resting,
            battery,
            art: pref,
            state,
            current,
            PadName {
                name,
                line,
                beside,
                id: alone,
                onfocus: move |()| send(Msg::On(ident.clone())),
                onpick: move |()| send(Msg::Pick(pick.clone())),
            }
            for (i, line) in rows.into_iter().enumerate() {
                PadLine { key: "{line.id}", line, autofocus: first && i == 0 }
            }
            column { height: fewer as f64 * (size::ROW_LOW_H + space::LIST_ROW_GAP) }
        }
    }
}

#[component]
fn PadLine(line: Line, autofocus: bool) -> Element {
    let Line {
        row,
        id,
        label,
        value,
    } = line;
    let [on, pick, tap, step] = [(); 4].map(|()| id.clone());
    let steps = row.end() == End::Steps;
    rsx! {
        kit::Row {
            id,
            label,
            value,
            end: row.end(),
            low: true,
            danger: row == Row::Forget,
            autofocus,
            onfocus: move |()| send(Msg::On(on.clone())),
            onpick: move |()| send(Msg::Pick(pick.clone())),
            onpress: move |()| if steps { send(Msg::Tap(tap.clone())) },
            onstep: move |by| send(Msg::Step(step.clone(), by)),
        }
        column { height: space::LIST_ROW_GAP }
    }
}

/// What is offered stands in the middle, and a search at the head, over what it finds.
#[component]
fn AddOne(add: Add) -> Element {
    use pf_l10n::console as c;
    let Add {
        head,
        open,
        howto,
        found,
        notes,
        missing,
        first,
        current,
    } = add;
    let searches = head.howto;
    let icon = icons::by_name(head.icon).unwrap_or(icons::PLUS);
    rsx! {
        PadColumn {
            state: if open { CardState::Live } else { CardState::Offered },
            current: current && open,
            // Pinned, so that a long list scrolls in it and makes no column higher.
            column { pin: Pin { x: Align::Fill, y: Align::Fill, air: space::LIST_INSET as f32 },
                if !searches {
                    column { grow: true }
                }
                column {
                    id: ADD,
                    fill: true,
                    focusable: corner::BLOCK,
                    flush: true,
                    autofocus: first,
                    label: "{head.title}, {head.line}",
                    padding: if searches { 0.0 } else { space::CONTROL_GAP },
                    onfocus: |_| send(Msg::On(ADD.into())),
                    onactivate: |_| send(Msg::Pick(ADD.into())),
                    if searches {
                        ColumnWaits { name: head.title, line: head.line }
                    } else {
                        ColumnSays { icon, name: head.title, line: head.line }
                    }
                }
                ColumnNotes { lines: howto }
                column { grow: true }
                if !found.is_empty() {
                    scroll { least: 0.0, gap: space::LIST_ROW_GAP,
                        for found in found {
                            FoundPad { key: "{found.id}", found }
                        }
                    }
                }
                ColumnNotes { lines: notes, quiet: true }
                if missing {
                    kit::Row {
                        id: MISSING,
                        label: c::console_pad_grants_card_title(),
                        end: End::Opens,
                        low: true,
                        onfocus: |()| send(Msg::On(MISSING.into())),
                        onpick: |()| send(Msg::Pick(MISSING.into())),
                    }
                }
            }
        }
    }
}

#[component]
fn FoundPad(found: Found) -> Element {
    let Found {
        id,
        name,
        pref,
        line,
        busy,
    } = found;
    let [on, pick] = [(); 2].map(|()| id.clone());
    rsx! {
        PadRow {
            id,
            name,
            line,
            icon: pad_icon(pref),
            busy,
            onfocus: move |()| send(Msg::On(on.clone())),
            onpick: move |()| send(Msg::Pick(pick.clone())),
        }
    }
}

impl Drawn for PlayersScreen {
    type Props = Board;
    const COMPONENT: fn(Board) -> Element = view;

    fn props(&self, ctx: &Ctx) -> Board {
        let bluetooth = self.bluetooth(ctx);
        let all = self.columns(ctx);
        let (at, _) = self.at(&all);
        let pads = in_order(ctx).into_iter().enumerate().map(|(c, i)| {
            let p = &ctx.pads[i];
            let ident = super::ident(ctx.pads, i);
            let armed = self.armed.as_ref() == Some(&ident);
            let face = face(p, steam_in_front(ctx.pads));
            let rows = super::rows_for(p, ctx).into_iter().map(|row| Line {
                row,
                id: row_id(&ident, row),
                label: row.label(armed),
                value: row.value(p, ctx),
            });
            Pad {
                name: p.name.clone(),
                line: pad_line(p, face, told(p, ctx)),
                pref: p.pref,
                number: p.number,
                battery: p.battery,
                resting: face == Face::Resting,
                state: pad_state(p, face, in_use(ctx.pads)),
                rows: rows.collect(),
                first: c == 0,
                current: c == at,
                ident,
            }
        });
        let head = self.add_head(ctx);
        let busy = add::busy(bluetooth.pair.as_ref());
        let found = bluetooth.found.iter().map(|f| Found {
            id: f.id.clone(),
            name: f.name.clone(),
            pref: f.pref,
            line: add::found_line(&f.id, bluetooth.pair.as_ref()),
            busy: busy && bluetooth.pair.as_ref().is_some_and(|(on, _)| *on == f.id),
        });
        Board {
            heads: heads(ctx),
            pads: pads.collect(),
            add: Add {
                head,
                open: self.adding.is_some(),
                howto: match head.howto {
                    true => add::howto().into(),
                    false => Vec::new(),
                },
                found: found.collect(),
                notes: self.notes(ctx),
                missing: missing(ctx).is_some(),
                first: ctx.pads.is_empty(),
                current: at + 1 == all.len(),
            },
            keys: device_icon(None, ctx.device.platform),
            adapter: bluetooth.adapter,
        }
    }

    /// The first controller that a search finds has focus at once where the search had it: nothing else
    /// can be done there.
    fn on_change(&self, was: &Board, now: &Board) -> Option<Msg> {
        let searching = [was.adapter, now.adapter].contains(&BtAdapter::Searching);
        let searching = (was.adapter != now.adapter).then_some(searching);
        let waits = was.add.found.is_empty() && self.on.as_deref() == Some(ADD);
        let found = now.add.found.first().filter(|_| waits);
        let found = found.map(|f| f.id.clone());
        (searching.is_some() || found.is_some()).then_some(Msg::Reported { searching, found })
    }
}

/// The headings of a split screen, in column order.
fn heads(ctx: &Ctx) -> Vec<Head> {
    use pf_l10n::console as c;
    let sides = sides(ctx);
    let mut heads: Vec<(usize, Head)> = Vec::new();
    for at in in_order(ctx)
        .into_iter()
        .filter_map(|i| group(ctx, &ctx.pads[i]))
    {
        if let Some((_, head)) = heads.last_mut().filter(|(own, _)| *own == at) {
            head.columns += 1;
            continue;
        }
        let facts = sides.get(at);
        let head = Head {
            columns: 1,
            name: match facts {
                Some(f) if ctx.split.is_some_and(|s| s.this == f.side) => {
                    c::console_board_this_side()
                }
                Some(f) => side_name(f.part).unwrap_or_default(),
                None => c::console_board_no_side(),
            },
            plays: facts.and_then(|f| f.plays.clone()),
        };
        heads.push((at, head));
    }
    heads.into_iter().map(|(_, head)| head).collect()
}

/// A controller's state: dimmed resting or held, glowing in its colour when it acted last and `players`
/// controllers are in use. One player alone has nothing to tell apart.
pub(super) fn pad_state(p: &PadInfo, face: Face, players: usize) -> CardState {
    match (face, p.number.filter(|_| p.acting && players >= 2)) {
        (Face::Resting, _) => CardState::Resting,
        (Face::Held(_), _) => CardState::Held,
        (_, Some(n)) => CardState::Acting(Tag::player(n).colour),
        (_, None) => CardState::Live,
    }
}
