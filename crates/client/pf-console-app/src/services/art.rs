//! The per-host art disk cache the console shell reads and fills: covers as small JPEGs, profile
//! pictures as they came. Both are bounded per host and dropped with the host. And the workers
//! that fetch the wide pictures and logos its pages ask for.
//!
//! On disk, under the app folder: `art-cache/<address>_<port>/<game id>` for covers and
//! `art-cache/pictures_<fingerprint>/<url>` for pictures, every character of a name but an ASCII
//! letter or digit an underscore.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use pf_client_core::library::{agent_within, GameEntry};
use pf_client_core::picture_desk::{Ask, PictureDesk, WORKERS};
use pf_console_ui::LibraryShared;

use crate::core::model::KnownHost;
use crate::services::{budget, library};

/// Per-host disk budget for covers. Well over a hundred stay resident; a miss costs one LAN
/// fetch.
const CACHE_BUDGET: u64 = 56 * 1024 * 1024;

fn cache_root() -> PathBuf {
    crate::services::paths::app_dir().join("art-cache")
}

fn cache_name(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// A host's cache directory name. Its own function because [`reconcile_host_caches`] matches
/// directory names against it rather than rebuilding paths.
fn host_key(host: &str, port: u16) -> String {
    cache_name(&format!("{host}_{port}"))
}

fn cache_dir(host: &str, port: u16) -> PathBuf {
    cache_root().join(host_key(host, port))
}

/// A host's picture directory name. By pin: an ask carries no stream port, and two systems booted
/// behind one address each have their own pictures at the same URLs.
fn picture_key(fp_hex: &str) -> String {
    cache_name(&format!("pictures_{}", fp_hex.to_ascii_lowercase()))
}

pub fn picture_dir(fp_hex: &str) -> PathBuf {
    cache_root().join(picture_key(fp_hex))
}

/// The bytes `dir` holds for the picture at `url`. Pictures stay verbatim: the host caps them at
/// 1 MiB, and [`shrink_cover`]'s JPEG would lose their transparency.
pub fn cached_picture(dir: &Path, url: &str) -> Option<Vec<u8>> {
    std::fs::read(dir.join(cache_name(url)))
        .ok()
        .filter(|b| !b.is_empty())
}

pub fn store_picture(dir: &Path, url: &str, bytes: &[u8]) {
    let _ = std::fs::create_dir_all(dir);
    write_cover(&dir.join(cache_name(url)), bytes);
}

/// Drops every cache directory no saved host owns ([`keep_set`]), and bounds the rest
/// (best-effort).
///
/// The one expression of "a host's art outlives the host exactly as long as the host does".
/// Stated against the whole host list rather than against a single removal, so every way a host
/// can leave is covered by construction — forgetting one, editing its address (a remove plus an
/// upsert), a reset or torn `settings.json`, a migration — rather than each needing its own call
/// at its own site. [`prune_cache`] bounds a host's directory; nothing else bounds their number.
/// Pruning here is what bounds a directory no screen opens, a picture directory included: a
/// replaced picture leaves its old URL's file.
///
/// The filesystem work runs on its own thread: the caller is the menu's bring-up or a keypress
/// (`service::Service`), and unlinking a stale host's quota is up to ~190 files.
pub fn reconcile_host_caches(known: &[KnownHost]) {
    let keep = keep_set(known);
    std::thread::Builder::new()
        .name("pf-art-gc".into())
        .spawn(move || sweep(&cache_root(), &keep))
        .ok();
}

/// The directory names a saved host's art lives under: its covers at its address, at every
/// address the player gave it and at every address it left (it moves between them with the
/// network it is reached on), and its pictures by its fingerprint.
fn keep_set(known: &[KnownHost]) -> HashSet<String> {
    known
        .iter()
        .flat_map(|h| {
            let given = h.added_addrs.iter().map(|a| host_key(&a.addr, a.port));
            let left = h.prev_addrs.iter().map(|a| host_key(a, h.port));
            let pictures = std::iter::once(picture_key(&h.fp_hex));
            std::iter::once(host_key(&h.addr, h.port))
                .chain(given)
                .chain(left)
                .chain(pictures)
        })
        .collect()
}

/// Under `root`, bounds each directory `keep` names and drops every other entry.
fn sweep(root: &Path, keep: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        if path
            .file_name()
            .is_some_and(|n| keep.contains(n.to_string_lossy().as_ref()))
        {
            prune_cache(&path);
            continue;
        }
        tracing::info!("art: dropping orphaned cache {}", path.display());
        // A stray file rather than a directory is orphaned just the same.
        if std::fs::remove_dir_all(&path).is_err() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The size a cached cover is kept at. No client draws one larger than a library tile, which is
/// a few hundred pixels wide on a 1080p panel even zoomed; everything above this is decode time
/// nobody sees, paid on every visit.
const COVER_MAX_W: u32 = 480;
const COVER_MAX_H: u32 = 720;
/// Re-encode quality. A cover is photographic and is seen from a couch.
const COVER_QUALITY: u8 = 85;
/// The largest cover decoded at all: a Steam hero is 3840 wide. Body size is no bound, since a
/// 10 MB PNG can expand past a TV's whole memory budget.
const DECODE_MAX_SIDE: u32 = 4096;
const DECODE_MAX_ALLOC: u64 = 96 << 20;

/// What [`shrink_cover`] makes of a cover's bytes.
enum Shrink {
    /// Already within the cap in both axes AND already JPEG — nothing to gain, and re-encoding
    /// would only lose a generation.
    Keep,
    /// Re-encoded small, as JPEG.
    Shrunk(Vec<u8>),
    /// Not an image this build decodes (`image`'s JPEG and PNG): nothing worth caching.
    Undecodable,
}

/// A cover re-encoded small, as JPEG; one past [`DECODE_MAX_SIDE`] or [`DECODE_MAX_ALLOC`] is
/// not decoded at all.
///
/// Only task that actually removes work: a full-size PNG costs ~99 ms to decode here,
/// re-decoded on every library visit. Sixty of them = six seconds, three-core CPU.
/// Re-encoded once at draw size, the same cover decodes in a fraction — and as JPEG,
/// the shell's scaled-decode path takes it (PNG never allowed).
fn shrink_cover(bytes: &[u8]) -> Shrink {
    let small = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .filter(|r| r.format() == Some(image::ImageFormat::Jpeg))
        .and_then(|r| r.into_dimensions().ok())
        .is_some_and(|(w, h)| w <= COVER_MAX_W && h <= COVER_MAX_H);
    if small {
        return Shrink::Keep;
    }
    let Ok(mut reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
    else {
        return Shrink::Undecodable;
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(DECODE_MAX_SIDE);
    limits.max_image_height = Some(DECODE_MAX_SIDE);
    limits.max_alloc = Some(DECODE_MAX_ALLOC);
    reader.limits(limits);
    let Ok(img) = reader.decode() else {
        return Shrink::Undecodable;
    };
    let img = if img.width() > COVER_MAX_W || img.height() > COVER_MAX_H {
        img.resize(
            COVER_MAX_W,
            COVER_MAX_H,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
        std::io::Cursor::new(&mut out),
        COVER_QUALITY,
    );
    // `into_rgb8`, not `to_rgb8`: `img` is owned and dead after this, so the buffer moves
    // instead of being copied.
    match img.into_rgb8().write_with_encoder(encoder) {
        Ok(()) => Shrink::Shrunk(out),
        // It decoded; only the re-encode failed. The original is still a picture.
        Err(_) => Shrink::Keep,
    }
}

/// Per-host cover cache accounting; scans on `new()` and when the budget is exceeded.
pub struct CoverCache {
    dir: PathBuf,
    total: u64,
}

impl CoverCache {
    pub fn new(host: &str, port: u16) -> Self {
        let dir = cache_dir(host, port);
        let _ = std::fs::create_dir_all(&dir);
        let total = prune_cache(&dir);
        Self { dir, total }
    }

    /// This host's cached ENCODED cover bytes for `game_id`, if the cache holds them.
    pub fn cached(&mut self, game_id: &str) -> Option<Vec<u8>> {
        let path = self.dir.join(cache_name(game_id));
        let bytes = std::fs::read(&path).ok().filter(|b| !b.is_empty())?;
        match shrink_cover(&bytes) {
            Shrink::Keep => Some(bytes),
            // An entry written by a build that cached full-size covers costs ~99 ms to decode,
            // every visit, forever. Shrink it the first time it is read and this visit is the last.
            Shrink::Shrunk(shrunk) => {
                self.put(&path, &shrunk);
                Some(shrunk)
            }
            // Kept by a build that cached whatever came back. Served, it would be a miss that never
            // refetches; dropped, the next fetch can replace it.
            Shrink::Undecodable => {
                if std::fs::remove_file(&path).is_ok() {
                    self.total = self.total.saturating_sub(bytes.len() as u64);
                }
                None
            }
        }
    }

    /// Caches a fetched cover and returns the bytes to hand the shell: the normalised ones the
    /// cache now holds, so a first visit decodes the same small JPEG every later visit does.
    /// `None` for bytes this build cannot decode — nothing to cache, and nothing worth showing.
    pub fn store(&mut self, game_id: &str, bytes: Vec<u8>) -> Option<Vec<u8>> {
        let bytes = match shrink_cover(&bytes) {
            Shrink::Keep => bytes,
            Shrink::Shrunk(shrunk) => shrunk,
            Shrink::Undecodable => return None,
        };
        self.put(&self.dir.join(cache_name(game_id)), &bytes);
        Some(bytes)
    }

    /// Writes one entry and keeps `total` in step, pruning once it runs over budget.
    fn put(&mut self, path: &Path, bytes: &[u8]) {
        let old_len = path.metadata().map_or(0, |meta| meta.len());
        if write_cover(path, bytes) {
            self.total = self
                .total
                .saturating_sub(old_len)
                .saturating_add(bytes.len() as u64);
            if self.total > CACHE_BUDGET {
                self.total = prune_cache(&self.dir);
            }
        }
    }
}

/// Atomic replacement prevents interrupted writes from poisoning the cache.
fn write_cover(path: &Path, bytes: &[u8]) -> bool {
    crate::services::atomic::write_parts(path, &[bytes], "cover cache").is_ok()
}

/// Whether a cache entry is stale: a `.tmp` left by a kill mid-write, or the decoded `.raw` and
/// `.hero` art older builds kept beside the covers. `cache_name` leaves only ASCII
/// alphanumerics in an id, so a marker can never be part of one.
fn is_stale(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy())
        .is_some_and(|n| n.ends_with(".tmp") || n.ends_with(".raw") || n.ends_with(".hero"))
}

/// Holds one host's cache inside [`CACHE_BUDGET`], oldest file first, and reports what it
/// occupies afterwards.
///
/// The quota is per host directory, so a host with a huge library cannot evict another host's
/// art — and forgetting a host ([`reconcile_host_caches`]) reclaims exactly its own share.
/// Eviction is by write time, not use time.
fn prune_cache(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if is_stale(&path) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let Ok(meta) = path.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        files.push((modified, meta.len(), path));
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    if total > CACHE_BUDGET {
        for (_, len, path) in &files {
            if total <= CACHE_BUDGET {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
        tracing::debug!("art: pruned cache in {} to {total} bytes", dir.display());
    }
    total
}

/// Answers the picture asks of the shelf that shows `games`, until a newer fetch owns the model
/// or `cancelled` is set.
///
/// The bytes go on as they came: the shell decodes each one to the size of its place, and a
/// cover's shrink would ruin a wide picture and a logo's transparency.
/// Nothing is kept on disk: a title seen again fetches again, and a silent host shows none.
pub(crate) fn answer_picture_asks(
    shared: &LibraryShared,
    games: &[GameEntry],
    host: (&str, u16),
    identity: &(String, String),
    pin: [u8; 32],
    cancelled: &Arc<AtomicBool>,
) {
    let desk = PictureDesk::default();
    if !desk.show(games) {
        return;
    }
    let epoch = shared.fetch_epoch();
    for _ in 0..WORKERS {
        let (desk, shared, cancelled) = (desk.clone(), shared.clone(), cancelled.clone());
        let (addr, mgmt, identity) = (host.0.to_string(), host.1, identity.clone());
        let spawned = std::thread::Builder::new()
            .name("pf-console-pictures".into())
            .spawn(move || {
                let mine = || !cancelled.load(Ordering::Relaxed) && shared.fetch_epoch() == epoch;
                let take = || shared.take_picture_asks();
                let push = |id: &str, kind, bytes| shared.push_picture(id, kind, bytes);
                answer(&desk, (&addr, mgmt), &identity, pin, mine, take, push);
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "picture worker did not start");
        }
    }
}

/// One worker's asks, fetched from the host at `(address, management port)` or, for a picture on
/// a public address, from there.
fn answer(
    desk: &PictureDesk,
    (addr, mgmt): (&str, u16),
    identity: &(String, String),
    pin: [u8; 32],
    mine: impl Fn() -> bool,
    take: impl Fn() -> Vec<Ask>,
    push: impl Fn(&str, pf_client_core::library::ArtKind, Option<Vec<u8>>),
) {
    let https = agent_within(identity, pin, budget::limits(budget::REQUEST));
    let api = library::host_api(addr, mgmt, identity, pin);
    let fetch = |id: &str, paths: &[String]| {
        let https = https.as_ref().ok()?;
        paths.iter().find_map(|path| {
            library::fetch_art(&api, https, path)
                .inspect_err(|e| tracing::debug!("console: art {path} for {id}: {e:?}"))
                .ok()
        })
    };
    // No base: `fetch_art` tells the host's own paths from public URLs by their shape.
    desk.work("", mine, take, fetch, push);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture the host serves is asked of it by its path, over the pinned connection, and
    /// handed on as it came. One the host refuses is answered with `None`.
    #[test]
    fn picture_asks_are_answered_from_the_host() {
        use crate::services::test_host::{reply, TestHost};
        use pf_client_core::library::ArtKind::{Logo, Wide};
        let host = TestHost::start(|asked| {
            if asked.line.contains("/hero") {
                reply(200, "image/png", b"wide as sent")
            } else {
                reply(404, "text/plain", b"")
            }
        });
        let wire = serde_json::json!({"id": "a", "title": "a", "store": "custom",
            "art": {"hero": "/hero", "logo": "/logo"}});
        let desk = PictureDesk::default();
        assert!(desk.show(&[serde_json::from_value(wire).expect("a title")]));
        let identity =
            punktfunk_core::quic::endpoint::generate_identity().expect("a device identity");
        let said = std::cell::RefCell::new(Vec::new());
        answer(
            &desk,
            ("127.0.0.1", host.port),
            &identity,
            host.pin,
            || said.borrow().len() < 2,
            || match said.borrow().len() {
                0 => vec![("a".into(), Wide), ("a".into(), Logo)],
                _ => Vec::new(),
            },
            |_, kind, bytes| said.borrow_mut().push((kind, bytes)),
        );
        let want = [(Wide, Some(b"wide as sent".to_vec())), (Logo, None)];
        assert_eq!(said.into_inner(), want);
    }

    /// The names released builds gave the cache: `art-cache/<address>_<port>/<game id>`, every
    /// character but an ASCII letter or digit an underscore. A cover a console already holds is
    /// found again only under the same names.
    #[test]
    fn the_cache_keeps_the_names_released_builds_gave_it() {
        assert_eq!(host_key("192.168.1.20", 9777), "192_168_1_20_9777");
        assert_eq!(host_key("fe80::1", 9777), "fe80__1_9777");
        assert_eq!(cache_name("steam:570"), "steam_570");
        assert!(cache_dir("10.0.0.2", 9777).ends_with("art-cache/10_0_0_2_9777"));
    }

    /// A PNG of `w` × `h` zero pixels in `color`, encoded fast.
    fn png(w: u32, h: u32, color: image::ExtendedColorType) -> Vec<u8> {
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        use image::ImageEncoder as _;
        let pixels = vec![0u8; w as usize * h as usize * usize::from(color.bits_per_pixel() / 8)];
        let mut out = Vec::new();
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::NoFilter)
            .write_image(&pixels, w, h, color)
            .expect("a PNG encodes");
        out
    }

    /// A cover wider or taller than 4096 px is not decoded at all, however few bytes it is.
    #[test]
    fn a_cover_over_4096_px_on_a_side_is_refused() {
        let wide = png(4097, 1, image::ExtendedColorType::Rgb8);
        assert!(matches!(shrink_cover(&wide), Shrink::Undecodable));
        let fits = png(4096, 1, image::ExtendedColorType::Rgb8);
        assert!(matches!(shrink_cover(&fits), Shrink::Shrunk(_)));
    }

    /// A cover that would take more than 96 MiB decoded is not decoded, even inside 4096 px:
    /// 3600 × 3600 at 16 bits a channel is 99 MiB.
    #[test]
    fn a_cover_over_96_mib_decoded_is_refused() {
        let deep = png(3600, 3600, image::ExtendedColorType::Rgba16);
        assert!(matches!(shrink_cover(&deep), Shrink::Undecodable));
    }

    /// An empty folder for one test's cache root.
    fn scratch(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pf-console-art-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        dir
    }

    fn host() -> KnownHost {
        let shared = pf_client_core::trust::KnownHost {
            addr: "192.168.1.20".into(),
            port: 9777,
            fp_hex: "AB".repeat(32),
            ..Default::default()
        };
        KnownHost {
            shared,
            ..Default::default()
        }
    }

    /// Which of `names`, each made a folder under a fresh root, a sweep for `known` leaves.
    fn kept(test: &str, known: &[KnownHost], names: &[&str]) -> Vec<String> {
        let root = scratch(test);
        for name in names {
            std::fs::create_dir_all(root.join(name)).expect("a cache folder");
        }
        sweep(&root, &keep_set(known));
        let mut left: Vec<String> = (std::fs::read_dir(&root).expect("the root").flatten())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        let _ = std::fs::remove_dir_all(&root);
        left
    }

    #[test]
    fn covers_at_a_hosts_address_are_kept() {
        let left = kept(
            "address",
            &[host()],
            &["192_168_1_20_9777", "10_0_0_9_9777"],
        );
        assert_eq!(
            left,
            ["192_168_1_20_9777"],
            "a folder no saved host owns goes"
        );
    }

    #[test]
    fn covers_at_an_address_the_player_added_are_kept() {
        let mut h = host();
        h.added_addrs.push(pf_client_core::trust::AddedAddr {
            addr: "100.64.0.7".into(),
            port: 9800,
        });
        let left = kept("added", &[h], &["100_64_0_7_9800"]);
        assert_eq!(left, ["100_64_0_7_9800"]);
    }

    #[test]
    fn covers_at_an_address_the_host_left_are_kept() {
        let mut h = host();
        h.prev_addrs.push("192.168.1.31".into());
        let left = kept("left", &[h], &["192_168_1_31_9777"]);
        assert_eq!(left, ["192_168_1_31_9777"]);
    }

    /// A host's pictures sit in `pictures_<fingerprint>`, lowercase, whatever case the record
    /// holds; another host's go with it.
    #[test]
    fn a_hosts_pictures_are_kept_by_its_fingerprint() {
        let mine = format!("pictures_{}", "ab".repeat(32));
        let theirs = format!("pictures_{}", "cd".repeat(32));
        assert_eq!(picture_key(&host().fp_hex), mine);
        assert_eq!(kept("pictures", &[host()], &[&mine, &theirs]), [mine]);
        let dir = scratch("picture-bytes");
        store_picture(&dir, "/api/v1/profiles/p1/picture", b"png");
        assert_eq!(
            cached_picture(&dir, "/api/v1/profiles/p1/picture").as_deref(),
            Some(&b"png"[..])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A kept folder over [`CACHE_BUDGET`] loses its oldest files at the sweep, even when no
    /// screen opens it.
    #[test]
    fn a_kept_cache_over_its_budget_is_pruned_oldest_first() {
        let root = scratch("prune");
        let dir = root.join(host_key("192.168.1.20", 9777));
        std::fs::create_dir_all(&dir).expect("a cache folder");
        let now = std::time::SystemTime::now();
        for (name, age) in [("old", 60), ("new", 0)] {
            let file = std::fs::File::create(dir.join(name)).expect("a cover");
            // Sparse: the length counts against the budget without the disk holding it.
            file.set_len(CACHE_BUDGET / 2 + 1).expect("a length");
            file.set_modified(now - std::time::Duration::from_secs(age))
                .expect("a time");
        }
        sweep(&root, &keep_set(&[host()]));
        let left = (dir.join("old").exists(), dir.join("new").exists());
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(left, (false, true));
    }
}
