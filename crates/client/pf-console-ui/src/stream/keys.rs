//! The console's keyboard over a stream, for a device that has none of its own to show.
//!
//! What a person picks on it goes to the stream's host as keys, so it stands without a field: the
//! game on the host has that. The last key, the layer and Shift stay the keyboard's own while it is
//! down, and the next time it comes up it has them.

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
}

impl State {
    /// What was picked goes to the host. The pulse is that of a struck key, or of a keyboard put away.
    fn step(&mut self, typed: Typed, fx: &mut Outbox) -> Option<MenuPulse> {
        self.up &= !matches!(typed, Typed::Done | Typed::Close | Typed::Return);
        let pulse = match typed {
            Typed::Go(_) => MenuPulse::Move,
            _ if self.up => MenuPulse::Key,
            _ => MenuPulse::Confirm,
        };
        match typed {
            Typed::Key(c) => self.typed.push_back(KeyMsg::Type(c)),
            Typed::Delete => self.typed.push_back(KeyMsg::Backspace),
            Typed::Done => self.typed.push_back(KeyMsg::Done),
            Typed::Go(key) => fx.focus = Some(Focus::On(key)),
            Typed::Modifier | Typed::Close | Typed::Return | Typed::Text(_) => {}
        }
        Some(pulse)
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

    pub(super) fn show(&mut self, up: bool) {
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
        self.state = State::default();
    }

    fn props(&self) -> ViewProps {
        ViewProps { up: self.up() }
    }

    pub(super) fn menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        // Y puts the keyboard away as Back does. Return is the Done key alone.
        let ev = match ev {
            MenuEvent::Secondary => MenuEvent::Back,
            ev => ev,
        };
        let (props, state, mut fx) = (self.props(), &mut self.state, Outbox::default());
        let step = |typed, fx: &mut Outbox| state.step(typed, fx);
        let pulse = self.host.menu(props, ev, &mut fx, step);
        if let Some(Focus::On(key)) = fx.focus.take() {
            let step = |typed, fx: &mut Outbox| state.step(typed, fx);
            self.host.focus(&key, &mut fx, step);
        }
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
                let (props, state) = (self.props(), &mut self.state);
                let step = |typed, fx: &mut Outbox| state.step(typed, fx);
                self.host.pointer(props, p, &mut Outbox::default(), step);
            }
        }
        true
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
        Keyboard { rows: Vec::new(), typing: up.then(Typing::default), ontyped: |typed: Typed| send(typed) }
    }
}
