//! What each part of the console leaves to another, held by the text of the sources.

use super::source_offenders;

/// [`source_offenders`] outside of test code.
fn offenders(needles: &[&str]) -> Vec<String> {
    const TESTS: [&str; 6] = [
        "tests.rs",
        "walk.rs",
        "testbed.rs",
        "gallery.rs",
        "motionprobe.rs",
        "textprobe.rs",
    ];
    let mut all = source_offenders(needles, &TESTS);
    all.retain(|hit| {
        let file = file_of(hit);
        let tests = file.starts_with("testbed/") || file.starts_with("gallery/");
        !tests && !file.contains("/tests/") && !file.contains("dump")
    });
    all
}

fn file_of(hit: &str) -> &str {
    hit.split(':').next().unwrap_or_default()
}

/// The files of the screens' painters: each `view.rs`, and what a view was too long for.
fn paints(file: &str) -> bool {
    const MORE: [&str; 4] = [
        "screens/home/tile.rs",
        "screens/library/bar.rs",
        "screens/library/card.rs",
        "screens/library/shelf.rs",
    ];
    file.ends_with("/view.rs") || MORE.contains(&file)
}

/// A screen is drawn from its component by the tree, which also finds what a pointer is on. So no
/// screen has a `render` or a `pointer`, only painters name a canvas, and what is no painter keeps no
/// rectangle and no spring.
#[test]
fn a_screen_draws_nothing_and_keeps_no_rectangle() {
    let mut own = offenders(&["fn render(", "fn pointer("]);
    own.retain(|hit| hit.starts_with("screens/"));
    assert!(
        own.is_empty(),
        "the tree does this:\n  {}",
        own.join("\n  ")
    );

    // The renderer, the painters, the shell and the hosts. The map hands its own on to its tree.
    const MAY: [&str; 19] = [
        "render/",
        "theme/",
        "view/",
        "widgets/",
        "ring/",
        "stream/",
        "blur.rs",
        "brand.rs",
        "coverflow.rs",
        "glyphs.rs",
        "icons.rs",
        "kept.rs",
        "shell.rs",
        "shell/backdrop.rs",
        "shell/render.rs",
        "console.rs",
        "skia_overlay.rs",
        "lib.rs",
        "screens/map.rs",
    ];
    let mut canvas = offenders(&["Canvas"]);
    canvas.retain(|hit| !MAY.iter().any(|may| hit.starts_with(may)) && !paints(file_of(hit)));
    assert!(
        canvas.is_empty(),
        "these draw, so they are a painter's:\n  {}",
        canvas.join("\n  ")
    );

    let mut kept = offenders(&[": Rect,", "<Rect>", "Spring"]);
    kept.retain(|hit| {
        let file = file_of(hit);
        // The map's area is an argument.
        file.starts_with("screens/") && !paints(file) && file != "screens/map.rs"
    });
    assert!(
        kept.is_empty(),
        "the tree knows where things stand and moves them:\n  {}",
        kept.join("\n  ")
    );
}

/// The shell hears of a change once, as an event of `core/sync.rs`. A second reader beside it would
/// see another moment, or take what the first one waits for.
#[test]
fn a_fact_is_read_in_one_place() {
    let mut reads = offenders(&[
        "load_if_changed",
        "hosts_gen",
        "status_gen",
        ".generation()",
        ".snapshot()",
        "console.take_",
        "library.take_",
        "console.req(",
        "library.req(",
    ]);
    reads.retain(|hit| hit.starts_with("shell"));
    // `Shell::new` reads the settings that the first sync then finds unchanged.
    let first = "store.load_if_changed(&mut settings_seen)";
    let (new, more): (Vec<_>, Vec<_>) = reads.into_iter().partition(|hit| hit.contains(first));
    assert!(
        more.is_empty(),
        "`core/sync.rs` does:\n  {}",
        more.join("\n  ")
    );
    assert_eq!(new.len(), 1, "{new:?}");
}

/// `StreamUi` draws all that lies over a stream and knows itself when that has to be drawn again. A
/// host gives it facts and a canvas.
#[test]
fn one_hud_draws_over_a_stream() {
    // `kept.rs` and `Id` name a picture and a node by a hash, neither of them a frame.
    let mut hashes = offenders(&["Hasher", "struct Drawn", "fn damage"]);
    hashes.retain(|hit| !["kept.rs", "render/places.rs"].contains(&file_of(hit)));
    assert!(
        hashes.is_empty(),
        "the tree knows whether a frame would differ:\n  {}",
        hashes.join("\n  ")
    );
    let mut drawn = offenders(&["canvas.draw_", "hud::Panel"]);
    drawn.retain(|hit| {
        let hosts = ["skia_overlay.rs", "console.rs", "bridge.rs"];
        hosts.contains(&file_of(hit)) || (hit.contains("hud::Panel") && !hit.starts_with("stream/"))
    });
    assert!(
        drawn.is_empty(),
        "`stream/` draws over a stream:\n  {}",
        drawn.join("\n  ")
    );
}
