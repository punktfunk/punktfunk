//! What the Games page says where it has no titles to show, and what a person can do there. Home says the
//! same of the same host.

use super::{Library, Place};
use crate::library::LibraryPhase;
use crate::model::HostRow;
use crate::screens::Ctx;
use crate::view::kit::Act;
use pf_l10n::{client as c, common, console as m};

/// What a button of such a page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Do {
    Wake,
    Connect,
    Desktop,
    Retry,
    PairAgain,
    Details,
}

impl Do {
    pub(super) fn act(self) -> Act {
        let (id, label, icon) = match self {
            Do::Wake => ("wake", m::console_verb_wake(), Some("power")),
            Do::Connect => ("connect", common::common_connect(), None),
            Do::Desktop => ("desktop", c::lib_stream_desktop(), Some("monitor")),
            Do::Retry => ("retry", common::common_retry(), Some("refresh-cw")),
            Do::PairAgain => ("pair", m::console_card_pair_again(), None),
            Do::Details => ("details", m::console_verb_details(), None),
        };
        Act { id, label, icon }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Says {
    /// The mark's icon. The moon of a host that sleeps is grey.
    pub(super) icon: &'static str,
    pub(super) sentence: String,
    pub(super) line: Option<String>,
    /// It is a wait, and `line` says for what.
    pub(super) waits: bool,
    /// The first one is the page's first action.
    pub(super) acts: Vec<Do>,
}

/// What the page says of `host` where it does not answer, and nothing of one that nobody has asked yet.
/// A page of its own over the Games tab keeps the titles it opened with.
pub(super) fn of_host(host: &HostRow) -> Option<Says> {
    if !host.away() {
        return None;
    }
    let wait = |icon, sentence, acts| Says {
        icon,
        sentence,
        line: None,
        waits: false,
        acts,
    };
    Some(match (host.can_wake, host.auto_wake_off) {
        (true, off) => {
            let mut acts = vec![Do::Wake, Do::Details];
            if off {
                acts.insert(1, Do::Connect);
            }
            wait("moon", m::console_home_asleep_body(&host.name), acts)
        }
        (false, _) => {
            let acts = vec![Do::Connect, Do::Details];
            wait("monitor", m::console_home_offline_body(&host.name), acts)
        }
    })
}

/// What it says of a list that is `phase`, and nothing once that has titles.
pub(super) fn of_list(library: &Library, phase: &LibraryPhase, ctx: &Ctx) -> Option<Says> {
    let host = library.live(ctx.hosts);
    let hidden = match &library.place {
        Place::Hidden(h) => Some(h),
        Place::All | Place::Group(..) => None,
    };
    // The titles hidden for a profile say nothing of the host.
    let host_acts = |first: Option<Do>| -> Vec<Do> {
        let own = hidden.is_none();
        let desktop = (own && !host.local).then_some(Do::Desktop);
        let details = own.then_some(Do::Details);
        [first, desktop, details].into_iter().flatten().collect()
    };
    let (sentence, line, waits, acts) = match phase {
        LibraryPhase::Ready => return None,
        LibraryPhase::Loading => {
            let details = hidden.is_none().then_some(Do::Details);
            let loads = Some(c::lib_loading().to_owned());
            (
                host.name.clone(),
                loads,
                true,
                details.into_iter().collect(),
            )
        }
        LibraryPhase::Empty => {
            let none = match hidden {
                Some(h) => c::lib_hidden_none(&h.name),
                None => c::lib_empty().to_owned(),
            };
            (none, None, false, host_acts(None))
        }
        LibraryPhase::Error {
            title,
            body,
            can_retry,
            pair,
        } => {
            let act = match (pair, can_retry) {
                (true, _) => Some(Do::PairAgain),
                (false, true) => Some(Do::Retry),
                (false, false) => None,
            };
            (title.clone(), Some(body.clone()), false, host_acts(act))
        }
    };
    Some(Says {
        icon: "gamepad-2",
        sentence,
        line,
        waits,
        acts,
    })
}
