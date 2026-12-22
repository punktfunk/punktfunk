use super::*;

/// One step of a script. A pad's handle `p` names its key too (`pad{p}`), except where a
/// variant gives the key.
#[derive(Clone, Copy)]
enum E {
    /// Connects now.
    C(u32),
    /// Was there when the app started.
    AtStart(u32),
    /// Steam's virtual pad, there at start.
    Steam(u32),
    /// The controller of pad `.1` again, under the new handle `.0`.
    Again(u32, u32),
    /// Pad `.0` connects on a cable and reports serial `s{.1}`, under key `pad{.1}`.
    Usb(u32, u32),
    /// Pad `.0` connects over Bluetooth and reports serial `s{.1}`, under key `pad{.1}`.
    Bt(u32, u32),
    G(u32),
    /// The controller of pad `.0` goes on under the handle `.1`, which is not Steam's pad.
    Carry(u32, u32),
    P(u32),
    /// A press on a side that shows the console, during a split.
    OnConsole(u32),
    Play,
    Stop,
    /// The held number gives up its place.
    End(u8),
    /// The window splits (`true`), or shows one side again.
    Split(bool),
    To(u32, u8),
    Forget(u32),
    Place(u32),
    Ask(Ask),
    /// Seconds pass, then a tick.
    Wait(u64),
}

struct Row {
    name: &'static str,
    /// The remembered order, by pad.
    order: &'static [u32],
    /// The app's first screen was a stream ([`Players::stream_first`]).
    stream_first: bool,
    script: &'static [E],
    /// Each pad's number at the end. A pad not listed is gone or held.
    numbers: &'static [(u32, Option<u8>)],
    /// Pads with no card at the end: gone, or a link the rules do not count.
    uncounted: &'static [u32],
    held: &'static [u8],
    removed: &'static [u8],
    /// The remembered order at the end, by pad; `None` leaves it unchecked.
    placed: Option<&'static [u32]>,
    /// The pads whose controller carries the placed mark at the end; `None` leaves it unchecked.
    marked: Option<&'static [u32]>,
    waits_on: Option<u8>,
}

const ROW: Row = Row {
    name: "",
    order: &[],
    stream_first: false,
    script: &[],
    numbers: &[],
    uncounted: &[],
    held: &[],
    removed: &[],
    placed: None,
    marked: None,
    waits_on: None,
};

fn id(pad: u32) -> PadId {
    pad_id(None, &format!("pad{pad}"), 0)
}

fn placed(pad: u32) -> Placed {
    Placed {
        id: id(pad),
        name: format!("Pad {pad}"),
    }
}

fn connect(p: &Players, pad: u32, key_of: u32, at_start: bool, steam: bool) -> Event {
    Event::Connected {
        pad,
        id: p.id_for(None, &format!("pad{key_of}"), PadLink::Usb),
        name: format!("Pad {key_of}"),
        at_start,
        steam,
        link: PadLink::Usb,
    }
}

/// Pad `pad` over `link`, reporting serial `s{of}` under key `pad{of}`.
fn linked(p: &Players, pad: u32, of: u32, link: PadLink) -> Event {
    let serial = format!("s{of}");
    Event::Connected {
        pad,
        id: p.id_for(Some(&serial), &format!("pad{of}"), link),
        name: format!("Pad {of}"),
        at_start: false,
        steam: false,
        link,
    }
}

