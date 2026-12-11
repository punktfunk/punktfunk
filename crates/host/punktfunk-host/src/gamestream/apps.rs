//! GameStream app catalog: `/applist` entries and `/launch?appid=N` recipes.
//! Each entry names the compositor backend and, for gamescope, the nested command.
//! Loaded from `apps.json` under the host config dir; otherwise Desktop plus
//! gamescope defaults.
//!
//! ```json
//! [ {"id":1,"title":"Desktop","icon":"monitor"},
//!   {"id":2,"title":"Steam","icon":"steam","compositor":"gamescope","cmd":"steam -gamepadui"} ]
//! ```

use serde_json::Value;

#[derive(Clone, Debug)]
pub struct AppEntry {
    pub id: u32,
    pub title: String,
    /// `None` = auto-detect the session compositor.
    pub compositor: Option<crate::vdisplay::Compositor>,
    /// Nested command; gamescope entries only.
    pub cmd: Option<String>,
    /// Store-qualified id (`steam:570`). When set, launch resolves this against the
    /// host library instead of running [`cmd`](Self::cmd).
    pub library_id: Option<String>,
    /// Mark token ([`crate::library::GameEntry::icon`]). Picks the `/appasset` tile when there is no cover.
    pub icon: Option<String>,
    /// Sunshine `prep-cmd` parity: `do` before launch, `undo` reverse at stream end
    /// ([`crate::hooks::run_prep`]).
    pub prep: Vec<crate::hooks::PrepCmd>,
}

impl AppEntry {
    /// Whether a launch runs a command, the bit the game-session policy routes on. Decides as
    /// `stream::resolve_gs_app` does; a library id costs a library scan.
    pub fn launches(&self) -> bool {
        match self.library_id.as_deref() {
            Some(id) => crate::library::launch_is_resolvable(id),
            None => self.cmd.as_deref().is_some_and(|c| !c.trim().is_empty()),
        }
    }
}

/// [`crate::gamestream::launch_hdr_capable`] for each of `apps`, one route resolution per
/// distinct compositor pin and launch bit. The catalog lists a library id only with a recipe,
/// so it counts as launching unscanned; the RTSP honor rechecks it.
pub(super) fn hdr_by_entry<'a>(
    apps: &'a [AppEntry],
    encoder: &'a crate::encode::Resolved,
) -> impl Iterator<Item = bool> + 'a {
    let mut seen: Vec<((Option<crate::vdisplay::Compositor>, bool), bool)> = Vec::new();
    apps.iter().map(move |a| {
        let key = (a.compositor, a.library_id.is_some() || a.launches());
        if let Some(&(_, hdr)) = seen.iter().find(|(k, _)| *k == key) {
            return hdr;
        }
        let hdr = crate::gamestream::launch_hdr_capable(key.0, key.1, encoder);
        seen.push((key, hdr));
        hdr
    })
}

fn config_path() -> Option<std::path::PathBuf> {
    Some(pf_paths::config_dir().join("apps.json"))
}

fn parse_compositor(s: &str) -> Option<crate::vdisplay::Compositor> {
    use crate::vdisplay::Compositor::*;
    match s.to_ascii_lowercase().as_str() {
        "kwin" | "kde" => Some(Kwin),
        "mutter" | "gnome" => Some(Mutter),
        "gamescope" => Some(Gamescope),
        "hyprland" => Some(Hyprland),
        "niri" | "biri" => Some(Niri),
        "umbriel" => Some(Umbriel),
        "mango" | "mangowm" | "mangowc" => Some(Mango),
        "wlroots" | "sway" | "river" => Some(Wlroots),
        _ => None,
    }
}

pub fn catalog() -> Vec<AppEntry> {
    let mut apps = base_catalog();
    append_library(&mut apps);
    apps
}

