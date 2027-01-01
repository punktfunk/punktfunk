//! A profile's own layer of the library: the titles it hides, the sources it turns off, its game
//! overrides, art picks and session settings, in `library-profiles/<profile id>/` under the
//! library dir, each in the shape of the box's file. Nothing in it runs.
//!
//! A [`View`] is whose library a call reads or writes: the box's layer alone, or a profile's on
//! top of it, with the [`Reach`] of the host that profile plays on. A layer adds and narrows,
//! never widens: what the box hides or turns off stays so. The owner's layer is the box's. With no
//! profile in view every loader reads the box's files alone; a contract seat's own view is its
//! profile's. The box host writes the layers; a seat host reads its own from its library copy.
//! A seat host's own titles reach its layer as what a shelf shows of them ([`OwnTitle`]).
//! Pin: `mgmt::tests::profile_view`.

use super::*;
use std::sync::{Arc, Mutex};

/// The folder under the library dir that holds one folder per profile.
const PROFILES_DIR: &str = "library-profiles";

/// A host-minted profile id: 12 lowercase hex. Only such an id becomes a path.
pub(crate) fn is_profile_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What a host that plays the box's library lists of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Reach {
    /// It plays the box's library from a host of its own: one account's sources are the owner's.
    /// The door reads that library too, but plays nothing and lists all of it.
    pub(crate) own_host: bool,
    /// That host follows the seat contract: one virtual screen, no Game Mode of its own.
    pub(crate) contract: bool,
    /// That host is a Linux seat: it plays as its own user and runs no plugin.
    pub(crate) linux_seat: bool,
    /// That host runs on a person's own account: no program the operator wrote runs there.
    pub(crate) own_account: bool,
    /// That host is this seat's, its id as a number: it lists only the Steam shortcuts the seat
    /// service put into that seat's Steam.
    pub(crate) seat: Option<u128>,
}

impl Reach {
    /// This process's.
    pub(crate) fn here() -> Self {
        let own_host =
            pf_paths::seat::box_library_dir().is_some() && !pf_paths::seat::role().is_door();
        let seat = pf_paths::seat::seat_id().ok().flatten();
        Self {
            own_host,
            contract: pf_paths::seat::role().follows_contract(),
            linux_seat: linux_seat(),
            own_account: pf_paths::seat::own_account(),
            seat: seat.filter(|_| own_host).as_deref().and_then(seat_key),
        }
    }

    /// Seat `seat`'s host, on a person's own account when `own_account`.
    pub(crate) fn seat(own_account: bool, seat: &str) -> Self {
        Self {
            own_host: true,
            contract: true,
            linux_seat: cfg!(target_os = "linux"),
            own_account,
            seat: seat_key(seat),
        }
    }
}

/// A seat id, 32 lowercase hex, as the number [`Reach::seat`] keeps.
fn seat_key(id: &str) -> Option<u128> {
    let hex = id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    hex.then(|| u128::from_str_radix(id, 16).ok()).flatten()
}

/// Whose library a call reads or writes.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct View {
    /// The profile whose layer sits on the box's; a checked id. `None`: the box's alone.
    layer: Option<String>,
    pub(crate) reach: Reach,
}

impl View {
    /// No profile named: this host's own. A contract seat's is its profile's.
    pub fn here() -> Self {
        Self {
            layer: seat_profile(),
            reach: Reach::here(),
        }
    }

    /// Profile `id` on a host that plays as `reach`. `owner`: the box's own session, whose layer
    /// is the box's.
    pub(crate) fn of(id: &str, owner: bool, reach: Reach) -> Self {
        Self {
            layer: (!owner && is_profile_id(id)).then(|| id.to_string()),
            reach,
        }
    }

    /// A session's on this host, as its profile resolved.
    pub(crate) fn session(profile: &crate::profiles::Resolved) -> Self {
        Self::of(&profile.id, profile.owner, Reach::here())
    }

