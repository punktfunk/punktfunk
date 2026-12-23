//! What the choice of a preset looks like: a row for each, and one for none.

use super::{BindPreset, Msg};
use crate::render::Painted;
use crate::screens::Ctx;
use crate::theme::{corner, space};
use crate::view::{prelude::*, Drawn};
use crate::widgets::{RowSpec, FOOT_DETAIL_H, ROW_MAX_W};

/// The choices in the form column, over the line of the foot.
#[component]
pub(crate) fn View(rows: Vec<RowSpec>) -> Element {
    rsx! {
        scroll { grow: true, center: true, edge: true,
            column {
                fill: true,
                max_width: ROW_MAX_W,
                gap: space::ROW_GAP,
                recoil: Recoil::Each(Axis::Vertical),
                for (i, row) in rows.into_iter().enumerate() {
                    paint {
                        key: "{i}",
                        focusable: corner::BLOCK,
                        label: row.spoken(),
                        painter: Painted::new(row),
                        enter: Enter::Row(i),
                        onactivate: move |_| send(Msg::Choose(i)),
                    }
                }
            }
        }
        column { height: FOOT_DETAIL_H }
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
        ViewProps { rows }
    }
}

/// Row 0 is what "no binding" MEANS here: globals for a host, the host's own default for a
/// title. Naming the fallback beats "None".
pub(super) fn rows(of: &BindPreset, bound: Option<&str>) -> Vec<RowSpec> {
    let (none, marker) = match of.game {
        Some(_) => (
            pf_l10n::console::console_preset_bind_host_default(),
            pf_l10n::console::console_preset_bind_in_use(),
        ),
        None => (
            pf_l10n::console::console_preset_bind_none(),
            pf_l10n::console::console_preset_bind_default(),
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
                value: Some(if current { marker } else { "" }.to_owned()),
                value_dim: !current,
                ..RowSpec::default()
            }
        })
        .collect()
}
