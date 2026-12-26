//! What a host's card says under its name: for a saved host one sentence from the probe sweep,
//! this device's own session and what the host has up, and for a found one whether a click
//! pairs first ([`Found`]). The GTK and WinUI host cards share it.

use crate::trust::KnownHost;
use pf_l10n::client;

/// This device's session with a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    /// Connected, and the host still starts what it streams: this stage.
    Starting(punktfunk_core::quic::StartStatus),
    Streaming,
    /// A pad session is up: this device's controllers play on the host, with no picture.
    Controller,
}

/// What a saved card says under its name: one sentence, one register
/// (`design/apple-touch-ui-overhaul.md` §2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    /// Connecting, and the host says what it waits on ([`crate::connect::start_line`]).
    Starting(punktfunk_core::quic::StartStatus),
    /// This device streams from it.
    Streaming,
    /// This device is a controller for it.
    Controller,
    Playing(String),
    Online,
    /// Online, and its host is this device's own ([`crate::trust::local`]).
    Here,
    /// Answers, but nothing is pinned yet: a click runs the pairing.
    NotPaired,
    /// Offline with a MAC and auto-wake on: a click wakes it first.
    OfflineWakes,
    Offline,
    /// Joined through its invite. Nothing says beforehand whether the host answers.
    ByInvite,
    /// Its invite ended: only a new one gets there.
    InviteEnded,
}

/// A host card's tile. It carries what a presence dot would: every client draws these three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tile {
    /// The host answers and is paired: the brand fill.
    Lit,
    /// The host doesn't answer, or its invite ended: grey, its name in quieter ink.
    Asleep,
    /// Found on the network, not paired yet, or joined by invite: a tinted outline.
    Outline,
}

/// A found card: a host on the network that no saved record matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// The card's line leads with "Pairing required" and a lock: a click pairs first. Only an
    /// advert that says `optional` offers trust on first use instead.
    pub pairs: bool,
    /// An outline while the host answers the sweep where it advertises, asleep while not.
    pub tile: Tile,
}

impl Found {
    /// `pair_optional`: the advert says `optional`. `answered`: the host answered the last sweep.
    pub fn of(pair_optional: bool, answered: bool) -> Found {
        Found {
            pairs: !pair_optional,
            tile: if answered {
                Tile::Outline
            } else {
                Tile::Asleep
            },
        }
    }
}

impl Status {
    /// `host`'s card: this device's session with it first, else [`Self::from_parts`], pinned by
    /// the record's fingerprint and woken where auto-wake is on and the record has a MAC. A host
    /// with an invite has no online state: its card says how it is reached.
    pub fn of(
        host: &KnownHost,
        online: bool,
        phase: Option<Phase>,
        playing: &str,
        auto_wake: bool,
        here: bool,
    ) -> Status {
        match phase {
            Some(Phase::Connecting) => Status::Connecting,
            Some(Phase::Starting(s)) => Status::Starting(s),
            Some(Phase::Streaming) => Status::Streaming,
            Some(Phase::Controller) => Status::Controller,
            None if host.invite.is_some() => Status::of_invite(!host.joins()),
            None => {
                let wakes = auto_wake && !host.mac.is_empty();
                Status::from_parts(online, !host.fp_hex.is_empty(), wakes, playing, here)
            }
        }
    }

    /// The status of a card whose host is joined through an invite, `ended` or not.
    pub fn of_invite(ended: bool) -> Status {
        match ended {
            true => Status::InviteEnded,
            false => Status::ByInvite,
        }
    }

    /// A card's status while this device has no session with its host. `online`: the host
    /// answers. `pinned`: the card holds the host's fingerprint, else a click pairs. `wakes`: a
    /// click wakes the sleeping host. `playing`: the title it has up, empty for none. `here`: the
    /// host is this device's own, which never wakes from here.
    pub fn from_parts(
        online: bool,
        pinned: bool,
        wakes: bool,
        playing: &str,
        here: bool,
    ) -> Status {
        if !online {
            if wakes && !here {
                Status::OfflineWakes
            } else {
                Status::Offline
            }
        } else if !pinned {
            Status::NotPaired
        } else if !playing.is_empty() {
            Status::Playing(playing.to_string())
        } else if here {
            Status::Here
        } else {
            Status::Online
        }
    }

    pub fn sentence(&self) -> String {
        match self {
            Status::Connecting => client::hostcard_status_connecting().into(),
            Status::Starting(s) => crate::connect::start_line(*s)
                .unwrap_or_else(|| client::hostcard_status_connecting().into()),
            Status::Streaming => client::hostcard_status_streaming().into(),
            Status::Controller => client::hostcard_status_controller().into(),
            Status::Playing(title) => client::hostcard_status_playing(title),
            Status::Online => client::hostcard_status_online().into(),
            Status::Here => client::hostcard_status_this_device().into(),
            Status::NotPaired => client::hostcard_status_not_paired().into(),
            Status::OfflineWakes => client::hostcard_status_offline_wakes().into(),
            Status::Offline => client::hostcard_status_offline().into(),
            Status::ByInvite => client::hostcard_by_invite().into(),
            Status::InviteEnded => client::join_ended().into(),
        }
    }

    /// What the card's tile says. `paired`: the record holds the host's fingerprint.
    pub fn tile(&self, paired: bool) -> Tile {
        match self {
            Status::Offline | Status::OfflineWakes | Status::InviteEnded => Tile::Asleep,
            Status::NotPaired | Status::ByInvite => Tile::Outline,
            _ if paired => Tile::Lit,
            _ => Tile::Outline,
        }
    }

    /// This device is connecting to the host: the card waits, with a spinner.
    pub fn connecting(&self) -> bool {
        matches!(self, Status::Connecting | Status::Starting(_))
    }

