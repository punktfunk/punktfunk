//! The two layouts of Home, one of which this device has chosen.

use pf_client_core::settings::Label;
use pf_client_core::trust::Settings;
use pf_l10n::console as m;

/// Where the choice is stored: an entry of its own, which only the console reads.
pub(crate) const HOME_LAYOUT_KEY: &str = "home_layout";

/// `(stored value, label)`.
pub(crate) const HOME_LAYOUTS: [(&str, Label); 2] = [
    ("rows", m::console_home_layout_rows),
    ("picture", m::console_home_layout_picture),
];

/// How Home shows the titles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Layout {
    /// In rows over the console's background. The cover in focus opens.
    #[default]
    Rows,
    /// The picture of the title in focus fills the screen, over one low row.
    Picture,
}

impl Layout {
    /// Unknown reads as [`Layout::Rows`].
    pub(crate) fn of(s: &Settings) -> Layout {
        match s.extra.get(HOME_LAYOUT_KEY).and_then(|v| v.as_str()) {
            Some("picture") => Layout::Picture,
            _ => Layout::Rows,
        }
    }
}
