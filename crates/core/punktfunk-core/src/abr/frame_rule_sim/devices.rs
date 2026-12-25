//! Sessions on the encoders, decoders and links that real sessions measured.

use super::profile::{Profile, Stage as Times};
use super::*;

/// Frames the host hands to its encoder before it waits for one to come out, once it keeps more
/// than one inside at all.
const ENCODER_TAKES: usize = 4;
/// Fewer frames that went in close together do not say how fast the stage goes.
const CLOSE_ENOUGH: u64 = 10;

fn model(stage: &Times, steep_kb: f64) -> Model {
    let sizes = stage.usual_sizes().map(|of| {
        let (times, at_once) = of.times();
        (of.kb(), at_once, times.curve())
    });
    let sizes: Vec<_> = sizes.collect();
    assert!(!sizes.is_empty(), "too few frames in the profile");
    let close = (stage.sizes.values()).filter(|of| of.close_us.count() >= CLOSE_ENOUGH);
    let gap_us = close.filter_map(|of| Some((of.kb(), of.close_us.quantile(0.5)?)));
    let at_once = sizes.iter().map(|of| of.1).max();
    Model {
        takes: stage.holds().max(at_once.unwrap_or(1)),
        gap_us: gap_us.collect(),
        sizes,
        drift_us: stage.drift_us,
        hitches: stage.hitches_us.count() as f64 / stage.frames as f64,
        hitch_us: stage.hitches_us.curve(),
        largest_kb: stage.largest_bytes as f64 / 1e3,
        steep_kb,
    }
}

/// Seconds a case shows a calm picture. The rest is a game that takes any rate.
const CALM_S: [(f64, f64); 2] = [(0.0, 10.0), (40.0, 43.0)];

/// A session of the profile's host and client on a link that carries twice the most of the mode.
/// `steep_kb` is what the case assumes of the encoder, see [`Model::steep_kb`].
fn on_devices(id: &'static str, p: &Profile, steep_kb: f64) -> Scenario {
    let fps = f64::from(p.context.refresh_hz);
    let [lower, upper] = [p.rates_kbps.0, p.rates_kbps.1].map(|kbps| f64::from(kbps) / 1e3);
    let mut sc = scenario(id, fps, upper, 2.0 * upper);
    let mut encoder = model(&p.encoder, steep_kb);
    if encoder.takes > 1 {
        encoder.takes = ENCODER_TAKES;
    }
    let has_decoder = p.decoder.usual_sizes().next().is_some();
    let decoder = has_decoder.then(|| model(&p.decoder, f64::INFINITY));
    sc.measured = Some(Stages {
        encoder: Rc::new(encoder),
        decoder: decoder.map(Rc::new),
        all_intra: p.context.codec == "pyrowave",
    });
    sc.calm = CALM_S.map(|(from, to)| (from, to, 0.0)).to_vec();
    sc.phases = vec![10.0, 40.0, 43.0];
    (sc.lower_mbps, sc.round_trip_us, sc.secs) = (lower, 2e3, 60.0);
    sc
}

/// The same on the profile's own link, where the profile knows its speed.
fn on_its_link(mut sc: Scenario, p: &Profile) -> Scenario {
    if let Some(kbps) = p.link.speed_kbps.quantile(0.5) {
        sc.paths = vec![vec![(0.0, FOREVER, kbps / 1e3)]];
    }
    let [between, stall] = [&p.link.between_stalls_us, &p.link.stall_us].map(|s| s.curve());
    if !between.is_empty() {
        sc.pauses = stalls(sc.secs, 0.0, &between, &stall);
    }
    sc.depth_us = 2e6;
    sc.loss = p.link.lost_packets as f64 / p.link.packets.max(1) as f64;
    sc
}

/// What a person sees of the game.
#[derive(Debug)]
struct Seen {
    /// Rate it rests at, Mbit/s.
    rate: f64,
    /// From the tick to the picture, milliseconds: the usual one, and one in a hundred.
    usual_ms: f64,
    late_ms: f64,
    /// Ticks without a frame in a minute, once each game is five seconds old, and flushes.
    skipped: f64,
    flushes: f64,
    /// Parts of the time a stage sets the rate, and is named.
    binds: f64,
    named: f64,
    /// Part of the frames larger than any the profile's encoder made.
    unseen: f64,
}

