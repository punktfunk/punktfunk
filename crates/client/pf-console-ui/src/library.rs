//! Library model — everything the overlay shares that is not Skia.
//!
//! Games, phase, incoming art, generation and the fetch they answer live in [`LibraryShared`].
//! Fetch threads write; the renderer drains per frame. The settings helper for favorites sits
//! alongside. The card transform is [`crate::coverflow`], the palettes [`crate::palette`]. Rendering
//! is `screens::library`.

use crate::model::{HostRow, RequestKey};
use pf_client_core::library::{ArtKind, Artwork};
use skia_safe::{ConditionallySend, Image};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LibraryView {
    Shelf,
    #[default]
    Grid,
}

impl LibraryView {
    /// Persisted `library_view`. Unset or unknown (a newer client's name) is the grid.
    pub fn parse(s: &str) -> LibraryView {
        match s {
            "shelf" => LibraryView::Shelf,
            _ => LibraryView::Grid,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            LibraryView::Shelf => "shelf",
            LibraryView::Grid => "grid",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LibraryView::Shelf => pf_l10n::client::player_library_view_shelf(),
            LibraryView::Grid => pf_l10n::client::player_library_view_grid(),
        }
    }

    pub const ALL: [LibraryView; 2] = [LibraryView::Shelf, LibraryView::Grid];
}

// --- The shared binary↔overlay model ------------------------------------------------------

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LibraryPhase {
    Loading,
    Error {
        title: String,
        body: String,
        can_retry: bool,
        /// Pairing the host again is what helps, and the shelf offers it.
        #[serde(default)]
        pair: bool,
    },
    Empty,
    Ready,
}

impl LibraryPhase {
    /// The list failed before its host had a chance to answer ([`HostRow::unasked`]), so it can still
    /// come.
    pub(crate) fn can_still_come(&self, unasked: bool) -> bool {
        unasked && matches!(self, LibraryPhase::Error { .. })
    }
}

/// The host of a page of titles as the page's last frame had it. It says when the host's list is to be
/// asked for once more.
#[derive(Default)]
pub(crate) struct LastHost {
    row: Option<Box<HostRow>>,
    /// The host has come up since its list was asked for, and that did not come from there.
    missed: bool,
}

impl LastHost {
    pub(crate) fn row(&self) -> Option<&HostRow> {
        self.row.as_deref()
    }

    /// A frame shows `now`, and the shared list is `list`.
    pub(crate) fn frame(&mut self, now: Option<&HostRow>, list: &LibraryShared) {
        if self.row() != now {
            self.missed |= now.is_some_and(|h| self.came_up(h, list));
            self.row = now.cloned().map(Box::new);
        }
    }

    /// The list of `now` is to be asked for once more.
    pub(crate) fn missed(&self, now: &HostRow, list: &LibraryShared) -> bool {
        self.missed || self.came_up(now, list)
    }

    /// `now` was asked for its list, which may take a while to say so.
    pub(crate) fn asked(&mut self, now: &HostRow) {
        *self = LastHost {
            row: Some(Box::new(now.clone())),
            missed: false,
        };
    }

    /// The host, `now`, is up and was not in the last frame, and `list` has nothing from it: the ask for
    /// it failed, or went to where the host no longer is.
    fn came_up(&self, now: &HostRow, list: &LibraryShared) -> bool {
        let at = |h: &HostRow| (h.addr.clone(), h.port, h.mgmt_port);
        self.row().is_some_and(|was| {
            let up = was.key == now.key && now.online && !was.online;
            up && list.req().host == now.fp_hex && (list.failed() || at(was) != at(now))
        })
    }
}

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LibraryGame {
    pub id: String,
    pub title: String,
    pub store: String,
    /// Opens the launcher itself, not a title. Host `role`, reduced by [`pf_client_core::library::GameEntry::is_launcher`].
    pub launcher: bool,
    /// Brand mark token, already validated by [`pf_client_core::library::GameEntry::icon_token`]. Empty or unknown draws nothing.
    pub icon: String,
    /// Host free-form display string (`"PC"`, `"PS2"`, …). `None` until [`crate::collate`] assigns a bucket.
    pub platform: Option<String>,
    /// What a title's page says of it beyond its name. A host or a bridge may send none of the three.
    #[serde(default)]
    pub developer: Option<String>,
    #[serde(default)]
    pub year: Option<u16>,
    #[serde(default)]
    pub genres: Vec<String>,
    /// The host's text about the title, for its page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// How many can play at once on one machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub players: Option<u8>,
    /// Which pictures the host names. A page asks for the wide one and the logo by it
    /// ([`LibraryShared::take_picture_asks`]); a shell that answers no such ask leaves it empty,
    /// and its covers come as ever.
    #[serde(default, skip_serializing_if = "no_art")]
    pub art: Artwork,
    /// What age boards gave the title, for the shelf's age filter.
    #[serde(
        default,
        deserialize_with = "punktfunk_core::age_rating::known",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub age_ratings: Vec<pf_client_core::library::AgeRating>,
    /// Host play stats, for the Recent and Most played sorts.
    #[serde(default)]
    pub stats: Option<pf_client_core::library::GameStats>,
    /// When the host first listed the title. 0 where it was there before the host kept the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen_unix_ms: Option<u64>,
    /// Already up on the host — pick resumes. From `/api/v1/status` via [`LibraryShared::set_running`].
    ///
    /// Host state, not catalog state: not on `GameEntry`, not persisted. A disk shelf cannot
    /// claim a title is running because it was last time. `false` on older hosts and while
    /// `/status` is in flight; the badge may appear a frame late rather than hold the catalog.
    pub running: bool,
    /// Running, and this device launched it: the host lets it end the title. Same source.
    #[serde(default)]
    pub endable: bool,
    /// Running, and a launch by this device gets back into it
    /// ([`pf_client_core::library::RunningGame::resumable`]). Same source.
    #[serde(default)]
    pub resumable: bool,
    /// A title a plugin installs. `None` is installed, as every other title is.
    #[serde(default)]
    pub install: Option<TitleFiles>,
    /// What the host set for this title ([`pf_client_core::library::GameEntry::overrides`]).
    #[serde(default)]
    pub overrides: Option<pf_client_core::library::GameOverrides>,
}

fn no_art(art: &Artwork) -> bool {
    *art == Artwork::default()
}

