//! The covers a page holds: how large each is kept, which it lets go, which it asks for, and that the
//! pages of one host share them.

use super::*;
use crate::art::{
    art_cache_size, art_to_evict, decode_poster, decode_poster_off_thread, ART_CACHE_H,
    ART_CACHE_W, DECODE_QUEUE,
};
use crate::library::LibraryShared;
use crate::view::kit::tests::pictures::picture;
use skia_safe::Image;
use std::collections::HashMap;

/// A picture of one colour.
fn poster() -> Image {
    let mut surface = skia_safe::surfaces::raster_n32_premul((4, 6)).expect("a raster surface");
    surface.image_snapshot()
}

/// Cover number `seed` as a host sends it.
fn poster_png(seed: usize) -> Vec<u8> {
    let data = picture(seed, (300, 450)).0;
    let data = data.encode(None, skia_safe::EncodedImageFormat::PNG, 100);
    data.unwrap().as_bytes().to_vec()
}

/// Puts `img` with the covers the page holds, as a decode does.
fn hold(bed: &mut Bed, id: &str, img: Image) {
    Rc::make_mut(&mut bed.screen.state_mut().covers.art).insert(id.into(), img);
}

/// The covers the page wants, best first, with the ones it holds left out.
fn wanted(bed: &mut Bed) -> Vec<String> {
    let cut = bed.cut();
    bed.screen.covers.art_wanted(&cut.games, &cut.view)
}

#[test]
fn a_cover_already_at_cache_size_decodes_here_with_mips() {
    let mut surface = skia_safe::surfaces::raster_n32_premul((60, 90)).unwrap();
    surface
        .canvas()
        .clear(skia_safe::Color::from_rgb(200, 40, 40));
    let png = surface
        .image_snapshot()
        .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
        .unwrap();
    let img = decode_poster(png.as_bytes(), 1.0).expect("decodes");
    assert_eq!((img.width(), img.height()), (60, 90));
    assert!(!img.is_lazy_generated());
    assert!(img.has_mipmaps());
}

/// Stamp after draw. Arrival-order LRU drops the neighbourhood the cursor is in.
#[test]
fn eviction_drops_the_coldest_and_keeps_the_focused_neighbourhood() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held + 40)
        .map(|i| format!("g{i}"))
        .collect();
    let mut seen = HashMap::new();
    for id in &live {
        seen.insert(id.clone(), 10u64);
    }
    let hot: Vec<String> = (100..112).map(|i| format!("g{i}")).collect();
    for id in &hot {
        seen.insert(id.clone(), 9_000);
    }
    let dropped = art_to_evict(&live, &seen, ArtBudget::DESKTOP.held);
    assert_eq!(dropped.len(), 40, "trimmed back to exactly the budget");
    for id in &hot {
        assert!(!dropped.contains(id), "{id} was on screen and got evicted");
    }
}

#[test]
fn eviction_does_nothing_under_the_budget() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held)
        .map(|i| format!("g{i}"))
        .collect();
    assert!(art_to_evict(&live, &HashMap::new(), ArtBudget::DESKTOP.held).is_empty());
}

#[test]
fn never_drawn_posters_are_evicted_before_merely_old_ones() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held + 2)
        .map(|i| format!("g{i}"))
        .collect();
    let mut seen: HashMap<String, u64> = live.iter().map(|id| (id.clone(), 5)).collect();
    seen.remove("g7");
    seen.remove("g9");
    let dropped = art_to_evict(&live, &seen, ArtBudget::DESKTOP.held);
    assert_eq!(dropped.len(), 2);
    assert!(dropped.contains(&"g7".to_string()));
    assert!(dropped.contains(&"g9".to_string()));
}

/// Cache ≥ the largest cover drawn, ≤ source, source aspect. Smaller magnifies; larger wastes GPU.
#[test]
fn a_cached_poster_is_bounded_by_the_size_it_is_drawn_at() {
    for k in [0.75, 1.0, 1.25, 1.5, 1.8, 2.7, 3.0] {
        for src in [(600, 900), (1000, 1500), (460, 215), (300, 450), (64, 64)] {
            let (w, h) = art_cache_size(src, k);
            assert!(
                w <= src.0 && h <= src.1,
                "{src:?} at k={k} was enlarged to {w}×{h}"
            );
            let drawn = (crate::coverflow::POSTER_W * k).min(f64::from(src.0));
            assert!(
                f64::from(w) >= drawn - 1.0,
                "{src:?} at k={k} cached {w} px wide, under the {drawn:.0} px drawn"
            );
            assert!(
                f64::from(w) <= ART_CACHE_W * k + 1.0 && f64::from(h) <= ART_CACHE_H * k + 1.0,
                "{src:?} at k={k} cached {w}×{h}, outside the cache box"
            );
            let (want, got) = (
                f64::from(src.0) / f64::from(src.1),
                f64::from(w) / f64::from(h),
            );
            assert!(
                (want - got).abs() < 0.02,
                "{src:?} at k={k} came back {w}×{h} — aspect {got:.3} for a {want:.3} source"
            );
        }
    }
}

