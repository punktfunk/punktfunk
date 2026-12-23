//! The kit: what the console's screens are made of. Each piece is a component over its painter.
//!
//! A piece keeps nothing from one frame to the next. What it shows is its props; focus, scroll and
//! motion are the tree's. It sends no message of its own: it hands what the player did to the
//! handler it was given, and the screen's handler [`send`](super::prelude::send)s.

mod list;
mod row;
mod tabs;
#[cfg(test)]
mod tests;

pub(crate) use list::{Foot, List};
#[allow(unused_imports)] // No screen with sections is drawn from a component yet.
pub(crate) use tabs::Tabs;
