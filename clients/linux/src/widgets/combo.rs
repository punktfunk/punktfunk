//! The drop-down row of the settings, a host's page and a title's details.

use adw::prelude::*;

/// The longest value, in characters, that a row always shows whole.
const WHOLE: usize = 24;

/// A combo row whose value is never cut to "Nat…" by its own caption. libadwaita lets the value
/// shrink to nothing beside a long caption; here the caption wraps instead, and only a value
/// longer than [`WHOLE`] is shortened.
pub fn row(title: &str, subtitle: &str, options: &[&str]) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(title)
        .subtitle(subtitle)
        .model(&gtk::StringList::new(options))
        .build();
    // The open list keeps libadwaita's own entries, which carry the check mark.
    row.set_list_factory(row.factory().as_ref());
    let value = gtk::SignalListItemFactory::new();
    value.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&gtk::Label::builder().max_width_chars(20).build()));
        }
    });
    value.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item.item().and_downcast::<gtk::StringObject>();
        let label = item.child().and_downcast::<gtk::Label>();
        if let (Some(text), Some(label)) = (text, label) {
            let text = text.string();
            label.set_ellipsize(if text.chars().count() > WHOLE {
                gtk::pango::EllipsizeMode::End
            } else {
                gtk::pango::EllipsizeMode::None
            });
            label.set_label(&text);
        }
    });
    row.set_factory(Some(&value));
    row
}
