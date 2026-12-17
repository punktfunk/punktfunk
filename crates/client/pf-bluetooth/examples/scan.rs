//! Searches for game controllers for 60 s and prints the adapter state and each found
//! controller's name as they change. `--pair` pairs the first controller found.

use std::time::{Duration, Instant};

fn main() {
    let pair = std::env::args().any(|a| a == "--pair");
    let bt = pf_bluetooth::Bluetooth::start();
    let start = Instant::now();
    let mut last = None;
    let mut asked = false;
    while start.elapsed() < Duration::from_secs(65) {
        bt.scan(true);
        let snap = bt.snapshot();
        let names: Vec<_> = snap
            .found
            .iter()
            .map(|f| (f.name.clone(), f.family))
            .collect();
        let now = (snap.adapter, names, snap.pair.map(|p| p.step));
        if last.as_ref() != Some(&now) {
            println!("{:?}", now);
            last = Some(now);
        }
        if let Some(first) = snap.found.first().filter(|_| pair && !asked) {
            asked = true;
            bt.pair(first.id);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
