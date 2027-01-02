//! The devices that knock: what each one is told, who gets a pairing record, who comes back, and
//! the punch against devices on loopback sockets.

use super::knocks::{Standing, KEPT};
use super::server::{MAX_PUNCHES, PUNCH_FOR, REGISTER_EVERY};
use super::tests::{chosen, eventually, in_an_hour, open_with, FakeHost, FakeServer, GRANT};
use super::*;
use crate::native_pairing::RECONNECT_GRACE;
use crate::vdisplay::policy::{fp_hex, ClientOverlay, DisplayTarget, ModeConflict, Topology};
use pf_invite::seal::{Denial, Keys, Knock};
use pf_invite::Message;
use std::net::UdpSocket;

const FRIEND: [u8; 32] = [0xab; 32];

/// What a device with the certificate `fingerprint` seals when the server saw it at `seen_at`.
fn knock(fingerprint: [u8; 32], seen_at: Addrs, rejoin_proof: Option<[u8; 16]>) -> Knock {
    Knock {
        fingerprint,
        name: "Anna's\u{7} \u{202e}phone\n".into(),
        platform: "ios\u{1b}".into(),
        seen_at,
        local: Vec::new(),
        rejoin_proof,
    }
}

fn at(addr: &str) -> Addrs {
    let mut addrs = Addrs::default();
    addrs.set(addr.parse().unwrap());
    addrs
}

fn hand_in(invites: &Invites, invite: &Invite, id: u8, knock: &Knock, from: Addrs, now: Instant) {
    let sealed = invite.keys().seal_knock(&[id; 16], knock);
    let ids = (invite.wire_id(), [id; 16]);
    invites.knocked(&mut invites.state(), ids, from, &sealed, now);
}

/// The answer to a knock with the id `id`, handed in at `now`, that proves the token `rejoin`.
pub(crate) fn ask_at(
    invites: &Invites,
    invite: &Invite,
    (fingerprint, id): ([u8; 32], u8),
    rejoin: Option<[u8; 16]>,
    now: Instant,
) -> Answer {
    let from = at("9.9.9.9:4000");
    let before = invites.state().replies.len();
    let keys = invite.keys();
    let proof = rejoin.map(|token| keys.rejoin_proof(&token, &fingerprint, &from));
    let knock = knock(fingerprint, from, proof);
    hand_in(invites, invite, id, &knock, from, now);
    let mut state = invites.state();
    assert_eq!(state.replies.len(), before + 1, "every knock is answered");
    state.replies.pop().unwrap().answer
}

/// [`ask_at`] for a device that never came through an invite, now.
pub(crate) fn ask(invites: &Invites, invite: &Invite, fingerprint: [u8; 32]) -> Answer {
    ask_at(invites, invite, (fingerprint, 1), None, Instant::now())
}

/// The ids of the devices that ask at `invite`.
pub(crate) fn asking(invites: &Invites, invite: &Invite) -> Vec<String> {
    let listed = invites.list().into_iter().find(|i| i.id == invite.id);
    listed.unwrap().asking().map(|k| k.id()).collect()
}

/// The id of the device `fingerprint` that asks at `invite`, as the console finds it by its code.
pub(crate) fn entry(invites: &Invites, invite: &Invite, fingerprint: [u8; 32]) -> String {
    let code = punktfunk_core::fp::device_code(&fingerprint);
    let listed = invites.list().into_iter().find(|i| i.id == invite.id);
    let listed = listed.unwrap();
    let id = listed.asking().find(|k| k.code() == code).map(|k| k.id());
    id.expect("the device asks")
}

fn go(answer: Answer) -> [u8; 16] {
    match answer {
        Answer::Go { rejoin, .. } => rejoin,
        other => panic!("not let in: {other:?}"),
    }
}

fn store() -> Arc<NativePairing> {
    let path = crate::test_support::scratch().join("paired.json");
    Arc::new(NativePairing::load_with(Some(path), None, false).unwrap())
}

/// A host with one invite open for an hour.
fn host(grant: Grant) -> (Invites, Arc<NativePairing>, Invite) {
    let np = store();
    let path = crate::test_support::scratch().join("invites.json");
    let invites = open_with(path, chosen, np.clone());
    let invite = invites.create(in_an_hour(), grant).unwrap();
    (invites, np, invite)
}

/// [`Invites::admit`] on a host that writes its own display settings, which waits for nothing.
fn admit(invites: &Invites, proven: &[u8; 32], record: &[u8; 32], authorized: bool) -> bool {
    use futures_util::FutureExt;
    let admitted = invites.admit(proven, record, authorized).now_or_never();
    admitted.expect("an answer at once")
}

/// Lets the device `fingerprint` in through `invite`, and returns its rejoin token.
pub(crate) fn let_in(invites: &Invites, invite: &Invite, fingerprint: [u8; 32]) -> [u8; 16] {
    ask(invites, invite, fingerprint);
    assert!(invites.approve(&invite.id, &entry(invites, invite, fingerprint)));
    assert!(admit(invites, &fingerprint, &fingerprint, false));
    go(ask(invites, invite, fingerprint))
}

/// Moves the end of `invite` to now, and of the access that lasts as long.
pub(crate) fn end(invites: &Invites, np: &NativePairing, invite: &Invite) {
    let now = crate::clock::unix_secs();
    invites.state().invites.iter_mut().for_each(|i| {
        if i.id == invite.id {
            i.expires_unix = now;
        }
    });
    np.move_invite_end(&invite.id, now);
}

#[test]
fn a_knock_is_listed_with_its_code_and_a_clean_name() {
    let (invites, np, invite) = host(GRANT);
    let mut events = crate::events::bus().subscribe_live();
    assert_eq!(ask(&invites, &invite, FRIEND), Answer::Waiting);
    assert_eq!(ask(&invites, &invite, FRIEND), Answer::Waiting);
    let listed = invites.list().remove(0);
    let [k] = &listed.asking().collect::<Vec<_>>()[..] else {
        panic!("one device")
    };
    assert_eq!((&*k.name, &*k.platform), ("Anna's phone", "ios"));
    assert_eq!(k.code(), punktfunk_core::fp::device_code(&FRIEND));
    assert!(!k.approved());
    let mut told = 0;
    while let Ok(ev) = events.try_recv() {
        if let crate::events::EventKind::InviteKnock {
            invite: i, device, ..
        } = ev.kind
        {
            if i == invite.id {
                assert_eq!(device.name, "Anna's phone");
                told += 1;
            }
        }
    }
    assert_eq!(told, 1, "one event for one device");
    assert!(np.list().is_empty() && np.pending().is_empty());

    // The same device knocks anew, as an app that was started again does.
    let before = asking(&invites, &invite);
    ask_at(&invites, &invite, (FRIEND, 2), None, Instant::now());
    assert_eq!(asking(&invites, &invite), before);
}

