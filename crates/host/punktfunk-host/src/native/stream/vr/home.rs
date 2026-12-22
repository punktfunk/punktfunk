//! SteamVR Home crashing in a loop, seen while a VR session streams.
//!
//! SteamVR starts Home again each time it ends, and refuses every game while a start of Home is
//! under way. A Home that ends as soon as it starts is therefore a SteamVR that starts no game.
//! The host tells the client, takes that back once Home is quiet, and changes nothing of
//! SteamVR's.

use super::{steamvr::ProcRef, VrHost};
use crate::gamelease::OutcomeTx;
use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// How often a session looks for Home's processes.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How often it looks for [`WITHIN`] after each look that found a new Home. A crashing Home is
/// started about every 205 ms and runs for 50 to 85 ms of them, so most looks find none.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// This many starts of Home within [`WITHIN`] are the loop.
const STARTS: usize = 3;
/// Also how long no new Home may be seen before the loop is over.
const WITHIN: Duration = Duration::from_secs(10);
/// A process of Home that has run for longer than this is a Home that works.
const WORKS_AFTER: Duration = Duration::from_secs(2);

/// What a session's looks have found of Home.
#[derive(Default)]
struct Home {
    /// When looks found another start.
    starts: Vec<Instant>,
    /// The processes the last look found.
    before: Vec<ProcRef>,
    /// The last look that found a new Home, one not yet older than [`WORKS_AFTER`].
    new: Option<Instant>,
    /// Whether the client's last word is that Home crashes.
    told: bool,
}

/// What a look tells the client.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Word {
    Crashes,
    TakenBack,
}

impl Home {
    /// The look at `now` found `seen`: Home's processes, each with its age. One start runs
    /// several processes, one after the other. A look therefore finds another start only when it
    /// finds none of the processes the look before it found.
    fn look(&mut self, now: Instant, seen: &[(ProcRef, Duration)]) -> Option<Word> {
        self.starts.retain(|at| now - *at <= WITHIN);
        if seen.iter().any(|(_, age)| *age > WORKS_AFTER) {
            self.starts.clear();
        } else if !seen.is_empty() {
            self.new = Some(now);
            if seen.iter().all(|(p, _)| !self.before.contains(p)) {
                self.starts.push(now);
            }
        }
        self.before = seen.iter().map(|(p, _)| *p).collect();
        let word = match self.told {
            false if self.starts.len() >= STARTS => Word::Crashes,
            true if !self.is_new(now) => Word::TakenBack,
            _ => return None,
        };
        self.told = word == Word::Crashes;
        Some(word)
    }

    /// Whether a look of the last [`WITHIN`] before `now` found a new Home.
    fn is_new(&self, now: Instant) -> bool {
        self.new.is_some_and(|at| now - at <= WITHIN)
    }

    /// How long after a look at `now` the next one is due.
    fn next_look(&self, now: Instant) -> Duration {
        if self.is_new(now) {
            LOOK_AGAIN
        } else {
            LOOK_EVERY
        }
    }
}

/// Looks for a crashing Home while the session whose stop flag is `stop` runs. Tells its client
/// through `told` when Home crashes in a loop, and takes that back once no new Home is seen. Ends
/// with the session's control stream. Nothing is sent for a session that lost the driver's slot,
/// however long the look took.
pub(super) async fn watch(host: Arc<VrHost>, stop: Arc<AtomicBool>, told: OutcomeTx) {
    let (mut home, mut wait) = (Home::default(), Duration::ZERO);
    loop {
        tokio::select! {
            biased;
            () = told.closed() => return,
            () = tokio::time::sleep(wait) => {}
        }
        let look = host.clone();
        let Ok(seen) = tokio::task::spawn_blocking(move || look.homes()).await else {
            return;
        };
        let now = Instant::now();
        let word = home.look(now, &seen);
        wait = home.next_look(now);
        let Some(word) = word else {
            continue;
        };
        let sent = host.while_held(&stop, || {
            match word {
                Word::Crashes => {
                    tracing::warn!(
                        starts = home.starts.len(),
                        "steamvr home keeps crashing: steamvr starts no game"
                    );
                }
                Word::TakenBack => tracing::info!("steamvr home no longer crashes"),
            }
            let _ = told.send(outcome(word));
        });
        if sent.is_none() {
            return;
        }
    }
}

