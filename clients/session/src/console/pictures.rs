//! The wide pictures and logos that the console's pages ask for, fetched while a shelf is up.
//! Covers come unasked, from `push_posters`.

use pf_client_core::library::{self, GameEntry, HostApi};
use pf_client_core::picture_desk::{PictureDesk, WORKERS};
use pf_console_ui::LibraryShared;

/// Answers the asks of the shelf that fetch `epoch` fills, until a newer fetch owns the model.
#[derive(Clone)]
pub(super) struct Pictures {
    shared: LibraryShared,
    epoch: u64,
    api: HostApi,
    desk: PictureDesk,
}

impl Pictures {
    pub(super) fn new(shared: &LibraryShared, epoch: u64, api: HostApi) -> Pictures {
        Pictures {
            shared: shared.clone(),
            epoch,
            api,
            desk: PictureDesk::default(),
        }
    }

    /// The shelf is about to show `games`. The first titles start the workers.
    pub(super) fn show(&self, games: &[GameEntry]) {
        if self.desk.show(games) {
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
                this.desk.work(&api.base(), mine, take, fetch, push);
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "picture worker did not start");
        }
    }
}