#[test]
fn a_knock_with_another_key_or_from_elsewhere_is_dropped() {
    let (invites, _, invite) = host(GRANT);
    let (there, here) = (at("9.9.9.9:4000"), at("1.1.1.1:4000"));
    let mut other = invite.clone();
    other.secret = [9; 10];
    let sealed = other
        .keys()
        .seal_knock(&[1; 16], &knock(FRIEND, there, None));
    let ids = (invite.wire_id(), [1; 16]);
    invites.knocked(&mut invites.state(), ids, there, &sealed, Instant::now());
    hand_in(
        &invites,
        &invite,
        1,
        &knock(FRIEND, there, None),
        here,
        Instant::now(),
    );
    assert!(invites.state().replies.is_empty());
    assert!(asking(&invites, &invite).is_empty());
}

/// The invite server holds every sealed knock it forwarded and can send one again.
#[test]
fn a_knock_sent_again_by_the_server_is_dropped() {
    let (invites, _, invite) = host(GRANT);
    let token = let_in(&invites, &invite, FRIEND);
    let (there, here) = (at("9.9.9.9:4000"), at("1.1.1.1:4000"));
    let keys = invite.keys();
    let proof = keys.rejoin_proof(&token, &FRIEND, &there);
    let back = knock(FRIEND, there, Some(proof));
    let ids = (invite.wire_id(), [7; 16]);
    let sealed = keys.seal_knock(&ids.1, &back);
    let take = |sealed: &[u8], from| {
        let mut state = invites.state();
        state.replies.clear();
        invites.knocked(&mut state, ids, from, sealed, Instant::now());
        state.replies.pop().map(|r| r.answer)
    };
    // A copy from elsewhere that comes first does not use the knock up.
    assert_eq!(take(&sealed, here), None);
    assert_eq!(take(&sealed, there).map(go), Some(token));
    assert_eq!(take(&sealed, there), None);
    // The device's own repeat is sealed anew.
    assert_eq!(
        take(&keys.seal_knock(&ids.1, &back), there).map(go),
        Some(token)
    );
}

#[test]
fn a_ninth_device_waits_for_no_answer() {
    let (invites, _, invite) = host(GRANT);
    let start = Instant::now();
    let ask = |n: u8, now| ask_at(&invites, &invite, ([n; 32], n), None, now);
    for n in 1..=8 {
        assert_eq!(ask(n, start), Answer::Waiting);
    }
    assert_eq!(ask(9, start), Answer::Denied(Denial::TooMany));
    assert_eq!(asking(&invites, &invite).len(), 8);
    // One that is approved waits for the operator no more.
    let first = entry(&invites, &invite, [1; 32]);
    assert!(invites.approve(&invite.id, &first));
    assert_eq!(ask(9, start), Answer::Waiting);
    assert_eq!(ask(10, start), Answer::Denied(Denial::TooMany));
    // The others went quiet.
    assert_eq!(ask(10, start + KEPT), Answer::Waiting);
    assert_eq!(invites.state().invites[0].knocks.len(), 2);
}

#[test]
fn an_approval_holds_ten_minutes_and_writes_no_record() {
    let (invites, np, invite) = host(GRANT);
    assert!(!invites.approve(&invite.id, &hex::encode([1; 16])));
    ask(&invites, &invite, FRIEND);
    let id = entry(&invites, &invite, FRIEND);
    assert!(invites.approve(&invite.id, &id));
    // Sent at once and twice more, each letting the device in.
    let sent = std::mem::take(&mut invites.state().replies);
    let waits: Vec<_> = sent.iter().map(|r| (r.at - sent[0].at).as_secs()).collect();
    assert_eq!(waits, [0, 1, 2]);
    let token = go(sent[0].answer.clone());
    assert!(np.list().is_empty());
    let later = |secs| Instant::now() + Duration::from_secs(secs);
    let again = |now| ask_at(&invites, &invite, (FRIEND, 2), None, now);
    assert_eq!(go(again(later(590))), token);
    assert_eq!(again(later(601)), Answer::Waiting);
    assert!(!admit(&invites, &FRIEND, &FRIEND, false));
    assert!(np.list().is_empty());
}

#[test]
fn a_denied_device_stays_out_for_the_life_of_the_invite() {
    let (invites, np, invite) = host(GRANT);
    ask(&invites, &invite, FRIEND);
    let id = entry(&invites, &invite, FRIEND);
    assert!(invites.deny(&invite.id, &id).unwrap());
    let sent = std::mem::take(&mut invites.state().replies);
    assert_eq!(sent.len(), 1);
    let declined = Answer::Denied(Denial::Declined);
    assert_eq!(sent[0].answer, declined);
    assert!(!invites.deny(&invite.id, &id).unwrap() && !invites.approve(&invite.id, &id));
    let again = |i: &Invites| ask_at(i, &invite, (FRIEND, 2), None, Instant::now());
    assert_eq!(again(&invites), declined);
    assert!(asking(&invites, &invite).is_empty());
    let restarted = open_with(invites.path.clone(), chosen, np);
    assert_eq!(again(&restarted), declined);
}

#[test]
fn only_an_approved_fingerprint_gets_a_record() {
    let (invites, np, invite) = host(Grant::DEFAULT);
    let record = [0x11; 32];
    ask(&invites, &invite, FRIEND);
    assert!(
        !admit(&invites, &FRIEND, &record, false),
        "claimed, not approved"
    );
    assert!(invites.approve(&invite.id, &entry(&invites, &invite, FRIEND)));
    assert!(
        !admit(&invites, &[0xee; 32], &record, false),
        "another certificate"
    );
    assert!(np.list().is_empty());
    assert!(admit(&invites, &FRIEND, &record, false));
    let [rec] = &np.list()[..] else {
        panic!("one record")
    };
    assert_eq!(rec.fingerprint, hex::encode(record));
    assert_eq!(rec.grants, Some(Grant::DEFAULT.grants));
    assert_eq!(rec.expires_unix, Some(invite.expires_unix));
    assert_eq!(rec.invite.as_deref(), Some(&*invite.id));
    // The approval is used up.
    assert!(!admit(&invites, &FRIEND, &record, false));
}

#[test]
fn a_picked_time_runs_from_the_admission() {
    let (invites, np, invite) = host(GRANT);
    let before = crate::clock::unix_secs();
    let_in(&invites, &invite, FRIEND);
    let [rec] = &np.list()[..] else {
        panic!("one record")
    };
    assert!((before + 3600..=before + 3605).contains(&rec.expires_unix.unwrap()));
    assert_eq!(rec.invite, None);
}

