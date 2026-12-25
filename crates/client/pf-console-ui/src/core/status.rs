//! The shelf's reads of the host's `/status`: a download's percentage moves, and a game the host
//! has closed since loses its Running badge.
//!
//! There is something to read for while a title downloads, and for [`AFTER_STREAM`] once a stream
//! ended. A read needs a shelf on top, with no launch that asks the host already; without one it
//! waits, and goes once there is one.

use super::{Effect, Timer};
use crate::model::ConsoleCmd;

/// Seconds between two reads. Often enough that a download's percentage moves, rare enough that a
/// long download is not a stream of requests.
const STATUS_POLL: f64 = 2.0;

/// Seconds after a stream ends that the shelf goes on reading. The host may still be closing the
/// game when the stream ends, and its first answer still lists it.
const AFTER_STREAM: f64 = 30.0;

/// What there is to read for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reasons {
    ended: bool,
    download: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Status {
    /// Nothing to read for.
    #[default]
    Idle,
    /// Read less than [`STATUS_POLL`] ago.
    Resting(Reasons),
    /// A read is due, and there is no shelf to read for.
    Waiting(Reasons),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    StreamEnded,
    /// [`AFTER_STREAM`] is over.
    EndOver,
    /// [`STATUS_POLL`] is over.
    RestOver,
    /// Some title on the shelf downloads, or none does.
    Downloads(bool),
    /// A shelf came to the top, or left it.
    Shelf,
}

/// `read` is the read for the shelf on top, where there is one to read for.
pub(crate) fn step(status: &mut Status, event: Event, read: Option<ConsoleCmd>) -> Vec<Effect> {
    let (mut why, mut rests) = match *status {
        Status::Idle => (Reasons::default(), false),
        Status::Resting(why) => (why, true),
        Status::Waiting(why) => (why, false),
    };
    let mut effects = Vec::new();
    match event {
        // The next read goes at once.
        Event::StreamEnded => {
            (why.ended, rests) = (true, true);
            effects.push(Effect::After(Timer::StatusEnd, AFTER_STREAM));
            effects.push(Effect::After(Timer::StatusPoll, 0.0));
        }
        Event::EndOver => why.ended = false,
        Event::RestOver => rests = false,
        Event::Downloads(some) => why.download = some,
        Event::Shelf => {}
    }
    let wanted = why.ended || why.download;
    if let Some(read) = read.filter(|_| wanted && !rests) {
        rests = true;
        effects.push(Effect::Send(read));
        effects.push(Effect::After(Timer::StatusPoll, STATUS_POLL));
    }
    *status = match (rests, wanted) {
        (true, _) => Status::Resting(why),
        (false, true) => Status::Waiting(why),
        (false, false) => Status::Idle,
    };
    effects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_steps() {
        let read = || ConsoleCmd::RefreshRunning {
            addr: "10.0.0.1".into(),
            mgmt: 47990,
            fp_hex: "aa11".into(),
        };
        let reads = || {
            vec![
                Effect::Send(read()),
                Effect::After(Timer::StatusPoll, STATUS_POLL),
            ]
        };
        let ended = Reasons {
            ended: true,
            download: false,
        };
        let download = Reasons {
            ended: false,
            download: true,
        };
        let none = Reasons::default();
        let rows = [
            (
                "a stream's end has the shelf read at once, and for a while",
                Status::Idle,
                Event::StreamEnded,
                true,
                Status::Resting(ended),
                vec![
                    Effect::After(Timer::StatusEnd, AFTER_STREAM),
                    Effect::After(Timer::StatusPoll, 0.0),
                ],
            ),
            (
                "the next read goes when the last one is old enough",
                Status::Resting(ended),
                Event::RestOver,
                true,
                Status::Resting(ended),
                reads(),
            ),
            (
                "the while after a stream ends",
                Status::Resting(ended),
                Event::EndOver,
                true,
                Status::Resting(none),
                vec![],
            ),
            (
                "with nothing to read for the reads stop",
                Status::Resting(none),
                Event::RestOver,
                true,
                Status::Idle,
                vec![],
            ),
            (
                "a download that begins is read at once",
                Status::Idle,
                Event::Downloads(true),
                true,
                Status::Resting(download),
                reads(),
            ),
            (
                "a download outlasts the while after a stream",
                Status::Resting(Reasons {
                    ended: true,
                    download: true,
                }),
                Event::EndOver,
                true,
                Status::Resting(download),
                vec![],
            ),
            (
                "a read just made is not made again for a download",
                Status::Resting(ended),
                Event::Downloads(true),
                true,
                Status::Resting(Reasons {
                    ended: true,
                    download: true,
                }),
                vec![],
            ),
            (
                "with no shelf on top the read waits",
                Status::Resting(download),
                Event::RestOver,
                false,
                Status::Waiting(download),
                vec![],
            ),
            (
                "and goes as soon as one is",
                Status::Waiting(download),
                Event::Shelf,
                true,
                Status::Resting(download),
                reads(),
            ),
            (
                "a shelf with nothing to read for reads nothing",
                Status::Idle,
                Event::Shelf,
                true,
                Status::Idle,
                vec![],
            ),
            (
                "the last download over, a read that waited is dropped",
                Status::Waiting(download),
                Event::Downloads(false),
                false,
                Status::Idle,
                vec![],
            ),
        ];
        for (name, mut state, event, shelf, then, effects) in rows {
            let did = step(&mut state, event, shelf.then(read));
            assert_eq!(did, effects, "{name}");
            assert_eq!(state, then, "{name}");
        }
    }
}
