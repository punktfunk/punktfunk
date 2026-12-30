//! One [`GameEntry`] grid over every source of titles on this host.
//!
//! Every source is a plugin. Plugins reconcile titles into the stored catalog over the
//! provider API; one that claims its store keeps stable `<store>:<external_id>` ids
//! (`custom.rs`, design D2). The operator-typed **custom** store lives in the same
//! catalog and is not a plugin.
//!
//! A plugin publishes a validated [`LaunchSpec`]; the host builds the command
//! (`launch.rs`, design D1). Source toggles live in `scanners.rs`. Artwork rides on
//! the entries; [`art`] proxies local files so a client never sees an unreachable path.
//! Art & Metadata sources fill what an entry lacks at read time (`metadata.rs`).
//!
//! This module is read-mostly metadata. Launching a chosen title is `launch.rs`.

pub(crate) use anyhow::{Context, Result};
pub(crate) use serde::{Deserialize, Serialize};
pub(crate) use sha2::{Digest, Sha256};
pub(crate) use std::collections::{BTreeMap, BTreeSet, HashSet};
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::time::{SystemTime, UNIX_EPOCH};
pub(crate) use utoipa::ToSchema;

mod accounts;
mod age_limit;
mod art;
mod custom;
mod detect;
pub mod downloads;
mod first_seen;
mod hidden;
mod launch;
mod metadata;
mod overrides;
mod profile;
mod scanners;
mod stats;
mod steam_entries;

pub use accounts::*;
pub use age_limit::*;
pub use art::*;
pub use custom::*;
pub use detect::*;
pub(crate) use first_seen::first_seen;
pub use hidden::*;
pub use launch::*;
pub use metadata::*;
pub use overrides::*;
pub use profile::*;
pub use scanners::*;
pub use stats::*;
pub use steam_entries::*;

/// Cover art. The client prefers `portrait` for a grid and falls back to `header`
/// when a title has no 600×900 capsule (common for older Steam apps).
#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
pub struct Artwork {
    /// Steam `library_600x900.jpg`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portrait: Option<String>,
    /// Steam `library_hero.jpg`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hero: Option<String>,
    /// Steam `logo.png`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// Steam `header.jpg` — the universal fallback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
}

/// How the host launches a title. Open-ended so new stores slot in: the host builds each
/// kind's command (`steam_appid` → `steam://rungameid/<value>`); `command` runs `<value>`
/// through `sh -c` or `cmd.exe /c`.
#[derive(Default, Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct LaunchSpec {
    /// The launch kind (`"steam_appid"`, `"command"`, `"exec"`, …); `launch.rs` resolves each.
    #[schema(example = "steam_appid")]
    pub kind: String,
    /// Appid for `steam_appid`, the shell command for `command`, or — for `exec` — the name of a
    /// template in the publishing plugin's manifest.
    pub value: String,
    /// Values for an `exec` template's parameters, or an `emulator` entry's `platform`, `file`
    /// and `core`. Each is checked against its character class, and a path must sit inside the
    /// paths the publishing plugin's manifest names.
    /// A list rather than a map: a map of strings generates as an untyped object in the SDK.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<LaunchArg>>,
}

/// One named value: an `exec` template's `{param}`, or an `emulator` argument.
#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct LaunchArg {
    /// The parameter's name in the template.
    pub name: String,
    pub value: String,
}

/// Optional display metadata, `#[serde(flatten)]`-ed into [`GameEntry`].
///
/// Values are free-form strings, not enums — emulation sources (RomM, EmuDeck,
/// Playnite) each have their own vocabulary and the host does not normalize it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
pub struct GameMeta {
    /// `"PS2"`, `"Xbox 360"`, `"SNES"`, … Installed-store scanners stamp `"PC"`;
    /// `GET /library?platform=` filters on it (case-insensitive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "PS2")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub developer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// Year of first release — the granularity metadata sources agree on.
    #[serde(
        default,
        deserialize_with = "lenient_uint",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(example = 2001)]
    pub release_year: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient_uint",
        skip_serializing_if = "Option::is_none"
    )]
    pub players: Option<u8>,
    /// What age boards gave the title: `PEGI 3`, `7`, `12`, `16`, `18`; `ESRB E`, `E10+`, `T`,
    /// `M`, `AO`; `USK 0`, `6`, `12`, `16`, `18`. Any other name is dropped. A profile's age
    /// limit goes by them.
    #[serde(
        default,
        deserialize_with = "punktfunk_core::age_rating::known",
        skip_serializing_if = "Vec::is_empty"
    )]
    #[schema(value_type = Vec<String>, required = false, example = json!(["PEGI 12", "ESRB T"]))]
    pub age_ratings: Vec<punktfunk_core::age_rating::AgeRating>,
}

