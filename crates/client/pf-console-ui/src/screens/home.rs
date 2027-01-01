//! Home: the titles of the host in use in rows, from its desktop and what was played last down to its
//! genres.
//!
//! OK starts what has focus, X opens its details and Y its options. While there is nothing to show in
//! rows, Home says why in one sentence with what a person can do about it, and before any host is
//! paired it shows the ones that are there. The shell has the titles fetched.
//!
//! [`rows`] works out which titles are in which row and [`cut`] keeps that. [`state`] is what Home
//! knows and does, [`view`] how it looks, and [`tile`] draws what is no cover.

use crate::model::HostRow;
use crate::view::Hosted;

mod cut;
pub(crate) mod layout;
pub(crate) mod rows;
pub(crate) mod small;
mod state;
#[cfg(test)]
pub(crate) mod tests;
mod tile;
mod view;
pub(crate) use state::{in_use, Home, Msg};
pub(crate) use tile::host_says;

/// Home as the shell holds it.
pub(crate) type HomeScreen = Hosted<Home>;

impl HomeScreen {
    pub(crate) fn new() -> HomeScreen {
        Hosted::of(Home::default())
    }
}

// The device's host order, shared with the desktop shell through one settings file.
pub(crate) use pf_client_core::host_order::arrange;
pub(crate) use pf_client_core::host_order::{
    HOST_GROUPINGS, HOST_GROUPING_KEY, HOST_SORTS, HOST_SORT_KEY,
};

/// A pinned card goes with the preset it connects with, the host's own card with its binding.
impl pf_client_core::host_order::Arrangeable for HostRow {
    fn name(&self) -> &str {
        &self.name
    }
    fn online(&self) -> bool {
        self.online
    }
    fn last_used(&self) -> Option<u64> {
        self.last_used
    }
    fn preset_name(&self) -> Option<&str> {
        self.pin
            .as_ref()
            .or(self.bound_preset.as_ref())
            .map(|p| p.name.as_str())
    }
}