#[test]
fn a_device_comes_back_on_its_token_while_its_record_holds() {
    let (invites, np, invite) = host(GRANT);
    let token = let_in(&invites, &invite, FRIEND);
    let back = |invite: &Invite, id, token| {
        ask_at(&invites, invite, (FRIEND, id), Some(token), Instant::now())
    };
    assert_eq!(go(back(&invite, 2, token)), token);
    assert!(asking(&invites, &invite).is_empty());
    // Another invite of this host takes it too, and the device counts to that one then.
    let next = invites.create(in_an_hour(), GRANT).unwrap();
    assert_eq!(go(back(&next, 3, token)), token);
    assert_eq!(invites.devices(&next.id).len(), 1);
    assert!(invites.devices(&invite.id).is_empty());
    // Whoever holds the link can seal a copy of that knock, for an address of theirs too.
    let (first, theirs) = (at("9.9.9.9:4000"), at("8.8.8.8:4000"));
    let proof = next.keys().rejoin_proof(&token, &FRIEND, &first);
    for (id, seen_at) in [(3, first), (3, theirs), (9, theirs)] {
        let before = invites.state().replies.len();
        let copy = knock(FRIEND, seen_at, Some(proof));
        hand_in(&invites, &next, id, &copy, theirs, Instant::now());
        let answers = invites.state().replies.split_off(before);
        let told_go = |r: &Reply| matches!(r.answer, Answer::Go { .. });
        assert!(!answers.iter().any(told_go), "{id} {seen_at:?}");
    }

    assert_eq!(back(&next, 4, [0; 16]), Answer::Waiting);
    // A proof made for another invite or for another device brings nobody back.
    let from = at("9.9.9.9:4000");
    let shows = |id, by: &Invite, device: [u8; 32]| {
        let proof = by.keys().rejoin_proof(&token, &device, &from);
        let (now, knock) = (Instant::now(), knock(FRIEND, from, Some(proof)));
        hand_in(&invites, &next, id, &knock, from, now);
        invites.state().replies.pop().unwrap().answer
    };
    assert_eq!(shows(4, &invite, FRIEND), Answer::Waiting);
    assert_eq!(shows(4, &next, [0xcd; 32]), Answer::Waiting);
    // Turned away there, whatever it shows.
    let asks = entry(&invites, &next, FRIEND);
    assert!(invites.deny(&next.id, &asks).unwrap());
    let declined = Answer::Denied(Denial::Declined);
    assert_eq!(back(&next, 5, token), declined);

    let fp = hex::encode(FRIEND);
    let past = Access {
        grants: GRANT.grants,
        expires_unix: Some(crate::clock::unix_secs() - 1),
        until_disconnect: false,
    };
    np.set_access(&fp, past).unwrap();
    assert_eq!(back(&invite, 6, token), Answer::Waiting);
}

/// The host let the friend in and refused the session after, so the app never got its token.
#[test]
fn a_device_let_in_once_comes_back_from_its_network_without_a_token() {
    let (invites, _, invite) = host(GRANT);
    let start = Instant::now();
    let knocks = |id, from: &str, now| {
        let from = at(from);
        hand_in(&invites, &invite, id, &knock(FRIEND, from, None), from, now);
        invites.state().replies.pop().unwrap().answer
    };
    let token = let_in(&invites, &invite, FRIEND);
    assert_eq!(go(knocks(2, "9.9.9.9:4001", start)), token);
    assert!(asking(&invites, &invite).is_empty());

    // From elsewhere the operator decides, and a no holds from everywhere.
    assert_eq!(knocks(3, "8.8.8.8:4001", start), Answer::Waiting);
    let asks = entry(&invites, &invite, FRIEND);
    assert!(invites.deny(&invite.id, &asks).unwrap());
    let declined = Answer::Denied(Denial::Declined);
    assert_eq!(knocks(4, "9.9.9.9:4001", start), declined);

    // Once the row is gone, the operator decides again.
    let_in(&invites, &invite, [0xcd; 32]);
    let from = at("9.9.9.9:4002");
    let late = knock([0xcd; 32], from, None);
    let now = Instant::now() + KEPT;
    hand_in(&invites, &invite, 5, &late, from, now);
    let answer = invites.state().replies.pop().unwrap().answer;
    assert_eq!(answer, Answer::Waiting);
}

/// What a connect of the friend reads: whether it joins a live stream, and what its own screen
/// does to the monitors.
fn shown(invites: &Invites) -> (ModeConflict, Topology) {
    let friend = fp_hex(Some(FRIEND));
    let policy = invites.displays.get().effective_for(friend.as_deref());
    (policy.mode_conflict, policy.topology)
}

#[test]
fn a_friend_joins_the_live_stream_unless_it_gets_a_screen_of_its_own() {
    for (shares_screen, reads) in [
        (true, (ModeConflict::Join, Topology::Extend)),
        (false, (ModeConflict::Separate, Topology::Auto)),
    ] {
        let grant = Grant {
            shares_screen,
            ..GRANT
        };
        let (invites, _, invite) = host(grant);
        ask(&invites, &invite, FRIEND);
        assert!(invites.displays.configured().is_none(), "only knocked");
        let_in(&invites, &invite, FRIEND);
        assert_eq!(shown(&invites), reads);
        let saved = invites.displays.configured().is_some();
        assert_eq!(saved, shares_screen);
        let friend = fp_hex(Some(FRIEND));
        let policy = invites.displays.get();
        assert_eq!(policy.shares_monitor(friend.as_deref()), shares_screen);
    }
}

/// The operator set the host to stream a monitor. A friend who gets no part of it, because
/// another device streams it, still leaves the monitors on.
#[test]
fn a_friend_streams_the_monitor_the_host_is_set_to() {
    let (invites, _, invite) = host(Grant::DEFAULT);
    let monitor = Some(DisplayTarget::Monitor("DP-1".into()));
    let set = invites.displays.update(|p| {
        p.screen = monitor.clone();
        true
    });
    assert!(set.unwrap());
    let_in(&invites, &invite, FRIEND);
    let friend = fp_hex(Some(FRIEND));
    let policy = invites.displays.get();
    assert_eq!(policy.screen_for(friend.as_deref(), false), monitor);
    assert_eq!(shown(&invites), (ModeConflict::Join, Topology::Extend));
}