/// A title of the host's catalog in the shell's terms, for every shell that fetches in Rust.
///
/// `running`, `endable` and `resumable` come from `/status`, later: a catalog is also what a
/// disk cache holds, and a cached shelf must not claim a title is up.
impl From<&pf_client_core::library::GameEntry> for LibraryGame {
    fn from(g: &pf_client_core::library::GameEntry) -> Self {
        LibraryGame {
            id: g.id.clone(),
            title: g.title.clone(),
            store: g.store.clone(),
            launcher: g.is_launcher(),
            icon: g.icon_token().unwrap_or_default().to_string(),
            platform: g.platform.clone(),
            developer: g.developer.clone(),
            year: g.release_year,
            genres: g.genres.clone(),
            description: g.description.clone(),
            players: g.players,
            art: g.art.clone(),
            age_ratings: g.age_ratings.clone(),
            stats: g.stats,
            first_seen_unix_ms: g.first_seen_unix_ms,
            running: false,
            endable: false,
            resumable: false,
            install: g.install.clone().map(Into::into),
            overrides: g.overrides.clone(),
        }
    }
}

/// What a shell that reads `/status` itself pushes: `{"downloads": [...], "grants": 255}`.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DownloadsPush {
    #[serde(default)]
    pub downloads: Vec<pf_client_core::library::DownloadProgress>,
    #[serde(default)]
    pub grants: Option<u32>,
}

/// A title's files on the host, its download, and the one row its menu offers for them.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TitleFiles {
    #[serde(flatten)]
    pub install: pf_client_core::library::TitleInstall,
    /// From the last `/status` read. Host state, as [`LibraryGame::running`].
    #[serde(skip)]
    pub download: Option<pf_client_core::library::DownloadProgress>,
    /// From the above and this device's grants.
    #[serde(skip)]
    pub action: Option<pf_client_core::library::InstallAction>,
}

impl From<pf_client_core::library::TitleInstall> for TitleFiles {
    fn from(install: pf_client_core::library::TitleInstall) -> Self {
        TitleFiles {
            install,
            ..Default::default()
        }
    }
}

impl LibraryGame {
    /// In the shelf's leading band: the desktop tile, then the launchers — the tiles that
    /// open something rather than play a title. [`GridShape`]'s split is this run's length,
    /// so cursor math, the section heading and the renderer must all ask here.
    pub fn leads(&self) -> bool {
        self.launcher || self.id == DESKTOP_ID
    }
}

/// The console sorts its own reduced model; the policy is `pf_client_core::collate`.
impl pf_client_core::collate::Collatable for LibraryGame {
    fn id(&self) -> &str {
        &self.id
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn store(&self) -> &str {
        &self.store
    }
    fn platform(&self) -> Option<&str> {
        self.platform.as_deref()
    }
    fn is_launcher(&self) -> bool {
        self.launcher
    }
    fn last_played_ms(&self) -> u64 {
        self.stats.map_or(0, |s| s.last_played_unix_ms)
    }
    fn play_time_ms(&self) -> u64 {
        self.stats.map_or(0, |s| s.play_time_ms)
    }
}

/// Observation vs memory, and whether a memory is still being fetched.
///
/// Separate states because each needs its own shelf copy. A boolean would say "waking"
/// while nothing is happening.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Stale {
    No,
    /// Served from the disk cache while the host is asked. No packet is implied.
    Checking,
    /// Served from the disk cache while the host is being woken and re-asked.
    Waking,
    /// Disk cache; the host never answered. Not an error: these are still the titles to pick from.
    Offline,
}

impl Stale {
    pub(crate) fn note(self) -> Option<&'static str> {
        match self {
            Stale::No => None,
            Stale::Checking => Some(pf_l10n::client::lib_stale_checking()),
            Stale::Waking => Some(pf_l10n::client::lib_stale_waking()),
            Stale::Offline => Some(pf_l10n::client::lib_stale_offline()),
        }
    }
}

/// A wide picture or a logo that a page waits for.
struct PictureAsk {
    id: String,
    kind: ArtKind,
    takes: Takes,
    state: Asked,
}

/// What a place shows of a picture, px: [`LibraryShared::picture_size`].
pub(crate) type Takes = [(f32, f32); 2];

/// The size of a place that a shell read, to make its answer for.
type MadeFor = Option<(f32, f32)>;

enum Asked {
    /// No producer has seen it.
    Waits,
    /// A producer fetches it.
    Out(MadeFor),
    /// `None`: the host has no such picture.
    Answered(Option<(Arc<[u8]>, MadeFor)>),
}

impl Asked {
    /// Its answer was made for a smaller place than one of `size`, which would show it soft.
    fn is_small(&self, size: (f32, f32)) -> bool {
        match self {
            Asked::Answered(Some((_, Some(made)))) => made.0 < size.0 || made.1 < size.1,
            _ => false,
        }
    }
}

/// Asks kept, past which the one wanted longest ago goes. A console waits for two pictures of each
/// of its [`ArtBudget::wide`](crate::art::ArtBudget) titles at most: were this less, an ask would
/// go while it is wanted, and its picture be fetched again and again. An answer is up to 16 MiB.
const PICTURE_ASKS: usize = 12;

struct Shared {
    phase: LibraryPhase,
    /// Shared with each screen's copy: a writer clones the list only when a screen still
    /// holds the one it changes.
    games: Arc<Vec<LibraryGame>>,
    /// Disk cache vs live host. Live [`LibraryShared::set_games`] resets this to [`Stale::No`].
    stale: Stale,
    /// Every poster of the fetch on hand, encoded, by title id. Kept for the fetch, not
    /// queued: whichever screen is up decodes what it lacks, and a cover a screen evicted
    /// or never drew comes back from here. Cleared when a fetch begins.
    art: HashMap<String, Arc<[u8]>>,
    /// Posters a host decoded on its own thread, waiting to be adopted. Separate from
    /// [`Shared::art`] because taking one costs nothing: the work is already done.
    decoded_in: VecDeque<(String, DecodedPoster)>,
    /// The pictures besides covers, each fetched only once a page asks: a host sends them as
    /// they are stored. The most wanted first.
    asks: VecDeque<PictureAsk>,
    /// The scale the shelf caches art at, published for hosts that decode off-thread so they
    /// size it the way this crate would. `None` until a shelf has drawn once.
    art_scale: Option<f64>,
    /// Bumped on phase/games changes so the renderer re-syncs its snapshot.
    generation: u64,
    /// Bumped when a title joins or leaves the list or the list's order moves. A generation
    /// bump without it changed only what titles show, so a screen keeps its sort.
    order: u64,
    /// The fetch the list answers, set as the shell sends it. Its host says whose list this
    /// is; a list or phase written under another key is dropped.
    req: RequestKey,
    /// Each launched title's `/status` row by library id and whether it plays on the host's own
    /// screen (`plane: local`) — the launch hold's answer: its state string (`launching`,
    /// `running`, …), whether a `window` is still to come, and why a launch there stopped. A
    /// stream of the same title is another key; of two streams, the one this device may end.
    /// Replaced whole on every `/status` read, and gone with the host's list.
    states: HashMap<(String, bool), pf_client_core::library::RunningGame>,
    /// Every download the host reported, by library id: the launch hold's and the tiles'.
    downloads: std::collections::HashMap<String, pf_client_core::library::DownloadProgress>,
    /// This device's grants from the last `/status` read; `None` from a host without them.
    grants: Option<u32>,
    /// Bumped on every `/status` read, changed or not: the launch hold paces its next poll
    /// on an answer landing, not on the answer being different.
    status_gen: u64,
    /// [`LibraryShared::first_override`]'s answers by field, for the list at this `order`.
    overrides: (u64, HashMap<&'static str, FirstOverride>),
}

/// The first title whose host override sets a field, and the value it sets.
type FirstOverride = Option<(String, String)>;

pub(crate) struct LibrarySnapshot {
    pub phase: LibraryPhase,
    pub games: Arc<Vec<LibraryGame>>,
    pub stale: Stale,
    pub generation: u64,
    pub order: u64,
    /// The host whose list this is.
    pub host: String,
}

/// One poster, decoded and ready to draw, on its way from a worker thread to the shell.
///
/// Skia's handles are only conditionally `Send` — safe to move while nothing else holds a
/// reference, which a freshly decoded image satisfies. [`crate::decode_poster_off_thread`] is
/// the only way to make one, so that condition is checked once, there, rather than trusted.
pub struct DecodedPoster(skia_safe::Sendable<Image>);

/// Decode a poster on a thread that is not drawing — see
/// [`crate::art::decode_poster_off_thread`], which this forwards to so the sizing
/// policy stays with the screen that owns the cache.
pub fn decode_poster_off_thread(bytes: &[u8], k: f64) -> Option<DecodedPoster> {
    crate::art::decode_poster_off_thread(bytes, k)
}

impl DecodedPoster {
    pub(crate) fn new(image: Image) -> Option<Self> {
        image.wrap_send().ok().map(DecodedPoster)
    }

