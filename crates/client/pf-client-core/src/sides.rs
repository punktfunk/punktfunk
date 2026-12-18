//! Sides of the screen: when the screen is split, each side is a console or a stream of its own,
//! steered only by the controllers on it. This module decides which part of the window each side
//! owns and which side a controller or the keyboard steers. Pure rules with no window and no
//! clock: a call goes in, an answer comes out. Each rule is a row of the table test below.
//!
//! The sides are the leaves of a small binary tree. Opening a side cuts a leaf in half; closing
//! one gives its whole room to its sibling in the tree. The first cut puts two sides side by
//! side and each later cut runs across the one above it, so on a 16:9 screen two sides are 8:9
//! and four are 16:9. Only a person opens or closes a side.
//!
//! *Keyboard* means the keyboard, the mouse, touch and a TV remote together. They act on the
//! side clicked or touched last, as windows do. The design is `design/controllers-and-players.md`
//! §8.4 to §8.6 in the planning repo.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The smallest side, in window points: the console lays out down to 710×600 design units at
/// its smallest scale of 0.75, and a cut lands on an even pixel.
pub const SIDE_MIN: (u32, u32) = (534, 450);

pub mod board;
pub mod stream;

/// One side. A closed side's id is never used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SideId(u32);

impl SideId {
    /// The side every window starts with: the whole window until someone opens another.
    pub const FIRST: SideId = SideId(0);
}

/// A part of the window in pixels, from its top-left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Who acts in the map: a controller by its platform handle, as in `players::Event`, or the
/// keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Pad(u32),
    Keyboard,
}

/// What the map of the sides asks of them: the console's map answers it, and the run loop
/// carries it out on its `Sides` and the sides' streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapAction {
    /// Open a side with `who` on it, cut from `who`'s side (`Sides::open`).
    Open(Who),
    /// Put `who` on a side: a controller plays there, the keyboard types there.
    Move(Who, SideId),
    /// Close a side; its people land on the side next to it (`Sides::close`). A side that plays
    /// ends its stream first, as End stream does.
    Close(SideId),
    /// Two sides side by side turn stacked, and back (`Sides::stack`). The map stays open.
    Stack,
    /// The map closes and nothing changes.
    Cancel,
}

