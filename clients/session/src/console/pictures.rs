//! The wide pictures and logos that the console's pages ask for, fetched while a shelf is up.
//! Covers come unasked, from `push_posters`.

use pf_client_core::library::{self, ArtKind, Artwork, GameEntry, HostApi};
use pf_console_ui::LibraryShared;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// A host that is away takes seconds to fail, and a wide picture can be 16 MiB: two such asks
/// leave a worker for the title in focus.
const WORKERS: usize = 3;

/// How long a worker with nothing to fetch sleeps before it looks for new asks.
const LOOK: Duration = Duration::from_millis(50);

/// A title's id, and which of its pictures a page waits for.
type Ask = (String, ArtKind);

/// What the workers share.
#[derive(Default)]
struct Desk {
    /// Where the pictures of each title on the shelf are, by the title's id.
    titles: HashMap<String, Artwork>,
    /// The asks no worker has started on, the most wanted first.
    asks: VecDeque<Ask>,
}

impl Desk {
    /// The ask to work on now, with the addresses to try. The `fresh` asks go ahead of the ones
    /// that wait: the title in focus is among them.
    fn next(&mut self, fresh: Vec<Ask>, base: &str) -> Option<(Ask, Vec<String>)> {
        self.asks.retain(|ask| !fresh.contains(ask));
        for ask in fresh.into_iter().rev() {
            self.asks.push_front(ask);
        }
        let (id, kind) = self.asks.pop_front()?;
        let art = self.titles.get(&id);
        let addresses = art.map_or_else(Vec::new, |art| art.candidates(kind, base));
        Some(((id, kind), addresses))
    }
}

/// Answers the asks of the shelf that fetch `epoch` fills, until a newer fetch owns the model.
#[derive(Clone)]
pub(super) struct Pictures {
    shared: LibraryShared,
    epoch: u64,
    api: HostApi,
    desk: Arc<Mutex<Desk>>,
}

impl Pictures {
    pub(super) fn new(shared: &LibraryShared, epoch: u64, api: HostApi) -> Pictures {
        Pictures {
            shared: shared.clone(),
            epoch,
            api,
            desk: Arc::default(),
        }
    }

    /// The shelf is about to show `games`. The first titles start the workers: an ask taken before
    /// its title is known here would be answered with no picture.
    pub(super) fn show(&self, games: &[GameEntry]) {
        if games.is_empty() {
            return;
        }
        let titles = games.iter().map(|g| (g.id.clone(), g.art.clone()));
        let before = std::mem::replace(&mut lock(&self.desk).titles, titles.collect());
        if before.is_empty() {
            (0..WORKERS).for_each(|_| self.start());
        }
    }

    fn start(&self) {
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("punktfunk-pictures".into())
            .spawn(move || {
                let (shared, api) = (&this.shared, &this.api);
                let agent = api.agent().ok();
                let mine = || shared.fetch_epoch() == this.epoch;
                let fetch = |id: &str, addresses: &[String]| {
                    library::resolve_art(api, agent.as_ref()?, id, addresses, || !mine())
                };
                let push = |id: &str, kind, bytes| shared.push_picture(id, kind, bytes);
                let take = || shared.take_picture_asks();
                work(&this.desk, &api.base(), mine, take, fetch, push);
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "picture worker did not start");
        }
    }
}

/// One worker, for as long as the model is `mine`. Every ask it takes gets an answer: the bytes
/// `fetch` found at the title's addresses, or `None`.
fn work(
    desk: &Mutex<Desk>,
    base: &str,
    mine: impl Fn() -> bool,
    take: impl Fn() -> Vec<Ask>,
    fetch: impl Fn(&str, &[String]) -> Option<Vec<u8>>,
    push: impl Fn(&str, ArtKind, Option<Vec<u8>>),
) {
    while mine() {
        let next = {
            let mut desk = lock(desk);
            desk.next(take(), base)
        };
        let Some(((id, kind), addresses)) = next else {
            std::thread::sleep(LOOK);
            continue;
        };
        let bytes = fetch(&id, &addresses);
        if mine() {
            push(&id, kind, bytes);
        }
    }
}

fn lock(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use ArtKind::{Header, Logo, Wide};

    const BASE: &str = "https://192.0.2.7:47990";

    /// Title `a` has a wide picture from its host and a logo from a store; `b` has a header alone.
    fn desk() -> Mutex<Desk> {
        let art = |hero: Option<&str>, header: Option<&str>, logo: Option<&str>| Artwork {
            portrait: Some("/cover".into()),
            hero: hero.map(Into::into),
            header: header.map(Into::into),
            logo: logo.map(Into::into),
        };
        let a = art(Some("/hero"), None, Some("https://cdn.example/logo.png"));
        let b = art(None, Some("/header"), None);
        Mutex::new(Desk {
            titles: [("a".into(), a), ("b".into(), b)].into(),
            asks: VecDeque::new(),
        })
    }

    fn ask(id: &str, kind: ArtKind) -> Ask {
        (id.into(), kind)
    }

    /// Each ask is answered from the address of its own kind, and with `None` where the title names
    /// no such picture. An ask that comes later is answered before the ones that wait.
    #[test]
    fn every_ask_is_answered_the_newest_first() {
        let first = vec![ask("a", Wide), ask("a", Logo), ask("b", Wide)];
        let batches = RefCell::new(VecDeque::from([first, vec![ask("b", Header)]]));
        let said = RefCell::new(Vec::new());
        work(
            &desk(),
            BASE,
            || said.borrow().len() < 4,
            || batches.borrow_mut().pop_front().unwrap_or_default(),
            |_, addresses| addresses.first().map(|a| a.clone().into_bytes()),
            |id, kind, bytes| {
                let from = bytes.map(|b| String::from_utf8(b).unwrap());
                said.borrow_mut().push((ask(id, kind), from));
            },
        );
        let host = |path: &str| Some(format!("{BASE}{path}"));
        let want = [
            (ask("a", Wide), host("/hero")),
            (ask("b", Header), host("/header")),
            (ask("a", Logo), Some("https://cdn.example/logo.png".into())),
            (ask("b", Wide), None),
        ];
        assert_eq!(said.into_inner(), want);
    }

    /// A picture that lands after a newer fetch took the model is not pushed, and the worker ends.
    #[test]
    fn a_newer_fetch_ends_the_worker_and_drops_its_picture() {
        let current = Cell::new(true);
        work(
            &desk(),
            BASE,
            || current.get(),
            || vec![ask("a", Wide), ask("a", Logo)],
            |_, _| {
                current.set(false);
                Some(vec![1])
            },
            |id, kind, _| panic!("{kind:?} of {id} was pushed"),
        );
    }
}