    pub(crate) fn into_image(self) -> Image {
        self.0.into_inner()
    }
}

impl std::fmt::Debug for DecodedPoster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DecodedPoster")
    }
}

/// Binary write handle / overlay read handle. Fetch threads push; the renderer drains per frame.
#[derive(Clone)]
pub struct LibraryShared(Arc<Mutex<Shared>>);

impl Default for LibraryShared {
    fn default() -> Self {
        LibraryShared(Arc::new(Mutex::new(Shared {
            phase: LibraryPhase::Loading,
            games: Arc::default(),
            stale: Stale::No,
            art: HashMap::new(),
            decoded_in: VecDeque::new(),
            asks: VecDeque::new(),
            art_scale: None,
            generation: 0,
            order: 0,
            req: RequestKey::default(),
            states: HashMap::new(),
            downloads: std::collections::HashMap::new(),
            grants: None,
            status_gen: 0,
            overrides: (0, HashMap::new()),
        })))
    }
}

impl Shared {
    /// Title `id` by the last `/status` read: up, this device's to end, this device's to resume.
    fn title_state(&self, id: &str) -> (bool, bool, bool) {
        let up = || (self.states.values()).filter(|r| r.is_up() && r.app_id.as_deref() == Some(id));
        (
            up().next().is_some(),
            up().any(|r| r.endable),
            up().any(|r| r.resumable()),
        )
    }
}

impl LibraryShared {
    /// The shell sends fetch `req`: only `req`'s list and phase land from now. Another host's
    /// titles go at once, `Loading`, so no shelf takes them as `req`'s; the same host's stay
    /// on screen until its producer begins. Runs before the send: the answer can come first.
    pub(crate) fn begin(&self, req: &RequestKey) {
        let mut s = self.0.lock().unwrap();
        let new_host = s.req.host != req.host;
        s.req = req.clone();
        if new_host {
            s.games = Arc::default();
            s.states.clear();
            s.order += 1;
            Self::restart(&mut s);
        }
    }

    /// A producer starts on the fetch it was sent: `Loading`, and the posters and stale note a
    /// superseded fetch may have left go. The key stays the shell's.
    pub fn begin_fetch(&self) {
        Self::restart(&mut self.0.lock().unwrap());
    }

    fn restart(s: &mut Shared) {
        s.phase = LibraryPhase::Loading;
        s.stale = Stale::No;
        s.art.clear();
        s.decoded_in.clear();
        s.asks.clear();
        s.generation += 1;
    }

    /// The epoch of the fetch the list answers. A worker that finds it moved stops: its
    /// answers would be dropped.
    pub fn fetch_epoch(&self) -> u64 {
        self.0.lock().unwrap().req.epoch
    }

    /// The fetch the list answers. Its host is whose titles these are.
    pub(crate) fn req(&self) -> RequestKey {
        self.0.lock().unwrap().req.clone()
    }

    /// The host did not answer that fetch. Titles it left before may show.
    pub(crate) fn failed(&self) -> bool {
        let s = self.0.lock().unwrap();
        s.stale == Stale::Offline || matches!(s.phase, LibraryPhase::Error { .. })
    }

    /// [`Self::begin`] for a producer's test, which plays the shell.
    #[doc(hidden)]
    pub fn begin_for_test(&self, req: &RequestKey) {
        self.begin(req);
    }

    /// The phase and titles a shelf would draw now, for a producer's test.
    #[doc(hidden)]
    pub fn shelf_for_test(&self) -> (LibraryPhase, Vec<LibraryGame>) {
        let s = self.snapshot();
        (s.phase, Arc::unwrap_or_clone(s.games))
    }

    /// `req`'s phase; dropped for any other fetch.
    pub fn set_phase(&self, req: &RequestKey, phase: LibraryPhase) {
        let mut s = self.0.lock().unwrap();
        if s.req != *req {
            return;
        }
        s.phase = phase;
        s.generation += 1;
    }

    /// `req`'s titles → carousel (empty = empty scene); dropped for any other fetch. Clears
    /// cached staleness. What runs is the last [`Self::set_running`]'s, before this list or
    /// after it.
    ///
    /// Launchers move to the front, host title order kept within each group. Grouping here
    /// so cursor math, the art pump, and [`GridShape`] all see the same prefix.
    pub fn set_games(&self, req: &RequestKey, games: Vec<LibraryGame>) {
        self.put_games(req, games, Stale::No);
    }

    /// Disk-cache catalog while the host is still being asked. Live fetch stays in flight.
    /// A shell that sends a wake says so with [`Self::set_stale`]`(Waking)`.
    pub fn set_games_cached(&self, req: &RequestKey, games: Vec<LibraryGame>) {
        self.put_games(req, games, Stale::Checking);
    }

    /// Shelf copy about a cached catalog, catalog unchanged. No-op on a live shelf, so a late
    /// abandoned-fetch give-up cannot mark a fresh library stale.
    pub fn set_stale(&self, stale: Stale) {
        let mut s = self.0.lock().unwrap();
        if s.stale == stale || s.stale == Stale::No {
            return;
        }
        s.stale = stale;
        s.generation += 1;
    }

