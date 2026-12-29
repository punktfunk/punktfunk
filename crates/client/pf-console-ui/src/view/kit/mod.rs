//! The kit: what the console's screens are made of. Each piece is a component over its painter.
//!
//! A piece keeps nothing from one frame to the next. What it shows is its props; focus, scroll and
//! motion are the tree's. It sends no message of its own: it hands what the player did to the
//! handler it was given, and the screen's handler [`send`](super::prelude::send)s.

mod bar;
mod blurb;
mod button;
#[allow(dead_code)] // No screen draws it yet, nor any below that says so.
mod card;
mod collection;
#[cfg_attr(not(test), allow(dead_code))] // No screen draws one yet.
mod cover;
mod explainer;
mod face;
#[allow(dead_code)]
mod facts;
mod field;
mod foot;
#[cfg_attr(not(test), allow(dead_code))]
mod grid;
mod heading;
mod key_tray;
mod keyboard;
mod legend;
mod list;
mod notice;
#[cfg_attr(not(test), allow(dead_code))]
mod pad_art;
#[allow(dead_code)]
mod page;
mod pill;
mod prose;
#[cfg_attr(not(test), allow(dead_code))]
mod room;
mod row;
#[allow(dead_code)]
mod rows;
mod search;
mod sections;
mod sheet;
#[cfg_attr(not(test), allow(dead_code))]
mod shelf;
mod small;
#[allow(dead_code)]
mod statement;
mod status;
#[cfg_attr(not(test), allow(dead_code))]
mod swatch;
#[allow(dead_code)]
mod switch;
mod tabs;
#[allow(dead_code)]
mod tag;
#[cfg(test)]
pub(crate) mod tests;
mod tile;
mod typing;

pub(crate) use blurb::Blurb;
pub(crate) use button::Button;
pub(crate) use collection::CollectionTile;
#[cfg(test)]
pub(crate) use collection::COLLECTION;
pub(crate) use foot::Foot;
pub(crate) use key_tray::{named, KeyTray, Named};
pub(crate) use keyboard::Keyboard;
pub use keyboard::{KeyMsg, Keyed};
pub(crate) use list::List;
#[allow(unused_imports)] // No screen names the props.
pub(crate) use notice::{Notice, NoticeProps};
#[allow(unused_imports)] // No screen that needs it is drawn from a component yet.
pub(crate) use pill::{Lead, Pill, PillProps, Shrinks, Trail};
pub(crate) use prose::{Passage, Prose};
pub(crate) use sheet::{Picker, Sheet};
pub(crate) use small::{SmallRow, SmallRows, Thumb};
pub(crate) use status::Status;
pub(crate) use tabs::Tabs;
pub(crate) use typing::{Typed, Typing};
#[allow(unused_imports)] // No screen draws one yet.
pub(crate) use {
    card::Card,
    explainer::Explainer,
    facts::{Facts, FactsProps, Pairs},
    field::Field,
    heading::Heading,
    rows::{Divider, End, Row, SheetRow},
    search::Search,
    sections::{Sections, HANG},
    sheet::{Menu, Place},
    statement::Statement,
    switch::Switch,
    tag::Tag,
    tile::Tile,
};

// The pieces that no screen draws yet.
#[allow(unused_imports)]
pub(crate) use cover::{opened_size, Cover, CoverProps, Title};
#[allow(unused_imports)]
pub(crate) use face::{Face, FaceProps};
#[allow(unused_imports)]
pub(crate) use grid::{Grid, GridProps, Letters, LettersProps};
#[allow(unused_imports)]
pub(crate) use pad_art::{PadArt, PadArtProps};
#[allow(unused_imports)]
pub(crate) use room::{room_size, Room, RoomProps, SHADE_INK};
#[allow(unused_imports)]
pub(crate) use shelf::{cover_height, on_shelf, Shelf, ShelfProps};
#[allow(unused_imports)]
pub(crate) use swatch::{Swatch, SwatchProps};
#[allow(unused_imports)]
pub(crate) use {
    bar::{Bar, Chip, Mark, OnHost, Pads, Person, TitleLine},
    explainer::ExplainerProps,
    legend::{legend_middle, Legend},
    page::{
        logo_size, Blocks, BrowsePage, ColumnsPage, Index, Leading, ListPage, PicturePage, Query,
        Root, SectionsPage, StatementPage, TypingPage,
    },
    sheet::TileSpec,
};