/// A number that does not fit the field (`players: 300`, `2001.5`, a string) reads as absent.
/// Display metadata must not refuse a whole reconcile.
fn lenient_uint<'de, D, T>(d: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: TryFrom<u64>,
{
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(v.and_then(|v| v.as_u64()).and_then(|n| T::try_from(n).ok()))
}

/// Presentation hint: ordinary title vs the launcher itself (Steam Big Picture,
/// Heroic, Playnite fullscreen). A launcher entry launches, leases, and lists
/// like a game (design D4). Serde-default `game`; skipped when default so the
/// wire is unchanged for entries that don't opt in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum GameRole {
    #[default]
    Game,
    Launcher,
}

impl GameRole {
    pub(crate) fn is_game(&self) -> bool {
        matches!(self, Self::Game)
    }
}

/// Cap on [`GameEntry::icon`]. Fits a slug like `epic-games`; too short to carry a payload.
const ICON_TOKEN_MAX: usize = 32;

/// Whether `t` is a brand-icon token: `[a-z][a-z0-9-]{0,31}`.
///
/// Shape only — a host registry would reject tokens a newer client already draws.
/// The alphabet makes `../`, a URL, a `data:` payload and a NUL unrepresentable:
/// plugins control the field and clients interpolate it into names and paths.
pub fn is_icon_token(t: &str) -> bool {
    crate::slug::is_kebab(t, ICON_TOKEN_MAX, true)
}

/// Reject a malformed [`GameEntry::icon`] token. `Ok(())` when absent.
pub fn validate_icon(icon: Option<&str>) -> std::result::Result<(), String> {
    match icon {
        Some(t) if !is_icon_token(t) => Err(format!(
            "`icon` must be a brand token matching [a-z][a-z0-9-]{{0,{}}} (got {t:?})",
            ICON_TOKEN_MAX - 1
        )),
        _ => Ok(()),
    }
}

/// Per-entry window placement, applied once when the game's own window first
/// reaches the screen. Absent keys take the defaults below; `workspace` alone
/// falls back to the host's `launch_workspace` display policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OnWindow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::vdisplay::policy::WorkspacePlacement>,
    /// Raise it. Default on: the player launched it, so it is what they want
    /// in front — a launcher that steals focus back leaves them on the desk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<bool>,
    /// Make it full-screen. Default off: most games set their own mode, and
    /// forcing it fights a title that wanted a window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fullscreen: Option<bool>,
    /// Move it onto the streamed head if it opened elsewhere. Default on: a
    /// game the player cannot see is the whole failure this stage exists for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_to_stream_output: Option<bool>,
}

impl OnWindow {
    /// Nothing set: the key stays out of `library.json` and off the wire.
    pub fn is_empty(&self) -> bool {
        self.workspace.is_none()
            && self.focus.is_none()
            && self.fullscreen.is_none()
            && self.move_to_stream_output.is_none()
    }

    /// Raise the game's first window. Default on.
    #[cfg_attr(
        not(any(target_os = "linux", windows)),
        allow(dead_code, reason = "Linux and Windows raise it")
    )]
    pub fn wants_focus(&self) -> bool {
        self.focus.unwrap_or(true)
    }

    /// Full-screen it. Default off — a title that wanted a window keeps one.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux places it"))]
    pub fn wants_fullscreen(&self) -> bool {
        self.fullscreen.unwrap_or(false)
    }

    /// Carry it onto the streamed head. Default on.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux places it"))]
    pub fn wants_stream_output(&self) -> bool {
        self.move_to_stream_output.unwrap_or(true)
    }

    /// Does this launch get a workspace of its own? The entry decides; absent,
    /// the host-wide default does. Backends that cannot place ignore both.
    pub fn own_workspace(&self) -> bool {
        use crate::vdisplay::policy::WorkspacePlacement;
        self.workspace
            .unwrap_or_else(|| crate::vdisplay::policy::prefs().launch_workspace())
            == WorkspacePlacement::Own
    }
}