fn run(row: &Row) {
    let mut p = Players::new(row.order.iter().map(|&k| placed(k)).collect());
    if row.stream_first {
        p = p.stream_first();
    }
    let mut now = Instant::now();
    let mut removed = Vec::new();
    for e in row.script {
        let ev = match *e {
            E::C(pad) => connect(&p, pad, pad, false, false),
            E::AtStart(pad) => connect(&p, pad, pad, true, false),
            E::Steam(pad) => connect(&p, pad, pad, true, true),
            E::Again(pad, was) => connect(&p, pad, was, false, false),
            E::Usb(pad, of) => linked(&p, pad, of, PadLink::Usb),
            E::Bt(pad, of) => linked(&p, pad, of, PadLink::Bluetooth),
            E::G(pad) => Event::Gone { pad },
            E::Carry(from, to) => Event::Carried {
                from,
                to,
                steam: false,
            },
            E::P(pad) => Event::Pressed { pad, in_game: true },
            E::OnConsole(pad) => Event::Pressed {
                pad,
                in_game: false,
            },
            E::Play => Event::Playing(true),
            E::Stop => Event::Playing(false),
            E::End(number) => Event::HoldEnds { number },
            E::Split(on) => Event::Split(on),
            E::To(pad, to) => Event::Step { pad, to },
            E::Forget(pad) => Event::Forget { pad },
            E::Place(pad) => Event::Place { pad },
            E::Ask(ask) => Event::Order(ask),
            E::Wait(secs) => {
                now += Duration::from_secs(secs);
                Event::Tick
            }
        };
        removed.extend(p.step(ev, now).removed);
    }
    let name = row.name;
    for &(pad, number) in row.numbers {
        let c = p
            .controller(pad)
            .unwrap_or_else(|| panic!("{name}: pad {pad} is gone"));
        assert_eq!(c.number, number, "{name}: pad {pad}");
    }
    for &pad in row.uncounted {
        assert!(p.controller(pad).is_none(), "{name}: pad {pad} has a card");
    }
    let held: Vec<u8> = (p.controllers().iter())
        .filter(|c| c.held.is_some())
        .filter_map(|c| c.number)
        .collect();
    assert_eq!(held, row.held, "{name}: held");
    assert_eq!(removed, row.removed, "{name}: removed");
    if let Some(order) = row.placed {
        let want: Vec<PadId> = order.iter().map(|&k| id(k)).collect();
        let have: Vec<PadId> = p.order().iter().map(|o| o.id.clone()).collect();
        assert_eq!(have, want, "{name}: order");
    }
    if let Some(marked) = row.marked {
        let have: Vec<u32> = (p.controllers().iter())
            .filter(|c| c.placed)
            .filter_map(|c| c.pad)
            .collect();
        assert_eq!(have, marked, "{name}: marked placed");
    }
    assert_eq!(p.waits_on(), row.waits_on, "{name}: waits on");
    let board: Vec<u8> = p
        .controllers()
        .iter()
        .map(|c| c.number.unwrap_or(u8::MAX))
        .collect();
    assert!(board.is_sorted(), "{name}: board order {board:?}");
}