fn seen(sc: &Scenario) -> Seen {
    let rows = &run(sc)[0];
    let largest_kb = sc.measured.as_ref().map_or(0.0, |s| s.encoder.largest_kb);
    let games = [(12.0, 40.0), (43.0, sc.secs)].map(|(from, to)| between(rows, from, to));
    let games: Vec<Row> = games.concat();
    let late = |p| quantile(games.iter().filter_map(|r| r.late_us), p) / 1e3;
    let settled = [(15.0, 40.0), (45.0, sc.secs)].map(|(from, to)| between(rows, from, to));
    let skipped: f64 = settled.concat().iter().map(|r| f64::from(r.skipped)).sum();
    let minutes = |rows: usize| (rows as f64 + skipped) / sc.fps / 60.0;
    let slow = |d: &Decision| matches!(d.why, Why::EncoderSlow | Why::DecoderSlow);
    let unseen = games.iter().filter(|r| r.bytes / 1e3 > largest_kb).count();
    let seen = Seen {
        rate: rates(rows, 20.0, 40.0),
        usual_ms: late(0.5),
        late_ms: late(0.99),
        skipped: skipped / minutes(settled.concat().len()),
        flushes: games.iter().filter(|r| r.flushed).count() as f64 / minutes(games.len()),
        binds: share_of(&games, |d| {
            matches!(d.stage, Stage::Encoder | Stage::Decoder)
        }),
        named: share_of(&games, slow),
        unseen: unseen as f64 / games.len() as f64,
    };
    println!("SEEN {}: {seen:.3?}", sc.id);
    seen
}

/// `PUNKTFUNK_ABR_PROFILES` lists profile files as a `PATH` does. Prints what a person would see
/// of a game on each: on a link with room, and on the profile's own link.
#[test]
#[ignore = "reads profiles named in PUNKTFUNK_ABR_PROFILES"]
fn profiles_in_files() {
    let files = std::env::var_os("PUNKTFUNK_ABR_PROFILES").expect("PUNKTFUNK_ABR_PROFILES");
    for file in std::env::split_paths(&files) {
        let text = std::fs::read_to_string(&file).expect("read profile");
        let p = Profile::read(&text).expect("parse profile");
        println!("{}", file.file_name().unwrap_or_default().to_string_lossy());
        let sc = on_devices("own-profile", &p, f64::INFINITY);
        seen(&sc);
        let mut own = on_its_link(sc, &p);
        own.id = "own-profile-own-link";
        seen(&own);
    }
}

/// A profile that is checked in, by its file's name.
macro_rules! profile {
    ($name:literal) => {
        Profile::read(include_str!(concat!(
            "../../../testdata/stage-profiles/",
            $name,
            ".json"
        )))
        .expect("parse profile")
    };
}

/// Every stage holds the frame rate, so the rule asks for the most of the mode and leaves both
/// alone. The bounds of the usual and of the late picture are milliseconds.
fn rests_at_the_most(sc: &Scenario, usual_ms: f64, late_ms: f64) {
    let seen = seen(sc);
    assert!(seen.rate > 0.98 * sc.upper_mbps, "{seen:?}");
    assert!(
        seen.usual_ms < usual_ms && seen.late_ms < late_ms,
        "{seen:?}"
    );
    assert!(seen.skipped == 0.0 && seen.flushes == 0.0, "{seen:?}");
    assert!(seen.binds == 0.0 && seen.named == 0.0, "{seen:?}");
}

#[test]
fn linux_2160p_60() {
    let p = profile!("linux-3840x2160-60-hevc");
    rests_at_the_most(
        &on_devices("D-linux-2160p-60", &p, f64::INFINITY),
        17.0,
        21.0,
    );
}

#[test]
fn mac_240() {
    let p = profile!("macos-5120x1440-240-hevc");
    rests_at_the_most(&on_devices("D-mac-240", &p, f64::INFINITY), 14.0, 16.0);
}

/// The encoder works on two frames at once.
#[test]
fn mac_240_long() {
    let p = profile!("macos-5120x1440-240-hevc-long");
    rests_at_the_most(&on_devices("D-mac-240-long", &p, f64::INFINITY), 16.0, 18.0);
}

#[test]
fn ipad_120_pyrowave() {
    let p = profile!("ios-2752x2064-120-pyrowave");
    rests_at_the_most(
        &on_devices("D-ipad-120-pyrowave", &p, f64::INFINITY),
        12.0,
        15.0,
    );
}