/// One title in the unified library, regardless of store.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct GameEntry {
    /// Stable, store-qualified id (`steam:570`, `custom:<id>`); `library_id_for` mints a
    /// stored row's.
    #[schema(example = "steam:570")]
    pub id: String,
    /// Which store surfaced it: the claimed store (`"steam"`), `"custom"` for a row with no
    /// claim, `"host"` for the host's own Game Mode tile.
    #[schema(example = "steam")]
    pub store: String,
    pub title: String,
    pub art: Artwork,
    #[serde(default, skip_serializing_if = "GameRole::is_game")]
    pub role: GameRole,
    /// Brand-mark token (`steam`, `heroic`) — never bytes or a URL. See [`is_icon_token`].
    ///
    /// The art proxy serves raster only ([`art::local_art_bytes`] refuses SVG as
    /// script-capable XML), so the mark stays a name the client already ships.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "steam")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch: Option<LaunchSpec>,
    /// Plugin that owns this entry; `None` when no plugin on this host does: an operator's row,
    /// the Game Mode tile, a seat's own title as the box lists it.
    /// `GET /library?provider=` filters on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Process match for a running title ([`DetectSpec`]). Never serialized: it names
    /// local paths, so it stays out of catalog JSON and the OpenAPI schema.
    #[serde(skip)]
    #[schema(ignore)]
    pub detect: DetectSpec,
    /// Which workspace this title's windows open on, where the compositor can
    /// place them ([`OnWindow`]).
    #[serde(default, skip_serializing_if = "OnWindow::is_empty")]
    pub on_window: OnWindow,
    /// Play stats, once this host has launched the title (`stats.rs`). Joined at read
    /// time from `library-stats.json`, never stored on the entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<EntryStats>,
    /// Unix ms this host first listed the title, kept when it leaves and returns. 0 for one
    /// listed before the host kept the time. Absent on the Game Mode tile.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = u64, required = false)]
    pub first_seen_unix_ms: Option<u64>,
    /// The stream settings this host sets for the title (`overrides.rs`), resolved: its own, a
    /// shared override's with that one's `name`, or its source's. Joined at read time.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<GameOverridesSchema>)]
    pub overrides: Option<punktfunk_core::game_overrides::GameOverrides>,
    /// Catalog ids a metadata source matches on (`steam`, `gog`, `libretro`, `sgdb` → value),
    /// set by the plugin that lists the entry. Not sent to paired clients.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub ids: BTreeMap<String, String>,
    /// Where each borrowed value came from: art slot or meta field → source id, or `pick`
    /// ([`PICK`]). Values the entry carried itself are absent. Not sent to paired clients.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub filled: BTreeMap<String, String>,
    /// Whether the title's files are on this host. Absent means they are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<downloads::Install>,
    /// One of the profile in view's own titles (`own:` id). Its seat host keeps how it starts;
    /// anywhere else it is a name and a picture, and starts nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub own: bool,
    /// An `own` title that no plugin found: its person may have typed its name and rating, so an
    /// age limit counts it as not rated. Never serialized.
    #[serde(skip)]
    #[schema(ignore)]
    pub by_hand: bool,
    /// Whose the title is among its launcher's accounts. Never serialized: the operator's row
    /// names them ([`OperatorGameEntry::accounts`]).
    #[serde(skip)]
    #[schema(ignore)]
    pub accounts: TitleAccounts,
    #[serde(flatten)]
    pub meta: GameMeta,
}

/// A library entry plus the operator's view of it — whether they hid it.
///
/// A field on [`GameEntry`] would leak onto every lane: `GET /library` returns
/// `Vec<GameEntry>` except on the operator's lane, so a hidden flag cannot
/// reach a paired client. `flatten` keeps the wire a plain entry plus one key.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct OperatorGameEntry {
    #[serde(flatten)]
    pub entry: GameEntry,
    /// Set by [`set_entry_hidden`]. Omitted when false so the shape only grows for hidden titles.
    /// With a profile in view (`as`), the profile hid it: a title the box hides is not listed.
    #[serde(skip_serializing_if = "is_not_hidden")]
    pub hidden: bool,
    /// With a profile in view, the values on this row that are the profile's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub profile: Option<ProfileValues>,
    /// With a profile in view that has an age limit: `held` back by it, or `allowed` past it.
    /// Absent for a title within the limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub age_limit: Option<AgeStanding>,
    /// Why the accounts the profile in view plays as leave the title out. Absent when it shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub by_account: Option<AccountStanding>,
    /// The names of the launcher accounts the title belongs to. Absent when every account on this
    /// host has it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub accounts: Vec<String>,
}

