//! Where a screen's component meets the console.
//!
//! A screen is a state with its `step` ([`ScreenState`](crate::screens::ScreenState)) and a
//! component ([`Drawn`]), and [`Hosted`] is both to the shell. A component changes nothing: its
//! handlers [`prelude::send`] a message, and once the tree is done with an input each message goes
//! to `step`. A frame has messages of its own, and they are taken before it paints.
//!
//! [`Host`] is under that: one component and the tree it is drawn in, for what is drawn from a
//! component and is no screen, as the panel of stats over a stream. [`kit`] is what the screens'
//! components are made of.

mod dx;
mod hosted;
pub(crate) mod kit;
pub(crate) mod prelude;
#[cfg(test)]
mod tests;

pub(crate) use dx::Host;
pub(crate) use hosted::{Drawn, Hosted};

use crate::pointer::Pointer;
use crate::render::{Absent, Attr, Fire, Tree};
use crate::screens::Outbox;
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};

impl<P: Clone + PartialEq + 'static> Host<P> {
    /// A menu event for the view of `props`. The pulse is the last message's, or what the tree
    /// answered when nobody sent one. A Back that nobody takes leaves the screen, and a view that
    /// leaves already takes nothing.
    pub(crate) fn menu<M: 'static>(
        &mut self,
        props: P,
        ev: MenuEvent,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> Option<MenuPulse> {
        if self.tree().deaf() {
            return None;
        }
        self.show(props);
        self.land(fx, &mut step);
        let (mut pulse, sent) = self.input(|tree, fire| tree.menu(ev, fire));
        if ev == MenuEvent::Back && sent.is_empty() {
            fx.pop();
        }
        for msg in sent {
            pulse = step(msg, fx);
        }
        pulse
    }

    /// The mouse or a tap on the view of `props`. `true` when it was for something there.
    pub(crate) fn pointer<M: 'static>(
        &mut self,
        props: P,
        p: Pointer,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        self.act(props, |tree, fire| tree.pointer(p, fire), fx, &mut step)
    }

    /// Any other input, which the view of `props` gets through `act`. Answers with what that does.
    pub(crate) fn act<T, M: 'static>(
        &mut self,
        props: P,
        act: impl FnOnce(&mut Tree, Fire) -> T,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> T {
        self.show(props);
        self.land(fx, &mut step);
        self.give(act, fx, &mut step)
    }

    /// Has the whole view leave: it goes to where `exit` has it, takes no input on the way, and is
    /// [`Self::gone`] within 0.6 seconds of its frames. Whoever holds it draws it until then.
    #[cfg_attr(not(test), allow(dead_code))] // The shell takes a screen out itself.
    pub(crate) fn leave(&mut self, exit: Absent) {
        let root = self.tree().root();
        self.tree().set(root, Attr::Exit(Some(exit)));
        self.tree().set(root, Attr::Shown(false));
    }

    /// Has a view that leaves or has left come back from there, with the focus it had.
    #[cfg_attr(not(test), allow(dead_code))] // As above.
    pub(crate) fn come_back(&mut self) {
        let root = self.tree().root();
        self.tree().set(root, Attr::Shown(true));
    }

    /// It has left: a frame draws nothing.
    #[cfg_attr(not(test), allow(dead_code))] // As above.
    pub(crate) fn gone(&mut self) -> bool {
        self.tree().gone()
    }

    /// Takes focus to the node called `id`, as a step asked. `false` when there is none, or it
    /// takes no focus. The input that led here has its pulse, so what comes of this has none.
    pub(crate) fn focus<M: 'static>(
        &mut self,
        id: &str,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        self.give(|tree, fire| tree.focus_on(id, fire), fx, &mut step)
    }

    /// Takes focus out of the tree, to something that is no node of it.
    pub(crate) fn blur<M: 'static>(
        &mut self,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) {
        self.give(Tree::leave, fx, &mut step);
    }

    /// Lets focus land on a target before an input asks for one. What comes of it is no answer
    /// to the input, so its pulse is dropped.
    fn land<M: 'static>(
        &mut self,
        fx: &mut Outbox,
        step: &mut impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) {
        self.give(Tree::reseat, fx, step);
    }

    /// Lets focus land at the end of an input ([`Tree::reseat_early`]). `true` when it moved.
    fn land_early<M: 'static>(
        &mut self,
        fx: &mut Outbox,
        mut step: impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> bool {
        self.give(Tree::reseat_early, fx, &mut step)
    }

    /// Hands the tree something through `act`, and `step` each message that comes of it.
    fn give<T, M: 'static>(
        &mut self,
        act: impl FnOnce(&mut Tree, Fire) -> T,
        fx: &mut Outbox,
        step: &mut impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) -> T {
        let (did, sent) = self.input(act);
        for msg in sent {
            step(msg, fx);
        }
        did
    }
}