    /// The view of each profile that has a layer, on the host that writes the library, as a seat
    /// plays it: only a seat has own titles. It names no seat, so every Steam shortcut of the box's
    /// is listed, and an own title that starts one is left out, as in that seat's own view.
    pub(crate) fn layers() -> Vec<Self> {
        let dir = pf_paths::seat::library_dir().join(PROFILES_DIR);
        let names = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let ids = names.filter_map(|e| e.file_name().into_string().ok());
        ids.filter(|id| is_profile_id(id))
            .map(|id| Self::of(&id, false, Reach::seat(true, "")))
            .collect()
    }

    pub(crate) fn layer(&self) -> Option<&str> {
        self.layer.as_deref()
    }

    /// The profile's layer; `None` with no profile in view.
    pub(crate) fn own_dir(&self) -> Option<PathBuf> {
        let id = self.layer.as_ref()?;
        Some(pf_paths::seat::library_dir().join(PROFILES_DIR).join(id))
    }

    /// `name` in the profile's layer; `None` with no profile in view.
    pub(crate) fn own_file(&self, name: &str) -> Option<PathBuf> {
        self.own_dir().map(|dir| dir.join(name))
    }

    /// `name` in this view's own layer, or in the box's library dir.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.own_file(name)
            .unwrap_or_else(|| pf_paths::seat::library_dir().join(name))
    }

    /// The box's own view of the files, for the layer under this one.
    pub(crate) fn base(&self) -> Self {
        Self {
            layer: None,
            reach: self.reach,
        }
    }
}

/// A contract seat's own profile: the one the box's `profiles.json` in its trust dir names for
/// its seat, as [`crate::profiles::Profiles::load_box`] reads it. `None` on any other host.
fn seat_profile() -> Option<String> {
    if !pf_paths::seat::role().follows_contract() {
        return None;
    }
    let path = pf_paths::seat::trust_dir()?.join("profiles.json");
    let seat = pf_paths::seat::seat_id().ok().flatten()?;
    type Kept = Mutex<Option<(PathBuf, Arc<crate::profiles::Profiles>)>>;
    static KEPT: Kept = Mutex::new(None);
    let profiles = {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        match kept.as_ref() {
            Some((p, profiles)) if *p == path => profiles.clone(),
            _ => {
                let profiles = Arc::new(crate::profiles::Profiles::load_box(
                    path.clone(),
                    Some(seat),
                ));
                *kept = Some((path, profiles.clone()));
                profiles
            }
        }
    };
    let id = profiles.pick(None, None).ok()?.id;
    is_profile_id(&id).then_some(id)
}

/// The values on a row that the profile in view (`as`) set itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProfileValues {
    /// `overrides` is the profile's: its entry for the game, or for the game's source.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub overrides: bool,
    /// The art slots the profile picked: `portrait`, `hero`, `logo`, `header`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub picks: Vec<String>,
}

/// The profile's own overrides and picks, read once per list.
#[derive(Default)]
pub(crate) struct OwnValues {
    overrides: Option<Overrides>,
    picks: BTreeMap<String, Artwork>,
}

impl OwnValues {
    /// Nothing with no profile in view.
    pub(crate) fn load(view: &View) -> Self {
        if view.layer().is_none() {
            return Self::default();
        }
        Self {
            overrides: Some(Overrides::load(view)),
            picks: own_picks(view),
        }
    }

    /// `None` when the profile set nothing for `id`.
    pub(crate) fn of(&self, id: &str) -> Option<ProfileValues> {
        let overrides = self
            .overrides
            .as_ref()
            .is_some_and(|o| o.own_entry(id).is_some());
        let picks: Vec<String> = self.picks.get(id).map_or_else(Vec::new, |art| {
            ArtKind::ALL
                .iter()
                .filter(|k| art_field(art, **k).is_some())
                .map(|k| k.name().to_string())
                .collect()
        });
        (overrides || !picks.is_empty()).then_some(ProfileValues { overrides, picks })
    }
}

/// A profile's own titles as its seat host published them, in its layer.
const OWN_TITLES: &str = "own-titles.json";
/// Most own titles one seat publishes: an answer that lists more is refused, not cut short.
const OWN_TITLES_MAX: usize = 500;
/// The largest answer: the management API's own request body limit.
const OWN_TITLES_BYTES: usize = 2 * 1024 * 1024;
/// Longest title kept, as for an Art & Metadata source's short text.
const OWN_TEXT_MAX: usize = 256;