#[test]
fn a_friend_who_comes_back_keeps_the_display_settings_the_operator_changed() {
    let (invites, np, invite) = host(Grant::DEFAULT);
    let token = let_in(&invites, &invite, FRIEND);
    let fp = hex::encode(FRIEND);
    let mut row = ClientOverlay::default();
    row.mode_conflict = Some(ModeConflict::Reject);
    let changed = invites.displays.update(|p| {
        p.clients.insert(fp.clone(), row);
        true
    });
    assert!(changed.unwrap());
    let kept = (ModeConflict::Reject, Topology::Auto);

    let back = ask_at(&invites, &invite, (FRIEND, 2), Some(token), Instant::now());
    assert_eq!(go(back), token);
    assert!(admit(&invites, &FRIEND, &FRIEND, true));
    assert_eq!(shown(&invites), kept);
    // Its access ended, and the operator approves it anew.
    end(&invites, &np, &invite);
    let next = invites.create(in_an_hour(), Grant::DEFAULT).unwrap();
    let_in(&invites, &next, FRIEND);
    assert_eq!(shown(&invites), kept);
}

/// The console shows the terms of the invite it approves, so those hold from then on, also for a
/// friend whose access from an earlier invite still runs. A device paired by hand keeps its own.
#[test]
fn a_second_invites_terms_replace_the_first_ones() {
    let fp = hex::encode(FRIEND);
    let ends = |np: &NativePairing| {
        let all = np.list();
        all.iter()
            .find(|c| c.fingerprint == fp)
            .unwrap()
            .expires_unix
    };
    for by_hand in [false, true] {
        let (invites, np, first) = host(GRANT);
        if by_hand {
            np.add("Desk", &fp).unwrap();
        } else {
            let_in(&invites, &first, FRIEND);
        }
        let before = ends(&np);
        let longer = Grant {
            secs: Some(7200),
            shares_screen: true,
            ..GRANT
        };
        let next = invites.create(in_an_hour(), longer).unwrap();
        ask(&invites, &next, FRIEND);
        let listed = invites
            .list()
            .into_iter()
            .find(|i| i.id == next.id)
            .unwrap();
        let said = invites.terms(&listed, listed.asking().next().unwrap());
        assert!(invites.approve(&next.id, &entry(&invites, &next, FRIEND)));
        assert!(admit(&invites, &FRIEND, &FRIEND, true));
        assert_eq!(ends(&np) == before, by_hand);
        assert_eq!(invites.displays.configured().is_some(), !by_hand);
        // What the console said before the approval.
        assert_eq!((said.1, said.0 == GRANT.grants), (!by_hand, !by_hand));
    }
}

/// Gives the friend the row `whole` without `joins_desk`, and with `max_mode`.
fn without_joins_desk(
    invites: &Invites,
    whole: &ClientOverlay,
    max_mode: Option<&str>,
) -> ClientOverlay {
    let mut row = whole.clone();
    row.joins_desk = None;
    row.max_mode = max_mode.map(String::from);
    let taken = invites.displays.update(|p| {
        p.clients.insert(hex::encode(FRIEND), row.clone());
        true
    });
    assert!(taken.unwrap());
    row
}

fn friends_row(invites: &Invites) -> ClientOverlay {
    invites.displays.get().clients[&hex::encode(FRIEND)].clone()
}

#[test]
fn an_approval_completes_an_invites_row_alone() {
    for (max_mode, completed) in [(None, true), (Some("1920x1080@60"), false)] {
        let (invites, np, invite) = host(Grant::DEFAULT);
        let_in(&invites, &invite, FRIEND);
        let whole = friends_row(&invites);
        let row = without_joins_desk(&invites, &whole, max_mode);
        end(&invites, &np, &invite);
        let next = invites.create(in_an_hour(), Grant::DEFAULT).unwrap();
        let_in(&invites, &next, FRIEND);
        let expected = if completed { whole } else { row };
        assert_eq!(friends_row(&invites), expected);
    }
}

/// An earlier invite's "My screen" ends with an invite that gives a screen of the friend's own.
/// Display settings the operator changed stay.
#[test]
fn an_own_screen_takes_back_what_an_invite_stored() {
    for max_mode in [None, Some("1920x1080@60")] {
        let (invites, np, invite) = host(Grant::DEFAULT);
        let_in(&invites, &invite, FRIEND);
        if let Some(mode) = max_mode {
            let set = invites.displays.update(|p| {
                let row = p.clients.get_mut(&hex::encode(FRIEND)).unwrap();
                row.max_mode = Some(mode.into());
                true
            });
            assert!(set.unwrap());
        }
        end(&invites, &np, &invite);
        let next = invites.create(in_an_hour(), GRANT).unwrap();
        let_in(&invites, &next, FRIEND);
        let kept = (invites.displays.get().clients).contains_key(&hex::encode(FRIEND));
        assert_eq!(kept, max_mode.is_some());
    }
}

/// The access of a friend outlives the invite where the operator set a time of its own.
#[test]
fn a_start_completes_the_rows_of_the_devices_that_share_the_screen() {
    let a_week = Grant {
        secs: Some(7 * 86_400),
        with_invite: false,
        ..Grant::DEFAULT
    };
    let own_screen = Grant {
        shares_screen: false,
        ..Grant::DEFAULT
    };
    for (grant, invite_ends, max_mode, completed) in [
        (Grant::DEFAULT, false, None, true),
        (a_week, true, None, true),
        (Grant::DEFAULT, false, Some("1920x1080@60"), false),
        (own_screen, false, None, false),
    ] {
        let (invites, np, invite) = host(Grant::DEFAULT);
        let_in(&invites, &invite, FRIEND);
        let whole = friends_row(&invites);
        end(&invites, &np, &invite);
        let next = invites.create(in_an_hour(), grant).unwrap();
        let_in(&invites, &next, FRIEND);
        let row = without_joins_desk(&invites, &whole, max_mode);
        if invite_ends {
            end(&invites, &np, &next);
            invites.keep(&invites.state());
        }
        for _ in 0..2 {
            let host = LinkHost { pq: "", name: "PC" };
            let path = invites.path.clone();
            let started = Invites::open(path, chosen, || None, host, np.clone(), invites.displays);
            assert_eq!(started.list().is_empty(), invite_ends);
            let expected = if completed { &whole } else { &row };
            assert_eq!(&friends_row(&started), expected);
        }
    }
}

