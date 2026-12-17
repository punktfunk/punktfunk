//! What a side of a split stream shows of the players on it: their tags for a while after a
//! change, or the loss once the last one left. The stream's chrome draws it; a host that draws
//! its own chrome asks [`Roster`].

use crate::theme::fade;
use std::time::{Duration, Instant};

/// What a side's chrome shows of the players on it.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) enum Shows {
    #[default]
    Nothing,
    /// Their tags, shown since `since` and until `until`.
    Tags { since: Instant, until: Instant },
    /// The side's last controller left it.
    Lost,
}

/// What shows once the side's players went from `was` to `now` at `at`. A change shows the
/// tags for a toast's life, and tags already up stay up for it; a change to nobody shows the
/// loss until someone comes.
pub(crate) fn step(shows: Shows, was: &[u8], now: &[u8], at: Instant) -> Shows {
    match shows {
        _ if was != now && now.is_empty() => Shows::Lost,
        _ if was != now => Shows::Tags {
            since: match shows {
                Shows::Tags { since, until } if at < until => since,
                _ => at,
            },
            until: at + Duration::from_secs_f64(fade::NOTICE_LIFE),
        },
        Shows::Tags { until, .. } if at >= until => Shows::Nothing,
        shows => shows,
    }
}

/// How much of the tags shows at `at`: they come in as a thing arrives ([`fade::APPEAR`]) and
/// go as a toast does, over the last [`fade::NOTICE_TAIL`] of their life.
pub(crate) fn tags_alpha(since: Instant, until: Instant, at: Instant) -> f32 {
    let age = at.saturating_duration_since(since).as_secs_f64();
    let left = until.saturating_duration_since(at).as_secs_f64();
    let rise = crate::anim::approach(0.0, 1.0, age, fade::APPEAR);
    rise.min(left / fade::NOTICE_TAIL).clamp(0.0, 1.0) as f32
}

/// The player numbers on a side, connected ones only, and what its chrome shows of them.
#[derive(Default)]
pub struct Roster {
    on: Vec<u8>,
    pub(crate) shows: Shows,
}

impl Roster {
    /// The side's players are `now`, at `at`.
    pub fn set(&mut self, now: &[u8], at: Instant) {
        self.shows = step(self.shows, &self.on, now, at);
        if self.on != now {
            self.on = now.to_vec();
        }
    }

    /// The tags to draw at `at` and how much of them shows, and whether the side lost its last
    /// controller.
    pub fn shown(&mut self, at: Instant) -> (&[u8], f32, bool) {
        self.shows = step(self.shows, &self.on, &self.on, at);
        match self.shows {
            Shows::Nothing => (&[], 0.0, false),
            Shows::Tags { since, until } => (&self.on, tags_alpha(since, until, at), false),
            Shows::Lost => (&[], 0.0, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change of who is on a side shows their tags for a toast's life; a change to nobody
    /// shows the loss until someone comes.
    #[test]
    fn a_change_of_players_shows_their_tags_for_a_while() {
        use Shows::{Lost, Nothing};
        let t0 = Instant::now();
        let life = Duration::from_secs_f64(fade::NOTICE_LIFE);
        let tags = Shows::Tags {
            since: t0,
            until: t0 + life,
        };
        let old = Shows::Tags {
            since: t0,
            until: t0,
        };
        let (up, t1) = (tags, t0 + life / 2);
        let still_up = Shows::Tags {
            since: t0,
            until: t1 + life,
        };
        // What shows, the players before and after, when, and what shows then.
        type Row<'a> = (&'a str, Shows, &'a [u8], &'a [u8], Instant, Shows);
        let rows: [Row; 12] = [
            ("a player comes", Nothing, &[], &[1], t0, tags),
            ("a second one joins", Nothing, &[1], &[1, 2], t0, tags),
            ("one moves away", Nothing, &[1, 2], &[2], t0, tags),
            ("a change starts the time again", old, &[1], &[2], t0, tags),
            ("tags up stay up", up, &[1], &[1, 2], t1, still_up),
            (
                "the tags stay their time",
                tags,
                &[1],
                &[1],
                t0 + life / 2,
                tags,
            ),
            ("and go after it", tags, &[1], &[1], t0 + life, Nothing),
            ("the last one goes", tags, &[1], &[], t0, Lost),
            ("the loss stands", Lost, &[], &[], t0 + life * 10, Lost),
            ("someone comes", Lost, &[], &[2], t0, tags),
            ("nobody changes", Nothing, &[1], &[1], t0, Nothing),
            ("a side nobody was on", Nothing, &[], &[], t0, Nothing),
        ];
        for (what, shows, was, now, at, want) in rows {
            assert_eq!(step(shows, was, now, at), want, "{what}");
        }
        let mut roster = Roster::default();
        roster.set(&[3, 1], t0);
        assert_eq!(
            roster.shown(t0),
            (&[3, 1][..], 0.0, false),
            "the side's numbers"
        );
        assert_eq!(roster.shown(t0 + life), (&[][..], 0.0, false));
        roster.set(&[], t0 + life);
        assert_eq!(roster.shown(t0 + life * 2), (&[][..], 0.0, true));
    }

    /// The tags come in as a thing arrives and go as a toast does, over its tail.
    #[test]
    fn the_tags_fade_in_and_out() {
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let alpha = |s: f64| tags_alpha(t0, at(fade::NOTICE_LIFE), at(s));
        assert_eq!(alpha(0.0), 0.0, "in from nothing");
        assert!(alpha(fade::APPEAR) > 0.6 && alpha(fade::APPEAR) < 0.7);
        assert!(alpha(1.0) > 0.999, "whole between");
        let half_tail = fade::NOTICE_LIFE - fade::NOTICE_TAIL / 2.0;
        assert!((alpha(half_tail) - 0.5).abs() < 1e-3, "half way out");
        assert_eq!(alpha(fade::NOTICE_LIFE), 0.0, "gone at the end");
    }
}