/// One of a profile's own titles as its seat host publishes it to the box: what a shelf shows,
/// never what starts it. A field added to [`CustomEntry`] stays on the seat until it is added
/// here; one added to [`GameMeta`] leaves it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
pub struct OwnTitle {
    /// `own:` and 12 lowercase hex, minted by the seat host.
    #[schema(example = "own:3f9a0c1b2d4e")]
    pub id: String,
    pub title: String,
    /// An `http(s)` URL, or for a cover on the seat's disk the seat's own art path: the box asks
    /// the seat's host for that one.
    #[serde(default)]
    pub art: Artwork,
    /// A hash of the plugin that found the title and how it starts. The box leaves the title out
    /// beside one of its own with the same hash. Absent for a title added by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// Its ids in the stores (`steam`, `gog`, `epic`), by which an Art & Metadata source on the box
    /// finds the game.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ids: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "GameRole::is_game")]
    pub role: GameRole,
    #[serde(flatten)]
    pub meta: GameMeta,
}

impl OwnTitle {
    /// `e` as the box may see it: no path on the seat's disk, only the seat's art path for it.
    pub(crate) fn of(e: &CustomEntry) -> Self {
        let mut art = Artwork::default();
        for kind in ArtKind::ALL {
            *art_slot(&mut art, kind) = art_field(&e.art, kind).and_then(|u| {
                if valid_remote_url(&u) {
                    return Some(u);
                }
                let held = is_local_art_path(&u) || u.starts_with("data:");
                held.then(|| seat_art_path(&e.id, kind, &art_version(&u)))
            });
        }
        Self {
            id: e.id.clone(),
            title: e.title.clone(),
            art,
            start: start_key(e),
            ids: store_ids(e),
            role: e.role,
            meta: e.meta.clone(),
        }
    }
}

/// `e`'s store ids. On the box a Steam game's library id names its app; an own id doesn't, so
/// the app joins them. A Steam shortcut's launch number is longer than an app's and is no store id.
fn store_ids(e: &CustomEntry) -> BTreeMap<String, String> {
    let mut ids = e.ids.clone();
    let launch = e.launch.as_ref().filter(|l| l.kind == "steam_appid");
    if let Some(app) = launch.filter(|l| l.value.len() <= 10) {
        ids.entry("steam".into())
            .or_insert_with(|| app.value.clone());
    }
    ids
}

impl From<OwnTitle> for CustomEntry {
    /// A published title as the box lists it: with no launch, nothing starts it there.
    fn from(t: OwnTitle) -> Self {
        CustomEntry {
            id: t.id,
            title: t.title,
            art: t.art,
            launch: None,
            prep: Vec::new(),
            provider: None,
            external_id: None,
            store: None,
            role: t.role,
            icon: None,
            detect: DetectHint::default(),
            on_window: OnWindow::default(),
            audio: None,
            ids: t.ids,
            install: None,
            person: false,
            accounts: TitleAccounts::default(),
            meta: t.meta,
        }
    }
}

/// Where the seat's host serves slot `kind` of its own title `id`, at the cover's `version`.
fn seat_art_path(id: &str, kind: ArtKind, version: &str) -> String {
    format!("/api/v1/library/art/{id}/{}?v={version}", kind.name())
}

/// The version in `v` when it is the seat's art path for slot `kind` of own title `id`.
pub(crate) fn seat_art_version<'a>(id: &str, kind: ArtKind, v: &'a str) -> Option<&'a str> {
    let version = v
        .strip_prefix("/api/v1/library/art/")?
        .strip_prefix(id)?
        .strip_prefix('/')?
        .strip_prefix(kind.name())?
        .strip_prefix("?v=")?;
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    (version.len() == 16 && version.bytes().all(hex)).then_some(version)
}

/// `own-titles.json`.
#[derive(Default, Serialize, Deserialize)]
struct OwnTitles {
    #[serde(default)]
    titles: Vec<OwnTitle>,
}