/// 8 columns at 16:9 × ~3 visible rows; 6 is generous. `k` is height/800, so the row count
/// is stable.
const SCREENFUL: usize = 8 * 6;

/// What one screen of covers plus the render targets holds at `k`, bytes.
fn screenful_bytes(src: (i32, i32), k: f64) -> usize {
    // RGBA + 1/3 for the mip chain `decode_poster` bakes.
    let bytes = |(w, h): (i32, i32)| (w as usize) * (h as usize) * 4 * 4 / 3;
    bytes(art_cache_size(src, k)) * SCREENFUL + 2 * (1280.0 * k) as usize * (800.0 * k) as usize * 4
}

/// Over budget, Skia purges and the next frame re-decodes JPEG on the render thread.
#[test]
fn a_screenful_of_covers_fits_the_gpu_budget() {
    // Through 1440p. 4K + 1000×1500 art is outside `DEFAULT_GPU_CACHE_BYTES`.
    for k in [0.75, 1.0, 1.35, 1.8] {
        for src in [(600, 900), (1000, 1500)] {
            let need = screenful_bytes(src, k);
            let budget = crate::shell::DEFAULT_GPU_CACHE_BYTES;
            assert!(
                need < budget,
                "{src:?} art at k={k}: {} MB needed over a {} MB budget",
                need >> 20,
                budget >> 20
            );
        }
    }
}

/// The desktop overlay keeps its slots out of the budget and grows it with the surface: a 4K
/// screenful of the largest art fits, and 1080p keeps the budget it had.
#[test]
fn a_4k_screenful_of_covers_fits_the_grown_budget() {
    use crate::shell::{gpu_cache_budget, DEFAULT_GPU_CACHE_BYTES as BASE};
    let k = 2160.0 / 800.0;
    let (w, h) = art_cache_size((1000, 1500), k);
    let covers = w as usize * h as usize * 4 * 4 / 3 * SCREENFUL;
    let budget = gpu_cache_budget(BASE, [k]);
    assert!(
        covers < budget,
        "{} MB of covers over {} MB",
        covers >> 20,
        budget >> 20
    );
    assert_eq!(gpu_cache_budget(BASE, [1.35]), BASE);
    assert_eq!(gpu_cache_budget(BASE, [0.75]), BASE);
    assert_eq!(gpu_cache_budget(BASE, [3.0]), 4 * BASE);
}

/// The floor a memory-tight host may pass, pinned to what 1080p actually needs.
///
/// A television is `k` 1.35. A TV client should copy this number, not a fraction of the
/// desktop default: a cache under the working set re-decodes covers on the render thread
/// every frame.
#[test]
fn the_gpu_budget_floor_covers_a_1080p_screenful() {
    for src in [(600, 900), (1000, 1500)] {
        let need = screenful_bytes(src, 1.35);
        let floor = crate::shell::MIN_GPU_CACHE_BYTES;
        assert!(
            need < floor,
            "{src:?} art at 1080p: {} MB needed under a {} MB floor",
            need >> 20,
            floor >> 20
        );
    }
}

/// The decoder has room for [`DECODE_QUEUE`] covers and then none until some finish, so a
/// scroll's covers wait behind a bounded queue and not behind every cover it passed.
#[test]
fn the_decoder_queue_is_bounded() {
    let mut decoder = crate::art::ArtDecoder::default();
    let bytes: std::sync::Arc<[u8]> = poster_png(0).into();
    assert_eq!(decoder.room(), DECODE_QUEUE);
    for i in 0..DECODE_QUEUE {
        decoder.want(format!("g{i}"), bytes.clone(), 1.0);
    }
    assert_eq!(decoder.room(), 0, "full");
    decoder.want("over".into(), bytes, 1.0);
    assert_eq!(decoder.room(), 0, "never negative");
    assert_eq!(decoder.finished().len(), DECODE_QUEUE + 1);
    assert_eq!(
        decoder.room(),
        DECODE_QUEUE,
        "finished covers free their places"
    );
}