fn is_not_hidden(hidden: &bool) -> bool {
    !*hidden
}

/// Which [`Artwork`] field an art request names — the `<kind>` in
/// `GET /library/art/<id>/<kind>`, and the GameStream cover-proxy preference order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtKind {
    Portrait,
    Hero,
    Logo,
    Header,
}

impl ArtKind {
    pub const ALL: [Self; 4] = [Self::Portrait, Self::Hero, Self::Logo, Self::Header];

    /// The field name, as `parse` reads it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::Hero => "hero",
            Self::Logo => "logo",
            Self::Header => "header",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "portrait" => Some(Self::Portrait),
            "hero" => Some(Self::Hero),
            "logo" => Some(Self::Logo),
            "header" => Some(Self::Header),
            _ => None,
        }
    }
}

/// [`all_games_for`] this host's own view.
pub fn all_games() -> Vec<GameEntry> {
    all_games_for(&View::here())
}

/// Every *enabled* source's titles in `view`, sorted by title. Hidden entries are omitted.
///
/// Both gates run at read time and never mutate stored state. Source toggles
/// (`scanners.rs` / `library-scanners.json`) hide a source from this grid, native
/// clients, `/applist`, and launch resolution — the plugin may keep reconciling.
/// Per-entry hides (`hidden.rs`), the box's and the profile's, and the profile's age limit
/// (`age_limit.rs`) apply here so every surface agrees; [`all_games_for_operator`] is the one
/// exception. Operator-typed custom entries carry no source, so no toggle hides them;
/// `source_off` can still leave one out on a seat.
pub fn all_games_for(view: &View) -> Vec<GameEntry> {
    let held = Withheld::load(view);
    sorted_games_for(view)
        .iter()
        .filter(|g| !held.holds(g))
        .cloned()
        .collect()
}

/// [`all_games_for`] as a plugin reads it: with the titles the view's accounts leave out, and the
/// own titles of [`sorted_games_for_plugins`]. The art and details it finds serve every profile,
/// so no profile's choice of accounts narrows them.
pub fn all_games_for_plugins(view: &View) -> Vec<GameEntry> {
    let held = Withheld::load(view);
    sorted_games_for_plugins(view)
        .iter()
        .filter(|g| !held.hides(&g.id) && !held.age.holds(g))
        .cloned()
        .collect()
}

/// Title `id` as [`all_games_for`] lists it in `view`, with one entry cloned, not the list.
pub fn find_game_for(view: &View, id: &str) -> Option<GameEntry> {
    let game = sorted_games_for(view).iter().find(|g| g.id == id)?.clone();
    (!Withheld::load(view).holds(&game)).then_some(game)
}

/// Whether `view`'s library lists title `id`, hidden or not.
pub(crate) fn lists(view: &View, id: &str) -> bool {
    sorted_games_for(view).iter().any(|g| g.id == id)
}

/// Whether `view`'s library lists a title of `source`, hidden or not.
pub(crate) fn lists_source(view: &View, source: &str) -> bool {
    let games = sorted_games_for(view);
    games.iter().any(|g| hidden::store_of(&g.id) == source)
}

/// `doc`'s game entries for the titles `view`'s library lists, and its source entries for the
/// sources with one, as [`lists`] and [`lists_source`] decide.
pub(crate) fn listed_entries(
    view: &View,
    doc: OverridesDoc,
) -> (
    std::collections::BTreeMap<String, OverrideEntry>,
    std::collections::BTreeMap<String, OverrideEntry>,
) {
    let games = sorted_games_for(view);
    let ids: std::collections::BTreeSet<&str> = games.iter().map(|g| g.id.as_str()).collect();
    let sources: std::collections::BTreeSet<&str> =
        ids.iter().map(|id| hidden::store_of(id)).collect();
    let (mut by_game, mut by_source) = (doc.games, doc.sources);
    by_game.retain(|id, _| ids.contains(id.as_str()));
    by_source.retain(|source, _| sources.contains(source.as_str()));
    (by_game, by_source)
}

