//! The board's marks outside the board: the title band's chip, and the notice a controller
//! gives when it comes into use or runs low.

use super::shell;
use crate::screens::home::HomeScreen;
use crate::screens::Screen;
use crate::textprobe::Run;
use pf_client_core::menu_nav::{PadBattery, PadInfo};

fn player(name: &str, n: u8) -> PadInfo {
    PadInfo {
        name: name.into(),
        key: format!("045e:0b13:{name}"),
        id: format!("id-{name}"),
        number: Some(n),
        forwarded: true,
        ..Default::default()
    }
}

/// Three settled frames over Home at 1280 × 800 with `pads`, then the text of a fourth.
fn frames(s: &mut crate::shell::Shell, label: Option<&str>, pads: &[PadInfo]) -> Vec<Run> {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    for _ in 0..3 {
        s.render(surface.canvas(), 1280, 800, &fonts, label, None, pads);
    }
    crate::textprobe::begin();
    s.render(surface.canvas(), 1280, 800, &fonts, label, None, pads);
    crate::textprobe::end()
}

/// The chip's line on the title band, right of the middle.
fn chip(runs: &[Run]) -> Vec<String> {
    let band = |r: &&Run| r.y1 < 70.0 && r.x0 > 640.0;
    runs.iter().filter(band).map(|r| r.text.clone()).collect()
}

/// One controller in use: the chip names it, as it always has. Three: one tag each, by
/// number, and no name.
#[test]
fn the_chip_names_one_controller_and_tags_three() {
    let (mut s, _console, _library) = super::shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.5));
    let one = [player("Xbox Wireless Controller", 1)];
    let label = Some("Xbox Wireless Controller");
    assert_eq!(
        chip(&frames(&mut s, label, &one)),
        ["Xbox Wireless Controller"]
    );
    let mut three = [
        player("Xbox Wireless Controller", 1),
        player("DualSense", 3),
        player("Pro Controller", 2),
    ];
    three[2].battery = Some(PadBattery {
        percent: 12,
        charging: false,
    });
    assert_eq!(chip(&frames(&mut s, label, &three)), ["1", "2", "3"]);
    let tags = super::super::render::player_tags(&three);
    assert_eq!(
        tags.iter().map(|t| t.low).collect::<Vec<_>>(),
        [false, true, false]
    );
}

/// The first controller says nothing. A second to come into use raises a notice with its
/// number's tag; it is drawn, the tag beside it.
#[test]
fn a_second_controller_raises_a_notice_and_the_first_does_not() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.1));
    let one = [player("DualSense", 1)];
    frames(&mut s, Some("DualSense"), &[]);
    frames(&mut s, Some("DualSense"), &one);
    assert!(s.toast.is_none(), "one controller alone");
    let two = [player("DualSense", 1), player("Xbox", 2)];
    let runs = frames(&mut s, Some("DualSense"), &two);
    let toast = s.toast.as_ref().expect("a notice");
    assert_eq!(toast.tag, Some(2));
    let line = runs.iter().find(|r| r.text == "Xbox is Player 2");
    let line = line.unwrap_or_else(|| panic!("the notice is drawn: {runs:?}"));
    let tag = runs.iter().find(|r| r.text == "2" && r.y0 > 400.0);
    let tag = tag.unwrap_or_else(|| panic!("its tag is drawn: {runs:?}"));
    assert!(tag.x1 < line.x0, "the tag leads: {tag:?} {line:?}");
}