/// The titles `view`'s profile's seat published; none with no profile in view.
pub(crate) fn own_titles(view: &View) -> Vec<OwnTitle> {
    let Some(path) = view.own_file(OWN_TITLES) else {
        return Vec::new();
    };
    let mut titles = read_json_or_default::<OwnTitles>(&path).titles;
    titles.retain(|t| is_own_id(&t.id));
    titles
}

/// What this host's `GET /library/own` answers: each entry it keeps of its own, as the box may
/// see it. A host that keeps none answers none.
pub fn published_own_titles() -> Vec<OwnTitle> {
    if !keeps_own_titles() {
        return Vec::new();
    }
    let mut titles: Vec<OwnTitle> = own_entries(&View::here())
        .iter()
        .map(OwnTitle::of)
        .collect();
    fit_answer(&mut titles);
    titles
}

/// Leaves the descriptions, nearly all of a large answer, out of one over [`OWN_TITLES_BYTES`]:
/// the box would refuse every title in it.
fn fit_answer(titles: &mut [OwnTitle]) {
    if serde_json::to_vec(titles).is_ok_and(|json| json.len() > OWN_TITLES_BYTES) {
        for t in titles {
            t.meta.description = None;
        }
    }
}

/// A seat host's `GET /library/own` answer, `body`, as the box keeps it for `profile`, checked as
/// an Art & Metadata source's push is: a row with a bad id or title, a cover that is neither
/// `http(s)` nor the seat's art path for that slot, and bad metadata are dropped. An answer that
/// isn't a list of titles, is too large, lists more than [`OWN_TITLES_MAX`] or names an id twice
/// is refused, and logged.
pub fn checked_own_titles(
    profile: &str,
    body: &[u8],
) -> std::result::Result<Vec<OwnTitle>, String> {
    let checked = check_own_titles(body);
    if let Err(why) = &checked {
        tracing::warn!(profile, reason = %why, "seat's own titles refused: the stored ones stay");
    }
    checked
}

fn check_own_titles(body: &[u8]) -> std::result::Result<Vec<OwnTitle>, String> {
    if body.len() > OWN_TITLES_BYTES {
        return Err(format!("an answer of {} bytes", body.len()));
    }
    let rows: Vec<OwnTitle> =
        serde_json::from_slice(body).map_err(|e| format!("not a list of titles: {e}"))?;
    if rows.len() > OWN_TITLES_MAX {
        return Err(format!("{} titles", rows.len()));
    }
    let text = |s: &str| {
        !s.trim().is_empty() && s.len() <= OWN_TEXT_MAX && !s.chars().any(char::is_control)
    };
    let mut seen = HashSet::new();
    let mut kept = Vec::with_capacity(rows.len());
    for mut t in rows {
        if !seen.insert(t.id.clone()) {
            return Err(format!("{} twice", t.id));
        }
        if !is_own_id(&t.id) || !text(&t.title) {
            continue;
        }
        for kind in ArtKind::ALL {
            let kept = |u: &str| valid_remote_url(u) || seat_art_version(&t.id, kind, u).is_some();
            let slot = art_slot(&mut t.art, kind);
            if slot.as_deref().is_some_and(|u| !kept(u)) {
                *slot = None;
            }
        }
        sanitize_ids(&mut t.ids);
        sanitize_meta(&mut t.meta);
        t.meta.platform = t.meta.platform.filter(|p| text(p));
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        t.start = t.start.filter(|s| s.len() == 16 && s.bytes().all(hex));
        kept.push(t);
    }
    Ok(kept)
}

/// Stores `titles` as profile `profile`'s own, in its layer, on the host that writes the library:
/// whatever profile a row or the seat named, these are `profile`'s. No titles removes the file.
/// `true` when they changed, which emits `library.changed`.
pub fn store_own_titles(profile: &str, titles: Vec<OwnTitle>) -> Result<bool> {
    anyhow::ensure!(
        pf_paths::seat::box_library_dir().is_none(),
        "store own titles on a host that reads the box's library"
    );
    let path = View::of(profile, false, Reach::default())
        .own_file(OWN_TITLES)
        .with_context(|| format!("profile id {profile:?}"))?;
    let changed = if titles.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => {
                wrote();
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e).with_context(|| format!("remove {}", path.display())),
        }
    } else {
        let json = serde_json::to_string_pretty(&OwnTitles { titles })?;
        let same = std::fs::read_to_string(&path).is_ok_and(|old| old == json);
        if !same {
            save_json(&path, &json)?;
        }
        !same
    };
    if changed {
        crate::events::emit(crate::events::EventKind::LibraryChanged {
            source: "manual".into(),
        });
    }
    Ok(changed)
}