    fn put_games(&self, req: &RequestKey, mut games: Vec<LibraryGame>, stale: Stale) {
        // Empty is the CATALOG's verdict, taken before the desktop tile joins: a host with
        // no plugins keeps its empty copy, and gets the tile beside it.
        let empty = games.is_empty();
        games.insert(0, desktop_tile());
        let mut s = self.0.lock().unwrap();
        if s.req != *req {
            return;
        }
        for g in &mut games {
            (g.running, g.endable, g.resumable) = s.title_state(&g.id);
        }
        order(&mut games);
        s.phase = if empty {
            LibraryPhase::Empty
        } else {
            LibraryPhase::Ready
        };
        s.games = Arc::new(games);
        apply_downloads(&mut s);
        s.stale = stale;
        s.generation += 1;
        s.order += 1;
    }

    /// The host's `/status` `games[]`: which titles are up (the Running badge and row,
    /// re-ordered) and each one's state (the launch hold). An empty list clears every badge
    /// (older or unreachable host).
    ///
    /// The badge side is a no-op — no generation bump, no copy — when nothing changed. This is
    /// polled. The order moves only when a title's new state moves it.
    pub fn set_running(&self, games: &[pf_client_core::library::RunningGame]) {
        let mut s = self.0.lock().unwrap();
        s.status_gen += 1;
        s.states.clear();
        for g in games {
            let Some(id) = g.app_id.clone() else { continue };
            let key = (id, g.plane == "local");
            if g.endable || !s.states.contains_key(&key) {
                s.states.insert(key, g.clone());
            }
        }
        let same = |g: &LibraryGame| s.title_state(&g.id) == (g.running, g.endable, g.resumable);
        if s.games.iter().all(same) {
            return;
        }
        let mut games = std::mem::take(&mut s.games);
        let list = Arc::make_mut(&mut games);
        for g in list.iter_mut() {
            (g.running, g.endable, g.resumable) = s.title_state(&g.id);
        }
        let moved = !list.is_sorted_by_key(order_key);
        order(list);
        s.games = games;
        s.generation += 1;
        s.order += u64::from(moved);
    }

    /// The host's state string for one launched title, and whether it will report `window`
    /// next, from the last `/status` read; `None` when the host lists nothing for it (no lease
    /// yet, or the launch never resolved). `local` asks after the title on the host's own
    /// screen, else after a stream of it.
    pub(crate) fn launch_state(&self, id: &str, local: bool) -> Option<(String, bool)> {
        let s = self.0.lock().unwrap();
        s.states
            .get(&(id.to_string(), local))
            .map(|g| (g.state.clone(), g.awaiting_window))
    }

    /// Why a launch of `id` on the host's own screen stopped, from the last `/status` read.
    pub(crate) fn launch_outcome(
        &self,
        id: &str,
    ) -> Option<pf_client_core::library::LaunchVerdict> {
        let s = self.0.lock().unwrap();
        s.states.get(&(id.to_string(), true))?.outcome.clone()
    }

    /// The host's downloads and this device's grants from a `/status` read. Call before
    /// [`Self::set_running`] with the same read: the launch hold reads both once `status_gen`
    /// moves. Bumps the generation only when a tile or a menu changes.
    pub fn set_downloads(
        &self,
        downloads: &[pf_client_core::library::DownloadProgress],
        grants: Option<u32>,
    ) {
        let mut s = self.0.lock().unwrap();
        s.downloads = downloads
            .iter()
            .map(|d| (d.app_id.clone(), d.clone()))
            .collect();
        s.grants = grants;
        if apply_downloads(&mut s) {
            s.generation += 1;
        }
    }

    /// The host confirmed a title's files went or arrived, ahead of the next catalog read.
    pub fn set_installed(&self, id: &str, installed: bool) {
        let mut s = self.0.lock().unwrap();
        let Some(at) = (s.games.iter()).position(|g| g.id == id && g.install.is_some()) else {
            return;
        };
        let Some(files) = Arc::make_mut(&mut s.games)[at].install.as_mut() else {
            return;
        };
        files.install.state = if installed { "installed" } else { "missing" }.into();
        apply_downloads(&mut s);
        s.generation += 1;
    }

    /// Title `id` left the shelf of `host`'s fetch: hidden for the profile it is for. The title
    /// it was, when this shelf listed it.
    pub(crate) fn drop_title(&self, host: &str, id: &str) -> Option<LibraryGame> {
        let mut s = self.0.lock().unwrap();
        let at = (s.games.iter())
            .position(|g| g.id == id)
            .filter(|_| s.req.host == host)?;
        let gone = Arc::make_mut(&mut s.games).remove(at);
        if !s.games.iter().any(|g| g.id != DESKTOP_ID) {
            s.phase = LibraryPhase::Empty;
        }
        s.generation += 1;
        s.order += 1;
        Some(gone)
    }

    /// A hidden title back on the shelf of `host`'s fetch.
    pub(crate) fn put_title(&self, host: &str, game: LibraryGame) {
        let mut s = self.0.lock().unwrap();
        if s.req.host != host || s.games.iter().any(|g| g.id == game.id) {
            return;
        }
        let list = Arc::make_mut(&mut s.games);
        list.push(game);
        order(list);
        apply_downloads(&mut s);
        if s.phase == LibraryPhase::Empty {
            s.phase = LibraryPhase::Ready;
        }
        s.generation += 1;
        s.order += 1;
    }

    /// A launched title's download from the last `/status` read, if the host is fetching it.
    pub(crate) fn launch_download(
        &self,
        id: &str,
    ) -> Option<pf_client_core::library::DownloadProgress> {
        self.0.lock().unwrap().downloads.get(id).cloned()
    }

    /// A title on the shelf is downloading, queued or installing.
    pub(crate) fn any_live_download(&self) -> bool {
        self.0.lock().unwrap().downloads.values().any(|d| d.live())
    }

    /// How many `/status` reads have landed — see `status_gen`.
    pub(crate) fn status_gen(&self) -> u64 {
        self.0.lock().unwrap().status_gen
    }

    pub fn push_art(&self, id: String, bytes: Vec<u8>) {
        self.0.lock().unwrap().art.insert(id, bytes.into());
    }

    /// A poster a host already decoded, off the thread that draws.
    ///
    /// Taking one is a move and a hash insert, and it skips the screen's own decode queue.
    /// [`Self::push_art`] stays for hosts with nowhere else to decode: the screen's worker
    /// decodes those, a few at a time.
    pub fn push_decoded(&self, id: String, poster: DecodedPoster) {
        self.0.lock().unwrap().decoded_in.push_back((id, poster));
    }