/// The library in `view` including hidden titles, each flagged.
///
/// Only the console list on the operator lane calls this: a hidden entry has to
/// be visible somewhere or it could never be brought back. Paired clients, the GameStream app
/// list, and launch resolution use [`all_games_for`] and [`find_game_for`], which omit hidden
/// titles. With a profile in view the flag is the profile's, and a title the box hides is left
/// out: only the box brings it back. A title the profile's age limit holds back is listed, and
/// says so, and so does one its accounts leave out.
pub fn all_games_for_operator(view: &View) -> Vec<OperatorGameEntry> {
    let held = Withheld::load(view);
    let own = OwnValues::load(view);
    sorted_games_for(view)
        .iter()
        .filter_map(|entry| operator_row(entry, view, &held, &own))
        .collect()
}

/// `entry` as the operator's list shows it in `view`; `None` for a title the box hides there.
pub(crate) fn operator_row(
    entry: &GameEntry,
    view: &View,
    held: &Withheld,
    own: &OwnValues,
) -> Option<OperatorGameEntry> {
    if held.by_box.contains(&entry.id) && view.layer().is_some() {
        return None;
    }
    Some(OperatorGameEntry {
        hidden: held.hides(&entry.id),
        profile: own.of(&entry.id),
        age_limit: held.age.standing(entry),
        by_account: held.accounts.of(entry),
        accounts: held.accounts.names(entry),
        entry: entry.clone(),
    })
}

/// A title's place in the list: its search fold (case, width, kana script), then id so equal
/// titles keep one order. Articles and accents stay: folding those is the clients' Title sort.
/// The paged route cuts its pages by this key, so the list has to be sorted by it.
pub(crate) fn sort_key(g: &GameEntry) -> (String, String) {
    (punktfunk_core::search::fold(&g.title), g.id.clone())
}

/// Counts this process's writes to the library files. Two saves inside one mtime tick can
/// leave the same stamp on different bytes; the count still moves.
static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The path, mtime and length of each file in a set, sorted: what moves when anyone edits one.
pub(crate) type Stamps = Vec<(std::ffi::OsString, Option<SystemTime>, u64)>;

/// What a built list was read from: the config dir, this process's write count, and the
/// [`Stamps`] of every library file.
type Inputs = (PathBuf, u64, Stamps);

/// The [`Stamps`] of the files in each folder whose names start with its prefix.
fn stamps(folders: Vec<(PathBuf, &str)>) -> Stamps {
    let mut stamps = Vec::new();
    for (folder, prefix) in folders {
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if !e.file_name().to_string_lossy().starts_with(prefix) {
                continue;
            }
            if let Some(md) = e.metadata().ok().filter(|md| md.is_file()) {
                stamps.push((e.path().into_os_string(), md.modified().ok(), md.len()));
            }
        }
    }
    stamps.sort();
    stamps
}

/// The box's library files in `dir`: named `library*`, or in its `library-metadata` folder.
fn box_folders(dir: &Path) -> Vec<(PathBuf, &'static str)> {
    vec![
        (dir.to_path_buf(), "library"),
        (dir.join("library-metadata"), ""),
    ]
}

/// The [`Stamps`] of the library files in `dir` that every view reads. On a door that is the
/// box's copy of the owner's library, which the supervisor rewrites with no event. The owner's
/// play stats are left out: they move once a minute while a game runs, and no host announces that.
pub(crate) fn copy_stamp(dir: &Path) -> Stamps {
    let mut stamps = stamps(box_folders(dir));
    let stats = dir.join(pf_paths::seat::PLAY_STATS);
    stamps.retain(|(path, ..)| *path != *stats.as_os_str());
    stamps
}

/// Every file the list is built from is named `library*` in the library dir, or sits in its
/// `library-metadata` folder or the view's own layer. A seat that reads the box's library adds
/// its own play stats and own titles, a box its seats' play stats ([`seat_folders`]), and a door
/// the owner's first-seen times. A file outside that rule would leave a stale list.
fn inputs(view: &View) -> Inputs {
    let dir = pf_paths::seat::library_dir();
    let own = pf_paths::config_dir();
    let mut folders = box_folders(&dir);
    if own != dir {
        folders.push((own, "library"));
    }
    if let Some(layer) = view.own_dir() {
        folders.push((layer, ""));
    }
    if pf_paths::seat::role().is_door() {
        folders.push((dir.clone(), pf_paths::seat::FIRST_SEEN));
    }
    let seats = seat_folders().into_iter();
    folders.extend(seats.map(|(_, dir)| (dir, pf_paths::seat::PLAY_STATS)));
    let writes = WRITES.load(std::sync::atomic::Ordering::Acquire);
    (dir, writes, stamps(folders))
}

