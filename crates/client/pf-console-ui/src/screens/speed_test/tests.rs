use super::*;
use crate::model::{CleanRound, FindingRow, PresetChip};
use crate::screens::card_menu::tests::stands_plated;
use crate::screens::settings::tests::fake_home;
use crate::screens::Nav;
use crate::store::SettingsStore;
use crate::testbed::Testbed;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use skia_safe::Rect;

type Bed = Testbed<Hosted<SpeedTest>>;

fn host() -> HostRow {
    HostRow::fixture("aa11", "Living Room PC")
}

fn preset(bitrate_kbps: Option<u32>) -> HostRow {
    let bound_preset = Some(PresetChip {
        id: "p1".into(),
        name: "Sofa".into(),
        accent: None,
        bitrate_kbps,
        host_screen: None,
    });
    HostRow {
        bound_preset,
        ..host()
    }
}

/// The page over `host`, with its test asked for as the shell does that.
fn bed(host: HostRow, (w, h): (f32, f32)) -> Bed {
    fake_home();
    let mut fx = Outbox::default();
    let Screen::SpeedTest(page) = SpeedTest::open(&host, &mut fx) else {
        panic!("the speed test");
    };
    assert!(matches!(fx.cmds.as_slice(), [ConsoleCmd::SpeedTest { key, .. }] if *key == host.key));
    let mut bed = Testbed::new(page, &[host]);
    bed.rect = Rect::from_wh(w, h);
    asked(&bed);
    rests(&mut bed);
    bed
}

/// The page with its motion over. The spinner and the head of a live curve have no rest.
fn rests(bed: &mut Bed) {
    match bed.screen.runs() {
        true => bed.frames(90),
        false => bed.settle(),
    }
}

/// The slot of a test that has just been asked for.
fn asked(bed: &Bed) {
    let host = &bed.hosts[0];
    let test = SpeedStatus::new(host.key.clone(), host.name.clone());
    bed.console.set_speed(Some(test));
}

fn done(findings: usize) -> SpeedPhase {
    SpeedPhase::Done {
        throughput_kbps: 842_000,
        wall: true,
        clean: Some(CleanRound {
            rate_kbps: 421_000,
            loss_pct: 0.3,
            jitter_us: 1_200,
        }),
        recommended_kbps: 589_400,
        findings: (0..findings)
            .map(|i| FindingRow {
                id: i as u8,
                severity: 1,
                numbers: [10, 20, 30],
            })
            .collect(),
    }
}

fn goes(bed: &mut Bed, phase: SpeedPhase) {
    bed.console.advance_speed("aa11", phase);
    bed.frames(1);
    rests(bed);
}

fn failed() -> SpeedPhase {
    SpeedPhase::Failed("The speed test didn't finish in time".into())
}

/// The words of the legend, OK first.
fn legend(bed: &mut Bed) -> [String; 2] {
    let hints = bed.with(|s, ctx, _| s.hints(ctx));
    [hints[0].label.clone(), hints[1].label.clone()]
}

const WIDE: (f32, f32) = (1280.0, 800.0);

/// Each state of a test on each kind of screen: every stop shows the plate, the legend says what OK
/// does there, and Back leaves for the page before.
#[test]
fn every_state_shows_the_plate_and_leads_out() {
    let states: [(SpeedPhase, &[(Act, &str)]); 5] = [
        (SpeedPhase::Connecting, &[(Act::Close, "Cancel")]),
        (
            SpeedPhase::Progress { kbps: 410_000 },
            &[(Act::Close, "Cancel")],
        ),
        (failed(), &[(Act::Again, "Retry"), (Act::Close, "Close")]),
        (
            done(0),
            &[(Act::Apply, "Set as default"), (Act::Close, "Close")],
        ),
        (
            done(6),
            &[(Act::Apply, "Set as default"), (Act::Close, "Close")],
        ),
    ];
    for size in [WIDE, (900.0, 700.0), (390.0, 844.0), (844.0, 390.0)] {
        for (phase, stops) in &states {
            let mut bed = bed(host(), size);
            goes(&mut bed, phase.clone());
            assert_eq!(bed.focus(), Some(format!("{:?}", stops[0].0)), "{phase:?}");
            for (act, word) in *stops {
                stands_plated(&mut bed, &format!("{act:?}"));
                assert_eq!(legend(&mut bed), [word, stops[stops.len() - 1].1]);
            }
            bed.fx = Outbox::default();
            bed.pad(MenuEvent::Back);
            assert!(
                matches!(bed.fx.nav, Some(Nav::Pop)),
                "{phase:?} in {size:?}"
            );
            assert_eq!(bed.console.speed(), None);
        }
    }
}