/// Covers already held do not push the decode-ahead further down the library.
#[test]
fn decode_ahead_is_a_window_of_places() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Shelf, many(300));
    let titles = bed.cut();
    for &g in titles.view.iter().take(48) {
        hold(&mut bed, &titles.games[g].id, poster());
    }
    assert_eq!(wanted(&mut bed), Vec::<String>::new());
    // A launch hold's cover is wanted wherever its tile sits.
    let far = &titles.game(299).expect("listed").id;
    bed.screen.state_mut().keep_cover(far);
    assert_eq!(wanted(&mut bed).first(), Some(far));
}

/// The covers asked for from the frames' stamps are the ones a look at every title finds.
#[test]
fn the_stamps_ask_for_what_every_title_would() {
    fn agrees(bed: &mut Bed, when: &str) -> Vec<String> {
        let stamped = wanted(bed);
        let from = |bed: &mut Bed, at| {
            let covers = &mut bed.screen.state_mut().covers;
            std::mem::replace(&mut covers.stamps_from, at)
        };
        let had = from(bed, u64::MAX);
        assert_eq!(stamped, wanted(bed), "{when}");
        from(bed, had);
        stamped
    }
    let mut bed = grid(many(200));
    bed.stand("steam:120");
    bed.screen.state_mut().keep_cover("steam:7");
    let stamped = agrees(&mut bed, "on the way");
    assert!(stamped.contains(&"steam:7".to_string()), "{stamped:?}");

    // A title that starts leads the list, so every index moves. The frames after the re-sort
    // ask for the same covers as the full look, the ones with stamps from before it included.
    let had = bed.screen.covers.stamps_from;
    bed.library.set_running(&[running("steam:150", false)]);
    for after in 1..=4 {
        bed.frames(1);
        agrees(&mut bed, &format!("frame {after} after the re-sort"));
    }
    assert!(
        bed.screen.covers.stamps_from > had,
        "the re-sort restarted the stamps"
    );
}

/// Two pages of one host over one library of one title.
fn two_pages() -> [Bed; 2] {
    let library = LibraryShared::default();
    library.set_games(&library.req(), vec![title("g0", "Alpha", "steam")]);
    [(); 2].map(|()| {
        let mut bed = Testbed::new(LibraryScreen::new(&host()), &[host()]);
        bed.library = library.clone();
        bed
    })
}

/// A cover one screen took off the decoded queue still reaches a second screen: its bytes
/// stay in the model, and the second screen decodes them for itself.
#[test]
fn a_cover_one_screen_took_reaches_another() {
    let [mut first, mut second] = two_pages();
    let (library, bytes) = (first.library.clone(), poster_png(1));
    library.push_art("g0".into(), bytes.clone());
    library.push_decoded("g0".into(), decode_poster_off_thread(&bytes, 1.0).unwrap());
    first.frames(1);
    assert!(
        first.screen.covers.art.contains_key("g0"),
        "the first takes the decoded cover"
    );
    second.frames(2);
    assert!(
        second.screen.covers.art.contains_key("g0"),
        "the second decodes the bytes"
    );
}

/// Two screens on one host share a cover: the second takes the first's image, with no
/// bytes to decode from and nothing sent to its decoder.
#[test]
fn screens_on_one_host_share_a_cover() {
    let [mut first, mut second] = two_pages();
    let poster = decode_poster_off_thread(&poster_png(2), 1.0).unwrap();
    first.library.push_decoded("g0".into(), poster);
    first.frames(1);
    second.frames(1);
    let covers = &second.screen.covers;
    assert!(covers.art.contains_key("g0"), "shared, not decoded");
    assert!(!covers.decoder.pending("g0"));
}

/// The coverflow says what the grid says about a title's files: a title that is not
/// installed wears the files badge on its cover, and one that is installed wears none.
#[test]
fn the_shelf_badges_a_title_that_is_not_installed() {
    let missing = pf_client_core::library::TitleInstall {
        state: "missing".into(),
        size_bytes: Some(26_000_000_000),
        free_bytes: None,
    };
    let mut list = vec![title("g0", "Alpha", "steam"), title("g1", "Bravo", "steam")];
    list[1].install = Some(missing.clone().into());
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Shelf, list);
    crate::textprobe::begin();
    bed.frames(1);
    let runs = crate::textprobe::end();
    let badge = pf_client_core::library::TileBadge::for_title(Some(&missing), None);
    let badge = badge.expect("a title not installed has a badge").text;
    let drawn = runs.iter().filter(|r| r.text == badge).count();
    assert_eq!(drawn, 1, "the files badge of the one that is not installed");
}