/// The invite's end refuses new devices. The friend who plays stays, hears of no end, and comes
/// back until the reconnect window is over.
#[tokio::test]
async fn an_ended_invite_serves_the_devices_that_still_play() {
    let (invites, np, invite) = host(Grant::DEFAULT);
    let token = let_in(&invites, &invite, FRIEND);
    let fp = hex::encode(FRIEND);
    let now = crate::clock::unix_secs();
    let access = np.subscribe(&fp);
    let session = np.session_started(&fp);
    end(&invites, &np, &invite);
    let back = |token| ask_at(&invites, &invite, (FRIEND, 2), Some(token), Instant::now());

    assert!(np.effective(&fp, now + 60).is_some());
    assert_eq!(access.borrow().deadline_unix, None);
    invites.sweep(&mut invites.state());
    assert_eq!(invites.list().len(), 1);
    assert_eq!(go(back(token)), token);
    let other = ask_at(&invites, &invite, ([7; 32], 7), None, Instant::now());
    assert_eq!(other, Answer::Denied(Denial::Ended));

    drop(session);
    assert_eq!(go(back(token)), token, "inside the reconnect window");
    tokio::time::sleep(RECONNECT_GRACE * 2).await;
    assert!(np.effective(&fp, now + 60).is_none());
    assert_eq!(back(token), Answer::Denied(Denial::Ended));
    invites.sweep(&mut invites.state());
    assert!(invites.list().is_empty());
}

#[tokio::test]
async fn closing_an_invite_keeps_a_session_and_refuses_its_return() {
    let (invites, np, invite) = host(Grant::DEFAULT);
    let token = let_in(&invites, &invite, FRIEND);
    let fp = hex::encode(FRIEND);
    let next = invites.create(in_an_hour(), GRANT).unwrap();
    let session = np.session_started(&fp);
    assert!(invites.close(&invite.id).unwrap());
    let now = crate::clock::unix_secs();
    assert!(np.effective(&fp, now).is_some());
    let back = ask_at(&invites, &next, (FRIEND, 2), Some(token), Instant::now());
    assert_eq!(back, Answer::Waiting);
    assert!(np.admits(&fp, now).is_none(), "no second session beside it");
    drop(session);
    assert!(np.effective(&fp, now).is_none(), "no way back once it left");
}

/// The operator lets a friend in again through another invite, while the friend plays on the
/// access of one that is closed.
#[tokio::test]
async fn a_new_approval_opens_what_a_closed_invite_shut() {
    let (invites, np, invite) = host(Grant::DEFAULT);
    let_in(&invites, &invite, FRIEND);
    let (fp, now) = (hex::encode(FRIEND), crate::clock::unix_secs());
    let next = invites.create(in_an_hour(), Grant::DEFAULT).unwrap();
    let _session = np.session_started(&fp);
    assert!(invites.close(&invite.id).unwrap());
    assert!(np.admits(&fp, now).is_none());
    let_in(&invites, &next, FRIEND);
    assert!(np.admits(&fp, now).is_some());
}

/// An edit of the grants keeps the access tied to the invite, an edit of its end cuts the tie.
#[test]
fn an_edited_end_outlives_the_invite() {
    let (invites, np, invite) = host(Grant::DEFAULT);
    let_in(&invites, &invite, FRIEND);
    let fp = hex::encode(FRIEND);
    let edit = |expires_unix| {
        let access = Access {
            grants: 0,
            expires_unix,
            until_disconnect: false,
        };
        np.set_access(&fp, access).unwrap();
        np.list().remove(0).invite
    };
    assert_eq!(edit(Some(invite.expires_unix)), Some(invite.id.clone()));
    assert_eq!(edit(None), None);
    assert!(invites.close(&invite.id).unwrap());
    assert_eq!(np.effective(&fp, crate::clock::unix_secs()), Some(0));
}

/// A friend's device on a loopback socket. Its fingerprint and its knock's id are `n`, repeated.
pub(crate) struct Friend {
    socket: UdpSocket,
    keys: Keys,
    n: u8,
    server: std::net::SocketAddr,
}

impl Friend {
    pub(crate) fn new(server: &FakeServer, invite: &Invite, n: u8) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let wait = Duration::from_millis(200);
        socket.set_read_timeout(Some(wait)).unwrap();
        Friend {
            socket,
            keys: invite.keys(),
            n,
            server: server.addr,
        }
    }

    /// What the next packet holds, and where it came from.
    fn next<T>(&self, read: impl Fn(&Message) -> Option<T>) -> Option<(T, std::net::SocketAddr)> {
        let mut buf = [0; 2048];
        let (len, from) = self.socket.recv_from(&mut buf).ok()?;
        let found = read(&Message::decode(&buf[..len]).ok()?)?;
        Some((found, from))
    }

    pub(crate) fn knock(&self) {
        let send = |m: &Message| self.socket.send_to(&m.encode(), self.server).unwrap();
        send(&Message::Hello);
        let ((cookie, addr), _) = (0..50)
            .find_map(|_| {
                self.next(|m| match m {
                    Message::Cookie { cookie, addr } => Some((*cookie, *addr)),
                    _ => None,
                })
            })
            .expect("a cookie");
        let mut seen_at = Addrs::default();
        seen_at.set(addr);
        let sealed = &self
            .keys
            .seal_knock(&[self.n; 16], &knock([self.n; 32], seen_at, None));
        send(&Message::Knock {
            cookie,
            invite_id: self.keys.invite_id,
            knock_id: [self.n; 16],
            sealed,
        });
    }

    pub(crate) fn answer(&self) -> Option<Answer> {
        (0..20).find_map(|_| {
            let read = |m: &Message| match m {
                Message::AnswerFwd { sealed, .. } => self.keys.open_answer(&[self.n; 16], sealed),
                _ => None,
            };
            self.next(read).map(|(answer, _)| answer)
        })
    }

    /// The `answers` bits of the punch packets that arrive within `time`, and their source.
    pub(crate) fn punches(&self, time: Duration) -> Vec<(bool, std::net::SocketAddr)> {
        let until = std::time::Instant::now() + time;
        let mut got = Vec::new();
        while std::time::Instant::now() < until {
            let tag = self.keys.punch_tag(&[self.n; 16]);
            got.extend(self.next(|m| match m {
                Message::Punch { tag: t, answers } if *t == tag => Some(*answers),
                _ => None,
            }));
        }
        got
    }

    fn punch(&self, to: std::net::SocketAddr, answers: bool) {
        let tag = self.keys.punch_tag(&[self.n; 16]);
        let packet = Message::Punch { tag, answers }.encode();
        self.socket.send_to(&packet, to).unwrap();
    }
}