    /// The host answers: what the Online group and a wake's gate ask.
    pub fn live(&self) -> bool {
        matches!(
            self,
            Status::Online
                | Status::Here
                | Status::Streaming
                | Status::Controller
                | Status::Playing(_)
                | Status::NotPaired
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, addr: &str, fp: &str) -> KnownHost {
        KnownHost {
            name: name.into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: fp.into(),
            ..KnownHost::default()
        }
    }

    #[test]
    fn a_status_is_one_sentence() {
        let mut k = host("Desk", "10.0.0.2", "ab");
        assert_eq!(Status::of(&k, true, None, "", true, false), Status::Online);
        assert_eq!(
            Status::of(&k, true, None, "Hades", true, false).sentence(),
            "Playing Hades"
        );
        assert_eq!(
            Status::of(&k, true, Some(Phase::Connecting), "Hades", true, false),
            Status::Connecting
        );
        let streaming = Status::of(&k, false, Some(Phase::Streaming), "Hades", true, false);
        assert_eq!(
            streaming,
            Status::Streaming,
            "this device's stream beats the probe"
        );
        assert!(streaming.live());
        assert_eq!(
            Status::of(&k, false, None, "", true, false),
            Status::Offline
        );
        k.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
        assert_eq!(
            Status::of(&k, false, None, "", true, false),
            Status::OfflineWakes
        );
        assert_eq!(
            Status::of(&k, false, None, "", false, false),
            Status::Offline
        );
        let placeholder = host("Den", "10.0.0.3", "");
        assert_eq!(
            Status::of(&placeholder, true, None, "", true, false),
            Status::NotPaired
        );
        assert!(Status::NotPaired.live());
        assert!(!Status::OfflineWakes.live());
    }

    /// A host with an invite says how it is reached, whatever a wake or an advert would say, and
    /// this device's session with it comes first.
    #[test]
    fn a_host_with_an_invite_has_no_online_state() {
        let mut k = host("Desk", "", "ab");
        k.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
        let invite = crate::trust::HostInvite {
            server: "a.example".into(),
            secret: [1; 10],
            pq: [2; 32],
            rejoin: None,
            ended: false,
        };
        k.invite = Some(Box::new(invite));
        for ended in [false, true] {
            k.invite.as_mut().unwrap().ended = ended;
            let line = k.invite.as_ref().unwrap().card_line();
            for online in [false, true] {
                let status = Status::of(&k, online, None, "Hades", true, false);
                assert_eq!(status, Status::of_invite(ended));
                assert_eq!(status.sentence(), line);
                assert!(!status.live());
            }
        }
        let streams = Status::of(&k, false, Some(Phase::Streaming), "", true, false);
        assert_eq!(streams, Status::Streaming);
    }

    /// Each case of the ladder from its parts: asleep before anything, then unpinned, then
    /// what the host has up, then this device's own.
    #[test]
    fn a_status_follows_from_its_parts() {
        let hades = || Status::Playing("Hades".into());
        // (online, pinned, wakes, playing, here)
        let rows = [
            ((false, true, false, "", false), Status::Offline),
            ((false, true, true, "", false), Status::OfflineWakes),
            ((false, true, true, "", true), Status::Offline),
            ((false, false, true, "Hades", false), Status::OfflineWakes),
            ((true, false, true, "Hades", true), Status::NotPaired),
            ((true, true, false, "Hades", false), hades()),
            ((true, true, false, "Hades", true), hades()),
            ((true, true, false, "", true), Status::Here),
            ((true, true, true, "", false), Status::Online),
        ];
        for ((online, pinned, wakes, playing, here), want) in rows {
            let got = Status::from_parts(online, pinned, wakes, playing, here);
            assert_eq!(got, want, "{:?}", (online, pinned, wakes, playing, here));
        }
    }

    #[test]
    fn a_tile_says_whether_the_host_answers() {
        assert_eq!(Status::Online.tile(true), Tile::Lit);
        assert_eq!(Status::Playing("Hades".into()).tile(true), Tile::Lit);
        assert_eq!(Status::Connecting.tile(true), Tile::Lit);
        assert_eq!(Status::Offline.tile(true), Tile::Asleep);
        assert_eq!(Status::OfflineWakes.tile(true), Tile::Asleep);
        assert_eq!(Status::NotPaired.tile(false), Tile::Outline);
        assert_eq!(
            Status::Connecting.tile(false),
            Tile::Outline,
            "a first connect stays an outline"
        );
        assert_eq!(
            Status::Offline.tile(false),
            Tile::Asleep,
            "asleep beats unpaired"
        );
    }

    /// A found card pairs first unless its advert says `optional`, an advert with no pairing
    /// word included, and draws asleep while its host does not answer.
    #[test]
    fn a_found_card_pairs_unless_it_trusts_first_use() {
        let found = |optional, answered| {
            let f = Found::of(optional, answered);
            (f.pairs, f.tile)
        };
        assert_eq!(found(false, true), (true, Tile::Outline));
        assert_eq!(found(true, true), (false, Tile::Outline));
        assert_eq!(found(false, false), (true, Tile::Asleep));
    }

    /// This device's own host says so while it answers; offline it never offers a wake, and
    /// what it has up reads as for any host.
    #[test]
    fn this_devices_host_reads_this_device() {
        let mut k = host("Desk", "10.0.0.2", "ab");
        k.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
        let here = Status::of(&k, true, None, "", true, true);
        assert_eq!(here.sentence(), "This device");
        assert!(here.live());
        assert_eq!(Status::of(&k, false, None, "", true, true), Status::Offline);
        assert_eq!(
            Status::of(&k, true, None, "Hades", true, true).sentence(),
            "Playing Hades"
        );
    }
}