fn base_catalog() -> Vec<AppEntry> {
    if let Some(path) = config_path() {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Array(items)) => {
                    let apps: Vec<AppEntry> = items
                        .iter()
                        .filter_map(|it| {
                            Some(AppEntry {
                                id: it.get("id")?.as_u64()? as u32,
                                title: it.get("title")?.as_str()?.to_string(),
                                compositor: it
                                    .get("compositor")
                                    .and_then(|c| c.as_str())
                                    .and_then(parse_compositor),
                                cmd: it.get("cmd").and_then(|c| c.as_str()).map(String::from),
                                library_id: None,
                                icon: it.get("icon").and_then(|c| c.as_str()).map(String::from),
                                // Malformed `"prep"` is ignored; the entry still launches unprepped.
                                prep: it
                                    .get("prep")
                                    .and_then(|p| serde_json::from_value(p.clone()).ok())
                                    .unwrap_or_default(),
                            })
                        })
                        .collect();
                    if !apps.is_empty() {
                        return apps;
                    }
                    tracing::warn!(path = %path.display(), "apps.json parsed to zero entries — using defaults");
                }
                _ => {
                    tracing::warn!(path = %path.display(), "apps.json malformed — using defaults")
                }
            }
        }
    }
    let mut apps = vec![AppEntry {
        id: 1,
        title: "Desktop".into(),
        compositor: None,
        cmd: None,
        library_id: None,
        icon: Some("monitor".into()),
        prep: Vec::new(),
    }];
    if which("gamescope") {
        if which("steam") {
            apps.push(AppEntry {
                id: 2,
                title: "Steam".into(),
                compositor: Some(crate::vdisplay::Compositor::Gamescope),
                cmd: Some("steam -gamepadui".into()),
                library_id: None,
                icon: Some("steam".into()),
                prep: Vec::new(),
            });
        }
        if which("vkcube") {
            apps.push(AppEntry {
                id: 3,
                title: "vkcube (test)".into(),
                compositor: Some(crate::vdisplay::Compositor::Gamescope),
                // gamescope unsets `WAYLAND_DISPLAY`, so vkcube's Wayland-first pick opens the
                // desktop's `wayland-0`. A name with no socket leaves it on Xwayland, which
                // also suits a vkcube too old for `--wsi`.
                cmd: Some("WAYLAND_DISPLAY=none vkcube".into()),
                library_id: None,
                icon: None,
                prep: Vec::new(),
            });
        }
    }
    apps
}

/// High half of positive i32. Library GameStream ids live here so they never
/// collide with the small Desktop / apps.json ids.
const LIBRARY_ID_BASE: u32 = 0x4000_0000;

/// Layer [`crate::library::all_games`] onto `apps`, each title that [`streams_as_app`].
/// Moonlight caches appids, so each title's `<ID>` is a stable hash of its library id, then
/// linear-probed off any id already in `apps`.
fn append_library(apps: &mut Vec<AppEntry>) {
    let mut used: std::collections::HashSet<u32> = apps.iter().map(|a| a.id).collect();
    for g in crate::library::all_games() {
        if !streams_as_app(&g) {
            continue;
        }
        let mut id = stable_app_id(&g.id);
        // Probe within the library range. Order is `all_games()`, so a collision
        // keeps the same id across runs.
        while !used.insert(id) {
            id = LIBRARY_ID_BASE | (id.wrapping_add(1) & 0x3FFF_FFFF);
        }
        apps.push(AppEntry {
            id,
            title: g.title,
            compositor: None, // Windows ignores compositor
            cmd: None,
            library_id: Some(g.id),
            icon: g.icon,
            prep: Vec::new(),
        });
    }
}

/// A library title is a Moonlight app when it launches, except the host's Game Mode tile:
/// app 2, "Steam", is that already.
fn streams_as_app(g: &crate::library::GameEntry) -> bool {
    g.launch.is_some() && g.id != crate::library::GAME_MODE_ID
}

/// FNV-1a-32 of `library_id`, folded into [`LIBRARY_ID_BASE`]. Moonlight caches
/// the result, so the hash must stay byte-stable.
fn stable_app_id(library_id: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in library_id.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    LIBRARY_ID_BASE | (h & 0x3FFF_FFFF)
}

/// The entry `id` names in the catalog as it is now: `/launch` and RTSP must not open a title
/// hidden or removed since the last `/applist`.
pub fn by_id(id: u32) -> Option<AppEntry> {
    catalog().into_iter().find(|a| a.id == id)
}

/// [`catalog`], built at most once per [`CATALOG_TTL`], for `/applist` and `/appasset`.
/// Moonlight asks `/appasset` once per title, and each build reads `apps.json` and walks the
/// whole library.
fn recent_catalog() -> std::sync::Arc<Vec<AppEntry>> {
    type Built = std::sync::Mutex<Option<(std::time::Instant, std::sync::Arc<Vec<AppEntry>>)>>;
    static LAST: Built = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, apps)) = last.as_ref().filter(|(at, _)| at.elapsed() < CATALOG_TTL) {
        return apps.clone();
    }
    let apps = std::sync::Arc::new(catalog());
    *last = Some((std::time::Instant::now(), apps.clone()));
    apps
}