/// [`sorted_games_for`] this host's own view.
#[cfg(test)]
pub(crate) fn sorted_games() -> std::sync::Arc<Vec<GameEntry>> {
    sorted_games_for(&View::here())
}

/// Lists kept at once: this host's own view and one per profile, with room to spare.
const VIEWS_KEPT: usize = 16;

/// The whole library in `view`, hidden titles included, sorted by [`sort_key`]. Built once and
/// kept until an input moves: a page of a large library must not cost the whole of it.
pub(crate) fn sorted_games_for(view: &View) -> std::sync::Arc<Vec<GameEntry>> {
    type Built = std::sync::Mutex<Vec<(View, Inputs, std::sync::Arc<Vec<GameEntry>>)>>;
    static BUILT: Built = std::sync::Mutex::new(Vec::new());
    // Read before the build: a write that lands in between leaves this key behind the list,
    // which costs the next caller a rebuild and never serves an old list.
    let key = inputs(view);
    let kept = BUILT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((.., games)) = kept.iter().find(|(v, k, _)| v == view && *k == key) {
        return games.clone();
    }
    drop(kept);
    let games = std::sync::Arc::new(collect_games(view));
    let mut kept = BUILT.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|(v, ..)| v != view);
    if kept.len() >= VIEWS_KEPT {
        kept.remove(0);
    }
    kept.push((view.clone(), key, games.clone()));
    games
}

/// [`sorted_games_for`], and in the box's own view also the titles that each profile's seat keeps
/// of its own, for an Art & Metadata source to fill. A title its profile hides stays out.
pub(crate) fn sorted_games_for_plugins(view: &View) -> std::sync::Arc<Vec<GameEntry>> {
    let games = sorted_games_for(view);
    if view.layer().is_some() {
        return games;
    }
    let mut own = Vec::new();
    for v in View::layers() {
        if own_titles(&v).is_empty() {
            continue;
        }
        let held = Withheld::load(&v);
        let theirs = sorted_games_for(&v);
        let shown = theirs.iter().filter(|g| g.own && !held.hides(&g.id));
        own.extend(shown.cloned());
    }
    if own.is_empty() {
        return games;
    }
    own.extend(games.iter().cloned());
    own.sort_by_cached_key(sort_key);
    std::sync::Arc::new(own)
}

/// Merge every enabled source, the custom entries and the profile in view's own titles in `view`,
/// sorted by [`sort_key`], each carrying its play stats, its game overrides and what Art & Metadata
/// sources fill, plus the host's own [`GAME_MODE_ID`] tile. The Steam entries the Decky plugin
/// made are left out ([`SteamEntries::hidden`]). Split out so the two public views differ only in
/// how they apply the hidden set.
fn collect_games(view: &View) -> Vec<GameEntry> {
    let gate = Gate::of(view);
    let stats = game_stats();
    let overrides = Overrides::load(view);
    let fills = Fills::load(view);
    let synced = SteamEntries::load().hidden();
    // Every row of the box's passes [`source_off`]: its source's toggle and the seat rules. The
    // profile's own titles are its account's: no rule for the box's rows applies to them.
    let mut rows = load_custom();
    // Before the toggles: a source switched off and on again is not new.
    let seen = first_seen(rows.iter().chain(&own_entries(view)));
    rows.retain(|e| !source_off(e, &gate));
    let own = own_beside(view, &rows);
    let mut games: Vec<GameEntry> = rows
        .into_iter()
        .map(GameEntry::from)
        .chain(own)
        .filter(|g| !synced_away(&g.id, &synced))
        .collect();
    for g in &mut games {
        g.stats = stats.get(&g.id).map(|t| t.entry(None));
        g.first_seen_unix_ms = seen.get(&g.id).copied();
        g.overrides = overrides.resolve(&g.id);
        fills.apply(g);
    }
    games.extend(game_mode_entry(
        crate::vdisplay::managed_session_available(),
        view.reach.contract,
    ));
    games.sort_by_cached_key(sort_key);
    games
}

/// The library id of the host's Game Mode tile: Steam's gamepad UI in the box's own gamescope
/// session. The handshake routes its connect to gamescope (`game_mode_pref` in
/// `native/handshake.rs`).
pub(crate) const GAME_MODE_ID: &str = "host:gamemode";