#[test]
fn android_1080p_120() {
    let p = profile!("android-2400x1080-120-hevc");
    rests_at_the_most(
        &on_devices("D-android-1080p-120", &p, f64::INFINITY),
        16.0,
        25.0,
    );
}

#[test]
fn linux_800p_90() {
    let p = profile!("linux-1280x800-90-hevc");
    rests_at_the_most(
        &on_devices("D-linux-800p-90", &p, f64::INFINITY),
        12.0,
        15.0,
    );
}

#[test]
fn android_1260p_121() {
    let p = profile!("android-2800x1260-121-hevc");
    rests_at_the_most(
        &on_devices("D-android-1260p-121", &p, f64::INFINITY),
        15.0,
        20.0,
    );
}

/// The record ends at half the most of the mode. A level time past it is the kinder guess.
#[test]
fn mac_175_flat() {
    let p = profile!("macos-3440x1440-175-hevc");
    rests_at_the_most(&on_devices("D-mac-175-flat", &p, f64::INFINITY), 19.0, 23.0);
}

/// The link stands still for longer than a frame's time again and again. Its stalls make the
/// late pictures, and neither stage is held for them.
#[test]
fn android_1260p_121_stalls() {
    let p = profile!("android-2800x1260-121-hevc");
    let mut sc = on_devices("D-android-1260p-121-stalls", &p, f64::INFINITY);
    let link = stalling_link("", 0.0);
    (sc.paths, sc.pauses, sc.depth_us) = (link.paths, link.pauses, link.depth_us);
    let seen = seen(&sc);
    assert!(seen.rate > 200.0 && seen.rate < 320.0, "{seen:?}");
    assert!(seen.usual_ms < 24.0 && seen.late_ms < 400.0, "{seen:?}");
    assert!(seen.skipped == 0.0 && seen.flushes == 0.0, "{seen:?}");
    assert!(seen.binds == 0.0 && seen.named == 0.0, "{seen:?}");
}

/// An encoder that falls behind before the most of the mode, on several seeds: the rate rests in
/// `mbps`, where it keeps up, and nothing says that it is slow. The bounds of the usual and of the
/// late picture are milliseconds.
fn rests_where_it_keeps_up(mut sc: Scenario, mbps: [f64; 2], usual_ms: f64, late_ms: f64) {
    for seed in 6..=9 {
        sc.seed = seed;
        let seen = seen(&sc);
        let [least, most] = mbps;
        assert!(seen.rate > least && seen.rate < most, "{seed}: {seen:?}");
        assert!(seen.usual_ms < usual_ms, "{seed}: {seen:?}");
        assert!(seen.late_ms < late_ms, "{seed}: {seen:?}");
        assert!(seen.skipped < 30.0, "{seed}: {seen:?}");
        assert!(seen.flushes == 0.0 && seen.named == 0.0, "{seed}: {seen:?}");
    }
}

/// The encoder's owner has seen it fall behind over 600 Mbit/s. The record has no such frame, so
/// the case takes a time that grows as the size does from there.
#[test]
fn mac_175_steep() {
    let p = profile!("macos-3440x1440-175-hevc");
    let sc = on_devices("D-mac-175", &p, 600e3 / 8.0 / 175.0);
    rests_where_it_keeps_up(sc, [600.0, 1100.0], 24.0, 46.0);
}

/// The encoder keeps up to about 600 Mbit/s. The first cut lands on a size that it only just
/// carries, so the frames inside stay until a second cut.
#[test]
fn mac_240_large() {
    let p = profile!("macos-5120x1440-240-hevc-large");
    let sc = on_devices("D-mac-240-large", &p, f64::INFINITY);
    rests_where_it_keeps_up(sc, [340.0, 700.0], 14.0, 30.0);
}

/// The same encoder applies 874 Mbit/s of any rate. A burst of motion on the desktop lifts the
/// limit to the most of the mode, and the game's frames fill the encoder under half of that.
#[test]
fn mac_240_large_at_the_rate_it_applies() {
    let p = profile!("macos-5120x1440-240-hevc-large");
    let mut sc = on_devices("D-mac-240-large-applied", &p, f64::INFINITY);
    (sc.applied_mbps, sc.sigma) = (874.0, 0.03);
    sc.content = vec![(9.0, sc.secs, 800.0)];
    sc.calm = vec![(0.0, 9.0, 0.0), (9.6, 12.0, 0.0), (40.0, 43.0, 0.0)];
    rests_where_it_keeps_up(sc, [340.0, 700.0], 14.0, 30.0);
}