/// A registered host and a friend it approved.
async fn approved() -> (Arc<FakeServer>, FakeHost, Invite, Friend) {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, REGISTER_EVERY);
    let invite = host.invites.create(in_an_hour(), GRANT).unwrap();
    let registered = || host.invites.list()[0].state() == InviteState::Registered;
    eventually("registered", registered).await;
    let friend = Friend::new(&server, &invite, 1);
    friend.knock();
    assert_eq!(friend.answer(), Some(Answer::Waiting));
    let asks = entry(&host.invites, &invite, [1; 32]);
    assert!(host.invites.approve(&invite.id, &asks));
    (server, host, invite, friend)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_device_is_punched_to_for_five_seconds() {
    let (_server, host, _invite, friend) = approved().await;
    let got = friend.punches(PUNCH_FOR + Duration::from_secs(1));
    // One each 40 ms, on a machine that may be busy.
    assert!((60..=126).contains(&got.len()), "{}", got.len());
    assert!(got.iter().all(|got| *got == (false, host.addr)));
    assert!(friend.punches(Duration::from_millis(500)).is_empty());

    // The device's own punch is answered where it came from, its answer is not.
    friend.punch(host.addr, false);
    assert_eq!(
        friend.punches(Duration::from_millis(300)),
        [(true, host.addr)]
    );
    friend.punch(host.addr, true);
    assert!(friend.punches(Duration::from_millis(300)).is_empty());

    // Another knock starts it again.
    friend.knock();
    assert!(friend.punches(Duration::from_secs(1)).len() > 5);
}

