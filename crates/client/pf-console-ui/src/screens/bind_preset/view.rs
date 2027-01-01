//! What the choice of a preset looks like: a row for each, and one for none.

use super::{BindPreset, Msg};
use crate::screens::Ctx;
use crate::theme::{Tone, Type};
use crate::view::kit::{Card, End, ListPage, Row};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_l10n::{client, console};

/// What a choice does, and the choices. The one that holds says so, and has a tick.
#[component]
pub(crate) fn View(words: String, rows: Vec<RowSpec>) -> Element {
    rsx! {
        ListPage {
            text { style: Type::BODY, tone: Tone::SECOND, "{words}" }
            Card {
                for (i, row) in rows.into_iter().enumerate() {
                    Row {
                        key: "{i}",
                        id: row.id.unwrap_or_else(|| format!("#{i}")),
                        label: row.label,
                        end: if row.value.is_some() { End::Check } else { End::None },
                        value: row.value,
                        onpick: move |()| send(Msg::Choose(i)),
                    }
                }
            }
        }
    }
}

impl Drawn for BindPreset {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    /// A preset that is gone launches as no binding does, so the first row is marked. OK there
    /// still clears it.
    fn props(&self, ctx: &Ctx) -> ViewProps {
        let has = |id: &String| self.presets.iter().any(|p| p.id == *id);
        let rows = rows(self, self.bound(ctx).filter(has).as_deref());
        // With no presets, where to make one.
        let words = if self.presets.is_empty() {
            console::console_preset_bind_empty()
        } else if self.game.is_some() {
            console::console_preset_bind_game_hint()
        } else {
            client::preset_bind_host_hint()
        };
        ViewProps {
            words: words.into(),
            rows,
        }
    }
}

/// Row 0 is what "no binding" MEANS here: globals for a host, the host's own default for a
/// title. Naming the fallback beats "None".
pub(super) fn rows(of: &BindPreset, bound: Option<&str>) -> Vec<RowSpec> {
    let (none, marker) = match of.game {
        Some(_) => (
            console::console_preset_bind_host_default(),
            console::console_preset_bind_in_use(),
        ),
        None => (
            console::console_preset_bind_none(),
            console::console_preset_bind_default(),
        ),
    };
    let presets = of.presets.iter().map(|p| (Some(&*p.id), &*p.name));
    std::iter::once((None, none))
        .chain(presets)
        .map(|(id, label)| {
            let current = bound == id;
            RowSpec {
                id: id.map(str::to_owned),
                label: label.to_owned(),
                value: current.then(|| marker.to_owned()),
                ..RowSpec::default()
            }
        })
        .collect()
}
