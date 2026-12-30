//! A console's one tree holds its shell and each of its screens, each in a scope ([`Scope`]): what
//! one of them is called, how it is mounted in the other, how it comes and leaves as a whole, and
//! how the focus plate goes from one to another.
//!
//! A scope is laid out for itself, in the room of its mount, so that an edit in one lays out no
//! other. Whoever draws a frame aims and advances each scope that shows ([`Tree::aim`],
//! [`Tree::advance`]) and then paints the one around them all ([`Tree::paint`]).

use super::tree::{id, leaf, Attr, Kind, Node, Scope, Tree};
use super::Absent;
use skia_safe::Rect;

/// What a [`Kind::Mount`] shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mounted {
    /// All of a scope but what it has over the shell's trays, moved and faded as its root is.
    Whole(ScopeKey),
    /// What the scope has over the shell's trays ([`Attr::Over`]): in its place, and as faded as its
    /// root.
    Over(ScopeKey),
}

impl Mounted {
    pub(super) fn key(self) -> ScopeKey {
        match self {
            Mounted::Whole(key) | Mounted::Over(key) => key,
        }
    }
}

/// The scopes that a node belongs to, as a screen's title does to the screen: it fades as they come
/// and leave, and is as strong as all of them together, at most whole. So what two screens share holds
/// still while one takes the place of the other.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FadesAs(pub(crate) Vec<ScopeKey>);

/// Names a [`Scope`] of its tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScopeKey(usize);

impl ScopeKey {
    pub(super) fn at(self) -> usize {
        self.0
    }
}

impl Tree {
    /// Everything from here on is about the scope `key`, until another one is entered.
    pub(crate) fn enter(&mut self, key: ScopeKey) -> &mut Tree {
        if key.0 != self.at {
            let next = self.others[key.0].take().expect("an open scope");
            self.others[self.at] = Some(std::mem::replace(&mut self.now, next));
            self.at = key.0;
        }
        self
    }

    /// The scope that was entered last.
    pub(crate) fn entered(&self) -> ScopeKey {
        ScopeKey(self.at)
    }

    /// One more scope, with nothing in it. A key is given once.
    pub(crate) fn add_scope(&mut self) -> ScopeKey {
        let root = leaf(&mut self.nodes, Kind::Column);
        self.others.push(Some(Box::new(Scope::new(root))));
        ScopeKey(self.others.len() - 1)
    }

    /// Takes the scope `key` away with all it holds. A [`Kind::Mount`] of it shows nothing any more.
    pub(crate) fn drop_scope(&mut self, key: ScopeKey) {
        let back = Some(self.entered()).filter(|at| *at != key);
        let root = self.enter(key).root;
        self.forget(root);
        // The first one is of whoever has made the tree, and goes with that.
        if key != ScopeKey(0) {
            self.enter(back.unwrap_or(ScopeKey(0)));
            self.others[key.0] = None;
        }
    }

    pub(crate) fn holds(&self, key: ScopeKey) -> bool {
        key.0 == self.at || self.others.get(key.0).is_some_and(Option::is_some)
    }

    /// The console's focus goes from the scope `from` to the scope `to`. The plate goes on there from
    /// where it is on screen, and `from` shows none until focus comes back to it.
    pub(crate) fn pass_plate(&mut self, from: ScopeKey, to: ScopeKey) {
        let back = self.entered();
        let left = self.enter(from);
        left.rests = true;
        let gone = left.plate.visible().then(|| {
            let mut plate = std::mem::take(&mut left.plate);
            plate.stands_in(plate.space().unwrap_or(id(left.root)));
            (plate, left.carried)
        });
        let next = self.enter(to);
        next.rests = false;
        if let Some((plate, carried)) = gone {
            (next.plate, next.carried) = (plate, carried);
        }
        self.enter(back);
    }

    /// Where the mount of the whole scope `key` was laid out in this one, px on screen.
    pub(crate) fn mount(&self, key: ScopeKey) -> Option<Rect> {
        let shows = |n: &Node| n.is_mount(key);
        let n = self.node(self.find(self.root, &shows)?);
        Some(n.exact(n.rect).with_offset(self.origin))
    }

    /// The tree comes as a whole, from where `from` has it: one that was not drawn yet, or that has
    /// left. One that still leaves turns round where it is.
    pub(crate) fn come(&mut self, from: Absent) {
        self.await_pictures();
        let root = self.root;
        let stood = self.node(root).born.is_some();
        self.motion(root).from(from, stood);
        self.set(root, Attr::Shown(true));
    }

    /// The scope stays under one that comes, which shares its pictures ([`Tree::share_pictures`]).
    pub(crate) fn lend_pictures(&mut self) {
        self.note_pictures();
    }

    /// The scope that comes over this one leaves again: what the two share goes back to its place here.
    pub(crate) fn take_pictures(&mut self) {
        self.await_pictures();
    }

    /// The tree leaves as a whole, to where `to` has it: also one that was still on its way in from
    /// elsewhere. It keeps its focus for when it comes back.
    pub(crate) fn leave(&mut self, to: Absent) {
        let root = self.root;
        if self.node(root).leaves() {
            return;
        }
        self.note_pictures();
        self.motion(root).bend(to);
        self.set(root, Attr::Exit(Some(to)));
        self.set(root, Attr::Shown(false));
    }

    /// The tree is there as a whole, at once, wherever it was.
    pub(crate) fn be_there(&mut self) {
        let root = self.root;
        self.set(root, Attr::Shown(true));
        self.motion(root).settle();
    }

    /// The tree is not there, at once, wherever it was.
    pub(crate) fn be_gone(&mut self) {
        let root = self.root;
        self.set(root, Attr::Shown(false));
        self.motion(root).settle();
    }

    /// How strong the tree is as a whole, 0–1, on its way in or out.
    pub(crate) fn strength(&self) -> f32 {
        let root = self.node(self.root);
        if root.gone() {
            0.0
        } else {
            root.moved.opacity
        }
    }

    /// The tree is on its way out as a whole, or has left.
    pub(crate) fn is_leaving(&self) -> bool {
        self.node(self.root).leaves()
    }

    /// The tree is a sheet over another scope: it comes and leaves painter by painter, so that its glass
    /// blurs what lies under it on the way too.
    pub(crate) fn be_sheet(&mut self, on: bool) {
        self.sheet = on;
    }

    /// Whether the tree has come, and nothing of it leaves.
    pub(crate) fn is_there(&self) -> bool {
        let motion = self.node(self.root).motion.as_ref();
        motion.is_none_or(|m| !m.leaves && m.there() == 1.0)
    }

    /// The console's focus is elsewhere, or no more, with no plate on its way between the two.
    pub(crate) fn rests(&mut self, on: bool) {
        self.rests = on;
    }
}
