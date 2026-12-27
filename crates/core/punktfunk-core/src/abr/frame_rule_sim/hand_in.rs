//! A client whose feed blocks while its decoder is busy, with and without picture times. Client
//! core drops the queue and asks for a keyframe when frames stand in it.

use super::*;

/// The rule, from a client that never says when a picture is out.
struct NoPictures(Host);

impl Steps for NoPictures {
    fn join(&mut self, id: u32, cfg: Config, now_us: f64) {
        Steps::join(&mut self.0, id, cfg, now_us);
    }

    fn step(&mut self, id: u32, now_us: f64, fact: Fact<'_>) -> Option<Decision> {
        let fact = match fact {
            Fact::Picture(_) => Fact::Next,
            fact => fact,
        };
        Steps::step(&mut self.0, id, now_us, fact)
    }

    fn leave(&mut self, id: u32) {
        Steps::leave(&mut self.0, id);
    }

    fn one_path(&self, a: u32, b: u32) -> bool {
        Host::one_path(&self.0, a, b)
    }
}

/// A stage that works on one frame at a time: `us` for each and `us_per_kb`, 3 % off at most.
fn one_at_a_time(us: f64, us_per_kb: f64) -> Model {
    let size = |kb: f64| {
        let time = us + us_per_kb * kb;
        (kb, 1, vec![(0.0, 0.97 * time), (1.0, 1.03 * time)])
    };
    Model {
        takes: 1,
        gap_us: vec![],
        sizes: vec![size(0.0), size(1e4)],
        drift_us: (0.0, 0.0),
        hitches: 0.0,
        hitch_us: vec![],
        largest_kb: 1e4,
        steep_kb: f64::INFINITY,
    }
}

/// 2160p at 120 Hz over a link of 250 Mbit/s, to a decoder of `us` and `us_per_kb`.
fn tv(id: &'static str, us: f64, us_per_kb: f64) -> Scenario {
    let mut sc = scenario(id, 120.0, P2160_120, 250.0);
    sc.measured = Some(Stages {
        encoder: Rc::new(one_at_a_time(3e3, 0.0)),
        decoder: Some(Rc::new(one_at_a_time(us, us_per_kb))),
        all_intra: false,
    });
    sc.secs = 60.0;
    sc
}

fn rows(sc: &Scenario, pictures: bool) -> Vec<Row> {
    let mut host = Host::new(None);
    let mut sessions = match pictures {
        true => run_with(sc, &mut host),
        false => run_with(sc, &mut NoPictures(host)),
    };
    sessions.remove(0)
}

/// The usual rate from 5 s on, Mbit/s, and the queues the client dropped in that time.
fn rests(sc: &Scenario, pictures: bool) -> (f64, usize) {
    let rows = rows(sc, pictures);
    let part = between(&rows, 5.0, sc.secs);
    let flushes = part.iter().filter(|r| r.flushed).count();
    println!("{} seed {} pictures {pictures}: {flushes}", sc.id, sc.seed);
    (quantile(part.iter().map(mbps), 0.5), flushes)
}

/// A decoder that takes 60 Mbit/s holds the rate, whether it says when a picture is out or not.
#[test]
fn a_decoder_that_limits_the_size_holds_the_rate() {
    for (seed, pictures) in (6..=9).flat_map(|seed| [(seed, false), (seed, true)]) {
        let mut sc = tv("TV-60-mbit", 0.0, 8.0 / 60.0 * 1e3);
        sc.seed = seed;
        let (rate, flushes) = rests(&sc, pictures);
        assert!((40.0..=62.0).contains(&rate), "{seed} {pictures}: {rate}");
        assert!(flushes <= 5, "{seed} {pictures}: {flushes}");
    }
}

/// A decoder that takes 107 pictures a second of any size. The client drops its queue every two
/// seconds, and an empty queue does not pass for a size that helped.
#[test]
fn a_dropped_queue_is_no_help_of_a_smaller_size() {
    for (seed, pictures) in (6..=9).flat_map(|seed| [(seed, false), (seed, true)]) {
        let mut sc = tv("TV-107-pictures", 9.3e3, 0.0);
        sc.seed = seed;
        let (rate, flushes) = rests(&sc, pictures);
        assert!(rate > 0.95 * 0.7 * 250.0, "{seed} {pictures}: {rate}");
        assert!(flushes > 20, "{seed} {pictures}: {flushes}");
    }
}

/// The same decoder keeps its size. The next try of a smaller one waits, also where the client
/// drops its queue in the middle of a try.
#[test]
fn a_decoder_no_size_helps_keeps_its_size() {
    for (seed, pictures) in (6..=9).flat_map(|seed| [(seed, false), (seed, true)]) {
        let mut sc = tv("TV-107-pictures", 9.3e3, 0.0);
        sc.seed = seed;
        let rows = rows(&sc, pictures);
        let part = between(&rows, 20.0, sc.secs);
        let most = quantile(part.iter().map(|r| r.decision.budget), 0.9);
        let cut = part.iter().filter(|r| r.decision.budget < 0.6 * most);
        let cut = cut.count();
        assert!(10 * cut < part.len(), "{seed} {pictures}: {cut}");
    }
}