    /// The wide pictures and logos that pages have asked for since the last call, the most wanted
    /// first, by title id: for each, fetch [`Artwork::candidates`] and answer with
    /// [`Self::push_picture`].
    pub fn take_picture_asks(&self) -> Vec<(String, ArtKind)> {
        let mut s = self.0.lock().unwrap();
        let waits = (s.asks.iter_mut()).filter(|a| matches!(a.state, Asked::Waits));
        waits
            .map(|a| {
                a.state = Asked::Out(None);
                (a.id.clone(), a.kind)
            })
            .collect()
    }

    /// What the place that waits for the picture of `kind` of title `id` shows of it, px: the picture
    /// fills the first, or a logo fits in it, and what lies past the second, about its middle, is cut
    /// off. `None`: nothing is asked for.
    ///
    /// For a shell that scales pictures itself, once it has the ask: the console only copies one of that
    /// size. Its answer counts as made for the size it read last, and a place that is larger by then
    /// asks again. A shell that sends the host's own bytes reads no size.
    #[must_use]
    pub fn picture_size(&self, id: &str, kind: ArtKind) -> Option<[(f32, f32); 2]> {
        let mut s = self.0.lock().unwrap();
        let mut asks = s.asks.iter_mut();
        let ask = asks.find(|a| a.id == id && a.kind == kind)?;
        if let Asked::Out(made) = &mut ask.state {
            *made = Some(ask.takes[0]);
        }
        Some(ask.takes)
    }

    /// The encoded picture of `kind` for title `id`, or `None` once the host answered that it has
    /// none: the place then shows the next thing it can. Dropped when no page waits for it any
    /// more. As with [`Self::push_art`], a worker first checks [`Self::fetch_epoch`].
    pub fn push_picture(&self, id: &str, kind: ArtKind, bytes: Option<Vec<u8>>) {
        let mut s = self.0.lock().unwrap();
        if let Some(a) = s.asks.iter_mut().find(|a| a.id == id && a.kind == kind) {
            let made = match a.state {
                Asked::Out(made) => made,
                Asked::Waits | Asked::Answered(_) => None,
            };
            a.state = Asked::Answered(bytes.map(|bytes| (bytes.into(), made)));
        }
    }

    /// The pictures a page lacks this frame, the most wanted first. Each is asked for once, until
    /// [`Self::take_picture`] has taken its answer, and again where that is too small for the first place
    /// that lacks it.
    pub(crate) fn ask_pictures(&self, lacks: Vec<(String, ArtKind, Takes)>) {
        let mut s = self.0.lock().unwrap();
        for (id, kind, takes) in lacks.into_iter().rev() {
            // The shell fetches every cover unasked.
            if kind == ArtKind::Cover {
                continue;
            }
            let at = s.asks.iter().position(|a| a.id == id && a.kind == kind);
            let had = at.and_then(|at| s.asks.remove(at)).map(|a| a.state);
            let state = had.filter(|state| !state.is_small(takes[0]));
            s.asks.push_front(PictureAsk {
                id,
                kind,
                takes,
                state: state.unwrap_or(Asked::Waits),
            });
        }
        s.asks.truncate(PICTURE_ASKS);
    }

    /// Title `id`'s picture of `kind` for a place of `size` px, encoded, once it is here: `Some(None)`
    /// when there is none. Its bytes are let go of here. A cover's stay, as [`Self::art_for`] says.
    pub(crate) fn take_picture(
        &self,
        id: &str,
        kind: ArtKind,
        size: (f32, f32),
    ) -> Option<Option<Arc<[u8]>>> {
        let mut s = self.0.lock().unwrap();
        if kind == ArtKind::Cover {
            return s.art.get(id).cloned().map(Some);
        }
        let here = |a: &PictureAsk| {
            let answered = matches!(a.state, Asked::Answered(_)) && !a.state.is_small(size);
            a.id == id && a.kind == kind && answered
        };
        let at = s.asks.iter().position(here)?;
        match s.asks.remove(at)?.state {
            Asked::Answered(sent) => Some(sent.map(|(bytes, _)| bytes)),
            Asked::Waits | Asked::Out(_) => None,
        }
    }

    /// The scale a host should decode at, once a shelf has published one. `None` before that —
    /// a host with nothing to go on should push encoded bytes and let the shelf size them.
    #[must_use]
    pub fn art_scale(&self) -> Option<f64> {
        self.0.lock().unwrap().art_scale
    }

    pub(crate) fn set_art_scale(&self, k: f64) {
        self.0.lock().unwrap().art_scale = Some(k);
    }

    /// Every poster decoded since the last call. Unbounded on purpose: the screen queues them
    /// and budgets their adoption itself, and holding them back only delays the picture.
    pub(crate) fn drain_decoded(&self) -> Vec<(String, DecodedPoster)> {
        self.0.lock().unwrap().decoded_in.drain(..).collect()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.0.lock().unwrap().generation
    }

    /// The fetch's host, and the first title whose host override sets `field` with the value
    /// it sets. Every preset row asks each frame, so the answer is kept until the list changes.
    pub(crate) fn first_override(&self, field: &'static str) -> Option<(String, (String, String))> {
        let mut s = self.0.lock().unwrap();
        if s.overrides.0 != s.order {
            s.overrides = (s.order, HashMap::new());
        }
        let found = match s.overrides.1.get(field) {
            Some(found) => found.clone(),
            None => {
                let found = s.games.iter().find_map(|g| {
                    let o = g.overrides.as_ref()?;
                    let value = pf_client_core::library::override_value(o, field)?;
                    Some((g.title.clone(), value))
                });
                s.overrides.1.insert(field, found.clone());
                found
            }
        };
        Some((s.req.host.clone(), found?))
    }

    pub(crate) fn snapshot(&self) -> LibrarySnapshot {
        let s = self.0.lock().unwrap();
        LibrarySnapshot {
            phase: s.phase.clone(),
            games: s.games.clone(),
            stale: s.stale,
            generation: s.generation,
            order: s.order,
            host: s.req.host.clone(),
        }
    }

    /// The first `max` of `ids` that have bytes, in that order. Nothing is consumed: a screen
    /// asks for what it lacks, on-screen titles first, and decodes at its own pace.
    pub(crate) fn art_for<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
        max: usize,
    ) -> Vec<(String, Arc<[u8]>)> {
        let s = self.0.lock().unwrap();
        ids.into_iter()
            .filter_map(|id| s.art.get(id).map(|b| (id.to_string(), b.clone())))
            .take(max)
            .collect()
    }
}

/// Shelf display order, the one path every writer uses.
///
/// Launchers first (the [`GridShape`] prefix). Running titles lead within their group.
/// `sort_by_key` is stable, so host title order survives inside each band.
fn order(games: &mut [LibraryGame]) {
    games.sort_by_key(order_key);
}

fn order_key(g: &LibraryGame) -> (bool, bool, bool) {
    (g.id != DESKTOP_ID, !g.launcher, !g.running)
}

