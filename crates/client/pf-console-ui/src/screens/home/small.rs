//! Home in small, for the list that orders its rows: each row that Home shows now, with its covers.

use super::cut::{kept, Cut, From};
use super::rows::{Holds, Key};
use super::state::in_use;
use crate::art::Covers;
use crate::screens::Ctx;
use crate::view::kit::{SmallRow, Thumb};
use pf_client_core::library_layout::HomeRow;
use std::cell::RefCell;
use std::rc::Rc;

/// Covers of a row, and rows: as many as have room.
const COVERS: usize = 12;
const ROWS: usize = 6;

/// The rows of the host in use, with the covers they take.
#[derive(Default)]
pub(crate) struct Small {
    covers: Box<Covers>,
    cut: RefCell<Option<Rc<Cut>>>,
}

impl Small {
    fn cut(&self, ctx: &Ctx) -> Option<Rc<Cut>> {
        let host = in_use(ctx.hosts, ctx.settings, ctx.split)?;
        Some(kept(&self.cut, From::of(host, 0, ctx), ctx, &self.covers))
    }

    /// Takes in the covers that are done and asks for those that show.
    pub(crate) fn frame(&mut self, k: f64, ctx: &Ctx) {
        let Some(cut) = self.cut(ctx) else {
            return;
        };
        let titles = |row| (0..COVERS).map(move |i| (row, i));
        let all = (0..cut.rows.len()).flat_map(titles);
        let shown: Vec<usize> = all
            .flat_map(|(row, i)| cut.covers(row, i).to_vec())
            .collect();
        cut.decode(&mut self.covers, &shown, k, ctx);
    }

    /// The rows from the top down, `on` among them where Home shows it.
    pub(crate) fn rows(&self, on: Option<HomeRow>, ctx: &Ctx) -> Vec<SmallRow> {
        let Some(cut) = self.cut(ctx) else {
            return Vec::new();
        };
        let shown = self.covers.shown();
        let is_on = |key: &Key| match key {
            Key::Continue => false,
            Key::Row(row) => on == Some(*row),
            Key::Genre(_) => on == Some(HomeRow::Genres),
        };
        let rows = cut.rows.iter().zip(&cut.titles).map(|(row, titles)| {
            let first = row.key == Key::Continue;
            let covers = titles.iter().take(COVERS).enumerate();
            let covers = covers.map(|(i, t)| match (&row.holds, first && i == 0) {
                (Holds::Collections(of), _) => Thumb::Collection(cut.deck(&of[i], &shown)),
                (_, true) => Thumb::Open(shown.get(&t.id), t.mark.clone()),
                _ => Thumb::Cover(shown.get(&t.id), t.mark.clone()),
            });
            let tile = (first && cut.desktop()).then_some(Thumb::Tile);
            SmallRow {
                name: row.name.clone(),
                on: is_on(&row.key),
                thumbs: tile.into_iter().chain(covers).collect(),
            }
        });
        let mut rows: Vec<SmallRow> = rows.collect();
        // The one with focus shows, however far down it is.
        let past = rows.iter().position(|r| r.on).unwrap_or(0);
        rows.drain(..(past + 1).saturating_sub(ROWS));
        rows.truncate(ROWS);
        rows
    }
}