/// OK on the recommendation writes it, says so and leaves. A device keeps less than a fast network
/// carries.
#[test]
fn the_recommendation_becomes_the_default() {
    for (platform, want) in [
        (crate::platform::Platform::Desktop, 589_400),
        (crate::platform::Platform::WebOS, 589_400),
    ] {
        let mut bed = bed(host(), WIDE);
        bed.device.platform = platform;
        let ceiling = platform.facts().bitrate_ceiling_kbps;
        goes(&mut bed, done(0));
        bed.pad(MenuEvent::Confirm);
        let kbps = want.min(ceiling);
        assert_eq!(bed.settings.bitrate_kbps, kbps, "{platform:?}");
        assert_eq!(bed.store.load().bitrate_kbps, kbps);
        let said = format!("{} Mbit/s set as the default bitrate", kbps / 1_000);
        assert_eq!(bed.fx.toast.as_deref(), Some(said.as_str()));
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
        assert_eq!(bed.console.speed(), None);
    }
}

/// A host whose preset sets a bitrate streams at that one, so the default is not offered. A preset
/// that leaves the bitrate alone changes nothing.
#[test]
fn a_preset_with_a_bitrate_has_no_default_to_set() {
    for (host, sets) in [
        (host(), true),
        (preset(None), true),
        (preset(Some(20_000)), false),
    ] {
        let mut bed = bed(host, WIDE);
        goes(&mut bed, done(0));
        let first = if sets { "Apply" } else { "Close" };
        assert_eq!(bed.focus().as_deref(), Some(first));
        crate::textprobe::begin();
        bed.frames(1);
        let said: Vec<String> = crate::textprobe::end()
            .into_iter()
            .map(|t| t.text)
            .collect();
        let names = said.iter().any(|t| t.contains("Sofa"));
        assert_eq!(names, !sets, "{said:?}");
    }
}

/// A test that failed says why, and OK asks for another one, with the curve and the figure starting
/// over.
#[test]
fn a_failed_test_is_asked_for_again() {
    let mut bed = bed(host(), WIDE);
    goes(&mut bed, SpeedPhase::Progress { kbps: 300_000 });
    goes(&mut bed, failed());
    crate::textprobe::begin();
    bed.frames(1);
    let said: Vec<String> = crate::textprobe::end()
        .into_iter()
        .map(|t| t.text)
        .collect();
    let said = said.join(" ");
    assert!(
        said.contains("Couldn't test the network speed to Living Room PC"),
        "{said}"
    );
    assert!(said.contains("didn't finish in time"), "{said}");
    bed.pad(MenuEvent::Confirm);
    assert!(matches!(
        bed.fx.cmds.as_slice(),
        [ConsoleCmd::SpeedTest { .. }]
    ));
    assert!(bed.fx.nav.is_none());
    asked(&bed);
    bed.frames(60);
    assert_eq!(bed.screen.acts(), [Act::Close]);
    assert_eq!(bed.screen.curve.figure, 0.0);
}

/// Reports of the running burst build the trace. One that comes after the answer changes nothing, as
/// does one of a test that was left, or of another host's.
#[test]
fn only_the_running_test_reports() {
    let mut bed = bed(host(), WIDE);
    let kbps = |bed: &Bed| -> Vec<u32> { bed.screen.test.trace.iter().map(|p| p.1).collect() };
    for kbps in [200_000, 600_000, 850_000] {
        goes(&mut bed, SpeedPhase::Progress { kbps });
    }
    assert_eq!(bed.screen.test.phase, SpeedPhase::Measuring);
    goes(&mut bed, done(0));
    goes(&mut bed, SpeedPhase::Progress { kbps: 1 });
    assert_eq!(bed.screen.test.phase, done(0));
    assert_eq!(kbps(&bed), [200_000, 600_000, 850_000]);

    bed.pad(MenuEvent::Back);
    goes(&mut bed, failed());
    assert_eq!(bed.console.speed(), None, "a test that was left stays gone");

    asked(&bed);
    bed.console.advance_speed("bb22", done(0));
    bed.frames(2);
    assert_eq!(bed.screen.test.phase, SpeedPhase::Connecting);
}

/// From the first frame through each state, by the rules of motion.
#[test]
fn the_page_moves_by_the_rules() {
    let make = || {
        let mut bed = bed(host(), WIDE);
        // The spinner and the head of a live line move for as long as it runs.
        goes(&mut bed, done(0));
        bed
    };
    Testbed::walk(
        make,
        300,
        &[|s| _ = s.go(MenuDir::Right), |s| _ = s.go(MenuDir::Left)],
    );
}
