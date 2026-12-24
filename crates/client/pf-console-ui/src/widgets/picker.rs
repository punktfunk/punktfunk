//! The action catalogue as the rows of a picker: what a slot of the ring can hold, and what a shortcut
//! can do. [`crate::view::kit::Picker`] shows them.

use crate::widgets::RowSpec;
use pf_client_core::overlay_actions::{CatalogueEntry, CatalogueGroup};

/// The picker's card width, and the height its list takes, dp: a row each and the list's air.
pub(crate) const PICKER_W: f64 = 520.0;
pub(crate) const PICKER_ROW: f64 = 50.0;
pub(crate) const PICKER_AIR: f64 = 36.0;

/// `groups` as rows, each with its entry's id: the first of a group under its title, `current`'s
/// marked.
pub(crate) fn rows(groups: Vec<CatalogueGroup>, current: &str) -> Vec<(String, RowSpec)> {
    let mut rows: Vec<(String, RowSpec)> = Vec::new();
    for group in groups {
        for (i, entry) in group.entries.into_iter().enumerate() {
            let CatalogueEntry { id, label, note } = entry;
            let now = pf_l10n::console::console_ring_picker_current();
            let value = match (id == current, note.is_empty()) {
                (true, true) => now.to_string(),
                // Two messages side by side; the dot is a list separator.
                (true, false) => format!("{now} · {note}"),
                (false, _) => note,
            };
            let mut r = RowSpec::field(label, value, "");
            r.adjustable = false;
            if i == 0 {
                r.header = Some(group.title);
            }
            rows.push((id, r));
        }
    }
    rows
}