/// 5 s: one build per run of cover requests. A library edit reaches `/applist` within that.
const CATALOG_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Cover for `appid`, else the baked tile for its mark. Blocking (disk + network) — call
/// off the async runtime.
pub fn appasset_bytes(appid: u32) -> Option<(Vec<u8>, String)> {
    let app = recent_catalog().iter().find(|a| a.id == appid).cloned()?;
    app.library_id
        .as_deref()
        .and_then(crate::library::fetch_box_art)
        .or_else(|| Some((tile_png(app.icon.as_deref()?)?.to_vec(), "image/png".into())))
}

/// The console's coverless poster for `icon`, baked to PNG by `scripts/gen-launcher-icons.sh`:
/// GameStream clients decode raster only. `None` keeps Moonlight's titled placeholder.
fn tile_png(icon: &str) -> Option<&'static [u8]> {
    Some(match icon {
        "monitor" => include_bytes!("../../assets/gamestream/monitor.png").as_slice(),
        "steam" => include_bytes!("../../assets/gamestream/steam.png").as_slice(),
        "lutris" => include_bytes!("../../assets/gamestream/lutris.png").as_slice(),
        "heroic" => include_bytes!("../../assets/gamestream/heroic.png").as_slice(),
        "playnite" => include_bytes!("../../assets/gamestream/playnite.png").as_slice(),
        "epic" => include_bytes!("../../assets/gamestream/epic.png").as_slice(),
        "gog" => include_bytes!("../../assets/gamestream/gog.png").as_slice(),
        "xbox" => include_bytes!("../../assets/gamestream/xbox.png").as_slice(),
        "hydra" => include_bytes!("../../assets/gamestream/hydra.png").as_slice(),
        "ubisoft" => include_bytes!("../../assets/gamestream/ubisoft.png").as_slice(),
        _ => return None,
    })
}

/// GameStream `/applist` XML. Compact — no whitespace between elements.
/// Moonlight-Android `getAppListByReader` calls `appList.getLast()` on every
/// text node before the first `<App>`; a pretty-print newline then throws
/// `NoSuchElementException`. `IsHdrSupported` is each entry's own route ([`hdr_by_entry`]).
pub fn applist_xml() -> String {
    let apps = recent_catalog();
    let encoder = crate::encode::resolve();
    let mut xml =
        String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\">");
    for (app, hdr) in apps.iter().zip(hdr_by_entry(&apps, &encoder)) {
        xml.push_str(&format!(
            "<App><IsHdrSupported>{}</IsHdrSupported><AppTitle>{}</AppTitle><ID>{}</ID></App>",
            u8::from(hdr),
            xml_escape(&app.title),
            app.id
        ));
    }
    xml.push_str("</root>");
    xml
}