/// The encoder takes longer under a game than under a desktop. Few of its frames between 100 and
/// 400 KB went in close together, so the model is slower there than the encoder was.
#[test]
fn mac_240_game() {
    let p = profile!("macos-5120x1440-240-hevc-game");
    let sc = on_devices("D-mac-240-game", &p, f64::INFINITY);
    rests_where_it_keeps_up(sc, [150.0, 700.0], 17.0, 24.0);
}

/// The link sets the rate. The encoder's hitches cost the frames that are skipped.
#[test]
fn mac_240_pyrowave() {
    let p = profile!("macos-5120x1440-240-pyrowave");
    let mut sc = on_its_link(on_devices("D-mac-240-pyrowave", &p, f64::INFINITY), &p);
    for seed in 6..=9 {
        sc.seed = seed;
        let seen = seen(&sc);
        assert!(near(seen.rate, 2015.0, 0.03), "{seed}: {seen:?}");
        assert!(
            seen.usual_ms < 9.0 && seen.late_ms < 16.0,
            "{seed}: {seen:?}"
        );
        assert!(
            seen.flushes == 0.0 && seen.binds == 0.0 && seen.named == 0.0,
            "{seed}: {seen:?}"
        );
    }
}

/// The link stands still more than three times a second. The rate comes back after each stall, so
/// the stalls cost late pictures and no more.
#[test]
fn ipad_120_stalls() {
    let p = profile!("ios-2752x2064-120-hevc");
    let mut sc = on_its_link(on_devices("D-ipad-120-stalls", &p, f64::INFINITY), &p);
    for seed in 6..=9 {
        sc.seed = seed;
        let low = share_of(between(&run(&sc)[0], 12.0, 40.0), |d| d.rate_bps < 16e6);
        assert!(low < 0.1, "{seed}: {low}");
        let seen = seen(&sc);
        assert!(near(seen.rate, 32.7, 0.03), "{seed}: {seen:?}");
        assert!(
            seen.usual_ms < 18.0 && seen.late_ms < 125.0,
            "{seed}: {seen:?}"
        );
        assert!(
            seen.skipped == 0.0 && seen.flushes == 0.0 && seen.binds == 0.0 && seen.named == 0.0,
            "{seed}: {seen:?}"
        );
    }
}

/// The session behind this profile sent frames of 413 KB, and 205 to 220 of them a second.
#[test]
fn a_fixed_rate_gives_the_measured_frame_rate() {
    let p = profile!("macos-5120x1440-240-hevc-large");
    let mut sc = on_devices("D-mac-240-large-fixed", &p, f64::INFINITY);
    sc.seats[0].fixed_mbps = Some(413.0 * 8.0 * 240.0 / 1e3);
    // Nineteen frames in twenty were at most a twentieth over that size.
    sc.sigma = 0.03;
    let seen = seen(&sc);
    assert!(seen.unseen < 0.01, "{seen:?}");
    let fps = 240.0 - seen.skipped / 60.0;
    assert!((205.0..=221.0).contains(&fps), "{fps}");
}

/// A decoder that takes two intervals for a frame: the client drops the backlog, and waits out
/// its pause before it does so again.
#[test]
fn a_slow_decoder_is_flushed() {
    let p = profile!("macos-5120x1440-240-hevc");
    let mut sc = on_devices("D-slow-decoder", &p, f64::INFINITY);
    sc.secs = 20.0;
    let decoder = Model {
        sizes: vec![(1.0, 1, vec![(0.0, 2.0 * SEC / 240.0)])],
        ..model(&p.decoder, f64::INFINITY)
    };
    sc.measured.as_mut().expect("on_devices").decoder = Some(Rc::new(decoder));
    let rows = &run(&sc)[0];
    let flushes: Vec<f64> = (rows.iter().filter(|r| r.flushed).map(|r| r.t)).collect();
    let pause_us = crate::reanchor::FLUSH_COOLDOWN.as_secs_f64() * SEC;
    assert!(flushes.len() > 4, "{flushes:?}");
    // A frame's place in the timeline is its tick, and a flush comes a few frames later.
    assert!(
        flushes.windows(2).all(|w| w[1] - w[0] > 0.9 * pause_us),
        "{flushes:?}"
    );
}