/// Each rule of design §4 (R1–R8), the hold of §5.3 and plan §2 item 9, and each row of §8.6's
/// controllers table that is a rule. A name starts with what it maps to.
const TABLE: &[Row] = &[
    Row {
        name: "R1 in use from the moment it connects",
        script: &[E::C(1)],
        numbers: &[(1, Some(1))],
        ..ROW
    },
    Row {
        name: "R1 there at the start: rests until its first press",
        script: &[E::AtStart(1), E::C(2), E::P(1)],
        numbers: &[(2, Some(1)), (1, Some(2))],
        ..ROW
    },
    Row {
        name: "R1 a stream opened first, one controller there: in use at once, placed",
        order: &[1],
        stream_first: true,
        script: &[E::AtStart(1), E::Play],
        numbers: &[(1, Some(1))],
        marked: Some(&[1]),
        ..ROW
    },
    Row {
        name: "R1 a stream opened first, two there: each waits for its press",
        order: &[1, 2],
        stream_first: true,
        script: &[E::AtStart(1), E::AtStart(2), E::Play, E::P(2)],
        numbers: &[(2, Some(1)), (1, None)],
        placed: Some(&[1, 2]),
        ..ROW
    },
    Row {
        name: "R1 a stream opened first, two there: the second press takes the next number",
        order: &[1, 2],
        stream_first: true,
        script: &[E::AtStart(1), E::AtStart(2), E::Play, E::P(2), E::P(1)],
        numbers: &[(2, Some(1)), (1, Some(2))],
        placed: Some(&[1, 2]),
        ..ROW
    },
    Row {
        name: "R1 a stream opened first: presses before it keep the remembered order",
        order: &[1, 2],
        stream_first: true,
        script: &[E::AtStart(1), E::AtStart(2), E::P(2), E::P(1), E::Play],
        numbers: &[(1, Some(1)), (2, Some(2))],
        ..ROW
    },
    Row {
        name: "R1 a stream opened first: the one that pressed stays in use beside a second",
        stream_first: true,
        script: &[E::AtStart(1), E::P(1), E::AtStart(2), E::Play],
        numbers: &[(1, Some(1)), (2, None)],
        ..ROW
    },
    Row {
        name: "R1 a stream opened first: one connected later is in use at once",
        stream_first: true,
        script: &[E::AtStart(1), E::Play, E::C(2)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        ..ROW
    },
    Row {
        name: "R1 ten minutes without a press: rests",
        script: &[E::C(1), E::C(2), E::Wait(300), E::P(2), E::Wait(300)],
        numbers: &[(1, None), (2, Some(1))],
        ..ROW
    },
    Row {
        name: "R1 a press brings a resting controller back, behind the rest",
        script: &[E::C(1), E::C(2), E::Wait(600), E::P(2), E::P(1)],
        numbers: &[(2, Some(1)), (1, Some(2))],
        ..ROW
    },
    Row {
        name: "R1 a running game keeps every controller in use",
        script: &[E::C(1), E::C(2), E::Play, E::Wait(3600)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        ..ROW
    },
    Row {
        name: "R1 an open split keeps every controller in use",
        script: &[E::C(1), E::C(2), E::Split(true), E::Wait(3600)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        ..ROW
    },
    Row {
        name: "R2 placed first, in the remembered order, then the order of coming into use",
        order: &[3, 1],
        script: &[E::C(1), E::C(2), E::C(3), E::C(4)],
        numbers: &[(3, Some(1)), (1, Some(2)), (2, Some(3)), (4, Some(4))],
        ..ROW
    },
    Row {
        name: "R2 one controller in use is Player 1, whatever was placed",
        order: &[1, 2],
        script: &[E::AtStart(1), E::C(2)],
        numbers: &[(1, None), (2, Some(1))],
        ..ROW
    },
    Row {
        name: "R3 a game freezes the numbers",
        script: &[E::C(1), E::C(2), E::C(3), E::Play, E::G(1), E::To(3, 1)],
        numbers: &[(2, Some(2)), (3, Some(3))],
        removed: &[1],
        ..ROW
    },
    Row {
        name: "R3 the last stream's end orders everyone again",
        script: &[E::C(1), E::C(2), E::C(3), E::Play, E::G(1), E::Stop],
        numbers: &[(2, Some(1)), (3, Some(2))],
        removed: &[1],
        ..ROW
    },
    Row {
        name: "R4 a step swaps with the controller at the target, both placed",
        script: &[E::C(1), E::C(2), E::To(2, 1)],
        numbers: &[(2, Some(1)), (1, Some(2))],
        placed: Some(&[2, 1]),
        ..ROW
    },
    Row {
        name: "R4 a swap places both and nobody behind them",
        script: &[E::C(1), E::C(2), E::C(3), E::To(2, 1)],
        numbers: &[(2, Some(1)), (1, Some(2)), (3, Some(3))],
        placed: Some(&[2, 1]),
        ..ROW
    },
    Row {
        name: "R4 a step places everyone ahead of it too, so nobody else moves",
        script: &[E::C(1), E::C(2), E::C(3), E::To(3, 2)],
        numbers: &[(1, Some(1)), (3, Some(2)), (2, Some(3))],
        placed: Some(&[1, 3, 2]),
        ..ROW
    },
    Row {
        name: "R4 a step past the numbers does nothing",
        script: &[E::C(1), E::To(1, 2), E::To(1, 0)],
        numbers: &[(1, Some(1))],
        placed: Some(&[]),
        ..ROW
    },
    Row {
        name: "R5 presses take numbers in order, the rest keep theirs behind",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Ask(Ask::Start),
            E::P(3),
            E::P(1),
            E::P(3),
        ],
        numbers: &[(3, Some(1)), (1, Some(2)), (2, Some(3))],
        waits_on: Some(3),
        ..ROW
    },
    Row {
        name: "R5 OK leaves everyone placed",
        order: &[9],
        script: &[
            E::C(1),
            E::C(2),
            E::Ask(Ask::Start),
            E::P(2),
            E::Ask(Ask::Done),
        ],
        numbers: &[(2, Some(1)), (1, Some(2))],
        placed: Some(&[2, 1, 9]),
        ..ROW
    },
    Row {
        name: "R5 Back keeps the old order",
        order: &[2],
        script: &[
            E::C(1),
            E::C(2),
            E::Ask(Ask::Start),
            E::P(1),
            E::Ask(Ask::Back),
        ],
        numbers: &[(2, Some(1)), (1, Some(2))],
        placed: Some(&[2]),
        ..ROW
    },
    Row {
        name: "R5 a resting controller that does not press stays resting",
        script: &[
            E::AtStart(1),
            E::C(2),
            E::Ask(Ask::Start),
            E::Ask(Ask::Done),
        ],
        numbers: &[(1, None), (2, Some(1))],
        placed: Some(&[2]),
        ..ROW
    },
    Row {
        name: "R5 a resting controller that presses comes into use",
        script: &[E::AtStart(1), E::C(2), E::Ask(Ask::Start), E::P(1)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        waits_on: Some(2),
        ..ROW
    },
    Row {
        name: "R5 a controller that drops leaves the ask, and returns as one yet to press",
        script: &[
            E::C(1),
            E::C(2),
            E::Ask(Ask::Start),
            E::P(1),
            E::G(1),
            E::Again(5, 1),
            E::P(2),
        ],
        numbers: &[(2, Some(1)), (5, Some(2))],
        placed: Some(&[2, 1]),
        waits_on: Some(2),
        ..ROW
    },
    Row {
        name: "R6 forget drops the placement",
        order: &[2, 1],
        script: &[E::C(1), E::C(2), E::Forget(2)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        placed: Some(&[1]),
        ..ROW
    },
    Row {
        name: "retired pin: its controller goes first, ahead of the rest of the order",
        order: &[9],
        script: &[E::C(1), E::C(2), E::Place(2)],
        numbers: &[(2, Some(1)), (1, Some(2))],
        placed: Some(&[2, 9]),
        ..ROW
    },
    Row {
        name: "retired pin: a resting controller is first when it comes into use",
        script: &[E::AtStart(1), E::AtStart(2), E::Place(2), E::P(1), E::P(2)],
        numbers: &[(2, Some(1)), (1, Some(2))],
        placed: Some(&[2]),
        ..ROW
    },
    Row {
        name: "retired pin: in a game the order moves and the numbers stay",
        script: &[E::C(1), E::C(2), E::Play, E::Place(2)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        placed: Some(&[2]),
        ..ROW
    },
    Row {
        name: "R8 Steam in front: plug order, nothing placed, nothing rests",
        order: &[2],
        script: &[
            E::Steam(1),
            E::Steam(2),
            E::Wait(3600),
            E::To(2, 1),
            E::Ask(Ask::Start),
        ],
        numbers: &[(1, Some(1)), (2, Some(2))],
        placed: Some(&[2]),
        marked: Some(&[]),
        ..ROW
    },
    Row {
        name: "hold: a second player who drops is held",
        script: &[
            E::C(1),
            E::C(2),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::Wait(299),
        ],
        numbers: &[(1, Some(1))],
        held: &[2],
        ..ROW
    },
    Row {
        name: "§8.6 a controller that only steered the console drops at once",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Split(true),
            E::Play,
            E::P(1),
            E::P(2),
            E::OnConsole(3),
            E::G(3),
            E::C(4),
        ],
        numbers: &[(1, Some(1)), (2, Some(2)), (4, Some(3))],
        removed: &[3],
        ..ROW
    },
    Row {
        name: "hold: beside a console side, a player who drops is held",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Split(true),
            E::Play,
            E::P(1),
            E::P(2),
            E::OnConsole(3),
            E::G(2),
        ],
        numbers: &[(1, Some(1)), (3, Some(3))],
        held: &[2],
        ..ROW
    },
    Row {
        name: "hold: a lone controller is removed at once",
        script: &[E::C(1), E::Play, E::P(1), E::G(1)],
        removed: &[1],
        ..ROW
    },
    Row {
        name: "hold: one that never played is not held",
        script: &[E::C(1), E::C(2), E::Play, E::P(1), E::G(2)],
        removed: &[2],
        ..ROW
    },
    Row {
        name: "hold: the same controller takes its number back",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::Again(5, 2),
        ],
        numbers: &[(1, Some(1)), (5, Some(2)), (3, Some(3))],
        ..ROW
    },
    Row {
        name: "hold: a returning controller takes its own number before a lower held one",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Play,
            E::P(1),
            E::P(2),
            E::P(3),
            E::G(2),
            E::G(3),
            E::Again(5, 3),
        ],
        numbers: &[(1, Some(1)), (5, Some(3))],
        held: &[2],
        ..ROW
    },
    Row {
        name: "hold: a spare takes the held number",
        script: &[
            E::C(1),
            E::C(2),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::C(3),
        ],
        numbers: &[(1, Some(1)), (3, Some(2))],
        ..ROW
    },
    Row {
        name: "hold: during a split a newcomer takes a free number",
        script: &[
            E::C(1),
            E::C(2),
            E::Split(true),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::C(3),
        ],
        numbers: &[(1, Some(1)), (3, Some(3))],
        held: &[2],
        ..ROW
    },
    Row {
        name: "hold: during a split the same controller takes its number back",
        script: &[
            E::C(1),
            E::C(2),
            E::Split(true),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::C(3),
            E::Again(5, 2),
        ],
        numbers: &[(1, Some(1)), (3, Some(3)), (5, Some(2))],
        ..ROW
    },
    Row {
        name: "hold: with two held, the lower number goes first",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Play,
            E::P(1),
            E::P(2),
            E::P(3),
            E::G(3),
            E::G(2),
            E::C(4),
        ],
        numbers: &[(1, Some(1)), (4, Some(2))],
        held: &[3],
        ..ROW
    },
    Row {
        name: "hold: a hold ends in a remove",
        script: &[
            E::C(1),
            E::C(2),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::Wait(300),
        ],
        numbers: &[(1, Some(1))],
        removed: &[2],
        ..ROW
    },
    Row {
        name: "hold: a hold given up goes, the game plays on",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Play,
            E::P(1),
            E::P(2),
            E::P(3),
            E::G(3),
            E::G(2),
            E::End(3),
            E::End(1),
            E::C(4),
        ],
        numbers: &[(1, Some(1)), (4, Some(2))],
        removed: &[3],
        ..ROW
    },
    Row {
        name: "hold: the end of the stream drops every hold",
        script: &[
            E::C(1),
            E::C(2),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::Stop,
        ],
        numbers: &[(1, Some(1))],
        removed: &[2],
        ..ROW
    },
    Row {
        name: "§8.6 on its cable, or there before the app started: no number",
        script: &[E::AtStart(1), E::C(2), E::Wait(60)],
        numbers: &[(1, None), (2, Some(1))],
        ..ROW
    },
    Row {
        name: "§8.6 a device that is not a controller: nothing presses it, it rests",
        script: &[E::C(1), E::C(2), E::Wait(300), E::P(1), E::Wait(300)],
        numbers: &[(1, Some(1)), (2, None)],
        ..ROW
    },
    Row {
        name: "§8.6 one person plays: Player 1",
        order: &[2, 1],
        script: &[E::AtStart(2), E::C(1), E::Play],
        numbers: &[(1, Some(1)), (2, None)],
        ..ROW
    },
    Row {
        name: "§8.6 a second controller comes into use on the console: the next number",
        script: &[E::C(1), E::AtStart(2), E::P(2)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        ..ROW
    },
    Row {
        name: "§8.6 a controller comes into use during a game: the lowest free number",
        script: &[
            E::C(1),
            E::C(2),
            E::C(3),
            E::Play,
            E::G(2),
            E::C(4),
            E::C(5),
        ],
        numbers: &[(1, Some(1)), (4, Some(2)), (3, Some(3)), (5, Some(4))],
        removed: &[2],
        ..ROW
    },
    Row {
        name: "§8.6 a controller drops on the console: the numbers close up",
        script: &[E::C(1), E::C(2), E::C(3), E::G(2)],
        numbers: &[(1, Some(1)), (3, Some(2))],
        ..ROW
    },
    Row {
        name: "§8.6 Steam in front: Steam's virtual pads do not rest",
        script: &[E::Steam(1), E::Wait(3600)],
        numbers: &[(1, Some(1))],
        ..ROW
    },
    Row {
        name: "§8.6 Change order or the Player row while a game runs: nothing moves",
        script: &[
            E::C(1),
            E::C(2),
            E::Play,
            E::To(2, 1),
            E::Ask(Ask::Start),
            E::P(2),
        ],
        numbers: &[(1, Some(1)), (2, Some(2))],
        placed: Some(&[]),
        ..ROW
    },
    Row {
        name: "§8.6 one serial on a cable and on Bluetooth: one controller, one number",
        script: &[E::Bt(1, 7), E::C(2), E::Usb(3, 7)],
        numbers: &[(3, Some(1)), (2, Some(2))],
        uncounted: &[1],
        ..ROW
    },
    Row {
        name: "§8.6 two links: the cable carries, and the other link's presses change nothing",
        script: &[
            E::Usb(1, 7),
            E::Bt(2, 7),
            E::AtStart(3),
            E::Wait(600),
            E::P(2),
        ],
        numbers: &[(1, None), (3, None)],
        uncounted: &[2],
        ..ROW
    },
    Row {
        name: "§8.6 two links: the cable leaves, the number and the card stay",
        script: &[E::C(1), E::Bt(2, 7), E::Usb(3, 7), E::G(3)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        uncounted: &[3],
        ..ROW
    },
    Row {
        name: "§8.6 two links in a game: the cable leaves, nothing is held or removed",
        script: &[
            E::C(1),
            E::Usb(2, 7),
            E::Bt(3, 7),
            E::Play,
            E::P(1),
            E::P(2),
            E::G(2),
            E::Wait(600),
        ],
        numbers: &[(1, Some(1)), (3, Some(2))],
        uncounted: &[2],
        ..ROW
    },
    Row {
        name: "§8.6 two links: the cable arrives in a game, nothing changes for the game",
        script: &[
            E::C(1),
            E::Bt(2, 7),
            E::Play,
            E::P(1),
            E::P(2),
            E::Usb(3, 7),
            E::C(4),
        ],
        numbers: &[(1, Some(1)), (3, Some(2)), (4, Some(3))],
        uncounted: &[2],
        ..ROW
    },
    Row {
        name: "§8.6 two links: Bluetooth leaves, the cable plays on",
        script: &[E::Usb(1, 7), E::Bt(2, 7), E::Play, E::P(1), E::G(2)],
        numbers: &[(1, Some(1))],
        uncounted: &[2],
        ..ROW
    },
    Row {
        name: "§8.6 two links: a command on either link reaches the one card",
        script: &[E::C(1), E::Bt(2, 7), E::Usb(3, 7), E::To(2, 1)],
        numbers: &[(3, Some(1)), (1, Some(2))],
        marked: Some(&[3, 1]),
        ..ROW
    },
    Row {
        name: "§8.6 a Deck's controls on another handle: the number and the place stay",
        order: &[1],
        script: &[E::Steam(1), E::C(2), E::Carry(1, 3)],
        numbers: &[(3, Some(1)), (2, Some(2))],
        uncounted: &[1],
        marked: Some(&[3]),
        ..ROW
    },
    Row {
        name: "§8.6 a Deck's controls on another handle in a game: nothing is held or removed",
        script: &[
            E::Steam(1),
            E::C(2),
            E::Play,
            E::P(1),
            E::P(2),
            E::Carry(1, 3),
            E::G(1),
        ],
        numbers: &[(3, Some(1)), (2, Some(2))],
        uncounted: &[1],
        ..ROW
    },
    Row {
        name: "§8.6 a handle the rules know is not carried onto",
        script: &[E::C(1), E::C(2), E::Carry(1, 2)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        ..ROW
    },
    Row {
        name: "§8.6 one serial on two radios: two controllers",
        script: &[E::Bt(1, 7), E::Bt(2, 7)],
        numbers: &[(1, Some(1)), (2, Some(2))],
        ..ROW
    },
];

#[test]
fn every_rule_and_case_holds() {
    for row in TABLE {
        run(row);
    }
}

/// A carried controller tells the window its old handle, so its side follows, and is no
/// longer Steam's once the new handle is a raw pad.
#[test]
fn a_carried_controller_hands_its_handle_over() {
    let t = Instant::now();
    let mut p = Players::default();
    p.step(connect(&p, 1, 1, true, true), t);
    assert!(p.steam_in_front());
    let carried = Event::Carried {
        from: 1,
        to: 2,
        steam: false,
    };
    let c = p.step(carried, t);
    assert_eq!(c.handed, [(1, 2)]);
    assert!(c.board, "its card names the new handle");
    let now = p.controller(2).expect("the new handle carries it");
    assert_eq!((now.number, now.was), (Some(1), Some(1)));
    assert_eq!(now.id, id(1), "the same controller");
    assert!(!p.steam_in_front());
}

/// Twins without a serial share `key#0`, `key#1`: whichever twin connects first takes the
/// first twin's place. Identify and the player lights tell them apart (§8.6).
#[test]
fn twins_without_a_serial_place_as_a_group() {
    let t = Instant::now();
    let twin = |p: &Players, pad| Event::Connected {
        pad,
        id: p.id_for(None, "045e:02fd:Xbox", PadLink::Bluetooth),
        name: "Xbox".into(),
        at_start: false,
        steam: false,
        link: PadLink::Bluetooth,
    };
    let mut p = Players::new(vec![
        Placed {
            id: pad_id(None, "045e:02fd:Xbox", 1),
            name: "Xbox".into(),
        },
        placed(5),
    ]);
    p.step(connect(&p, 5, 5, false, false), t);
    p.step(twin(&p, 2), t);
    p.step(twin(&p, 3), t);
    let number = |p: &Players, pad| p.controller(pad).and_then(|c| c.number);
    // Pad 3 is the second twin to connect, so it takes `#1`, which was placed first.
    assert_eq!(
        (number(&p, 3), number(&p, 5), number(&p, 2)),
        (Some(1), Some(2), Some(3))
    );
    p.step(Event::Gone { pad: 3 }, t);
    p.step(Event::Gone { pad: 2 }, t);
    p.step(twin(&p, 7), t);
    p.step(twin(&p, 8), t);
    assert_eq!(
        (number(&p, 8), number(&p, 5), number(&p, 7)),
        (Some(1), Some(2), Some(3))
    );
}

/// One serial on a cable and on a radio is one id. Without a serial, with a link not known, or
/// on two radios, each connection keeps an id of its own.
#[test]
fn a_serial_names_one_controller_on_two_links() {
    let serial = Some("not-a-real-serial");
    let key = "054c:0ce6:DualSense";
    let mut p = Players::default();
    let ev = |p: &Players, pad, serial, link| Event::Connected {
        pad,
        id: p.id_for(serial, key, link),
        name: "DualSense".into(),
        at_start: false,
        steam: false,
        link,
    };
    let first = p.id_for(serial, key, PadLink::Bluetooth);
    assert_eq!(first, pad_id(serial, "other", 0));
    p.step(ev(&p, 1, serial, PadLink::Bluetooth), Instant::now());
    assert_eq!(
        p.id_for(serial, key, PadLink::Usb),
        first,
        "the cable joins it"
    );
    assert_ne!(p.id_for(serial, key, PadLink::Bluetooth), first);
    assert_ne!(p.id_for(serial, key, PadLink::Unknown), first);
    p.step(ev(&p, 2, None, PadLink::Bluetooth), Instant::now());
    let c = p.step(ev(&p, 3, None, PadLink::Usb), Instant::now());
    assert!(
        c.handed.is_empty() && p.controller(3).is_some(),
        "no serial, no join"
    );
    let c = p.step(ev(&p, 4, serial, PadLink::Usb), Instant::now());
    assert_eq!(c.handed, [(1, 4)], "the cable carries it now");
    assert!(c.board, "its card names the cable now");
    assert_eq!((p.carrier(1), p.carrier(4)), (Some(4), Some(4)));
    assert!(p.spare(1) && !p.spare(4));
    let was = |p: &Players, pad| p.controller(pad).and_then(|c| c.was);
    assert_eq!(was(&p, 4), Some(1), "a window that knew it as 1 follows");
    let c = p.step(ev(&p, 5, serial, PadLink::Bluetooth), Instant::now());
    assert!(
        c.handed.is_empty() && p.controller(5).is_some(),
        "a third link is its own"
    );
    let c = p.step(Event::Gone { pad: 4 }, Instant::now());
    assert_eq!(c.handed, [(4, 1)]);
    assert_eq!(was(&p, 1), Some(4));
    assert!(c.removed.is_empty());
    assert_eq!(p.controllers().len(), 4);
}

/// A serial is a Bluetooth address: no `Debug` or `Display` of the id, of a controller or of
/// an event shows it.
#[test]
fn a_serial_never_prints() {
    let serial = "not-a-real-serial";
    let id = pad_id(Some(serial), "054c:0ce6:DualSense", 0);
    let mut p = Players::default();
    let ev = Event::Connected {
        pad: 1,
        id: id.clone(),
        name: "DualSense".into(),
        at_start: false,
        steam: false,
        link: PadLink::Bluetooth,
    };
    let event = format!("{ev:?}");
    p.step(ev, Instant::now());
    for shown in [format!("{id}"), format!("{id:?}"), format!("{p:?}"), event] {
        assert!(!shown.contains(serial), "{shown}");
    }
    assert!(serde_json::to_string(&id).unwrap().contains(serial));
    let twin = pad_id(Some(serial), "k", 1);
    assert!(!format!("{twin} {twin:?}").contains(serial));
    assert_eq!(format!("{}", pad_id(None, "k", 2)), "key:k#2");
}

/// Time is measured from each event forward. A `now` earlier than the event it is held
/// against reads as no time at all, never as a panic.
#[test]
fn time_never_runs_backwards() {
    let start = Instant::now();
    let later = start + Duration::from_secs(3600);
    let mut p = Players::default();
    p.step(connect(&p, 1, 1, false, false), later);
    p.step(connect(&p, 2, 2, false, false), later);
    p.step(Event::Playing(true), later);
    p.step(
        Event::Pressed {
            pad: 1,
            in_game: true,
        },
        later,
    );
    p.step(
        Event::Pressed {
            pad: 2,
            in_game: true,
        },
        later,
    );
    p.step(Event::Gone { pad: 2 }, later);
    let changed = p.step(Event::Tick, start);
    assert!(changed.removed.is_empty());
    let held = p.controllers().iter().find(|c| c.held.is_some()).unwrap();
    assert_eq!(held.hold_left(start), Some(HOLD_FOR));
    assert_eq!(held.hold_left(later + HOLD_FOR * 2), Some(Duration::ZERO));
    p.step(Event::Playing(false), start);
    assert_eq!(p.controller(1).and_then(|c| c.number), Some(1));
}

#[test]
fn colours_follow_the_number() {
    // R7's order. The design names the colours, not their values.
    let named = [
        ("blue", [107, 166, 255]),
        ("red", [255, 122, 107]),
        ("green", [74, 222, 148]),
        ("pink", [245, 140, 222]),
        ("orange", [255, 166, 77]),
        ("cyan", [77, 214, 235]),
        ("yellow", [245, 214, 77]),
        ("purple", [168, 128, 255]),
    ];
    for (n, (name, rgb)) in (1..).zip(named) {
        assert_eq!(colour(n), rgb, "Player {n} is {name}");
    }
    assert_eq!(colour(9), colour(1));
    assert_eq!(colour(16), colour(8));
    assert_eq!(colour(0), colour(1));
}

/// What a step reports: the board on a number's move only, the order on its edit only.
#[test]
fn a_step_says_what_moved() {
    let t = Instant::now();
    let mut p = Players::default();
    let c = p.step(connect(&p, 1, 1, false, false), t);
    assert!(c.board && !c.order);
    let c = p.step(
        Event::Pressed {
            pad: 1,
            in_game: true,
        },
        t,
    );
    assert_eq!(c, Changed::default());
    p.step(connect(&p, 2, 2, false, false), t);
    let c = p.step(Event::Step { pad: 2, to: 1 }, t);
    assert!(c.board && c.order);
    let c = p.step(Event::Forget { pad: 1 }, t);
    assert!(c.order);
}

/// During Change order a controller waits until its first press, and an uncounted one always
/// does. Outside it, none waits.
#[test]
fn change_order_waits_on_each_controller_until_it_presses() {
    let t = Instant::now();
    let mut p = Players::default();
    p.step(connect(&p, 1, 1, false, false), t);
    p.step(connect(&p, 2, 2, false, false), t);
    assert!(!p.awaits(1) && !p.awaits(9), "no Change order");
    p.step(Event::Order(Ask::Start), t);
    assert!(p.awaits(1) && p.awaits(2) && p.awaits(9));
    p.step(
        Event::Pressed {
            pad: 2,
            in_game: true,
        },
        t,
    );
    assert!(p.awaits(1) && !p.awaits(2));
    p.step(Event::Order(Ask::Done), t);
    assert!(!p.awaits(1) && !p.awaits(9));
}

/// 10,000 seeded events. While nothing plays the numbers are 1..n without a gap; while a game
/// runs no controller's number changes; no two controllers share one.
#[test]
fn random_events_keep_the_numbers_whole() {
    let mut seed: u64 = 0x5eed;
    let mut next = |below: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % below
    };
    let mut p = Players::new(vec![placed(3), placed(0)]);
    let mut now = Instant::now();
    let mut handle = 100u32;
    let (mut games, mut holds) = (0, 0);
    for _ in 0..10_000 {
        let connected: Vec<u32> = p.controllers().iter().filter_map(|c| c.pad).collect();
        let any = |n: u64| {
            connected
                .get(n as usize % connected.len().max(1))
                .copied()
                .unwrap_or(0)
        };
        let ev = match next(13) {
            0 | 1 => {
                handle += 1;
                let key = format!("pad{}", next(6));
                let serial = (next(3) == 0).then(|| format!("s{}", next(4)));
                let link = [PadLink::Usb, PadLink::Bluetooth][handle as usize % 2];
                Event::Connected {
                    pad: handle,
                    id: p.id_for(serial.as_deref(), &key, link),
                    name: key,
                    at_start: next(3) == 0,
                    steam: next(8) == 0,
                    link,
                }
            }
            2 => Event::Gone { pad: any(next(16)) },
            3..=5 => Event::Pressed {
                pad: any(next(16)),
                in_game: true,
            },
            6 => Event::Playing(next(2) == 0),
            7 => Event::Step {
                pad: any(next(16)),
                to: next(6) as u8,
            },
            8 => Event::Forget { pad: any(next(16)) },
            9 => Event::Order([Ask::Start, Ask::Done, Ask::Back][next(3) as usize]),
            _ => {
                now += Duration::from_secs(next(800));
                Event::Tick
            }
        };
        let before: Vec<(u32, Option<u8>)> = (p.controllers().iter())
            .filter_map(|c| Some((c.pad?, c.number)))
            .collect();
        let playing = p.playing;
        let ended = matches!(ev, Event::Playing(false));
        p.step(ev, now);
        let mut numbers: Vec<u8> = p.controllers().iter().filter_map(|c| c.number).collect();
        numbers.sort_unstable();
        let len = numbers.len();
        numbers.dedup();
        assert_eq!(numbers.len(), len, "a number is shared: {p:?}");
        if !p.playing {
            let in_use = (p.controllers().iter())
                .filter(|c| c.pad.is_some() && c.in_use)
                .count()
                .min(usize::from(MAX_NUMBER));
            let want: Vec<u8> = (1..=in_use as u8).collect();
            assert_eq!(numbers, want, "a gap while nothing plays: {p:?}");
        } else if playing && !ended {
            games += usize::from(len >= 2);
            holds += usize::from(p.controllers().iter().any(|c| c.held.is_some()));
            for (pad, number) in before.into_iter().filter(|(_, n)| n.is_some()) {
                if let Some(c) = p.controller(pad) {
                    assert_eq!(c.number, number, "a number moved in a game: {p:?}");
                }
            }
        }
    }
    assert!(
        games > 500 && holds > 50,
        "the seed reaches too few games: {games}, {holds}"
    );
}

#[test]
fn the_order_round_trips_through_the_store() {
    let _health = crate::trust::store_health_lock();
    let dir = crate::presets::tests::scratch_dir("players");
    let path = dir.join(FILE);
    assert!(load_at(&path).is_empty());
    let order = vec![
        placed(2),
        Placed {
            id: pad_id(Some("not-a-real-serial"), "k", 0),
            name: "DualSense".into(),
        },
    ];
    save_at(&path, &order).unwrap();
    assert_eq!(load_at(&path), order);
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("\"order\"") && raw.contains("\"id\"") && raw.contains("\"name\""));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_broken_store_is_an_empty_order() {
    let dir = crate::presets::tests::scratch_dir("players-broken");
    let path = dir.join(FILE);
    std::fs::write(&path, b"{ not json").unwrap();
    assert!(load_at(&path).is_empty());
    std::fs::write(&path, br#"{"order": 3}"#).unwrap();
    assert!(load_at(&path).is_empty());
    std::fs::write(&path, b"{}").unwrap();
    assert!(load_at(&path).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Only a press proves someone holds a controller: being in use from the connect does not.
#[test]
fn only_a_press_proves_a_controller_is_held() {
    let mut p = Players::new(Vec::new()).stream_first();
    let t = Instant::now();
    p.step(connect(&p, 1, 1, true, false), t);
    let c = p.controller(1).unwrap();
    assert_eq!((c.number, c.has_pressed()), (Some(1), false));
    p.step(
        Event::Pressed {
            pad: 1,
            in_game: false,
        },
        t,
    );
    assert!(p.controller(1).unwrap().has_pressed());
}