/// `word` as the message that carries it.
fn outcome(word: Word) -> LaunchOutcome {
    match word {
        // A client that shows launch words mid-stream shows this kind's, and ends neither the
        // stream nor a launch over it.
        Word::Crashes => LaunchOutcome::new(
            LaunchOutcomeKind::AdoptedUnknown,
            "SteamVR Home keeps crashing on the host, so games can't start. Turn off SteamVR Home in SteamVR's settings, then start the game again.",
        )
        .worded("launch_vr_home_crashing", &[]),
        // A client keeps the last outcome only, and has no words for this one. A VR session
        // launches no game, so nothing else is taken back with it.
        Word::TakenBack => LaunchOutcome::new(LaunchOutcomeKind::Spawned, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks `every` ms apart: what each finds, as pids with their ages in ms. The looks that
    /// tell the client something, by number.
    fn words(every: u64, looks: &[&[(u32, u64)]]) -> Vec<(usize, Word)> {
        let (start, mut home) = (Instant::now(), Home::default());
        let proc = |&(pid, ms): &(u32, u64)| (ProcRef { pid, start: 1 }, Duration::from_millis(ms));
        let mut look = |i: usize| {
            let seen: Vec<_> = looks[i].iter().map(proc).collect();
            Some((
                i,
                home.look(start + Duration::from_millis(every) * i as u32, &seen)?,
            ))
        };
        (0..looks.len()).filter_map(&mut look).collect()
    }

    /// `n` looks that find nothing but, at the numbers of `starts`, a new process.
    fn starts_at(n: usize, starts: &[usize]) -> Vec<&'static [(u32, u64)]> {
        const NEW: [&[(u32, u64)]; 4] = [&[(1, 50)], &[(2, 80)], &[(3, 10)], &[(4, 60)]];
        let mut looks: Vec<&[_]> = vec![&[]; n];
        starts.iter().zip(NEW).for_each(|(i, new)| looks[*i] = new);
        looks
    }

    /// The third start within ten seconds says that Home crashes, however many looks between
    /// them found none.
    #[test]
    fn three_starts_are_the_loop() {
        let crashes = |i| vec![(i, Word::Crashes)];
        assert_eq!(words(250, &starts_at(9, &[0, 4, 8])), crashes(8));
        assert_eq!(words(1000, &starts_at(11, &[0, 5, 10])), crashes(10));
        assert_eq!(words(1000, &starts_at(12, &[0, 5, 11])), []);
        let chain = |a: u32| [(a, 150), (a + 1, 90), (a + 2, 20)];
        let looks = [chain(1), chain(4), chain(7)];
        let looks: Vec<&[_]> = looks.iter().map(|l| &l[..]).collect();
        assert_eq!(words(250, &looks), crashes(2), "three processes a start");
    }

    /// A Home that works says nothing: one that runs already, one that comes up through a chain
    /// of short processes, with a client that outlives them or with none, and one whose start
    /// follows two that failed.
    #[test]
    fn a_home_that_works_is_no_loop() {
        let steady: &[_] = &[(1, 60_000)];
        assert_eq!(words(250, &[steady; 20]), []);
        let up: &[&[_]] = &[
            &[(1, 100), (2, 90)],
            &[(1, 350), (3, 40)],
            &[(1, 600), (4, 60)],
            &[(1, 850), (5, 80)],
            &[(1, 1_100), (6, 20)],
        ];
        assert_eq!(words(250, up), []);
        let handed_on: &[&[_]] = &[
            &[(1, 100), (2, 10)],
            &[(2, 260), (3, 40)],
            &[(3, 290), (4, 60)],
            &[(4, 310), (5, 80)],
            &[(5, 330)],
        ];
        assert_eq!(words(250, handed_on), []);
        let after_two: &[&[_]] = &[&[(1, 90)], &[(2, 90)], &[(3, 2_100)], &[], &[(4, 90)]];
        assert_eq!(words(1000, after_two), []);
    }

    /// Ten seconds without a new Home take the word back, once. A Home that then crashes again
    /// is told again.
    #[test]
    fn a_quiet_home_takes_the_word_back() {
        let mut looks = starts_at(60, &[0, 1, 2, 30]);
        let told = [(2, Word::Crashes)];
        assert_eq!(words(1000, &looks[..13]), told);
        looks[13..30].fill(&[(9, 60_000)]);
        let back = [told[0], (13, Word::TakenBack)];
        assert_eq!(words(1000, &looks), back);
        (looks[31], looks[32]) = (&[(5, 70)], &[(6, 70)]);
        let again = [back[0], back[1], (32, Word::Crashes), (43, Word::TakenBack)];
        assert_eq!(words(1000, &looks), again);
    }

    /// The times in ms between 201 starts of a Home that crashes, from a SteamVR's log. With
    /// each start running for 50 ms, most sessions that begin among them hear of it within ten
    /// seconds.
    #[test]
    fn a_real_loop_is_told_within_ten_seconds() {
        #[rustfmt::skip]
        const GAPS: [u64; 200] = [
        217, 203, 203, 202, 203, 204, 201, 203, 202, 205, 203, 204, 204, 209, 202, 200, 202,
        200, 201, 203, 204, 201, 201, 203, 202, 203, 203, 203, 201, 203, 202, 203, 202, 201,
        203, 210, 210, 201, 201, 210, 202, 202, 203, 202, 201, 202, 202, 202, 202, 209, 205,
        203, 203, 201, 201, 202, 203, 201, 201, 203, 201, 210, 201, 201, 210, 210, 201, 201,
        201, 203, 203, 202, 210, 210, 202, 201, 201, 210, 201, 202, 209, 200, 209, 201, 201,
        204, 208, 208, 210, 210, 207, 208, 209, 210, 209, 201, 210, 202, 209, 202, 201, 200,
        200, 202, 201, 204, 202, 202, 203, 200, 210, 202, 203, 204, 205, 204, 204, 203, 210,
        201, 205, 209, 201, 201, 200, 205, 204, 206, 200, 203, 203, 204, 202, 201, 200, 205,
        204, 200, 202, 203, 202, 201, 210, 201, 203, 201, 201, 200, 202, 209, 204, 202, 207,
        210, 202, 205, 206, 208, 208, 203, 203, 202, 202, 200, 207, 203, 211, 204, 206, 208,
        205, 202, 208, 208, 209, 204, 207, 202, 200, 210, 208, 210, 203, 204, 204, 206, 209,
        202, 204, 209, 204, 205, 206, 201, 207, 207, 203, 209, 208, 209,
        ];
        let mut at = 0;
        let starts: Vec<u64> = GAPS
            .iter()
            .map(|gap| {
                at += gap;
                at
            })
            .collect();
        let base = Instant::now();
        let hears = |from: u64| {
            let (mut home, mut ms) = (Home::default(), from);
            while ms <= from + 10_000 {
                let runs = |(_, start): &(usize, &u64)| **start <= ms && ms < **start + 50;
                let proc = |(i, start): (usize, &u64)| {
                    let pid = i as u32;
                    (ProcRef { pid, start: 1 }, Duration::from_millis(ms - start))
                };
                let seen: Vec<_> = starts.iter().enumerate().filter(runs).map(proc).collect();
                let now = base + Duration::from_millis(ms);
                if home.look(now, &seen).is_some() {
                    return true;
                }
                ms += home.next_look(now).as_millis() as u64;
            }
            false
        };
        let sessions: Vec<u64> = (0..29_000).step_by(37).collect();
        let heard = sessions.iter().filter(|from| hears(**from)).count();
        let share = heard * 100 / sessions.len();
        assert!(share >= 85, "{share} % heard");
    }

    /// The words fit the wire whole, their kind is one a client shows, and what takes them back
    /// shows nothing.
    #[test]
    fn the_notice_is_shown_whole() {
        let crashes = outcome(Word::Crashes);
        assert!(crashes.notice().is_some_and(|n| n.ends_with("again.")));
        assert_eq!(outcome(Word::TakenBack).notice(), None);
    }
}