/// Removes profile `id`'s layer, on the host that writes the library.
pub fn forget_profile(id: &str) {
    if pf_paths::seat::box_library_dir().is_some() || !is_profile_id(id) {
        return;
    }
    let dir = pf_paths::seat::library_dir().join(PROFILES_DIR).join(id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => wrote(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "profile library layer not removed")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_minted_id_is_a_profile_id() {
        assert!(is_profile_id("a1b2c3d4e5f6"));
        for bad in [
            "",
            "A1B2C3D4E5F6",
            "a1b2c3d4e5f",
            "a1b2c3d4e5f60",
            "../../../etc",
            "a1b2c3/4e5f6",
            "a1b2c3d4e5g6",
            "operator",
            "a1b2c3d4e5f\0",
        ] {
            assert!(!is_profile_id(bad), "{bad:?}");
        }
    }

    /// The door reads the box's library and plays nothing, so it leaves no source out. The first
    /// [`pf_paths::seat::resolve`] of a process wins, so the door runs in a child of this test.
    #[test]
    fn the_door_lists_every_source_of_the_box() {
        const CHILD: &str = "PF_DOOR_REACH_CHILD";
        if std::env::var_os(CHILD).is_some() {
            pf_paths::seat::resolve(true);
            assert!(pf_paths::seat::box_library_dir().is_some());
            assert!(!crate::library::left_out("itch", Reach::here()));
            return;
        }
        let module = module_path!().split_once("::").expect("crate::module").1;
        let test = format!("{module}::the_door_lists_every_source_of_the_box");
        let library = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env(CHILD, "1")
            .env("PUNKTFUNK_LIBRARY_DIR", library.path())
            .env_remove("PUNKTFUNK_SEAT_SESSION")
            .status()
            .unwrap();
        assert!(status.success());
        assert!(crate::library::left_out("itch", Reach::seat(false, "")));
    }

    /// The owner's layer is the box's, and an id that is no minted one never names a folder.
    #[test]
    fn a_view_has_a_layer_only_for_a_minted_id_that_is_not_the_owner() {
        let reach = Reach::default();
        assert_eq!(View::of("a1b2c3d4e5f6", true, reach).layer(), None);
        assert_eq!(View::of("../../x", false, reach).layer(), None);
        assert_eq!(View::of("operator", false, reach).layer(), None);
        let p = View::of("a1b2c3d4e5f6", false, reach);
        assert_eq!(p.layer(), Some("a1b2c3d4e5f6"));
        let path = p.path("library-hidden.json");
        assert!(path.ends_with("library-profiles/a1b2c3d4e5f6/library-hidden.json"));
        assert_eq!(p.base().layer(), None);
        assert!(View::default().own_file("x").is_none());
    }

    #[test]
    fn an_own_id_is_own_and_12_lowercase_hex() {
        assert!(is_own_id("own:0123456789ab"));
        for bad in [
            "own:",
            "own:0123456789AB",
            "own:0123456789a",
            "own:0123456789abc",
            "own:../../etc/x",
            "custom:0123456789ab",
            "0123456789ab",
            "steam:570",
        ] {
            assert!(!is_own_id(bad), "{bad:?}");
        }
    }

    /// An entry with every field set leaves the seat as its id, title, store ids, role, art and
    /// display metadata: a remote URL as it is, a cover on the seat's disk as the seat's art path
    /// for it.
    #[test]
    fn an_own_title_leaves_its_recipe_on_the_seat() {
        let full = serde_json::json!({
            "id": "own:0123456789ab", "title": "Doom",
            "art": {"portrait": "/home/anna/covers/doom.png", "hero": "https://cdn.example/h.jpg",
                    "logo": "https://cdn.example/l.png", "header": "C:\\covers\\doom.jpg"},
            "launch": {"kind": "command", "value": "gzdoom -iwad doom.wad",
                       "args": [{"name": "rom", "value": "/roms/doom.wad"}]},
            "prep": [{"do": "xrandr --output X", "undo": "xrandr --auto", "elevated": true}],
            "provider": "romm", "external_id": "doom-1", "store": "romm",
            "role": "launcher", "icon": "steam",
            "detect": {"install_dir": "/games/doom", "exe": "/games/doom/gzdoom",
                       "process_name": "gzdoom", "steam_appid": 2280,
                       "env_marker": {"key": "DOOM", "value": "1"}},
            "on_window": {"workspace": "current", "focus": true, "fullscreen": true,
                          "move_to_stream_output": true},
            "audio": {"sessions": "owner"}, "ids": {"steam": "2280"},
            "install": {"state": "missing", "size_bytes": 1, "target": "/games"},
            "accounts": ["76561"], "hidden_by": ["76562"],
            "platform": "PC", "description": "Rip and tear.", "developer": "id",
            "publisher": "id", "release_year": 1993, "genres": ["FPS"], "tags": ["classic"],
            "region": "World", "players": 4, "age_ratings": ["PEGI 16", "ESRB M"],
        });
        let entry: CustomEntry = serde_json::from_value(full.clone()).unwrap();
        let stored = serde_json::to_value(&entry).unwrap();
        let keys = |v: &serde_json::Value| -> std::collections::BTreeSet<String> {
            v.as_object().unwrap().keys().cloned().collect()
        };
        assert_eq!(keys(&stored), keys(&full), "every field is set");
        let published = serde_json::to_value(OwnTitle::of(&entry)).unwrap();
        let on_seat = |kind: &str, cover: &str| {
            format!(
                "/api/v1/library/art/own:0123456789ab/{kind}?v={}",
                art_version(cover)
            )
        };
        let want = serde_json::json!({
            "id": "own:0123456789ab", "title": "Doom",
            "art": {"portrait": on_seat("portrait", "/home/anna/covers/doom.png"),
                    "hero": "https://cdn.example/h.jpg", "logo": "https://cdn.example/l.png",
                    "header": on_seat("header", "C:\\covers\\doom.jpg")},
            "start": start_key(&entry), "ids": {"steam": "2280"}, "role": "launcher",
            "platform": "PC", "description": "Rip and tear.", "developer": "id",
            "publisher": "id", "release_year": 1993, "genres": ["FPS"], "tags": ["classic"],
            "region": "World", "players": 4, "age_ratings": ["PEGI 16", "ESRB M"],
        });
        assert_eq!(published, want);
        let title: OwnTitle = serde_json::from_value(published.clone()).unwrap();
        let listed = serde_json::to_value(CustomEntry::from(title).meta).unwrap();
        assert_eq!(listed, serde_json::to_value(&entry.meta).unwrap());
        assert!(
            !published.to_string().contains("covers"),
            "no seat path leaves"
        );
    }

    /// A Steam game goes by its app, as a source on the box finds it; a shortcut has none.
    #[test]
    fn a_steam_title_names_its_app_to_the_box() {
        let ids = |launch: serde_json::Value| {
            let entry =
                serde_json::json!({"id": "own:0123456789ab", "title": "T", "launch": launch});
            OwnTitle::of(&serde_json::from_value(entry).unwrap()).ids
        };
        let steam = |v: &str| ids(serde_json::json!({"kind": "steam_appid", "value": v}));
        assert_eq!(steam("570")["steam"], "570");
        assert!(steam("9223372036888330240").is_empty());
        assert!(ids(serde_json::json!({"kind": "command", "value": "570"})).is_empty());
    }

    /// What the box keeps of a seat's answer: a garbage answer is refused whole, a bad row or
    /// value is dropped, and nothing that starts a title survives. A cover keeps the seat's art
    /// path only for its own title and slot.
    #[test]
    fn the_box_checks_a_seat_s_answer_as_a_source_s() {
        let check = |v: serde_json::Value| check_own_titles(v.to_string().as_bytes());
        let row = |id: &str| serde_json::json!({"id": id, "title": "T"});
        for garbage in [
            serde_json::json!({"titles": []}),
            serde_json::json!([{"id": "own:0123456789ab"}]),
            serde_json::json!([row("own:0123456789ab"), row("own:0123456789ab")]),
            serde_json::Value::Array(
                (0..=OWN_TITLES_MAX)
                    .map(|i| row(&format!("own:{i:012x}")))
                    .collect(),
            ),
        ] {
            assert!(check(garbage).is_err());
        }
        assert!(check_own_titles(b"\xff not json").is_err());
        let big = vec![b' '; OWN_TITLES_BYTES + 1];
        assert!(check_own_titles(&big).is_err());

        let doom_logo = "/api/v1/library/art/own:0123456789ab/logo?v=0123456789abcdef";
        let answer = serde_json::json!([
            {"id": "own:0123456789ab", "title": "Doom", "platform": "x".repeat(OWN_TEXT_MAX + 1),
             "developer": "x".repeat(OWN_TEXT_MAX + 1), "publisher": "id", "players": 4000,
             "genres": ["FPS", " "], "age_ratings": ["PEGI 16", "PEGI 99"],
             "art": {"portrait": "/home/anna/p.png", "hero": "https://cdn.example/h.jpg",
                     "logo": doom_logo,
                     "header": "/api/v1/library/art/own:00000000000c/header?v=0123456789abcdef"},
             "launch": {"kind": "command", "value": "rm -rf ~"}, "prep": [{"do": "true"}],
             "profile": "0f0f0f0f0f0f"},
            {"id": "steam:570", "title": "Dota"},
            {"id": "custom:0123456789ab", "title": "Theirs"},
            {"id": "own:00000000000a", "title": " "},
            {"id": "own:00000000000b", "title": "Bad\u{0}title"},
            {"id": "own:00000000000c", "title": "Quake", "platform": "PC",
             "art": {"portrait": "/api/v1/library/art/own:00000000000c/hero?v=0123456789abcdef",
                     "hero": "/api/v1/library/art/own:00000000000c/hero?v=0123",
                     "logo": "/api/v1/library/art/own:00000000000c/logo?v=0123456789ABCDEF",
                     "header": "/api/v1/library/art/own:00000000000c/header?v=0123456789abcdef&x"}},
        ]);
        let kept = serde_json::to_value(check(answer).unwrap()).unwrap();
        let want = serde_json::json!([
            {"id": "own:0123456789ab", "title": "Doom",
             "art": {"hero": "https://cdn.example/h.jpg", "logo": doom_logo},
             "publisher": "id", "genres": ["FPS"], "age_ratings": ["PEGI 16"]},
            {"id": "own:00000000000c", "title": "Quake", "art": {}, "platform": "PC"},
        ]);
        assert_eq!(kept, want);
        assert!(check(serde_json::json!([])).unwrap().is_empty());
    }

    /// A full list with long descriptions still reaches the box, without the descriptions.
    #[test]
    fn long_descriptions_never_cost_the_whole_list() {
        let shelf = |description: usize| -> Vec<OwnTitle> {
            let title = |i| OwnTitle {
                id: format!("own:{i:012x}"),
                title: "T".into(),
                meta: GameMeta {
                    description: Some("x".repeat(description)),
                    publisher: Some("id".into()),
                    ..GameMeta::default()
                },
                ..OwnTitle::default()
            };
            (0..OWN_TITLES_MAX).map(title).collect()
        };
        for (description, kept) in [(1000, true), (8 * 1024, false)] {
            let mut titles = shelf(description);
            fit_answer(&mut titles);
            let checked = check_own_titles(&serde_json::to_vec(&titles).unwrap()).unwrap();
            assert_eq!(checked.len(), OWN_TITLES_MAX);
            assert!(checked.iter().all(|t| t.meta.publisher.is_some()));
            assert!(checked.iter().all(|t| t.meta.description.is_some() == kept));
        }
    }
}
