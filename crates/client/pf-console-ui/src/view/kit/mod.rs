//! The kit: what the console's screens are made of. Each piece is a component over its painter.
//!
//! A piece keeps nothing from one frame to the next. What it shows is its props; focus, scroll and
//! motion are the tree's. It sends no message of its own: it hands what the player did to the
//! handler it was given, and the screen's handler [`send`](super::prelude::send)s.

#[cfg_attr(not(test), allow(dead_code))]
// No screen with a text field is drawn from a component yet.
mod blurb;
#[cfg_attr(not(test), allow(dead_code))] // As above.
mod key_tray;
#[cfg_attr(not(test), allow(dead_code))] // As above.
mod keyboard;
mod list;
#[cfg_attr(not(test), allow(dead_code))] // As above.
mod notice;
#[cfg_attr(not(test), allow(dead_code))] // As above.
mod pill;
mod row;
#[cfg_attr(not(test), allow(dead_code))] // As above.
mod sheet;
mod tabs;
#[cfg(test)]
mod tests;
#[cfg_attr(not(test), allow(dead_code))] // As above.
mod typing;

#[allow(unused_imports)] // As above.
pub(crate) use blurb::Blurb;
#[allow(unused_imports)] // As above.
pub(crate) use key_tray::{named, KeyTray, Named};
#[allow(unused_imports)] // As above.
pub(crate) use keyboard::Keyboard;
pub(crate) use list::{Foot, List};
#[allow(unused_imports)] // As above.
pub(crate) use notice::{Notice, NoticeProps};
#[allow(unused_imports)] // As above.
pub(crate) use pill::{Lead, Pill, PillProps, Trail};
#[allow(unused_imports)] // As above.
pub(crate) use sheet::{Picker, Sheet};
#[allow(unused_imports)] // No screen with sections is drawn from a component yet.
pub(crate) use tabs::Tabs;
#[allow(unused_imports)] // As above.
pub(crate) use typing::{Typed, Typing};