/// The desktop tile's id and mark, and the store→label table. All live in `pf-client-core`,
/// so the GTK and WinUI dialogs read the same ones; re-exported because the screens name
/// them through this module.
pub use pf_client_core::library::{store_label, DESKTOP_ICON, DESKTOP_ID};

/// Each installable title's download and menu row from the last `/status` read. True when
/// one changed. The list is copied only then, and only while a screen still holds it.
fn apply_downloads(s: &mut Shared) -> bool {
    let wanted = |g: &LibraryGame| {
        let files = g.install.as_ref()?;
        let download = s.downloads.get(&g.id);
        let action = pf_client_core::library::InstallAction::for_title(
            Some(&files.install),
            download,
            s.grants,
        );
        let same = files.download.as_ref() == download && files.action == action;
        (!same).then(|| (download.cloned(), action))
    };
    let changes: Vec<_> = (s.games.iter().enumerate())
        .filter_map(|(i, g)| Some((i, wanted(g)?)))
        .collect();
    if changes.is_empty() {
        return false;
    }
    let list = Arc::make_mut(&mut s.games);
    for (i, (download, action)) in changes {
        if let Some(files) = list[i].install.as_mut() {
            files.download = download;
            files.action = action;
        }
    }
    true
}

/// Every shelf leads with the host's own desktop, so Library is never a dead end for the
/// desktop-only user and a plugin-less host is still one press from streaming. Model state
/// only: the disk cache stores wire `GameEntry`s and never sees this.
fn desktop_tile() -> LibraryGame {
    LibraryGame {
        id: DESKTOP_ID.into(),
        title: pf_l10n::client::lib_desktop().into(),
        store: String::new(),
        launcher: false,
        icon: DESKTOP_ICON.into(),
        platform: None,
        developer: None,
        year: None,
        genres: Vec::new(),
        description: None,
        players: None,
        art: Artwork::default(),
        age_ratings: Vec::new(),
        stats: None,
        running: false,
        endable: false,
        resumable: false,
        install: None,
        overrides: None,
        first_seen_unix_ms: None,
    }
}

// Favorites, shared with the desktop shell through one settings file.
pub use pf_client_core::library_layout::{favorites, toggle_favorite};

#[cfg(test)]
mod tests {
    use super::*;

    /// Poster bytes stay for the fetch: any screen takes what it lacks, in the order it asks,
    /// as often as it asks; the next fetch starts clean.
    #[test]
    fn art_stays_for_the_fetch_and_serves_in_asked_order() {
        let shared = LibraryShared::default();
        for i in 0..6 {
            shared.push_art(format!("g{i}"), vec![i as u8]);
        }
        let ids =
            |got: Vec<(String, Arc<[u8]>)>| got.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(
            ids(shared.art_for(["g4", "g1", "g9"], 8)),
            ["g4", "g1"],
            "an id that never arrived is not an error"
        );
        assert_eq!(
            ids(shared.art_for(["g4", "g1"], 8)),
            ["g4", "g1"],
            "not consumed"
        );
        assert_eq!(shared.art_for(["g0", "g1", "g2"], 2).len(), 2, "bounded");
        shared.begin_fetch();
        assert!(
            shared.art_for(["g0", "g1"], 9).is_empty(),
            "a new fetch starts clean"
        );
    }

