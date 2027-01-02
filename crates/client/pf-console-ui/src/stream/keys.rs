//! The console's keyboard over a stream, for a device that has none of its own to show.
//!
//! What a person picks on it goes to the stream's host: a character as text, all else as keys that go
//! down and come up again. It stands without a field, for the host has that, and it stays until the
//! person puts it away. The last key, the layer and Shift stay the keyboard's own while it is down,
//! and the next time it comes up it has them. The edge it stands at it keeps until the stream ends.
//!
//! The quick actions of the keyboard row are the ring's: [`Keys::take_action`] hands them on.

use crate::pointer::{Pointer, PointerKind};
use crate::render::{Fire, Tree};
use crate::screens::{Focus, Outbox};
use crate::theme::{size, Fonts, Frame};
use crate::view::kit::{keys_h, Keyboard, Typed, Typing};
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::{Chord, KeyMsg, Layer, RowButton};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::SlotId;
use skia_safe::{Canvas, IRect, Rect};
use std::cell::Ref;
use std::collections::VecDeque;

/// What struck a key. Keys that it has go down on the host stay down until it lets go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum By {
    /// The button of a controller or a remote that is this press.
    Button(MenuEvent),
    /// The mouse or a finger.
    Pointer,
}

/// Whether the keyboard is up, and what was typed on it that the host has yet to take.
#[derive(Default)]
struct State {
    up: bool,
    typed: VecDeque<KeyMsg>,
    /// The quick actions that were picked, and the modifiers that waited for a key combination.
    picked: VecDeque<(SlotId, Chord)>,
    /// What holds the keys that are down on the host, as far as `typed` goes.
    down: Option<By>,
    /// It stands at the head of the screen, off what a game has at the foot.
    head: bool,
}

impl State {
    /// What was picked goes to the host. The pulse is that of a struck key, or of a keyboard put away.
    fn step(&mut self, by: By, typed: Typed, fx: &mut Outbox) -> Option<MenuPulse> {
        match typed {
            Typed::Key(c) => {
                self.lift();
                self.typed.push_back(KeyMsg::Type(c));
            }
            Typed::Chord(chord) => {
                self.lift();
                self.typed.push_back(KeyMsg::Down(chord));
                self.down = Some(by);
            }
            Typed::Action(slot, with) => {
                self.lift();
                self.picked.push_back((slot, with));
            }
            Typed::Flip => self.head = !self.head,
            Typed::Modifier | Typed::Delete | Typed::Text(_) => {}
            Typed::Go(to) => {
                fx.focus = Some(to);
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
        if self.down.take().is_some() {
            self.typed.push_back(KeyMsg::Up);
        }
    }
}

pub(super) struct Keys {
    /// The keyboard row.
    pub(super) buttons: Vec<RowButton>,
    state: State,
    host: Host<ViewProps>,
}

impl Keys {
    pub(super) fn new() -> Keys {
        let mut host = Host::new(View);
        // The ring's focus plate is none that this one's could come from.
        host.tree().land_in_place();
        Keys {
            buttons: Vec::new(),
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

    /// How high it stands over the foot of the screen, design units.
    pub(super) fn over_foot(&self) -> f32 {
        match self.up() && !self.state.head {
            true => {
                let buttons = !self.buttons.is_empty();
                keys_h(Layer::Letters, true, buttons, size::KEY_H) as f32
            }
            false => 0.0,
        }
    }

    /// Up, or still on its way down.
    pub(super) fn visible(&self) -> bool {
        self.up() || !self.painted().is_empty()
    }

    pub(super) fn take(&mut self) -> Option<KeyMsg> {
        self.state.typed.pop_front()
    }

    /// The next quick action that was picked, for [`crate::ring::Ring::fire`].
    pub(super) fn take_action(&mut self) -> Option<(SlotId, Chord)> {
        self.state.picked.pop_front()
    }

    /// Nothing that was typed is for whoever comes next.
    pub(super) fn end(&mut self) {
        self.show(false);
        self.state = State::default();
    }

    fn props(&self) -> ViewProps {
        let head = self.state.head;
        ViewProps {
            up: self.up(),
            head,
            buttons: self.buttons.clone(),
        }
    }

    /// A press that is over at once: the keys it has go down come up again.
    pub(super) fn menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        let pulse = self.press(ev);
        self.release(By::Button(ev));
        pulse
    }

    /// A press that [`Self::release`] ends.
    pub(super) fn press(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        // Y puts the keyboard away as Back does.
        let ev = match ev {
            MenuEvent::Secondary => MenuEvent::Back,
            ev => ev,
        };
        let by = By::Button(ev);
        let (props, state, mut fx) = (self.props(), &mut self.state, Outbox::default());
        let step = |typed, fx: &mut Outbox| state.step(by, typed, fx);
        let pulse = self.host.menu(props, ev, &mut fx, step);
        self.follow(by, fx);
        pulse
    }

    /// `by` lets go: what it had go down comes up. Another one's stays.
    pub(super) fn release(&mut self, by: By) {
        if self.state.down == Some(by) {
            self.state.lift();
        }
    }

    /// Everything is for the keyboard, bar the drags that start beside the keyboard row, and the long
    /// presses of what has no key go down: a press beside the keyboard puts it away.
    pub(super) fn pointer(&mut self, p: Pointer) -> bool {
        match p.kind {
            PointerKind::PanStart { .. } | PointerKind::Pan { .. } | PointerKind::Fling { .. } => {
                let (props, state, mut fx) = (self.props(), &mut self.state, Outbox::default());
                let step = |typed, fx: &mut Outbox| state.step(By::Pointer, typed, fx);
                let drag = |tree: &mut Tree, fire: Fire| tree.pan(p, fire);
                return self.host.act(props, drag, &mut fx, step);
            }
            PointerKind::Back => drop(self.menu(MenuEvent::Back)),
            PointerKind::LongPress => {
                let taken = self.point(p);
                if taken {
                    self.point(Pointer {
                        kind: PointerKind::Press,
                        ..p
                    });
                }
                return taken;
            }
            PointerKind::Release | PointerKind::Cancel => {
                self.point(p);
                self.release(By::Pointer);
            }
            _ => drop(self.point(p)),
        }
        true
    }

    /// Hands `p` to what lies under it. Answers whether that took it.
    fn point(&mut self, p: Pointer) -> bool {
        let (props, state, mut fx) = (self.props(), &mut self.state, Outbox::default());
        let step = |typed, fx: &mut Outbox| state.step(By::Pointer, typed, fx);
        let taken = self.host.pointer(props, p, &mut fx, step);
        self.follow(By::Pointer, fx);
        taken
    }

    /// Focus goes to the key that the keyboard asks for.
    fn follow(&mut self, by: By, mut fx: Outbox) {
        let key = match fx.focus.take() {
            Some(Focus::On(key)) => key,
            Some(Focus::Nearest { of, or }) => self.host.tree().across(&of).unwrap_or(or),
            Some(Focus::Refused(_)) | None => return,
        };
        let state = &mut self.state;
        let step = |typed, fx: &mut Outbox| state.step(by, typed, fx);
        self.host.focus(&key, &mut fx, step);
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
            keys.state.step(By::Pointer, typed, &mut Outbox::default());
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
fn View(up: bool, head: bool, buttons: Vec<RowButton>) -> Element {
    let typing = up.then(Typing::host);
    rsx! {
        column { grow: !head }
        Keyboard { rows: Vec::new(), typing, head, buttons, ontyped: |typed: Typed| send(typed) }
        column { grow: head }
    }
}
