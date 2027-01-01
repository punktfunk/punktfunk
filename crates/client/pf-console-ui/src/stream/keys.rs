//! The console's keyboard over a stream, for a device that has none of its own to show.
//!
//! What a person picks on it goes to the stream's host: a character as text, all else as keys that go
//! down and come up again. It stands without a field, for the host has that, and it stays until the
//! person puts it away. The last key, the layer and Shift stay the keyboard's own while it is down,
//! and the next time it comes up it has them.

use crate::pointer::{Pointer, PointerKind};
use crate::render::Tree;
use crate::screens::{Focus, Outbox};
use crate::theme::{Fonts, Frame};
use crate::view::kit::{Keyboard, Typed, Typing};
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::KeyMsg;
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{Canvas, IRect, Rect};
use std::cell::Ref;
use std::collections::VecDeque;

/// Whether the keyboard is up, and what was typed on it that the host has yet to take.
#[derive(Default)]
struct State {
    up: bool,
    typed: VecDeque<KeyMsg>,
    /// Keys are down on the host, as far as `typed` goes.
    down: bool,
}

impl State {
    /// What was picked goes to the host. The pulse is that of a struck key, or of a keyboard put away.
    fn step(&mut self, typed: Typed, fx: &mut Outbox) -> Option<MenuPulse> {
        match typed {
            Typed::Key(c) => {
                self.lift();
                self.typed.push_back(KeyMsg::Type(c));
            }
            Typed::Chord(chord) => {
                self.lift();
                self.typed.push_back(KeyMsg::Down(chord));
                self.down = true;
            }
            Typed::Modifier | Typed::Delete | Typed::Text(_) => {}
            Typed::Go(key) => {
                fx.focus = Some(Focus::On(key));
                return Some(MenuPulse::Move);
            }
            Typed::Done | Typed::Close | Typed::Return => {
                self.lift();
                self.up = false;
                return Some(MenuPulse::Confirm);
            }
        }
        Some(MenuPulse::Key)
    }

    /// The keys that are down come up.
    fn lift(&mut self) {
        if std::mem::take(&mut self.down) {
            self.typed.push_back(KeyMsg::Up);
        }
    }
}

pub(super) struct Keys {
    state: State,
    host: Host<ViewProps>,
}

impl Keys {
    pub(super) fn new() -> Keys {
        let mut host = Host::new(View);
        // The ring's focus plate is none that this one's could come from.
        host.tree().land_in_place();
        Keys {
            state: State::default(),
            host,
        }
    }

    /// It goes as Back has it go: then no key stays down, and no modifier waits for the next time.
    pub(super) fn show(&mut self, up: bool) {
        if !up && self.up() {
            self.menu(MenuEvent::Back);
        }
        self.state.up = up;
    }

    pub(super) fn up(&self) -> bool {
        self.state.up
    }

    /// Up, or still on its way down.
    pub(super) fn visible(&self) -> bool {
        self.up() || !self.painted().is_empty()
    }

    pub(super) fn take(&mut self) -> Option<KeyMsg> {
        self.state.typed.pop_front()
    }

    /// Nothing that was typed is for whoever comes next.
    pub(super) fn end(&mut self) {
        self.show(false);
        self.state = State::default();
    }

    fn props(&self) -> ViewProps {
        ViewProps { up: self.up() }
    }

    /// A press that is over at once: the keys it has go down come up again.
    pub(super) fn menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        // Y puts the keyboard away as Back does.
        let ev = match ev {
            MenuEvent::Secondary => MenuEvent::Back,
            ev => ev,
        };
        let (props, state, mut fx) = (self.props(), &mut self.state, Outbox::default());
        let step = |typed, fx: &mut Outbox| state.step(typed, fx);
        let pulse = self.host.menu(props, ev, &mut fx, step);
        self.follow(fx);
        self.state.lift();
        pulse
    }

    /// Everything is for the keyboard, bar the drags and long presses that it has no use for: a press
    /// beside it puts it away.
    pub(super) fn pointer(&mut self, p: Pointer) -> bool {
        match p.kind {
            PointerKind::PanStart { .. }
            | PointerKind::Pan { .. }
            | PointerKind::Fling { .. }
            | PointerKind::LongPress => return false,
            PointerKind::Back => drop(self.menu(MenuEvent::Back)),
            _ => {
                let (props, state, mut fx) = (self.props(), &mut self.state, Outbox::default());
                let step = |typed, fx: &mut Outbox| state.step(typed, fx);
                self.host.pointer(props, p, &mut fx, step);
                self.follow(fx);
                self.state.lift();
            }
        }
        true
    }

    /// Focus goes to the key that the keyboard asks for.
    fn follow(&mut self, mut fx: Outbox) {
        if let Some(Focus::On(key)) = fx.focus.take() {
            let state = &mut self.state;
            let step = |typed, fx: &mut Outbox| state.step(typed, fx);
            self.host.focus(&key, &mut fx, step);
        }
    }

    /// Brings the picture to the state, for a stream of `size` px. Answers whether [`Self::draw`] would
    /// draw something else than it last did.
    pub(super) fn needs_frame(
        &mut self,
        ui: &Frame,
        fonts: &Fonts,
        size: (u32, u32),
        k: f64,
    ) -> bool {
        if !self.visible() {
            return false;
        }
        self.host.show(self.props());
        self.host.tree().needs_frame(ui, fonts, room(size), k)
    }

    pub(super) fn draw(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        size: (u32, u32),
        k: f64,
        dt: f64,
    ) {
        if !self.visible() {
            return;
        }
        let props = self.props();
        let step = |keys: &mut Keys, typed| {
            keys.state.step(typed, &mut Outbox::default());
            keys.props()
        };
        Host::frame(
            self,
            |k| &mut k.host,
            props,
            canvas,
            ui,
            fonts,
            room(size),
            k,
            dt,
            step,
        );
    }

    /// Where the last frame drew, in the pixels of its canvas's surface.
    pub(super) fn painted(&self) -> Ref<'_, [IRect]> {
        Ref::map(self.tree(), Tree::painted)
    }

    /// The tree as the last frame left it.
    pub(super) fn tree(&self) -> Ref<'_, Tree> {
        self.host.peek()
    }
}

fn room((width, height): (u32, u32)) -> Rect {
    Rect::from_wh(width as f32, height as f32)
}

#[component]
fn View(up: bool) -> Element {
    rsx! {
        column { grow: true }
        Keyboard { rows: Vec::new(), typing: up.then(Typing::host), ontyped: |typed: Typed| send(typed) }
    }
}