    /// A title's pictures, text and player count survive the JSON a shell pushes, and a shell that
    /// sends none of them is read as before.
    #[test]
    fn a_pushed_title_carries_what_its_page_shows() {
        let read = |json: &str| serde_json::from_str::<LibraryGame>(json).unwrap();
        let old = r#"{"id":"a","title":"A","store":"custom","launcher":false,"icon":"",
            "platform":null,"running":false}"#;
        let old = read(old);
        assert_eq!((&old.description, old.players), (&None, None));
        assert!(!old.art.has(ArtKind::Cover));
        let wrote = serde_json::to_string(&old).unwrap();
        for key in ["description", "players", "art"] {
            assert!(!wrote.contains(&format!("\"{key}\"")), "{key} in {wrote}");
        }
        let full = LibraryGame {
            description: Some("Rip and tear.".into()),
            players: Some(4),
            art: Artwork {
                logo: Some("/l".into()),
                ..Default::default()
            },
            ..old
        };
        assert!(read(&serde_json::to_string(&full).unwrap()) == full);
    }

    /// A picture is asked for once, however often a page lacks it, and the most wanted first. An
    /// answer that no page waits for is dropped, the asks are bounded, and a fetch starts clean.
    #[test]
    fn a_picture_is_asked_for_once_and_taken_once() {
        const WIDE: ArtKind = ArtKind::Wide;
        const SIZE: Takes = [(4.0, 3.0); 2];
        let shared = LibraryShared::default();
        let lack = |ids: &[&str]| {
            let lacks = ids.iter().map(|id| (id.to_string(), WIDE, SIZE));
            shared.ask_pictures(lacks.collect());
            let asks = shared.take_picture_asks();
            asks.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
        };
        let take = |id| shared.take_picture(id, WIDE, SIZE[0]);
        shared.push_picture("a", WIDE, Some(vec![0]));
        assert!(take("a").is_none(), "nobody had asked");
        assert_eq!(lack(&["a", "b"]), ["a", "b"]);
        assert_eq!(lack(&["b", "c", "a"]), ["c"], "each ask once");

        shared.push_picture("a", WIDE, Some(vec![1]));
        shared.push_picture("b", WIDE, None);
        let none: [&str; 0] = [];
        assert_eq!(lack(&["a", "b"]), none, "answered, not taken");
        assert_eq!(take("a"), Some(Some([1].into())));
        assert_eq!(take("b"), Some(None), "it has none");
        assert_eq!(take("a"), None);
        assert_eq!(lack(&["a"]), ["a"], "taken, and wanted again");

        shared.ask_pictures(vec![("cover".into(), ArtKind::Cover, SIZE)]);
        let ids: Vec<String> = (0..PICTURE_ASKS + 3).map(|i| format!("g{i}")).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        assert_eq!(lack(&ids), ids[..PICTURE_ASKS], "the least wanted go");
        shared.begin_fetch();
        shared.push_picture("g0", WIDE, Some(vec![2]));
        assert_eq!(take("g0"), None, "of the last fetch");
    }

    /// Persisted view name is a file format. Unknown → grid.
    #[test]
    fn library_view_parses_leniently() {
        assert_eq!(LibraryView::parse("grid"), LibraryView::Grid);
        assert_eq!(LibraryView::parse("shelf"), LibraryView::Shelf);
        assert_eq!(LibraryView::parse("coverwall"), LibraryView::Grid);
        assert_eq!(LibraryView::parse(""), LibraryView::Grid);
        assert_eq!(LibraryView::default(), LibraryView::Grid);
        for v in LibraryView::ALL {
            assert_eq!(LibraryView::parse(v.id()), v, "{} round-trips", v.label());
        }
    }

    /// Launchers lead; host title order survives within each group. The lead band is prefix `0..n`.
    #[test]
    fn set_games_groups_launchers_first_and_keeps_title_order() {
        let g = |title: &str, launcher: bool| LibraryGame {
            id: format!("steam:{title}"),
            title: title.to_string(),
            store: "steam".into(),
            launcher,
            ..Default::default()
        };
        let shared = LibraryShared::default();
        shared.set_games(
            &shared.req(),
            vec![
                g("Celeste", false),
                g("Big Picture", true),
                g("Portal 2", false),
                g("Heroic", true),
            ],
        );
        let snap = shared.snapshot();
        assert!(matches!(snap.phase, LibraryPhase::Ready));
        assert_eq!(snap.stale, Stale::No, "a live fetch is not a memory");
        let titles: Vec<&str> = snap.games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            ["Desktop", "Big Picture", "Heroic", "Celeste", "Portal 2"]
        );
        assert_eq!(
            snap.games.iter().take_while(|g| g.leads()).count(),
            3,
            "the lead band is the desktop tile plus both launchers"
        );
    }

    /// Running titles lead within their group; the launcher prefix [`GridShape`] counts stays intact.
    #[test]
    fn running_titles_lead_without_breaking_the_launcher_prefix() {
        let g = |title: &str, launcher: bool| LibraryGame {
            id: format!("steam:{title}"),
            title: title.to_string(),
            store: "steam".into(),
            launcher,
            ..Default::default()
        };
        let shared = LibraryShared::default();
        shared.set_games(
            &shared.req(),
            vec![
                g("Celeste", false),
                g("Big Picture", true),
                g("Portal 2", false),
                g("Heroic", true),
                g("Tunic", false),
            ],
        );
        let order = shared.snapshot().order;
        let up = running(&["steam:Portal 2", "steam:Heroic"], "running");
        shared.set_running(&up);
        let snap = shared.snapshot();
        assert!(snap.order > order, "a title that now leads moved");
        let titles: Vec<&str> = snap.games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Desktop",
                "Heroic",
                "Big Picture",
                "Portal 2",
                "Celeste",
                "Tunic"
            ],
            "running first inside each group; the lead band is still the prefix"
        );
        assert_eq!(
            snap.games.iter().take_while(|g| g.leads()).count(),
            3,
            "the lead band GridShape depends on is intact"
        );
        assert!(snap.games[1].running && snap.games[3].running);

        // Same set: no generation bump. This is polled.
        let gen_before = snap.generation;
        shared.set_running(&up);
        assert_eq!(shared.snapshot().generation, gen_before);

        shared.set_running(&[]);
        let after = shared.snapshot();
        assert!(after.games.iter().all(|g| !g.running));
        assert!(after.generation > gen_before, "a real change does re-sync");
        assert_eq!(after.order, snap.order, "no title moved, so no re-sort");
    }

    /// A list carries no running state: what runs is the last `/status` read's, taken before the
    /// first list or after it, until the next read. Another host's list keeps none of it.
    #[test]
    fn a_list_takes_what_runs_from_the_last_status_read() {
        let g = |title: &str| LibraryGame {
            id: format!("steam:{title}"),
            title: title.to_string(),
            store: "steam".into(),
            ..Default::default()
        };
        let shared = LibraryShared::default();
        // Another device streams it too, listed last: this device's own row decides.
        let mut up = running(&["steam:Tunic", "steam:Tunic"], "running");
        up[0].endable = true;
        shared.set_running(&up);
        shared.set_games(&shared.req(), vec![g("Celeste"), g("Tunic")]);
        assert!(
            shared.snapshot().games[1].resumable,
            "known before the list"
        );

        shared.set_games(&shared.req(), vec![g("Celeste"), g("Rez"), g("Tunic")]);
        let snap = shared.snapshot();
        let titles: Vec<&str> = snap.games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            ["Desktop", "Tunic", "Celeste", "Rez"],
            "Tunic still leads"
        );
        assert!(
            snap.games[1].running && snap.games[1].endable && snap.games[1].resumable,
            "the badge, End Game and Resume stay"
        );

        shared.begin(&RequestKey::new("another host"));
        shared.set_games(&shared.req(), vec![g("Tunic")]);
        assert!(
            shared.snapshot().games.iter().all(|g| !g.running),
            "another host's list took this host's badge"
        );
    }

    fn running(ids: &[&str], state: &str) -> Vec<pf_client_core::library::RunningGame> {
        ids.iter()
            .map(|id| pf_client_core::library::RunningGame {
                app_id: Some((*id).to_string()),
                title: String::new(),
                state: state.to_string(),
                awaiting_window: false,
                session_id: None,
                endable: false,
                plane: String::new(),
                outcome: None,
            })
            .collect()
    }

    /// The launch hold reads each title's state, and paces on reads landing — so a read
    /// that changes no badge still counts, and `launching` is up for the badge but not
    /// running for the hold. The title on the host's own screen and a stream of it are two
    /// rows.
    #[test]
    fn status_reads_keep_state_and_count_even_when_nothing_changed() {
        let shared = LibraryShared::default();
        shared.set_games(
            &shared.req(),
            vec![LibraryGame {
                id: "steam:Celeste".into(),
                title: "Celeste".into(),
                store: "steam".into(),
                ..Default::default()
            }],
        );
        assert_eq!(shared.status_gen(), 0);
        shared.set_running(&running(&["steam:Celeste"], "launching"));
        assert_eq!(shared.status_gen(), 1);
        assert_eq!(
            shared
                .launch_state("steam:Celeste", false)
                .map(|(s, _)| s)
                .as_deref(),
            Some("launching")
        );
        assert_eq!(shared.launch_state("steam:Celeste", true), None);
        assert!(
            shared.snapshot().games[1].running,
            "launching is up on the shelf, behind the desktop tile"
        );
        let badges = shared.snapshot().generation;
        shared.set_running(&running(&["steam:Celeste"], "running"));
        assert_eq!(shared.status_gen(), 2);
        assert_eq!(shared.snapshot().generation, badges, "no badge moved");
        assert_eq!(
            shared
                .launch_state("steam:Celeste", false)
                .map(|(s, _)| s)
                .as_deref(),
            Some("running")
        );
        // The desk playing the title while a device streams it: each hold reads its own row.
        let mut both = running(&["steam:Celeste", "steam:Celeste"], "running");
        both[0].plane = "local".into();
        both[0].state = "window".into();
        shared.set_running(&both);
        let state = |local| shared.launch_state("steam:Celeste", local).map(|(s, _)| s);
        assert_eq!(state(true).as_deref(), Some("window"));
        assert_eq!(state(false).as_deref(), Some("running"));
        shared.set_running(&[]);
        assert_eq!(shared.launch_state("steam:Celeste", false), None);
    }

    /// Cached catalog is `Ready` + stale, never an error. Live `set_games` clears the flag.
    #[test]
    fn a_cached_catalog_is_ready_and_stale_until_the_host_answers() {
        let g = |t: &str| LibraryGame {
            id: format!("steam:{t}"),
            title: t.to_string(),
            store: "steam".into(),
            ..Default::default()
        };
        let shared = LibraryShared::default();
        shared.set_games_cached(&shared.req(), vec![g("Celeste"), g("Tunic")]);
        let cached = shared.snapshot();
        assert!(matches!(cached.phase, LibraryPhase::Ready));
        assert_eq!(
            cached.stale,
            Stale::Checking,
            "a cached shelf claims no wake"
        );
        assert!(cached.stale.note().is_some());
        shared.set_stale(Stale::Waking);
        assert_eq!(shared.snapshot().stale, Stale::Waking);
        // The retry window closed with no answer: same titles, different words.
        shared.set_stale(Stale::Offline);
        assert_eq!(shared.snapshot().stale, Stale::Offline);
        shared.set_games(&shared.req(), vec![g("Celeste"), g("Tunic"), g("Hades")]);
        let live = shared.snapshot();
        assert_eq!(
            live.stale,
            Stale::No,
            "the host answered — these are observed now"
        );
        assert!(live.stale.note().is_none());
        assert_eq!(live.games.len(), 4, "three titles behind the desktop tile");
        // A late give-up from an abandoned fetch must not mark a fresh library stale.
        shared.set_stale(Stale::Offline);
        assert_eq!(shared.snapshot().stale, Stale::No);
    }

    /// A launcher-less library keeps the host's order behind the one tile we add.
    #[test]
    fn set_games_leaves_a_launcher_less_library_alone() {
        let shared = LibraryShared::default();
        shared.set_games(
            &shared.req(),
            ["Celeste", "Portal 2", "Tunic"]
                .iter()
                .map(|t| LibraryGame {
                    id: format!("steam:{t}"),
                    title: (*t).to_string(),
                    store: "steam".into(),
                    ..Default::default()
                })
                .collect(),
        );
        let titles: Vec<String> = shared
            .snapshot()
            .games
            .iter()
            .map(|g| g.title.clone())
            .collect();
        assert_eq!(titles, ["Desktop", "Celeste", "Portal 2", "Tunic"]);
    }

    /// A status read lands each download on its tile and picks the menu row by the grants;
    /// titles arriving after the read pick theirs up too. The JSON is what Kotlin and Swift
    /// push.
    #[test]
    fn a_status_read_marks_installable_titles_by_their_download_and_the_grants() {
        use pf_client_core::library::InstallAction;
        use punktfunk_core::quic::{GRANT_ALL, GRANT_LAUNCH};
        let shared = LibraryShared::default();
        let games: Vec<LibraryGame> = serde_json::from_str(
            r#"[{"id":"custom:a","title":"Quail","store":"custom","launcher":false,
                "icon":"","platform":null,"running":false,
                "install":{"state":"missing","size_bytes":26000000000}}]"#,
        )
        .unwrap();
        let push = |json: &str| {
            let p: DownloadsPush = serde_json::from_str(json).unwrap();
            shared.set_downloads(&p.downloads, p.grants);
        };
        let quail = || {
            (shared.snapshot().games.iter())
                .find(|g| g.id == "custom:a")
                .cloned()
        };
        push(&format!(
            r#"{{"downloads":[{{"app_id":"custom:a","state":"downloading","done_bytes":1}}],
                "grants":{GRANT_ALL}}}"#
        ));
        shared.set_games(&shared.req(), games);
        let files = quail().unwrap().install.unwrap();
        assert_eq!(files.download.unwrap().state, "downloading");
        assert_eq!(files.action, Some(InstallAction::Pause));
        let before = shared.snapshot();
        push(&format!(r#"{{"downloads":[],"grants":{GRANT_LAUNCH}}}"#));
        assert!(shared.snapshot().generation > before.generation);
        assert_eq!(
            shared.snapshot().order,
            before.order,
            "a download moves no title"
        );
        assert_eq!(
            quail().unwrap().install.unwrap().action,
            Some(InstallAction::Install)
        );
    }

    /// The tile is model state, so it leads whatever the catalog says — including a
    /// catalog with nothing in it, which keeps its Empty verdict for the shelf's copy.
    #[test]
    fn the_desktop_tile_leads_every_shelf_including_an_empty_one() {
        let shared = LibraryShared::default();
        shared.set_games(&shared.req(), Vec::new());
        let snap = shared.snapshot();
        assert!(matches!(snap.phase, LibraryPhase::Empty));
        assert_eq!(snap.games.len(), 1);
        assert_eq!(snap.games[0].id, DESKTOP_ID);
        assert!(snap.games[0].leads());

        // A running title re-orders the games; the tile is not one of them.
        shared.set_games(
            &shared.req(),
            vec![LibraryGame {
                id: "steam:Celeste".into(),
                title: "Celeste".into(),
                store: "steam".into(),
                running: true,
                ..Default::default()
            }],
        );
        assert_eq!(shared.snapshot().games[0].id, DESKTOP_ID);
    }

    /// The tile has no cover and never gets one, so its mark is the whole card. A name the set
    /// does not carry falls through to the monogram, silently and on every shell at once.
    #[test]
    fn the_desktop_tile_names_a_mark_the_icon_set_ships() {
        assert!(crate::icons::by_name(&desktop_tile().icon).is_some());
    }

    /// Collections must never offer a "Desktop" group, and a one-store library must not
    /// look browsable because of it — but the unfiltered shelf still leads with the tile.
    #[test]
    fn collections_never_group_the_desktop_tile() {
        use crate::collate::{collate, filtered, worth_browsing, GroupBy, SortKey};

        let shared = LibraryShared::default();
        shared.set_games(
            &shared.req(),
            ["Celeste", "Tunic"]
                .iter()
                .map(|t| LibraryGame {
                    id: format!("steam:{t}"),
                    title: (*t).to_string(),
                    store: "steam".into(),
                    platform: Some("PC".into()),
                    ..Default::default()
                })
                .collect(),
        );
        let games = shared.snapshot().games;
        assert!(
            !worth_browsing(&games),
            "one platform plus the tile is still one platform"
        );
        for group in collate(&games, SortKey::Title, Some(GroupBy::Platform)) {
            assert!(
                !group.games.iter().any(|&i| games[i].id == DESKTOP_ID),
                "the tile reached a collection"
            );
        }
        assert_eq!(
            filtered(&games, SortKey::Title, None).first(),
            Some(&0),
            "the unfiltered shelf still leads with the tile"
        );
    }
}
