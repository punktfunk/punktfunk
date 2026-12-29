//! The kit: what the console's screens are made of. Each piece is a component over its painter.
//!
//! A piece keeps nothing from one frame to the next. What it shows is its props; focus, scroll and
//! motion are the tree's. It sends no message of its own: it hands what the player did to the
//! handler it was given, and the screen's handler [`send`](super::prelude::send)s.

#[allow(dead_code)] // No screen draws it yet, nor any below that says so.
mod bar;
mod blurb;
mod button;
#[allow(dead_code)]
mod card;
#[cfg_attr(not(test), allow(dead_code))] // No screen draws one yet.
mod cover;
#[allow(dead_code)]
mod explainer;
#[cfg_attr(not(test), allow(dead_code))]
mod face;
#[allow(dead_code)]
mod facts;
#[allow(dead_code)]
mod field;
mod foot;
#[cfg_attr(not(test), allow(dead_code))]
mod grid;
#[allow(dead_code)]
mod heading;
mod key_tray;
mod keyboard;
#[allow(dead_code)]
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
#[allow(dead_code)]
mod search;
#[allow(dead_code)]
mod sections;
mod sheet;
#[cfg_attr(not(test), allow(dead_code))]
mod shelf;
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
#[allow(dead_code)]
mod tile;
mod typing;

pub(crate) use blurb::Blurb;
pub(crate) use button::Button;
pub(crate) use foot::Foot;
pub(crate) use key_tray::{named, KeyTray, Named};
pub(crate) use keyboard::Keyboard;
pub use keyboard::{KeyMsg, Keyed};
pub(crate) use list::List;
#[allow(unused_imports)] // No screen names the props.
pub(crate) use notice::{Notice, NoticeProps};
#[allow(unused_imports)] // No screen that needs it is drawn from a component yet.
pub(crate) use pill::{Lead, Pill, PillProps, Trail};
pub(crate) use prose::{Passage, Prose};
pub(crate) use sheet::{Picker, Sheet};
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
pub(crate) use room::{room_size, Room, RoomProps};
#[allow(unused_imports)]
pub(crate) use shelf::{on_shelf, Shelf, ShelfProps};
#[allow(unused_imports)]
pub(crate) use swatch::{Swatch, SwatchProps};
#[allow(unused_imports)]
pub(crate) use {
    bar::{Bar, Chip, Mark, OnHost, Pads, Person, TitleLine},
    explainer::ExplainerProps,
    legend::Legend,
    page::{
        Blocks, BrowsePage, ColumnsPage, Index, ListPage, PicturePage, Query, Root, SectionsPage,
        StatementPage, TypingPage,
    },
    sheet::TileSpec,
};
