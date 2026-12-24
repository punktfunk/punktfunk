//! The kit: what the console's screens are made of. Each piece is a component over its painter.
//!
//! A piece keeps nothing from one frame to the next. What it shows is its props; focus, scroll and
//! motion are the tree's. It sends no message of its own: it hands what the player did to the
//! handler it was given, and the screen's handler [`send`](super::prelude::send)s.

mod blurb;
mod foot;
mod key_tray;
mod keyboard;
mod list;
mod notice;
#[cfg_attr(not(test), allow(dead_code))]
// No screen that needs it is drawn from a component yet.
mod pill;
mod row;
mod sheet;
mod status;
mod tabs;
#[cfg(test)]
mod tests;
mod typing;

pub(crate) use blurb::Blurb;
pub(crate) use foot::Foot;
pub(crate) use key_tray::{named, KeyTray, Named};
pub(crate) use keyboard::Keyboard;
pub(crate) use list::List;
#[allow(unused_imports)] // No screen names the props.
pub(crate) use notice::{Notice, NoticeProps};
#[allow(unused_imports)] // No screen that needs it is drawn from a component yet.
pub(crate) use pill::{Lead, Pill, PillProps, Trail};
pub(crate) use sheet::{Picker, Sheet};
pub(crate) use status::Status;
#[allow(unused_imports)] // No screen with sections is drawn from a component yet.
pub(crate) use tabs::Tabs;
pub(crate) use typing::{Typed, Typing};