/// The [`GAME_MODE_ID`] launcher, on a box that runs a gamescope session (SteamOS,
/// `gamescope-session-plus`). Not on a contract seat (`contract_seat`): it has one virtual
/// screen and no Game Mode of its own; the owner's host at the desk keeps the tile. Built here,
/// never stored, so nothing edits it; a hide of it is ignored. Clients word the title themselves.
pub(crate) fn game_mode_entry(gamescope_session: bool, contract_seat: bool) -> Option<GameEntry> {
    (gamescope_session && !contract_seat).then(|| GameEntry {
        id: GAME_MODE_ID.into(),
        store: "host".into(),
        title: "Game Mode".into(),
        art: Artwork::default(),
        role: GameRole::Launcher,
        icon: Some("steam".into()),
        launch: Some(LaunchSpec {
            kind: "steam_ui".into(),
            value: "bigpicture".into(),
            args: None,
        }),
        provider: None,
        detect: DetectSpec::default(),
        on_window: OnWindow::default(),
        stats: None,
        first_seen_unix_ms: None,
        // A launcher of the host's own: a game override would set a mode for Steam's UI.
        overrides: None,
        ids: BTreeMap::new(),
        filled: BTreeMap::new(),
        install: None,
        own: false,
        by_hand: false,
        accounts: TitleAccounts::default(),
        meta: GameMeta::default(),
    })
}

/// A reader's load: absent or malformed → the default. A bad file must cost its own contents,
/// not the library. A writer loads with [`read_json_for_write`] instead.
fn read_json_or_default<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|e| {
            tracing::warn!(file = %path.display(), error = %e, "library file malformed — ignored");
            T::default()
        }),
        Err(_) => T::default(),
    }
}

/// A writer's load: absent → the default, a file that exists but does not read or parse → an
/// error, so the save that follows never replaces what it could not read.
fn read_json_for_write<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            serde_json::from_str(&raw).map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(anyhow::anyhow!("read {}: {e}", path.display())),
    }
}

/// Owner-only ([`pf_paths::replace_secret_file`]), like hooks.json: `library.json` carries the
/// `prep`/`launch` commands the host runs.
fn save_json(path: &Path, json: &str) -> Result<()> {
    let saved = pf_paths::replace_secret_file(path, json.as_bytes());
    wrote();
    saved.with_context(|| format!("replace {}", path.display()))
}

