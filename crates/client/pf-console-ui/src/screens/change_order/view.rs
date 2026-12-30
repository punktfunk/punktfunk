//! What Change order looks like: the columns of Controllers, each the place of one player. A place that
//! is taken shows its controller, the one that waits asks for a press, and those to come are dashed.

use super::{players, waits_on, ChangeOrderScreen, Done};
use crate::screens::Ctx;
use crate::theme::CardState;
use crate::view::kit::{ColumnSays, ColumnsPage, PadColumn, PadName};
use crate::view::{prelude::*, Drawn};
use crate::widgets::Tag;
use pf_client_core::menu_nav::PadInfo;
use punktfunk_core::config::GamepadPref;
use std::cmp::Ordering;

/// How far the turn has come.
#[derive(Clone, PartialEq)]
pub(crate) struct Run {
    /// The number whose controller is to press.
    waits: u8,
    /// In number order.
    players: Vec<Player>,
    /// The columns of Controllers that are no place, at the end. Without them a place still stands where
    /// a controller stood.
    others: usize,
    /// Controllers has headings over its columns.
    headed: bool,
}

#[derive(Clone, PartialEq)]
struct Player {
    number: u8,
    name: String,
    pref: GamepadPref,
}

/// OK acts wherever focus is, and a press on the places does nothing.
fn view(run: Run) -> Element {
    let Run {
        waits,
        players,
        others,
        headed,
    } = run;
    let place = |player: Player| {
        let turn = player.number.cmp(&waits);
        (
            format!("place {}", player.number),
            rsx! { Place { player, turn } },
        )
    };
    let columns: Vec<(String, Element)> = players.into_iter().map(place).collect();
    let heads: Vec<(usize, Element)> = headed.then(|| (1, rsx! {})).into_iter().collect();
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onactivate: |_| send(Done),
            onpointer: |e: Event<Touched>| e.prevent_default(),
            ColumnsPage { columns, heads, fewer: others }
        }
    }
}

/// The place that waits has focus, so the page shows it. Its bright line says so, and it has no plate.
#[component]
fn Place(player: Player, turn: Ordering) -> Element {
    let Player { number, name, pref } = player;
    let (taken, waits) = (turn == Ordering::Less, turn == Ordering::Equal);
    let comes = turn == Ordering::Greater;
    let prompt = waits.then(|| pf_l10n::console::console_change_order_prompt().to_owned());
    rsx! {
        PadColumn {
            player: Tag::player(number),
            art: taken.then_some(pref),
            state: if comes { CardState::Offered } else { CardState::Live },
            current: waits,
            if taken {
                PadName { name, middle: true }
            } else {
                column { grow: true }
                ColumnSays { name: pf_l10n::console::console_pad_player(number), line: prompt, comes }
                column { grow: true }
            }
            if waits {
                paint {
                    pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                    focusable: 0.0,
                    bare: true,
                    onactivate: |_| send(Done),
                }
            }
        }
    }
}

impl Drawn for ChangeOrderScreen {
    type Props = Run;
    const COMPONENT: fn(Run) -> Element = view;

    fn props(&self, ctx: &Ctx) -> Run {
        let player = |p: &PadInfo| {
            Some(Player {
                number: p.number?,
                name: p.name.clone(),
                pref: p.pref,
            })
        };
        let players: Vec<Player> = players(ctx.pads).into_iter().filter_map(player).collect();
        Run {
            waits: waits_on(ctx.pads),
            others: ctx.pads.len() + 1 - players.len(),
            headed: ctx.split.is_some_and(|s| s.split()),
            players,
        }
    }
}
