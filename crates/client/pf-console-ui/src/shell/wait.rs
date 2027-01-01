//! The title that a takeover waits for, with the pictures that its page has: the picture that a person
//! pressed Play on stays up from there to the stream, through each card on the way.

use super::Shell;
use crate::anim::approach;
use crate::art::ArtBudget;
use crate::core::Events;
use crate::library::LibraryGame;
use crate::screens::title::view::Face;
use crate::screens::title::{self, Large, Pictures};
use crate::screens::Screen;
use crate::theme::fade;

pub(super) struct Wait {
    game: LibraryGame,
    /// How far the title's picture and the words on it are up, 0 → 1.
    pub(super) up: f64,
    /// How far the ground of a takeover before this one is up, 0 → 1. It stays 0 where the wait began over
    /// a screen, which shows until the picture covers it.
    pub(super) ground: f64,
    large: Large,
}

impl Wait {
    /// The title's picture on every page that shows it.
    pub(super) fn picture(&self) -> String {
        title::flies_as(&self.game.id)
    }
}

impl Shell {
    /// What the screen that the launch leaves from has of title `id`.
    fn wait_pictures(&self, id: &str) -> Pictures {
        let shelf = self.shelf_at().and_then(|at| self.stack[at].shelf());
        shelf.map(|lib| lib.pictures(id)).unwrap_or_default()
    }

    /// Takes the wait for title `about` a step of `dt` seconds on, before [`Shell::field_up`] is this
    /// frame's. The next card that waits for the same title goes on with it. A title that the library does
    /// not list has none.
    pub(super) fn step_wait(
        &mut self,
        about: Option<String>,
        ((w, h), k): ((f32, f32), f64),
        dt: f64,
    ) {
        let Some(id) = about else {
            self.wait = None;
            return;
        };
        if self.wait.as_ref().is_none_or(|wait| wait.game.id != id) {
            let game = Events::title(&self.library, &id);
            self.wait = game.map(|game| Wait {
                up: 0.0,
                ground: self.field_up,
                large: Large::new(self.wait_pictures(&id).art, &game),
                game,
            });
        }
        // A title a link launched may sit rows out of the shelf's view.
        let shelf = self.shelf_at().map(|at| &mut self.stack[at]);
        if let Some(games) = shelf.and_then(Screen::games_mut) {
            games.keep_cover(&id);
        }
        let (t, budget) = (self.t(), ArtBudget::of(&self.device));
        if let Some(wait) = &mut self.wait {
            wait.up = approach(wait.up, 1.0, dt, fade::APPEAR);
            if wait.ground > 0.0 {
                wait.ground = approach(wait.ground, 1.0, dt, fade::APPEAR);
            }
            let screen = ((w.into(), h.into()), k);
            (wait.large).ask(&wait.game, screen, &self.library, budget, t);
        }
    }

    /// What the wait shows of its title.
    pub(super) fn wait_face(&self, wait: &Wait) -> Face {
        let cover = self.wait_pictures(&wait.game.id).cover;
        wait.large.face(&wait.game, cover)
    }
}