fn wrote() {
    WRITES.fetch_add(1, std::sync::atomic::Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_range_meta_numbers_read_as_absent() {
        let m: GameMeta =
            serde_json::from_str(r#"{"release_year":2001.5,"players":300,"publisher":"A"}"#)
                .unwrap();
        assert_eq!((m.release_year, m.players), (None, None));
        assert_eq!(m.publisher.as_deref(), Some("A"));
        let m: GameMeta = serde_json::from_str(r#"{"release_year":2001,"players":4}"#).unwrap();
        assert_eq!((m.release_year, m.players), (Some(2001), Some(4)));
    }

    #[test]
    fn a_writer_load_refuses_a_file_it_cannot_parse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library-hidden.json");
        let absent: Result<BTreeMap<String, String>> = read_json_for_write(&path);
        assert!(absent.unwrap().is_empty(), "no file is the default");
        std::fs::write(&path, b"{ not json").unwrap();
        let bad: Result<BTreeMap<String, String>> = read_json_for_write(&path);
        assert!(bad.unwrap_err().to_string().starts_with("parse "));
        let lenient: BTreeMap<String, String> = read_json_or_default(&path);
        assert!(lenient.is_empty(), "a reader still falls back");
        assert_eq!(std::fs::read(&path).unwrap(), b"{ not json");
        std::fs::write(&path, br#"{"a":"b"}"#).unwrap();
        let ok: BTreeMap<String, String> = read_json_for_write(&path).unwrap();
        assert_eq!(ok["a"], "b");
    }

    fn entry(id: &str, title: &str) -> GameEntry {
        GameEntry {
            id: id.into(),
            store: id.split_once(':').map_or("custom", |(s, _)| s).into(),
            title: title.into(),
            art: Artwork::default(),
            role: GameRole::default(),
            icon: None,
            launch: None,
            provider: None,
            detect: DetectSpec::default(),
            on_window: OnWindow::default(),
            stats: None,
            first_seen_unix_ms: None,
            overrides: None,
            ids: BTreeMap::new(),
            filled: BTreeMap::new(),
            install: None,
            own: false,
            by_hand: false,
            accounts: TitleAccounts::default(),
            meta: GameMeta::default(),
        }
    }

    #[test]
    fn host_order_reads_kana_by_sound_and_width_variants_as_their_normal_form() {
        let mut games: Vec<GameEntry> = [
            "モンスターハンター",
            "ｾﾞﾙﾀﾞ無双",
            "ぷよぷよテトリス",
            "Ｆｉｎａｌ",
            "The Witcher",
            "ゼルダの伝説",
            "final",
            "原神",
            "あつまれ どうぶつの森",
        ]
        .iter()
        .enumerate()
        .map(|(i, t)| entry(&format!("custom:{i}"), t))
        .collect();
        games.sort_by_cached_key(sort_key);
        let titles: Vec<&str> = games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Ｆｉｎａｌ",
                "final",
                "The Witcher",
                "あつまれ どうぶつの森",
                "ゼルダの伝説",
                "ｾﾞﾙﾀﾞ無双",
                "ぷよぷよテトリス",
                "モンスターハンター",
                "原神",
            ]
        );
    }

    /// Pin the operator-view wire: a normal entry plus one extra key, omitted when visible.
    #[test]
    fn operator_entry_flattens_and_omits_hidden_when_false() {
        let visible = OperatorGameEntry {
            entry: entry("steam:70", "Half-Life"),
            hidden: false,
            profile: None,
            age_limit: None,
            by_account: None,
            accounts: Vec::new(),
        };
        let v = serde_json::to_value(&visible).expect("serializes");
        assert_eq!(v["id"], "steam:70", "the entry's fields stay at top level");
        assert_eq!(v["title"], "Half-Life");
        assert!(
            v.get("hidden").is_none(),
            "a visible entry must not carry the key at all: {v}"
        );

        let hidden = OperatorGameEntry {
            entry: entry("steam:70", "Half-Life"),
            hidden: true,
            profile: None,
            age_limit: None,
            by_account: None,
            accounts: Vec::new(),
        };
        let v = serde_json::to_value(&hidden).expect("serializes");
        assert_eq!(v["hidden"], true);
        assert_eq!(v["id"], "steam:70", "flatten still applies when hidden");
    }

    /// The Game Mode tile is a Steam Big Picture launcher, on a box with a gamescope session
    /// and a host that is no contract seat.
    #[test]
    fn the_game_mode_tile_needs_a_gamescope_session_and_no_contract_seat() {
        assert!(game_mode_entry(false, false).is_none());
        assert!(game_mode_entry(true, true).is_none());
        let g = game_mode_entry(true, false).expect("offered");
        assert_eq!((g.id.as_str(), g.role), (GAME_MODE_ID, GameRole::Launcher));
        let l = g.launch.expect("it launches");
        assert_eq!(
            (l.kind.as_str(), l.value.as_str()),
            ("steam_ui", "bigpicture")
        );
    }

    /// Both views share `collect_games`; they must agree on which ids exist and
    /// differ only in visibility.
    #[test]
    fn hidden_filter_is_the_only_difference_between_the_two_views() {
        let games = vec![
            entry("steam:70", "Half-Life"),
            entry("lutris:4", "Syndicate"),
            entry("custom:abc", "Chrono Trigger"),
        ];
        let hidden: HashSet<String> = ["lutris:4".to_string()].into_iter().collect();

        let operator: Vec<OperatorGameEntry> = games
            .iter()
            .cloned()
            .map(|entry| OperatorGameEntry {
                hidden: hidden.contains(&entry.id),
                entry,
                profile: None,
                age_limit: None,
                by_account: None,
                accounts: Vec::new(),
            })
            .collect();
        let played: Vec<GameEntry> = games
            .into_iter()
            .filter(|g| !hidden.contains(&g.id))
            .collect();

        assert_eq!(operator.len(), 3, "the operator sees every title");
        assert_eq!(played.len(), 2, "a player does not see the hidden one");
        assert!(
            !played.iter().any(|g| g.id == "lutris:4"),
            "the hidden id must be absent, not merely flagged"
        );
        assert_eq!(
            operator.iter().filter(|r| r.hidden).count(),
            1,
            "exactly the hidden one is flagged"
        );
    }
}
