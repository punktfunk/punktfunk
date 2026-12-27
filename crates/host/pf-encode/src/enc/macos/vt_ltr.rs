//! The pictures of a VideoToolbox HEVC session the client confirmed, as the session is told them.
//!
//! The encoder marks a picture with a token. The host hands the token back once the client
//! confirmed that picture, and the encoder then keeps it as a long-term reference. The frame
//! after a loss is asked to refer to the newest such picture alone, so the client can show it.
//!
//! Until a keyframe's token is handed back, no later picture carries one.
//!
//! Pure, so its tests run on every target.

use crate::Acked;
use std::collections::VecDeque;

/// Tokens held for a confirmation. The client confirms within the seventeen newest frames it
/// decoded, so this many cover any round trip a loss can still be repaired over.
const WAITING: usize = 64;

/// A picture that carries a token the client has not confirmed.
#[derive(Clone, Copy, Debug)]
struct Marked {
    wire: i64,
    token: i64,
    keyframe: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Confirmations {
    /// Oldest first.
    waiting: VecDeque<Marked>,
    /// The newest confirmed picture the encoder still held when its token went back.
    anchor: Option<i64>,
    refresh: bool,
}

impl Confirmations {
    /// The encoder returned picture `wire`, marked with `token` or not. A keyframe forgets
    /// every picture before it, as the decoder does.
    pub(crate) fn encoded(&mut self, wire: i64, token: Option<i64>, keyframe: bool) {
        if keyframe {
            self.restart();
        }
        let Some(token) = token else { return };
        if self.waiting.len() == WAITING {
            self.waiting.pop_front();
        }
        self.waiting.push_back(Marked {
            wire,
            token,
            keyframe,
        });
    }

    /// The tokens frame `cur` hands back: those of the pictures `acked` names. Every confirmed
    /// picture descends from the keyframe, so any of them confirms the keyframe too. A picture
    /// more than `reach` frames back has left the encoder's buffer and is no anchor.
    pub(crate) fn hand_back(&mut self, acked: Acked, cur: i64, reach: i64) -> Vec<i64> {
        let mut tokens = Vec::new();
        self.waiting.retain(|m| {
            let confirmed = acked.contains(m.wire) || (m.keyframe && m.wire <= acked.last);
            if confirmed {
                tokens.push(m.token);
                if cur - m.wire <= reach {
                    self.anchor = self.anchor.max(Some(m.wire));
                }
            }
            !confirmed
        });
        tokens
    }

    /// Ask the next frame to refer to a confirmed picture only. `false`: there is none.
    pub(crate) fn ask_refresh(&mut self) -> bool {
        self.refresh = self.anchor.is_some();
        self.refresh
    }

    /// Whether the next frame is to refer to a confirmed picture only. Clears the ask.
    pub(crate) fn take_refresh(&mut self) -> bool {
        std::mem::take(&mut self.refresh)
    }

    /// No picture confirmed so far anchors a loss.
    pub(crate) fn distrust(&mut self) {
        self.anchor = None;
    }

    pub(crate) fn restart(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acked(last: i64, mask: u16) -> Acked {
        Acked { last, mask }
    }

    /// A loss is anchored once a confirmation came in time, and each token goes back once.
    #[test]
    fn a_confirmed_picture_anchors_a_loss() {
        let mut c = Confirmations::default();
        c.encoded(0, Some(100), true);
        assert!(!c.ask_refresh(), "nothing is confirmed");
        assert_eq!(c.hand_back(acked(0, 0), 2, 5), [100]);
        c.encoded(1, None, false);
        c.encoded(2, Some(102), false);
        c.encoded(3, Some(103), false);
        assert_eq!(c.hand_back(acked(3, 0b111), 5, 5), [102, 103]);
        assert!(c.hand_back(acked(3, 0b111), 6, 5).is_empty());
        assert!(c.ask_refresh());
        assert!(c.take_refresh());
        assert!(!c.take_refresh(), "one frame answers the ask");
        assert!(c.ask_refresh(), "the anchor stays for the next loss");
    }

    /// The keyframe's token goes back however late, or no later picture would carry one. A
    /// picture that left the encoder's buffer is no anchor.
    #[test]
    fn a_late_confirmation_goes_back_but_anchors_nothing() {
        let mut c = Confirmations::default();
        c.encoded(0, Some(100), true);
        assert_eq!(c.hand_back(acked(30, u16::MAX), 40, 5), [100]);
        assert!(!c.ask_refresh());
        c.encoded(40, Some(140), false);
        assert_eq!(c.hand_back(acked(40, 0), 46, 5), [140]);
        assert!(!c.ask_refresh());
        c.encoded(46, Some(146), false);
        assert_eq!(c.hand_back(acked(46, 0), 51, 5), [146]);
        assert!(c.ask_refresh());
    }

    /// A lost picture keeps its token. A keyframe and a distrust each end the anchor.
    #[test]
    fn a_keyframe_forgets_what_came_before_it() {
        let mut c = Confirmations::default();
        c.encoded(0, Some(100), true);
        c.encoded(1, Some(101), false);
        c.encoded(2, Some(102), false);
        assert_eq!(c.hand_back(acked(2, 0b10), 3, 5), [100, 102], "1 was lost");
        c.distrust();
        assert!(!c.ask_refresh());
        c.encoded(3, Some(103), false);
        assert_eq!(c.hand_back(acked(3, 0), 4, 5), [103]);
        assert!(c.ask_refresh());
        c.encoded(4, Some(104), true);
        assert!(!c.take_refresh() && !c.ask_refresh());
        assert!(c.hand_back(acked(3, 0b111), 5, 5).is_empty());
        for wire in 5..200 {
            c.encoded(wire, Some(wire), false);
        }
        assert_eq!(c.waiting.len(), WAITING);
    }
}