#[derive(Clone, Debug)]
enum Node {
    Side(SideId),
    /// `stacked`: `first` is above `second`. Otherwise `first` is left of `second`.
    Cut {
        stacked: bool,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// The sides of one window, and who is on each.
#[derive(Clone, Debug)]
pub struct Sides {
    tree: Node,
    limit: usize,
    count: usize,
    next: u32,
    pads: BTreeMap<u32, SideId>,
    keyboard: SideId,
}

impl Sides {
    /// One side, with the keyboard on it. `limit` is how many sides the platform offers: one
    /// where the device plays one stream.
    pub fn new(limit: usize) -> Sides {
        Sides {
            tree: Node::Side(SideId::FIRST),
            limit: limit.max(1),
            count: 1,
            next: 1,
            pads: BTreeMap::new(),
            keyboard: SideId::FIRST,
        }
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// No new side can open: the map shows no "New side".
    pub fn full(&self) -> bool {
        self.count >= self.limit
    }

    /// Opens a side with `who` on it, cut from the side `who` is on. Half of that side would be
    /// less than a quarter of the screen, or `who` has no side: the largest side gives the half.
    /// `None` at the limit.
    pub fn open(&mut self, who: Who) -> Option<SideId> {
        if self.full() {
            return None;
        }
        let leaves = self.leaves();
        let asked = self.side_for(who);
        let (target, _) = leaves
            .iter()
            .find(|&&(side, depth)| Some(side) == asked && depth < 2)
            .or_else(|| leaves.iter().min_by_key(|(_, depth)| *depth))
            .copied()?;
        let new = SideId(self.next);
        self.next += 1;
        cut(&mut self.tree, target, new, true);
        self.count += 1;
        match who {
            Who::Pad(pad) => {
                self.pads.insert(pad, new);
            }
            Who::Keyboard => self.keyboard = new,
        }
        Some(new)
    }

    /// Closes `side` and answers the side that takes its room, its controllers and the keyboard
    /// if it was there. `None` for the last side or a side that is gone. Who may close is
    /// [`Sides::may_close`].
    pub fn close(&mut self, side: SideId) -> Option<SideId> {
        if self.count == 1 {
            return None;
        }
        let heir = take(&mut self.tree, side)?;
        self.count -= 1;
        for on in self.pads.values_mut().filter(|on| **on == side) {
            *on = heir;
        }
        if self.keyboard == side {
            self.keyboard = heir;
        }
        Some(heir)
    }

    /// A person on `side` may close it, and anyone may close a side no controller is on.
    pub fn may_close(&self, side: SideId, who: Who) -> bool {
        self.count > 1
            && self.has(side)
            && (self.pads(side).next().is_none() || self.side_for(who) == Some(side))
    }

    /// With two sides: side by side becomes stacked, and back. Otherwise nothing.
    pub fn stack(&mut self) {
        if let Node::Cut {
            stacked,
            first,
            second,
        } = &mut self.tree
        {
            if matches!((&**first, &**second), (Node::Side(_), Node::Side(_))) {
                *stacked = !*stacked;
            }
        }
    }

    /// Each side's part of a `w`×`h` window. Together they cover it without a gap or an overlap.
    /// Every cut lands on an even pixel, so a side is even in size except where it meets an odd
    /// edge of the window. One side is the whole window.
    pub fn rects(&self, w: u32, h: u32) -> impl Iterator<Item = (SideId, Rect)> {
        let mut out = Vec::with_capacity(self.count);
        lay(&self.tree, Rect { x: 0, y: 0, w, h }, &mut out);
        out.into_iter()
    }

    /// The smallest window in which every side is at least `w`×`h`: each cut halves its part,
    /// so a part is twice its larger half. `None` with one side, which sets no limit.
    pub fn least(&self, w: u32, h: u32) -> Option<(u32, u32)> {
        (self.count > 1).then(|| least(&self.tree, (w, h)))
    }

    /// The side under the point `x`, `y` of a `w`×`h` window.
    pub fn side_at(&self, w: u32, h: u32, x: u32, y: u32) -> Option<SideId> {
        self.rects(w, h)
            .find(|(_, r)| x >= r.x && x - r.x < r.w && y >= r.y && y - r.y < r.h)
            .map(|(side, _)| side)
    }

    /// A click or a touch on `side`: the keyboard types there from now on.
    pub fn click(&mut self, side: SideId) {
        if self.has(side) {
            self.keyboard = side;
        }
    }

    pub fn keyboard(&self) -> SideId {
        self.keyboard
    }

    /// Controller `pad` comes into use. With one side it is on that side; during a split it
    /// keeps its side, or has none until [`Sides::place`] gives it one.
    pub fn came_into_use(&mut self, pad: u32) {
        if self.count == 1 {
            self.pads.insert(pad, first_leaf(&self.tree));
        }
    }

    /// Controller `from` goes on under the handle `to`, another link of it: `to` is on the
    /// side `from` was on. True when a side moved.
    pub fn hand(&mut self, from: u32, to: u32) -> bool {
        let side = self.pads.remove(&from);
        side.map(|side| self.pads.insert(to, side)).is_some()
    }

    /// Controller `pad` disconnects or rests. Answers the side it was on.
    pub fn gone(&mut self, pad: u32) -> Option<SideId> {
        self.pads.remove(&pad)
    }

    /// Puts controller `pad` on `side`, if that side is still open.
    pub fn place(&mut self, pad: u32, side: SideId) {
        if self.has(side) {
            self.pads.insert(pad, side);
        }
    }

    /// The side controller `pad` steers. With one side, every controller is on it. During a
    /// split, `None` until the controller picks a side: it steers nothing.
    pub fn side_of(&self, pad: u32) -> Option<SideId> {
        if self.count == 1 {
            return Some(first_leaf(&self.tree));
        }
        self.pads.get(&pad).copied()
    }

    /// The controllers on `side`, by handle.
    pub fn pads(&self, side: SideId) -> impl Iterator<Item = u32> + '_ {
        (self.pads.iter())
            .filter(move |(_, on)| **on == side)
            .map(|(pad, _)| *pad)
    }

    fn side_for(&self, who: Who) -> Option<SideId> {
        match who {
            Who::Pad(pad) => self.side_of(pad),
            Who::Keyboard => Some(self.keyboard),
        }
    }

    /// `side` is open.
    pub fn has(&self, side: SideId) -> bool {
        self.leaves().iter().any(|(s, _)| *s == side)
    }

    /// Every side with its depth in the tree: a side at depth `d` has 1/2^d of the screen.
    fn leaves(&self) -> Vec<(SideId, u32)> {
        fn walk(node: &Node, depth: u32, out: &mut Vec<(SideId, u32)>) {
            match node {
                Node::Side(side) => out.push((*side, depth)),
                Node::Cut { first, second, .. } => {
                    walk(first, depth + 1, out);
                    walk(second, depth + 1, out);
                }
            }
        }
        let mut out = Vec::with_capacity(self.count);
        walk(&self.tree, 0, &mut out);
        out
    }
}

/// Cuts side `target` in two: it keeps the left or top half, `new` takes the other. The cut runs
/// across the cut above it; the root's cut is side by side.
fn cut(node: &mut Node, target: SideId, new: SideId, above_stacked: bool) -> bool {
    match node {
        Node::Side(side) if *side == target => {
            *node = Node::Cut {
                stacked: !above_stacked,
                first: Box::new(Node::Side(target)),
                second: Box::new(Node::Side(new)),
            };
            true
        }
        Node::Side(_) => false,
        Node::Cut {
            stacked,
            first,
            second,
        } => {
            let stacked = *stacked;
            cut(first, target, new, stacked) || cut(second, target, new, stacked)
        }
    }
}

/// Removes leaf `side`; its sibling takes the place of their parent. Answers the sibling's first
/// side, the one that takes over the closed side's controllers.
fn take(node: &mut Node, side: SideId) -> Option<SideId> {
    let Node::Cut { first, second, .. } = node else {
        return None;
    };
    let keep = if matches!(**first, Node::Side(s) if s == side) {
        second
    } else if matches!(**second, Node::Side(s) if s == side) {
        first
    } else {
        return take(first, side).or_else(|| take(second, side));
    };
    let keep = std::mem::replace(&mut **keep, Node::Side(side));
    *node = keep;
    Some(first_leaf(node))
}

fn first_leaf(mut node: &Node) -> SideId {
    loop {
        match node {
            Node::Side(side) => return *side,
            Node::Cut { first, .. } => node = first,
        }
    }
}

fn least(node: &Node, side: (u32, u32)) -> (u32, u32) {
    match node {
        Node::Side(_) => side,
        Node::Cut {
            stacked,
            first,
            second,
        } => {
            let (a, b) = (least(first, side), least(second, side));
            let (w, h) = (a.0.max(b.0), a.1.max(b.1));
            if *stacked {
                (w, 2 * h)
            } else {
                (2 * w, h)
            }
        }
    }
}

/// The first part of a cut is the even half; the second takes the rest, odd pixel included.
fn lay(node: &Node, r: Rect, out: &mut Vec<(SideId, Rect)>) {
    match node {
        Node::Side(side) => out.push((*side, r)),
        Node::Cut {
            stacked: true,
            first,
            second,
        } => {
            let top = (r.h / 2) & !1;
            lay(first, Rect { h: top, ..r }, out);
            lay(
                second,
                Rect {
                    y: r.y + top,
                    h: r.h - top,
                    ..r
                },
                out,
            );
        }
        Node::Cut {
            stacked: false,
            first,
            second,
        } => {
            let left = (r.w / 2) & !1;
            lay(first, Rect { w: left, ..r }, out);
            lay(
                second,
                Rect {
                    x: r.x + left,
                    w: r.w - left,
                    ..r
                },
                out,
            );
        }
    }
}

/// The profile a side's call for its seat names (`as`), when the window has `sides` sides.
/// `plays` is the side's stream: its host's pin and the profile it dialed as. A call to `host`
/// names that profile only while the window is split and the side plays on `host`, so a side
/// never names a profile it does not hold there. The host's door decides whether the name
/// reaches a seat; with no name it answers as it does for one side.
pub fn seat_profile<'a>(
    sides: usize,
    plays: Option<(&str, Option<&'a str>)>,
    host: &str,
) -> Option<&'a str> {
    match plays {
        Some((on, profile)) if sides > 1 && on == host => profile,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In the smallest window of each layout every side has the asked size, and one pixel
    /// less in either direction leaves some side short of it.
    #[test]
    fn the_smallest_window_gives_every_side_its_size() {
        let (w, h) = SIDE_MIN;
        let mut s = Sides::new(4);
        assert_eq!(s.least(w, h), None, "one side sets no limit");
        let mut want = vec![(2 * w, h), (2 * w, 2 * h), (2 * w, 2 * h)];
        want.reverse();
        while let Some(want) = want.pop() {
            s.open(Who::Keyboard).expect("room for a side");
            assert_eq!(s.least(w, h), Some(want), "{} sides", s.count());
            let fits = |ww, hh| s.rects(ww, hh).all(|(_, r)| r.w >= w && r.h >= h);
            assert!(fits(want.0, want.1));
            assert!(!fits(want.0 - 2, want.1) && !fits(want.0, want.1 - 2));
        }
        let mut two = Sides::new(2);
        two.open(Who::Keyboard).expect("a second side");
        two.stack();
        assert_eq!(two.least(w, h), Some((w, 2 * h)));
    }

    /// A controller that goes on over another link keeps its side under the new handle, and a
    /// handle with no side moves nothing.
    #[test]
    fn a_controller_keeps_its_side_across_its_links() {
        let mut s = Sides::new(2);
        s.came_into_use(2);
        let right = s.open(Who::Pad(2)).expect("a second side");
        assert_eq!(s.side_of(2), Some(right));
        assert!(s.hand(2, 3));
        assert_eq!((s.side_of(2), s.side_of(3)), (None, Some(right)));
        assert!(!s.hand(2, 4), "the old handle has no side any more");
        assert_eq!(s.side_of(4), None);
    }

    /// Sides × the side's stream × the call's host → the name the call carries.
    #[test]
    fn a_side_names_its_profile_only_while_split_on_its_own_host() {
        type Stream<'a> = Option<(&'a str, Option<&'a str>)>;
        let rows: &[(usize, Stream, &str, Option<&str>)] = &[
            (1, Some(("aa", Some("kid"))), "aa", None),
            (1, Some(("aa", None)), "aa", None),
            (1, None, "aa", None),
            (2, Some(("aa", Some("kid"))), "aa", Some("kid")),
            (2, Some(("aa", None)), "aa", None),
            (2, Some(("aa", Some("kid"))), "bb", None),
            (2, None, "aa", None),
            (4, Some(("aa", Some("ben"))), "aa", Some("ben")),
        ];
        for &(sides, plays, host, want) in rows {
            assert_eq!(
                seat_profile(sides, plays, host),
                want,
                "{sides} sides, {plays:?}, {host}"
            );
        }
    }

    const K: Who = Who::Keyboard;
    const P1: Who = Who::Pad(1);
    const P2: Who = Who::Pad(2);

    /// One step of a script. Sides are named by their number in opening order: the first is 0.
    #[derive(Clone, Copy)]
    enum E {
        Came(u32),
        Gone(u32),
        Place(u32, u32),
        /// A click at `x`, `y` on the 1920×1080 screen.
        Click(u32, u32),
        /// Opens a side.
        Open(Who),
        /// Opens none: the limit.
        Full(Who),
        /// Closes a side; the side that takes its room.
        Close(u32, Option<u32>),
        Stack,
        May(u32, Who, bool),
    }

    struct Row {
        name: &'static str,
        limit: usize,
        script: &'static [E],
        /// Each side's `[x, y, w, h]` on 1920×1080 at the end.
        rects: &'static [(u32, [u32; 4])],
        pads: &'static [(u32, Option<u32>)],
        keyboard: u32,
    }

    const ROW: Row = Row {
        name: "",
        limit: 4,
        script: &[],
        rects: &[],
        pads: &[],
        keyboard: 0,
    };

    const HALVES: &[(u32, [u32; 4])] = &[(0, [0, 0, 960, 1080]), (1, [960, 0, 960, 1080])];
    const WHOLE: &[(u32, [u32; 4])] = &[(0, [0, 0, 1920, 1080])];

    const TABLE: &[Row] = &[
        Row {
            name: "one side fills the screen; every controller is on it (also after a restart)",
            script: &[E::Came(1)],
            rects: WHOLE,
            pads: &[(1, Some(0)), (9, Some(0))],
            ..ROW
        },
        Row {
            name:
                "a new side takes half of the side that asked, side by side, with the asker on it",
            script: &[E::Came(1), E::Came(2), E::Open(P1)],
            rects: HALVES,
            pads: &[(1, Some(1)), (2, Some(0))],
            ..ROW
        },
        Row {
            name: "with two sides, stack puts them one above the other: 32:9 each",
            script: &[E::Open(K), E::Stack],
            rects: &[(0, [0, 0, 1920, 540]), (1, [0, 540, 1920, 540])],
            keyboard: 1,
            ..ROW
        },
        Row {
            name: "stack again turns them back",
            script: &[E::Open(K), E::Stack, E::Stack],
            rects: HALVES,
            keyboard: 1,
            ..ROW
        },
        Row {
            name: "a half that asks gives its half: quarters are 16:9",
            script: &[E::Came(1), E::Came(2), E::Open(P1), E::Open(P1)],
            rects: &[
                (0, [0, 0, 960, 1080]),
                (1, [960, 0, 960, 540]),
                (2, [960, 540, 960, 540]),
            ],
            pads: &[(1, Some(2)), (2, Some(0))],
            ..ROW
        },
        Row {
            name: "a quarter that asks: the largest side gives the half",
            script: &[
                E::Came(1),
                E::Came(2),
                E::Open(P1),
                E::Open(P1),
                E::Open(P1),
            ],
            rects: &[
                (0, [0, 0, 960, 540]),
                (1, [960, 0, 960, 540]),
                (2, [960, 540, 960, 540]),
                (3, [0, 540, 960, 540]),
            ],
            pads: &[(1, Some(3)), (2, Some(0))],
            ..ROW
        },
        Row {
            name: "stack needs exactly two sides",
            script: &[E::Open(K), E::Open(K), E::Stack],
            rects: &[
                (0, [0, 0, 960, 1080]),
                (1, [960, 0, 960, 540]),
                (2, [960, 540, 960, 540]),
            ],
            keyboard: 2,
            ..ROW
        },
        Row {
            name: "at the platform's limit there is no new side",
            script: &[E::Open(K), E::Open(K), E::Open(K), E::Full(K)],
            rects: &[
                (0, [0, 0, 960, 540]),
                (1, [960, 0, 960, 540]),
                (2, [960, 540, 960, 540]),
                (3, [0, 540, 960, 540]),
            ],
            keyboard: 3,
            ..ROW
        },
        Row {
            name: "a device that plays one stream has one side",
            limit: 1,
            script: &[E::Came(1), E::Full(P1), E::Full(K)],
            rects: WHOLE,
            pads: &[(1, Some(0))],
            ..ROW
        },
        Row {
            name: "a phone has two sides",
            limit: 2,
            script: &[E::Open(K), E::Full(K)],
            rects: HALVES,
            keyboard: 1,
            ..ROW
        },
        Row {
            name: "a closed side's room goes back to the side it was cut from",
            script: &[E::Open(K), E::Open(K), E::Close(2, Some(1))],
            rects: HALVES,
            keyboard: 1,
            ..ROW
        },
        Row {
            name: "the others on a closed side land on the side that takes its room",
            script: &[
                E::Came(1),
                E::Came(2),
                E::Open(P1),
                E::Place(2, 1),
                E::Close(1, Some(0)),
            ],
            rects: WHOLE,
            pads: &[(1, Some(0)), (2, Some(0))],
            ..ROW
        },
        Row {
            name: "a closed half's room goes to the two sides beside it",
            script: &[E::Came(1), E::Open(K), E::Open(K), E::Close(0, Some(1))],
            rects: &[(1, [0, 0, 1920, 540]), (2, [0, 540, 1920, 540])],
            pads: &[(1, Some(1))],
            keyboard: 2,
            ..ROW
        },
        Row {
            name: "the last side never closes",
            script: &[E::May(0, K, false), E::Close(0, None)],
            rects: WHOLE,
            ..ROW
        },
        Row {
            name: "a side stays when its last controller leaves or moves away",
            script: &[
                E::Came(1),
                E::Came(2),
                E::Open(P1),
                E::Gone(1),
                E::Place(2, 1),
            ],
            rects: HALVES,
            pads: &[(1, None), (2, Some(1))],
            ..ROW
        },
        Row {
            name: "a controller that comes into use during a split has no side and steers nothing",
            script: &[E::Came(1), E::Open(P1), E::Came(5)],
            rects: HALVES,
            pads: &[(1, Some(1)), (5, None)],
            ..ROW
        },
        Row {
            name: "a controller that picks a side steers it",
            script: &[E::Came(1), E::Open(P1), E::Came(5), E::Place(5, 0)],
            rects: HALVES,
            pads: &[(1, Some(1)), (5, Some(0))],
            ..ROW
        },
        Row {
            name: "one person, two streams: the controller hops between sides",
            script: &[E::Came(1), E::Open(P1), E::Place(1, 0)],
            rects: HALVES,
            pads: &[(1, Some(0))],
            ..ROW
        },
        Row {
            name: "the keyboard types in the side clicked or touched last",
            script: &[E::Open(K), E::Click(100, 100)],
            rects: HALVES,
            keyboard: 0,
            ..ROW
        },
        Row {
            name: "the keyboard follows its side's room when that side closes",
            script: &[E::Open(K), E::Close(1, Some(0))],
            rects: WHOLE,
            keyboard: 0,
            ..ROW
        },
        Row {
            name: "a person on a side may close it, and anyone may close an empty side",
            script: &[
                E::Came(1),
                E::Came(2),
                E::Open(P1),
                E::May(1, P1, true),
                E::May(1, P2, false),
                E::May(0, P1, false),
                E::May(0, K, true),
                E::Gone(2),
                E::May(0, P1, true),
            ],
            rects: HALVES,
            pads: &[(1, Some(1)), (2, None)],
            ..ROW
        },
    ];

    fn run(row: &Row) {
        let mut s = Sides::new(row.limit);
        for e in row.script {
            match *e {
                E::Came(pad) => s.came_into_use(pad),
                E::Gone(pad) => {
                    s.gone(pad);
                }
                E::Place(pad, side) => s.place(pad, SideId(side)),
                E::Click(x, y) => {
                    let side = s.side_at(1920, 1080, x, y).expect("a side under the click");
                    s.click(side);
                }
                E::Open(who) => assert!(s.open(who).is_some(), "{}: no side opened", row.name),
                E::Full(who) => assert_eq!(s.open(who), None, "{}: a side opened", row.name),
                E::Close(side, heir) => {
                    assert_eq!(s.close(SideId(side)), heir.map(SideId), "{}", row.name)
                }
                E::Stack => s.stack(),
                E::May(side, who, may) => {
                    assert_eq!(s.may_close(SideId(side), who), may, "{}", row.name)
                }
            }
        }
        let mut rects: Vec<(u32, [u32; 4])> = (s.rects(1920, 1080))
            .map(|(side, r)| (side.0, [r.x, r.y, r.w, r.h]))
            .collect();
        rects.sort_unstable();
        assert_eq!(rects, row.rects, "{}: rectangles", row.name);
        for &(pad, side) in row.pads {
            assert_eq!(s.side_of(pad), side.map(SideId), "{}: pad {pad}", row.name);
        }
        assert_eq!(s.keyboard(), SideId(row.keyboard), "{}: keyboard", row.name);
    }

    #[test]
    fn every_rule_and_case_holds() {
        for row in TABLE {
            run(row);
        }
    }

    /// 10,000 seeded calls over random window sizes, odd ones too. The sides always cover the
    /// window without a gap or an overlap, a side is even in size unless it meets an odd edge,
    /// only opening, closing and stacking move a rectangle, and every answer names an open side.
    #[test]
    fn random_calls_keep_the_screen_whole() {
        let mut seed: u64 = 0x5eed;
        let mut next = |below: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % below
        };
        let (mut opened, mut closed, mut full) = (0, 0, 0);
        for limit in [1, 2, 4, 6] {
            let mut s = Sides::new(limit);
            for _ in 0..2_500 {
                let (w, h) = (next(4000) as u32, next(2400) as u32);
                let open: Vec<SideId> = s.rects(w, h).map(|(side, _)| side).collect();
                let any = |n: u64| open[n as usize % open.len()];
                let stale = SideId(next(u64::from(s.next) + 1) as u32);
                let who = match next(3) {
                    0 => K,
                    _ => Who::Pad(next(6) as u32),
                };
                let before: Vec<_> = s.rects(w, h).collect();
                let moves = match next(10) {
                    0 => {
                        let n = s.count;
                        if s.open(who).is_some() {
                            opened += 1;
                        } else {
                            assert_eq!(n, s.limit, "no side opened below the limit");
                            full += 1;
                        }
                        true
                    }
                    1 => {
                        closed += usize::from(s.close(any(next(8))).is_some());
                        true
                    }
                    2 => {
                        s.stack();
                        true
                    }
                    3 => {
                        s.close(stale);
                        true
                    }
                    4 => {
                        s.came_into_use(next(6) as u32);
                        false
                    }
                    5 => {
                        s.gone(next(6) as u32);
                        false
                    }
                    6 | 7 => {
                        s.place(next(6) as u32, [any(next(8)), stale][next(2) as usize]);
                        false
                    }
                    _ => {
                        if let Some(side) = s.side_at(w, h, next(4000) as u32, next(2400) as u32) {
                            s.click(side);
                        }
                        false
                    }
                };
                let rects: Vec<_> = s.rects(w, h).collect();
                if !moves {
                    assert_eq!(rects, before, "a rectangle moved without a side opening");
                }
                assert_eq!(rects.len(), s.count());
                assert!((1..=limit).contains(&s.count()));
                let mut area = 0u64;
                for (i, &(_, r)) in rects.iter().enumerate() {
                    assert!(r.x + r.w <= w && r.y + r.h <= h, "{r:?} outside {w}×{h}");
                    assert!(
                        r.w % 2 == 0 || (r.x + r.w == w && w % 2 == 1),
                        "{r:?} in {w}×{h}"
                    );
                    assert!(
                        r.h % 2 == 0 || (r.y + r.h == h && h % 2 == 1),
                        "{r:?} in {w}×{h}"
                    );
                    area += u64::from(r.w) * u64::from(r.h);
                    for &(_, o) in &rects[i + 1..] {
                        let apart = r.x + r.w <= o.x
                            || o.x + o.w <= r.x
                            || r.y + r.h <= o.y
                            || o.y + o.h <= r.y;
                        assert!(apart, "{r:?} overlaps {o:?}");
                    }
                }
                assert_eq!(area, u64::from(w) * u64::from(h), "a gap in {w}×{h}");
                assert!(s.has(s.keyboard()), "the keyboard is on a closed side");
                for side in s.pads.values() {
                    assert!(s.has(*side), "a controller is on a closed side");
                }
            }
        }
        assert!(
            opened > 300 && closed > 200 && full > 50,
            "the seed reaches too few changes: {opened}, {closed}, {full}"
        );
    }
}
