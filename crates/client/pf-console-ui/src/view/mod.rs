//! Where a screen's component meets the console: a [`Host`] holds one component and the tree
//! it is drawn in, and hands them what the shell hands a screen.
//!
//! A screen calls [`Host::menu`], [`Host::pointer`] and [`Host::frame`] from its own
//! [`ScreenView`](crate::screens::ScreenView) with the props its component has now. A
//! component changes nothing: its handlers [`prelude::send`] a message, and once the tree is
//! done with the input the host gives each message to the screen's `step`. A frame has messages of
//! its own, and takes them before it paints.

mod dx;
pub(crate) mod prelude;
mod row;
#[cfg(test)]
mod tests;

pub(crate) use dx::Host;

use crate::pointer::Pointer;
use crate::render::{Absent, Attr, Tree};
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
        self.show(props);
        self.land(fx, &mut step);
        let (taken, sent) = self.input(|tree, fire| tree.pointer(p, fire));
        for msg in sent {
            step(msg, fx);
        }
        taken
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
        let (found, sent) = self.input(|tree, fire| tree.focus_on(id, fire));
        for msg in sent {
            step(msg, fx);
        }
        found
    }

    /// Lets focus land on a target before an input asks for one. What comes of it is no answer
    /// to the input, so its pulse is dropped.
    fn land<M: 'static>(
        &mut self,
        fx: &mut Outbox,
        step: &mut impl FnMut(M, &mut Outbox) -> Option<MenuPulse>,
    ) {
        for msg in self.input(Tree::reseat).1 {
            step(msg, fx);
        }
    }
}