/// The friend's phone changes from Wi-Fi to mobile data right after the approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_punch_follows_the_device_to_its_new_address() {
    let (_server, _host, _invite, mut friend) = approved().await;
    assert!(!friend.punches(Duration::from_millis(300)).is_empty());
    let moved = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    moved
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    friend.socket = moved;
    friend.knock();
    assert!(friend.punches(Duration::from_secs(1)).len() > 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_punch_from_the_device_ends_the_repeated_answers() {
    let (_server, host, _invite, friend) = approved().await;
    assert!(matches!(friend.answer(), Some(Answer::Go { .. })));
    friend.punch(host.addr, false);
    eventually("no answer is owed", || {
        host.invites.state().replies.is_empty()
    })
    .await;
    // The two repeats would have come by now.
    let end = std::time::Instant::now() + Duration::from_millis(2500);
    while std::time::Instant::now() < end {
        let answer = |m: &Message| matches!(m, Message::AnswerFwd { .. }).then_some(());
        assert!(friend.next(answer).is_none());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ninth_punch_waits_for_the_next_knock() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, REGISTER_EVERY);
    // Two invites: one alone lets eight devices knock.
    let invites = [(); 2].map(|_| host.invites.create(in_an_hour(), GRANT).unwrap());
    eventually("registered", || {
        let open = host.invites.list();
        open.iter().all(|i| i.state() == InviteState::Registered)
    })
    .await;
    let friends: Vec<Friend> = (0..=MAX_PUNCHES)
        .map(|n| {
            let friend = Friend::new(&server, &invites[n % 2], n as u8 + 1);
            friend.knock();
            friend
        })
        .collect();
    eventually("all listed", || {
        let open = host.invites.list();
        open.iter().map(|i| i.asking().count()).sum::<usize>() == friends.len()
    })
    .await;
    for i in host.invites.list() {
        for k in i.asking() {
            assert!(host.invites.approve(&i.id, &k.id()));
        }
    }
    let punched = |f: &&Friend| !f.punches(Duration::from_millis(250)).is_empty();
    let (done, left): (Vec<_>, Vec<_>) = friends.iter().partition(punched);
    assert_eq!((done.len(), left.len()), (MAX_PUNCHES, 1));
    tokio::time::sleep(PUNCH_FOR).await;
    left[0].knock();
    assert!(!left[0].punches(Duration::from_secs(1)).is_empty());
}

#[test]
fn a_punch_goes_to_public_addresses_and_to_one_s_own_network() {
    let (invites, _, invite) = host(GRANT);
    let targets = |from: &str, local: &[&str], host: &str| {
        let mut knock = knock(FRIEND, at(from), None);
        knock.local = local.iter().map(|a| a.parse().unwrap()).collect();
        hand_in(&invites, &invite, 1, &knock, at(from), Instant::now());
        let state = invites.state();
        let to = state.invites[0].knocks[0].targets(&at(host));
        to.iter().map(|a| a.to_string()).collect::<Vec<_>>()
    };
    let home = [
        "192.168.1.7:9",
        "10.0.0.3:9",
        "8.8.8.8:9",
        "192.168.1.7:0",
        "[fd00::1]:9",
    ];
    assert_eq!(
        targets("9.9.9.9:4000", &home, "1.1.1.1:9"),
        ["9.9.9.9:4000"]
    );
    assert_eq!(
        targets("9.9.9.9:4000", &home, "9.9.9.9:9"),
        ["9.9.9.9:4000", "192.168.1.7:9", "10.0.0.3:9"]
    );
    // A private address the server stamped is a server on this network, or a lie.
    assert!(targets("192.168.1.9:4000", &[], "1.1.1.1:9").is_empty());
    assert!(targets("9.9.9.9:0", &[], "1.1.1.1:9").is_empty());
}

#[test]
fn an_approval_that_lapsed_admits_nobody() {
    let (invites, np, invite) = host(GRANT);
    ask(&invites, &invite, FRIEND);
    assert!(invites.approve(&invite.id, &entry(&invites, &invite, FRIEND)));
    invites.state().invites[0].knocks[0].standing = Standing::Approved {
        until: Instant::now(),
        rejoin: [3; 16],
    };
    assert!(!admit(&invites, &FRIEND, &FRIEND, false));
    assert!(np.list().is_empty());
}

/// Only a device that was let in through an invite and dials from the internet needs its seat's
/// host to open a path to it.
#[test]
fn a_seat_s_host_is_asked_for_an_invited_device_on_the_internet() {
    use std::sync::atomic::AtomicBool;
    let off = Arc::new(AtomicBool::new(false));
    let refused = off.clone();
    let invites = Invites::open(
        crate::test_support::scratch().join("invites.json"),
        chosen,
        move || {
            refused
                .load(Ordering::Relaxed)
                .then_some(Code("invite_seats"))
        },
        LinkHost { pq: "", name: "PC" },
        store(),
        super::tests::displays(),
    );
    let invite = invites.create(in_an_hour(), GRANT).unwrap();
    let asked = |device: [u8; 32], from: &str| {
        let ask = invites.path_ask(&device, from.parse().unwrap());
        ask.map(|ask| serde_json::to_value(ask).unwrap())
    };
    let with_tag = |invite: &Invite, id: u8| {
        let tag = invite.keys().punch_tag(&[id; 16]);
        let tag = hex::encode(tag);
        serde_json::json!({ "server": "33.0.0.7:9770", "device": "9.9.9.9:5000", "tag": tag })
    };
    let outside = "9.9.9.9:5000";

    ask(&invites, &invite, FRIEND);
    invites.state().server_addr = Some("33.0.0.7:9770".parse().unwrap());
    assert_eq!(asked(FRIEND, outside), None, "it waits for the operator");
    assert!(invites.approve(&invite.id, &entry(&invites, &invite, FRIEND)));
    assert_eq!(asked(FRIEND, outside), Some(with_tag(&invite, 1)));
    assert!(admit(&invites, &FRIEND, &FRIEND, false));
    assert_eq!(asked(FRIEND, outside), Some(with_tag(&invite, 1)));

    assert_eq!(asked([0xee; 32], outside), None, "another certificate");
    for near in [
        "192.168.1.7:5000",
        "10.0.0.3:5000",
        "100.64.0.9:5000",
        "169.254.7.7:5000",
        "[2606:4700::1]:5000",
    ] {
        assert_eq!(asked(FRIEND, near), None, "{near}");
    }
    off.store(true, Ordering::Relaxed);
    assert_eq!(asked(FRIEND, outside), None, "the host takes no part");
    off.store(false, Ordering::Relaxed);

    // It came back through another invite, so its app sends that knock's tag.
    let next = invites.create(in_an_hour(), GRANT).unwrap();
    let token = invites.state().devices[0].rejoin;
    ask_at(&invites, &next, (FRIEND, 2), Some(token), Instant::now());
    assert_eq!(asked(FRIEND, outside), Some(with_tag(&next, 2)));

    invites.state().server_addr = None;
    assert_eq!(asked(FRIEND, outside), None, "no invite server");
}

/// How a door, which only Linux has, lets a friend in. Time is the test's.
#[cfg(target_os = "linux")]
mod door {
    use super::*;
    use crate::seats::hosts::{Answer as OwnerAnswer, Forwarded, Target};

    /// The owner's host as a door reaches it.
    struct OwnersHost {
        np: Arc<NativePairing>,
        /// The device's row there.
        row: Mutex<ClientOverlay>,
        /// Its answer to a write, `None` while it isn't running.
        takes: Option<u16>,
        /// The method and the route of each call, and whether a pairing record existed by then.
        asked: Mutex<Vec<(String, String, bool)>>,
    }

    impl Seats for OwnersHost {
        fn call(&self, target: &Target, call: Forwarded, _: &crate::seats::Turn) -> OwnerAnswer {
            assert!(*target == Target::Owner && !call.start, "it wakes no one");
            let paired = !self.np.list().is_empty();
            let asked = (call.method.clone(), call.target, paired);
            self.asked.lock().unwrap().push(asked);
            let mut row = self.row.lock().unwrap();
            let json = Some("application/json".to_string());
            match (&*call.method, self.takes) {
                (_, None) => OwnerAnswer::Down,
                ("PUT", Some(200)) => {
                    assert_eq!(call.content_type, json);
                    *row = serde_json::from_slice(&call.body).unwrap();
                    OwnerAnswer::Reply(200, json, b"{}".to_vec())
                }
                ("DELETE", Some(200)) => {
                    *row = ClientOverlay::default();
                    OwnerAnswer::Reply(200, json, b"{}".to_vec())
                }
                ("PUT" | "DELETE", Some(code)) => OwnerAnswer::Reply(code, json, Vec::new()),
                _ => OwnerAnswer::Reply(200, json, serde_json::to_vec(&*row).unwrap()),
            }
        }

        fn snapshot(&self) -> Arc<crate::seats::Snapshot> {
            unreachable!("no call lists the seats")
        }

        fn ledger(&self) -> crate::seats::Snapshot {
            unreachable!("no call lists the seats")
        }

        fn ask(
            &self,
            _: pf_seats::ipc::Command,
        ) -> Result<pf_seats::ipc::CommandResult, pf_seats::ipc::ApiError> {
            unreachable!("the supervisor is not asked")
        }

        fn sent_to(&self, _: &str) -> Vec<crate::seats::sent::Sent> {
            unreachable!("no redirect record is read")
        }
    }

    /// A door with the friend approved at an invite of `grant`, the owner's host that `takes` a
    /// write, and the file of the door's copy.
    fn door(grant: Grant, takes: Option<u16>) -> (Invites, Arc<OwnersHost>, Invite, PathBuf) {
        let (mut invites, np, invite) = host(grant);
        let copy = crate::test_support::scratch().join("display-settings.json");
        let owner = Arc::new(OwnersHost {
            np,
            row: Mutex::default(),
            takes,
            asked: Mutex::default(),
        });
        invites.displays = Box::leak(Box::new(DisplayPolicyStore::following(copy.clone())));
        invites.door = Some(owner.clone());
        ask(&invites, &invite, FRIEND);
        assert!(invites.approve(&invite.id, &entry(&invites, &invite, FRIEND)));
        (invites, owner, invite, copy)
    }

    /// Writes the door's copy as the supervisor does, with `row` for the friend.
    fn copied(copy: &std::path::Path, row: ClientOverlay) {
        let mut policy = crate::vdisplay::policy::DisplayPolicy::default();
        policy.clients.insert(hex::encode(FRIEND), row);
        std::fs::write(copy, serde_json::to_vec(&policy).unwrap()).unwrap();
    }

    /// On a door the owner's host writes the friend's display settings, and the friend is let in once
    /// the door's copy shows them, or 4 s later.
    #[tokio::test(start_paused = true)]
    async fn a_door_lets_a_friend_in_once_its_copy_shows_the_row() {
        let route = format!("display/clients/{}", hex::encode(FRIEND));
        let calls = ["GET", "PUT"].map(|m| (m.to_string(), route.clone(), false));
        for copied_after in [Some(1500), None] {
            let (invites, owner, _, copy) = door(Grant::DEFAULT, Some(200));
            let start = Instant::now();
            let supervisor = async {
                let Some(ms) = copied_after else { return };
                tokio::time::sleep(Duration::from_millis(ms)).await;
                assert!(owner.np.list().is_empty(), "the row comes first");
                copied(&copy, owner.row.lock().unwrap().clone());
            };
            let (let_in, ()) = tokio::join!(invites.admit(&FRIEND, &FRIEND, false), supervisor);
            assert!(let_in);
            let ms = copied_after.unwrap_or(4000);
            let took = start.elapsed().as_millis() as u64;
            assert!((ms..ms + 200).contains(&took), "{took} for {ms}");
            assert_eq!(*owner.asked.lock().unwrap(), calls);
            assert_eq!(owner.np.list().len(), 1);
            let row = serde_json::to_value(&*owner.row.lock().unwrap()).unwrap();
            let shares = serde_json::json!({
                "topology": "extend",
                "mode_conflict": "join",
                "joins_desk": true,
            });
            assert_eq!(row, shares);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_friend_waits_outside_while_the_owner_s_host_takes_no_write() {
        for takes in [Some(500), None] {
            let (invites, owner, ..) = door(Grant::DEFAULT, takes);
            assert!(!invites.admit(&FRIEND, &FRIEND, false).await);
            assert!(owner.np.list().is_empty());
            let approved = invites.list()[0].asking().any(|k| k.approved());
            assert!(approved, "the next connect asks no operator");
        }
    }

    /// The operator closes the invite while the door waits for its copy.
    #[tokio::test(start_paused = true)]
    async fn an_invite_closed_during_the_wait_lets_nobody_in() {
        let (invites, owner, invite, _) = door(Grant::DEFAULT, Some(200));
        let operator = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(invites.close(&invite.id).unwrap());
        };
        let (let_in, ()) = tokio::join!(invites.admit(&FRIEND, &FRIEND, false), operator);
        assert!(!let_in && owner.np.list().is_empty());
    }

    /// Two connections of one device at once: the second finds the approval used up by the first.
    #[tokio::test(start_paused = true)]
    async fn a_second_connection_during_the_wait_is_let_in_too() {
        let (invites, owner, _, _) = door(Grant::DEFAULT, Some(200));
        let connect = || invites.admit(&FRIEND, &FRIEND, false);
        assert_eq!(tokio::join!(connect(), connect()), (true, true));
        assert_eq!(owner.np.list().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_door_writes_no_row_over_one_or_for_a_screen_of_its_own() {
        let mut kept = ClientOverlay::default();
        kept.mode_conflict = Some(ModeConflict::Reject);
        let (invites, owner, _, copy) = door(Grant::DEFAULT, Some(200));
        *owner.row.lock().unwrap() = kept.clone();
        copied(&copy, kept.clone());
        assert!(invites.admit(&FRIEND, &FRIEND, false).await);
        assert_eq!(*owner.row.lock().unwrap(), kept);
        assert_eq!(owner.asked.lock().unwrap().len(), 1, "read, not written");

        let (invites, owner, ..) = door(GRANT, None);
        assert!(invites.admit(&FRIEND, &FRIEND, false).await);
        assert!(owner.asked.lock().unwrap().is_empty());
        assert_eq!(owner.np.list().len(), 1);
    }

    /// The row an earlier invite left on the owner's host goes, or the friend waits outside.
    #[tokio::test(start_paused = true)]
    async fn a_door_has_the_owner_s_host_clear_an_invite_s_row() {
        let row = serde_json::json!({
            "topology": "extend",
            "mode_conflict": "join",
            "joins_desk": true,
        });
        let row: ClientOverlay = serde_json::from_value(row).unwrap();
        // As the owner's host stores what it is sent.
        let row = row.console_write(None);
        for takes in [Some(200), Some(500), None] {
            let (invites, owner, _, copy) = door(GRANT, takes);
            *owner.row.lock().unwrap() = row.clone();
            copied(&copy, row.clone());
            let cleared = takes == Some(200);
            assert_eq!(invites.admit(&FRIEND, &FRIEND, false).await, cleared);
            assert_eq!(owner.row.lock().unwrap().is_empty(), cleared);
        }
    }
}

const STRANGER: [u8; 32] = [0x5c; 32];

/// A knock with the id `id` that claims `fingerprint`, from `from`, and its answer. `None`: the
/// host dropped it.
fn claim(
    invites: &Invites,
    invite: &Invite,
    (fingerprint, id): ([u8; 32], u8),
    from: &str,
) -> Option<Answer> {
    let from = at(from);
    let knock = knock(fingerprint, from, None);
    hand_in(invites, invite, id, &knock, from, Instant::now());
    invites.state().replies.pop().map(|r| r.answer)
}

/// A stranger with the link claims the friend's certificate under the id of its own knock.
#[test]
fn an_approval_lets_in_the_device_whose_code_was_shown() {
    let (invites, _, invite) = host(GRANT);
    claim(&invites, &invite, (STRANGER, 1), "8.8.8.8:4000");
    claim(&invites, &invite, (FRIEND, 2), "9.9.9.9:4000");
    let answer = claim(&invites, &invite, (FRIEND, 1), "8.8.8.8:4000");
    assert_eq!(answer, None, "one id names one device");
    let id = entry(&invites, &invite, FRIEND);
    assert!(invites.approve(&invite.id, &id));
    assert!(!admit(&invites, &STRANGER, &STRANGER, false));
    assert!(admit(&invites, &FRIEND, &FRIEND, false));
}

/// Whoever claims the fingerprint of an approved device from elsewhere hears nothing of the host
/// and takes nothing from the device's own join.
#[test]
fn a_claim_from_elsewhere_is_an_entry_of_its_own() {
    let (invites, _, invite) = host(GRANT);
    claim(&invites, &invite, (FRIEND, 1), "9.9.9.9:4000");
    let id = entry(&invites, &invite, FRIEND);
    let elsewhere = claim(&invites, &invite, (FRIEND, 9), "8.8.8.8:4000");
    assert_eq!(elsewhere, Some(Answer::Waiting));
    assert!(invites.approve(&invite.id, &id));
    invites.state().replies.clear();
    let elsewhere = claim(&invites, &invite, (FRIEND, 9), "8.8.8.8:4000");
    assert_eq!(elsewhere, Some(Answer::Waiting));

    // The friend's app keeps its join on another network, and starts a new one on the first.
    for (id, from) in [
        (1, "9.9.9.9:4000"),
        (1, "7.7.7.7:4000"),
        (2, "7.7.7.7:4001"),
    ] {
        go(claim(&invites, &invite, (FRIEND, id), from).unwrap());
    }
    assert_eq!(asking(&invites, &invite).len(), 2);
    assert!(admit(&invites, &FRIEND, &FRIEND, false));
    assert!(asking(&invites, &invite).is_empty(), "it asks no more");
}

/// A device whose address changed between two joins is approved twice. Its latest join counts.
#[test]
fn the_latest_of_two_approvals_counts() {
    let (invites, _, invite) = host(GRANT);
    let mut tokens = Vec::new();
    for (id, from) in [(1, "9.9.9.9:4000"), (2, "7.7.7.7:4000")] {
        claim(&invites, &invite, (FRIEND, id), from);
        let listed = asking(&invites, &invite);
        assert!(invites.approve(&invite.id, listed.last().unwrap()));
        invites.state().replies.clear();
        tokens.push(go(claim(&invites, &invite, (FRIEND, id), from).unwrap()));
    }
    assert!(admit(&invites, &FRIEND, &FRIEND, false));
    assert_eq!(invites.state().devices[0].rejoin, tokens[1]);
}