pub(super) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn which(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(bin).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every spelling an `apps.json` entry's `compositor` answers for. The pin reader takes the
    /// full alias set; a spelling this reader refuses and that one takes is marked.
    #[test]
    fn an_apps_json_entry_answers_every_spelling_as_it_does_today() {
        use crate::vdisplay::Compositor::*;
        let rows: &[(&str, Option<crate::vdisplay::Compositor>)] = &[
            ("kwin", Some(Kwin)),
            ("kde", Some(Kwin)),
            // accident: one alias set is decided (the union), until then this reader refuses it
            ("plasma", None),
            ("mutter", Some(Mutter)),
            ("gnome", Some(Mutter)),
            ("wlroots", Some(Wlroots)),
            ("sway", Some(Wlroots)),
            // accident: one alias set is decided (the union), until then this reader refuses it
            ("wlr", None),
            ("river", Some(Wlroots)),
            ("hyprland", Some(Hyprland)),
            // accident: one alias set is decided (the union), until then this reader refuses it
            ("hypr", None),
            ("niri", Some(Niri)),
            ("biri", Some(Niri)),
            ("umbriel", Some(Umbriel)),
            ("mango", Some(Mango)),
            ("mangowm", Some(Mango)),
            ("mangowc", Some(Mango)),
            ("gamescope", Some(Gamescope)),
            // wanted: an entry with no compositor auto-detects; these four are wire values
            ("auto", None),
            ("detect", None),
            ("default", None),
            ("windows", None),
            ("KWin", Some(Kwin)),
            // accident: the pin readers trim a spelling and this one does not
            (" kwin ", None),
            ("nope", None),
        ];
        for (spelling, want) in rows {
            assert_eq!(parse_compositor(spelling), *want, "{spelling:?}");
        }
    }

    #[test]
    fn default_catalog_has_desktop() {
        let apps = catalog();
        assert!(apps.iter().any(|a| a.id == 1 && a.title == "Desktop"));
    }

    #[test]
    fn stable_app_id_is_deterministic_and_in_library_range() {
        let a = stable_app_id("steam:570");
        let b = stable_app_id("steam:570");
        let c = stable_app_id("steam:271590");
        assert_eq!(a, b);
        assert_ne!(a, c);
        for id in [a, c] {
            assert!(id >= LIBRARY_ID_BASE, "id {id:#x} below library base");
            assert!(id <= 0x7FFF_FFFF, "id {id:#x} not a positive i32");
            assert_ne!(id, 1, "must not collide with Desktop");
        }
    }

    /// GameStream id is the library-id bytes. A claimed plugin keeps the scanner
    /// id iff those bytes match; an unclaimed `custom:` id would not.
    #[test]
    fn a_claimed_plugin_entry_keeps_the_scanners_gamestream_id() {
        assert_eq!(stable_app_id("steam:440"), stable_app_id("steam:440"));
        assert_ne!(stable_app_id("steam:440"), stable_app_id("custom:9f2c1a"));
    }

    #[test]
    fn append_library_dedups_against_base_ids() {
        let mut apps = vec![AppEntry {
            id: stable_app_id("steam:570"),
            title: "Pinned".into(),
            compositor: None,
            cmd: None,
            library_id: None,
            icon: None,
            prep: Vec::new(),
        }];
        append_library(&mut apps);
        let ids: Vec<u32> = apps.iter().map(|a| a.id).collect();
        let mut uniq = ids.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(ids.len(), uniq.len(), "duplicate GameStream ids in catalog");
    }

    /// The host's Game Mode tile stays off `/applist`; a title that launches does not.
    #[test]
    fn the_game_mode_tile_is_no_moonlight_app() {
        let tile = crate::library::game_mode_entry(true, false).expect("offered");
        assert!(!streams_as_app(&tile));
        let game = crate::library::GameEntry {
            id: "steam:570".into(),
            ..tile
        };
        assert!(streams_as_app(&game));
    }

    /// 600x800: Moonlight titles 628x888 and 200x266 art as its own placeholder.
    #[test]
    fn every_mark_tile_is_a_600x800_png() {
        for icon in [
            "monitor", "steam", "lutris", "heroic", "playnite", "epic", "gog", "xbox", "hydra",
            "ubisoft",
        ] {
            let png = tile_png(icon).unwrap_or_else(|| panic!("no tile for {icon}"));
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "{icon} is not a PNG");
            let dim = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((dim(16), dim(20)), (600, 800), "{icon} tile size");
        }
        assert!(tile_png("gamepad-2").is_none());
    }

    #[test]
    fn desktop_appasset_is_the_monitor_tile() {
        let (bytes, ctype) = appasset_bytes(1).expect("desktop has a tile");
        assert_eq!(ctype, "image/png");
        assert_eq!(bytes, tile_png("monitor").unwrap());
    }

    #[test]
    fn applist_xml_is_wellformed_ish() {
        let xml = applist_xml();
        assert!(xml.contains("<AppTitle>Desktop</AppTitle>"));
        assert!(xml.starts_with("<?xml"));
        assert_eq!(xml.matches("<App>").count(), xml.matches("</App>").count());
    }

    #[test]
    fn applist_xml_has_no_interelement_whitespace() {
        let xml = applist_xml();
        assert!(
            xml.contains("status_code=\"200\"><App>"),
            "no whitespace between <root> and the first <App>: {xml}"
        );
        assert!(
            !xml.contains('\n'),
            "applist must contain no newlines: {xml}"
        );
        assert!(
            !xml.contains("> <"),
            "applist must contain no inter-element spaces: {xml}"
        );
    }
}
