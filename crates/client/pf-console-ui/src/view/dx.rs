//! The adapter: the one file that names Dioxus. It runs a component in a virtual DOM and
//! applies what changed to a [`Tree`].
//!
//! A frame renders what is marked dirty and draws the tree. There is no executor: a component
//! must not `spawn` or await, as nothing polls it.
//!
//! An event finds its listener by the node's [`Tree::name`], which is the node's id in the
//! virtual DOM. A listener only calls [`send`]; the message waits in the host's queue until the
//! screen's own code takes it.
//!
//! The virtual DOM catches a panic of a component, in every build that unwinds. [`Host::show`]
//! raises it again, so that a component fails as any other code of a screen does.
//!
//! The virtual DOM hands out the ids and takes them back. It names only the topmost node it
//! removes and reuses the ids of what was under it, so an entry of [`Applied::nodes`] is good
//! only for as long as the virtual DOM still uses that id.

use crate::render::{
    Absent, Attr, Enter, Event as Did, FadesAs, Field, Fire, Follow, Group, Input, Kind, Lends,
    Most, Mounted, Moves, Numbers, Page, Painted, Pin, Recoil, ScopeKey, Span, Tight, To, Touched,
    Tree,
};
use crate::theme::{Fonts, Frame, Tone, Type};
use dioxus_core::{
    provide_context, use_hook, Attribute, AttributeValue, Element, ElementId, ErrorContext, Event,
    IntoAttributeValue, ListenerCallback, ScopeId, Template, TemplateAttribute, TemplateNode,
    VNode, VirtualDom, WriteMutations,
};
use skia_safe::{Canvas, IRect, Rect};
use std::any::Any;
use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;
use taffy::NodeId;

/// How often a frame lets what came of it change it, before it is painted. A window asks in the first
/// round, one in an item of it in the second, and the third is slack: a component that asks for
/// something else each time must not hold the frame.
pub(super) const SETTLES: usize = 3;

/// The messages sent and not yet taken, oldest first.
type Queue = Rc<RefCell<Vec<Box<dyn Any>>>>;

/// Where a component's messages go: into the queue, past each [`use_messages`] around it.
#[derive(Clone)]
struct Post(Rc<dyn Fn(Box<dyn Any>)>);

/// Sends `msg` to the screen this component is part of. Its `step` gets it once the input that
/// raised it is dealt with.
pub(crate) fn send<M: 'static>(msg: M) {
    let post: Post = dioxus_core::consume_context();
    (post.0)(Box::new(msg));
}

/// Has a screen show the component of another state that it holds: the messages `M` of that state,
/// which the components under this one send, reach the screen as `wrap` makes them its own. Every
/// other message passes.
pub(crate) fn use_messages<M: 'static, N: 'static>(wrap: fn(M) -> N) {
    use_hook(|| {
        let around: Post = dioxus_core::consume_context();
        provide_context(Post(Rc::new(move |msg| {
            (around.0)(match msg.downcast::<M>() {
                Ok(msg) => Box::new(wrap(*msg)),
                Err(other) => other,
            });
        })))
    });
}

/// The one tree of a console, which its shell and each of its screens draw in.
pub(crate) type SharedTree = Rc<RefCell<Tree>>;

/// One component and the tree it is drawn in: one of its own, or a scope of a console's. `P` is the
/// component's props.
pub(crate) struct Host<P> {
    component: fn(P) -> Element,
    dom: VirtualDom,
    /// What the component is rendered from; `None` until it is first shown.
    props: Rc<RefCell<Option<P>>>,
    to: Applied,
    queue: Queue,
    /// Holds the error of a component that failed.
    failed: ErrorContext,
    /// The language the components last ran in: they read messages.
    language: &'static str,
}

impl<P: Clone + PartialEq + 'static> Host<P> {
    /// In a tree of its own.
    pub(crate) fn new(component: fn(P) -> Element) -> Host<P> {
        let tree = SharedTree::default();
        let scope = tree.borrow().entered();
        Host::drawn_in(component, Applied::new(tree, scope))
    }

    /// From here on the component is drawn in a scope of `tree`. It starts anew there, so whoever has
    /// a tree for it gives it that before its first input and its first frame.
    pub(crate) fn join(&mut self, tree: &SharedTree) {
        if !Rc::ptr_eq(&self.to.tree, tree) {
            let scope = tree.borrow_mut().add_scope();
            *self = Host::drawn_in(self.component, Applied::new(tree.clone(), scope));
        }
    }

    /// What a [`Kind::Mount`] shows it by.
    pub(crate) fn scope(&self) -> ScopeKey {
        self.to.scope
    }

    fn drawn_in(component: fn(P) -> Element, to: Applied) -> Host<P> {
        let props: Rc<RefCell<Option<P>>> = Rc::default();
        let shown = props.clone();
        let failed = ErrorContext::new(None);
        let nearest = failed.clone();
        let root = move |(): ()| {
            // Nearer than the virtual DOM's own, which would draw the error as an element.
            use_hook(|| provide_context(nearest.clone()));
            match shown.borrow().clone() {
                Some(props) => component(props),
                None => VNode::empty(),
            }
        };
        let dom = VirtualDom::new_with_props(root, ());
        let queue = Queue::default();
        let sent = queue.clone();
        dom.provide_root_context(Post(Rc::new(move |msg| sent.borrow_mut().push(msg))));
        Host {
            component,
            dom,
            props,
            to,
            queue,
            failed,
            language: pf_l10n::language(),
        }
    }

    /// Brings the tree up to `props`. Components run only where something they read changed.
    pub(crate) fn show(&mut self, props: P) {
        let language = pf_l10n::language();
        let first = self.props.borrow().is_none();
        if self.props.borrow().as_ref() != Some(&props) {
            *self.props.borrow_mut() = Some(props);
            self.dom.mark_dirty(ScopeId::APP);
        }
        if std::mem::replace(&mut self.language, language) != language {
            self.dom.mark_all_dirty();
        }
        if first {
            self.dom.rebuild(&mut self.to);
            self.raise();
        } else {
            self.run();
        }
    }

    /// What the component was last rendered from.
    pub(crate) fn shown(&self) -> Ref<'_, Option<P>> {
        self.props.borrow()
    }

    /// Runs the components in which something they read has changed since they last ran.
    fn run(&mut self) {
        self.dom.render_immediate(&mut self.to);
        self.raise();
    }

    /// Panics when a component did, or answered with an error.
    fn raise(&self) {
        if let Some(e) = self.failed.error() {
            panic!("a component did not render: {e}");
        }
    }

    /// Hands the tree an input through `act` and answers with what the tree did and the
    /// messages that came of it. A message of another type than `M` is another screen's
    /// component used here, and is dropped.
    ///
    /// A handler took an event when it sent a message, or when it prevented the default: that is what
    /// the tree does on its own, so then nothing comes of the event at all.
    pub(super) fn input<T, M: 'static>(
        &mut self,
        act: impl FnOnce(&mut Tree, Fire) -> T,
    ) -> (T, Vec<M>) {
        let (runtime, queue) = (self.dom.runtime(), &self.queue);
        let did = act(&mut self.to.tree(), &mut |name, ev| {
            let before = queue.borrow().len();
            let event = ev.name();
            let data: Rc<dyn Any> = match ev {
                Did::Move(dir) => Rc::new(dir),
                Did::Jump(by) | Did::Page(by) | Did::Wheel(by) => Rc::new(by),
                Did::Range(span) => Rc::new(span),
                Did::Room(size) => Rc::new(size),
                Did::Shows(high) => Rc::new(high),
                Did::Scrolled(past) => Rc::new(past),
                Did::Sector(at) => Rc::new(at),
                Did::Key(key) => Rc::new(key),
                Did::Pointer(at) => Rc::new(at),
                Did::Text(words) => Rc::new(words),
                Did::Preedit(words) => Rc::new(words),
                Did::Activate
                | Did::Press
                | Did::Focus
                | Did::Blur
                | Did::Rest
                | Did::Secondary
                | Did::Tertiary
                | Did::Menu
                | Did::View
                | Did::Back => Rc::new(()),
            };
            // The tree has chosen the node; the virtual DOM asks no other.
            let did = Event::new(data, false);
            runtime.handle_event(event, did.clone(), ElementId(name));
            queue.borrow().len() > before || !did.default_action_enabled()
        });
        let sent = queue.take().into_iter().filter_map(|m| {
            let m = m.downcast::<M>().ok();
            debug_assert!(m.is_some(), "a message of another screen");
            m.map(|m| *m)
        });
        (did, sent.collect())
    }

    /// Draws the view that `of` finds in `owner`, a screen, in `rect`, `dt` seconds after its last
    /// frame: [`Self::lay`], then the tree, then [`Self::rested`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn frame<O, M: 'static>(
        owner: &mut O,
        of: impl Fn(&mut O) -> &mut Host<P>,
        props: P,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        dt: f64,
        mut step: impl FnMut(&mut O, M) -> P,
    ) {
        Host::lay(owner, &of, props, ui, fonts, rect, k, dt, &mut step);
        of(owner).tree().paint(canvas, ui, fonts, k, dt);
        for msg in of(owner).rested(ui) {
            step(owner, msg);
        }
    }

    /// The first part of a frame, up to where the tree is painted. A frame has messages of its own:
    /// focus landed, or a window needs other items. `step` takes each one and answers with what the
    /// view shows then, and that is in this frame too: the view settles before it is painted.
    ///
    /// It settles once nothing changes the tree, or after [`SETTLES`] rounds. A message that comes
    /// later, as of something at rest, waits for the next frame to show ([`Self::rested`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lay<O, M: 'static>(
        owner: &mut O,
        of: impl Fn(&mut O) -> &mut Host<P>,
        props: P,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        dt: f64,
        mut step: impl FnMut(&mut O, M) -> P,
    ) {
        of(owner).show(props);
        for round in 0..=SETTLES {
            // The time goes by once.
            let dt = if round == 0 { dt } else { 0.0 };
            let host = of(owner);
            let aim = |tree: &mut Tree, fire: Fire| tree.aim(ui, fonts, rect, k, dt, fire);
            let sent = host.input::<_, M>(aim).1;
            if round == SETTLES {
                let mut late = host.queue.borrow_mut();
                sent.into_iter().for_each(|msg| late.push(Box::new(msg)));
                break;
            }
            let edits = host.tree().edits();
            let mut next = None;
            for msg in sent {
                next = Some(step(owner, msg));
            }
            let host = of(owner);
            match next {
                Some(props) => host.show(props),
                None => host.run(),
            }
            if host.tree().edits() == edits {
                break;
            }
        }
        of(owner).tree().advance(k, dt);
    }

    /// The last part of a frame, once the tree is painted: the messages that came too late to show in
    /// it.
    pub(crate) fn rested<M: 'static>(&mut self, ui: &Frame) -> Vec<M> {
        self.input(|tree, fire| tree.rested(ui, fire)).1
    }

    /// The tree in the scope of the component, for what no component hears of: a press that dips, and
    /// where a node stands.
    pub(crate) fn tree(&mut self) -> RefMut<'_, Tree> {
        self.to.tree()
    }

    /// The tree as the last frame left it.
    pub(crate) fn peek(&self) -> Ref<'_, Tree> {
        drop(self.to.tree());
        self.to.tree.borrow()
    }

    /// [`Tree::painted`]
    pub(crate) fn painted(&self) -> Ref<'_, [IRect]> {
        Ref::map(self.peek(), Tree::painted)
    }

    /// [`Tree::trays`]
    pub(crate) fn trays(&self) -> (f32, f32) {
        self.peek().trays()
    }

    /// Whether another frame would differ from the last though nobody acts ([`Tree::restless`]).
    pub(crate) fn restless(&self) -> bool {
        self.peek().restless()
    }

    /// Whether a sheet or a menu is up ([`Tree::has_modal`]).
    pub(super) fn has_modal(&self) -> bool {
        self.to.tree().has_modal()
    }

    /// What `read` makes of the text field that is open.
    pub(super) fn field<T>(&self, read: impl FnOnce(Field) -> T) -> Option<T> {
        self.peek().field().map(read)
    }

    /// What a screen reader says for what has focus.
    pub(crate) fn spoken(&self) -> Option<String> {
        self.peek().spoken().map(str::to_owned)
    }

    /// Where the `i`th focus target was drawn last frame.
    #[cfg(test)]
    pub(crate) fn row_rect(&self, i: usize) -> Option<Rect> {
        self.peek().target_rect(i)
    }
}

/// Applies the virtual DOM's edits to a tree. It is a stack machine: new nodes are pushed, and
/// an edit places the topmost few.
struct Applied {
    tree: SharedTree,
    /// The part of the tree that the component is drawn in.
    scope: ScopeKey,
    /// By the virtual DOM's id for them.
    nodes: Vec<Option<NodeId>>,
    stack: Vec<NodeId>,
}

impl Drop for Applied {
    /// What stays of a tree that others hold too stands without this.
    fn drop(&mut self) {
        if Rc::strong_count(&self.tree) > 1 {
            self.tree.borrow_mut().drop_scope(self.scope);
        }
    }
}

impl Applied {
    /// Id 0 is the root of the scope, where the virtual DOM mounts.
    fn new(tree: SharedTree, scope: ScopeKey) -> Applied {
        let root = tree.borrow_mut().enter(scope).root();
        Applied {
            tree,
            scope,
            nodes: vec![Some(root)],
            stack: Vec::new(),
        }
    }

    /// The tree, in the scope of the component.
    fn tree(&self) -> RefMut<'_, Tree> {
        let mut tree = self.tree.borrow_mut();
        tree.enter(self.scope);
        tree
    }

    fn node(&self, id: ElementId) -> NodeId {
        self.nodes[id.0].expect("a mounted id")
    }

    fn name(&mut self, node: NodeId, id: ElementId) {
        if self.nodes.len() <= id.0 {
            self.nodes.resize(id.0 + 1, None);
        }
        self.nodes[id.0] = Some(node);
        self.tree().name(node, id.0);
    }

    fn push(&mut self, kind: Kind, id: ElementId) {
        let node = self.tree().create(kind);
        self.name(node, id);
        self.stack.push(node);
    }

    /// The node at `path` under the topmost one.
    fn at(&self, path: &[u8]) -> NodeId {
        let top = *self.stack.last().expect("a node on the stack");
        (path.iter()).fold(top, |node, i| self.tree().child(node, usize::from(*i)))
    }

    /// Takes the topmost `m` nodes, the oldest first.
    fn take(&mut self, m: usize) -> Vec<NodeId> {
        self.stack.split_off(self.stack.len() - m)
    }

    fn replace(&mut self, old: NodeId, new: Vec<NodeId>) {
        for node in new {
            self.tree().insert(old, node, false);
        }
        self.tree().remove(old);
    }

    /// Makes a template's node with its fixed attributes and all it holds.
    fn build(&mut self, from: &TemplateNode) -> NodeId {
        let (tag, attrs, children) = match from {
            TemplateNode::Text { text } => return self.tree().create(words(text)),
            TemplateNode::Dynamic { .. } => return self.tree().create(Kind::Gap),
            TemplateNode::Element {
                tag,
                attrs,
                children,
                ..
            } => (*tag, *attrs, *children),
        };
        let node = self.tree().create(element(tag));
        for a in attrs {
            if let TemplateAttribute::Static { name, value, .. } = a {
                let value = AttributeValue::Text((*value).to_owned());
                self.tree().set(node, attribute(name, &value));
            }
        }
        for child in children {
            let child = self.build(child);
            self.tree().append(node, child);
        }
        node
    }
}

impl WriteMutations for Applied {
    fn append_children(&mut self, id: ElementId, m: usize) {
        let parent = self.node(id);
        for node in self.take(m) {
            self.tree().append(parent, node);
        }
    }

    fn assign_node_id(&mut self, path: &'static [u8], id: ElementId) {
        self.name(self.at(path), id);
    }

    fn create_placeholder(&mut self, id: ElementId) {
        self.push(Kind::Gap, id);
    }

    fn create_text_node(&mut self, value: &str, id: ElementId) {
        self.push(words(value), id);
    }

    fn load_template(&mut self, template: Template, index: usize, id: ElementId) {
        let node = self.build(&template.roots[index]);
        self.name(node, id);
        self.stack.push(node);
    }

    fn replace_node_with(&mut self, id: ElementId, m: usize) {
        let new = self.take(m);
        self.replace(self.node(id), new);
    }

    /// `path` leads from the node under the new ones.
    fn replace_placeholder_with_nodes(&mut self, path: &'static [u8], m: usize) {
        let new = self.take(m);
        self.replace(self.at(path), new);
    }

    fn insert_nodes_after(&mut self, id: ElementId, m: usize) {
        let mut at = self.node(id);
        for node in self.take(m) {
            self.tree().insert(at, node, true);
            at = node;
        }
    }

    fn insert_nodes_before(&mut self, id: ElementId, m: usize) {
        let at = self.node(id);
        for node in self.take(m) {
            self.tree().insert(at, node, false);
        }
    }

    fn set_attribute(
        &mut self,
        name: &'static str,
        _: Option<&'static str>,
        value: &AttributeValue,
        id: ElementId,
    ) {
        self.tree().set(self.node(id), attribute(name, value));
    }

    fn set_node_text(&mut self, value: &str, id: ElementId) {
        self.tree().set_text(self.node(id), value);
    }

    fn create_event_listener(&mut self, name: &'static str, id: ElementId) {
        self.tree().listen(self.node(id), name, true);
    }

    fn remove_event_listener(&mut self, name: &'static str, id: ElementId) {
        self.tree().listen(self.node(id), name, false);
    }

    fn remove_node(&mut self, id: ElementId) {
        self.tree().remove(self.node(id));
    }

    fn push_root(&mut self, id: ElementId) {
        self.stack.push(self.node(id));
    }
}

/// Words in the style a text starts with; the tree gives them their text's.
fn words(text: &str) -> Kind {
    Kind::Str(text.to_owned(), Type::BODY, Tone::TEXT)
}

/// The node an element of [`dioxus_elements`] stands for.
fn element(tag: &str) -> Kind {
    match tag {
        "column" => Kind::Column,
        "row" => Kind::Row,
        "scroll" => Kind::Scroll(Default::default()),
        "window" => Kind::Window(Default::default()),
        "paint" => Kind::Paint(None),
        "text" => Kind::Text(Type::BODY, Tone::TEXT),
        "mount" => Kind::Mount(None),
        _ => unreachable!("an element without a node: {tag}"),
    }
}

/// What an attribute of [`dioxus_elements`] sets. Without a value it puts the default back.
///
/// `rsx!` checks an attribute's name and not its type, so a value of the wrong type is found
/// here, when it is first set.
fn attribute(name: &str, value: &AttributeValue) -> Attr {
    fn typed<T>(name: &str, value: &AttributeValue, found: Option<T>) -> Option<T> {
        let none = matches!(value, AttributeValue::None);
        debug_assert!(found.is_some() || none, "{name} is no {value:?}");
        found
    }
    let length = || {
        let v = match value {
            AttributeValue::Float(v) => Some(*v as f32),
            AttributeValue::Int(v) => Some(*v as f32),
            _ => None,
        };
        typed(name, value, v)
    };
    let whole = || {
        let v = match value {
            AttributeValue::Int(v) => usize::try_from(*v).ok(),
            _ => None,
        };
        typed(name, value, v)
    };
    let on = || {
        let v = match value {
            AttributeValue::Bool(on) => Some(*on),
            _ => None,
        };
        typed(name, value, v).unwrap_or(false)
    };
    let words = || {
        let v = match value {
            AttributeValue::Text(v) => Some(v.clone()),
            _ => None,
        };
        typed(name, value, v)
    };
    fn own<T: Clone + 'static>(name: &str, value: &AttributeValue) -> Option<T> {
        let v = match value {
            AttributeValue::Any(v) => v.as_any().downcast_ref::<T>().cloned(),
            _ => None,
        };
        typed(name, value, v)
    }
    match name {
        "width" => Attr::Width(length()),
        "max_width" => Attr::MaxWidth(length()),
        "max_share" => Attr::MaxShare(length()),
        "most" => Attr::Most(own(name, value)),
        "height" => Attr::Height(length()),
        "max_high" => Attr::MaxHigh(length()),
        "fill" => Attr::Fill(on()),
        "grow" => Attr::Grow(on()),
        "least" => Attr::Least(length()),
        "gap" => Attr::Gap(length()),
        "wraps" => Attr::Wraps(on()),
        "padding" => Attr::Padding(length()),
        "center" => Attr::Center(on()),
        "edge" => Attr::Edge(on()),
        "focusable" => Attr::Focusable(length()),
        "autofocus" => Attr::Autofocus(on()),
        "current" => Attr::Current(on()),
        "group" => Attr::Group(own(name, value)),
        "input" => Attr::Input(own(name, value)),
        "label" => Attr::Label(words()),
        "yields" => Attr::Yields(on()),
        "cut" => Attr::Cut(length().map(f64::from)),
        "dark" => Attr::Dark(on()),
        "ground" => Attr::Ground(on()),
        "aims" => Attr::Aims(on()),
        "bare" => Attr::Bare(on()),
        "outset" => Attr::Outset(length()),
        "flush" => Attr::Flush(on()),
        "outlined" => Attr::Outlined(on()),
        "hides_focus" => Attr::HidesFocus(on()),
        "modal" => Attr::Modal(on()),
        "line" => Attr::Line(on()),
        "wheel" => Attr::Wheel(length()),
        "id" => Attr::Id(words()),
        "painter" => Attr::Painter(own::<Painted>(name, value)),
        "value" => Attr::Value(words()),
        "style" => Attr::Style(own(name, value).unwrap_or(Type::BODY)),
        "tone" => Attr::Tone(own(name, value).unwrap_or(Tone::TEXT)),
        "shift_x" => Attr::Send(Moves::X, own(name, value)),
        "shift_y" => Attr::Send(Moves::Y, own(name, value)),
        "scale" => Attr::Send(Moves::Scale, own(name, value)),
        "opacity" => Attr::Send(Moves::Opacity, own(name, value)),
        "enter" => Attr::Enter(own(name, value)),
        "exit" => Attr::Exit(own(name, value)),
        "glides" => Attr::Glides(on()),
        "moves_children" => Attr::MovesChildren(on()),
        "shown" => Attr::Shown(matches!(value, AttributeValue::None) || on()),
        "held" => Attr::Held(length().map(f64::from)),
        "lifts" => Attr::Lifts(words()),
        "recoil" => Attr::Recoil(own(name, value)),
        "carousel" => Attr::Carousel(on()),
        "sideways" => Attr::Sideways(on()),
        "follow" => Attr::Follow(own(name, value)),
        "tight" => Attr::Tight(own(name, value)),
        "page" => Attr::Page(own(name, value)),
        "beyond" => Attr::Beyond(length()),
        "whole" => Attr::Whole(length()),
        "hangs" => Attr::Hangs(on()),
        "still" => Attr::Still(on()),
        "lines" => Attr::Lines(length()),
        "led" => Attr::Led(on()),
        "bleed" => Attr::Bleed(length()),
        "under" => Attr::Under(length()),
        "soft" => Attr::Soft(length()),
        "over" => Attr::Over(on()),
        "count" => Attr::Count(whole().unwrap_or(0)),
        "extent" => Attr::Extent(length()),
        "at" => Attr::At(whole()),
        "pin" => Attr::Pin(own(name, value)),
        "clear" => Attr::Clear(length()),
        "scope" => Attr::Scope(own(name, value)),
        "fades_as" => Attr::FadesAs(own(name, value)),
        "fades_whole" => Attr::FadesWhole(on()),
        "crossfades" => Attr::Crossfades(on()),
        "flies_as" => Attr::FliesAs(words()),
        "lands_with" => Attr::LandsWith(words()),
        "keeps_clear" => Attr::KeepsClear(on()),
        "lends" => Attr::Lends(own(name, value)),
        "number" => Attr::Send(Moves::Number, own(name, value)),
        "numbers" => Attr::Numbers(own(name, value)),
        _ => unreachable!("an attribute without a meaning: {name}"),
    }
}

macro_rules! values {
    ($($own:ty)*) => {
        $(impl IntoAttributeValue for $own {
            fn into_value(self) -> AttributeValue {
                AttributeValue::any_value(self)
            }
        })*
    };
}

values! { Painted Type Tone To Numbers Enter Absent Recoil Follow Tight Page Pin Most Group Input Mounted FadesAs Lends }

/// The elements `rsx!` may name, each with the attributes it takes, and their events. `rsx!`
/// looks for a module of this name where it is used. [`Attr`] says what each attribute does.
#[allow(dead_code, non_camel_case_types, non_upper_case_globals)]
pub(crate) mod dioxus_elements {
    use super::{Attribute, AttributeValue, Event, ListenerCallback, Span, Touched};
    use crate::input::Key;
    use pf_client_core::menu_nav::MenuDir;
    use punktfunk_core::quic::v2::msg::Zeroizing;

    /// Name, namespace, and whether to write it again when it has not changed.
    type Name = (&'static str, Option<&'static str>, bool);

    macro_rules! elements {
        ($($element:ident { $($attr:ident)* })*) => {
            pub(crate) mod elements {
                $(pub(crate) mod $element {
                    pub(crate) const TAG_NAME: &str = stringify!($element);
                    pub(crate) const NAME_SPACE: Option<&str> = None;
                    $(pub(crate) const $attr: super::super::Name = (stringify!($attr), None, false);)*
                })*

                /// `rsx!` names an element here so that an editor can complete it.
                pub(crate) mod completions {
                    pub(crate) enum CompleteWithBraces { $($element),* }
                }
            }
        };
    }

    elements! {
        column {
            width max_width max_share most height fill grow least yields gap padding center edge cut dark ground focusable
            outset flush outlined autofocus aims group line wheel modal label id pin clear whole over
            shift_x shift_y scale opacity enter exit shown held recoil glides moves_children fades_as fades_whole
        }
        row {
            width max_width height max_high fill grow least gap wraps padding center edge focusable
            outset flush outlined autofocus aims group line input label id at whole
            shift_x shift_y scale opacity number enter exit shown recoil glides carousel moves_children
        }
        window { count extent gap moves_children }
        scroll {
            width height grow least gap center edge sideways follow page beyond tight hangs still lines led bleed under
            soft hides_focus keeps_clear id shift_x shift_y scale opacity enter exit shown recoil carousel moves_children
        }
        paint {
            painter value width max_width most height fill grow least focusable bare outset flush outlined autofocus
            current aims input label id at pin cut flies_as lands_with lends
            shift_x shift_y scale opacity number numbers enter exit shown lifts glides crossfades
        }
        mount { scope grow }
        text { style tone width max_width grow yields shift_x shift_y scale opacity exit shown }
    }

    pub(crate) use elements::*;

    macro_rules! events {
        ($($event:ident: $data:ty)*) => {
            pub(crate) mod events {
                use super::*;

                $(pub(crate) fn $event(f: impl FnMut(Event<$data>) + 'static) -> Attribute {
                    let listener = AttributeValue::Listener(ListenerCallback::new(f).erase());
                    Attribute::new(stringify!($event), listener, None, false)
                }

                pub(crate) mod $event {
                    use super::*;

                    pub(crate) fn call_with_explicit_closure(
                        f: impl FnMut(Event<$data>) + 'static,
                    ) -> Attribute {
                        super::$event(f)
                    }
                })*
            }
        };
    }

    events! {
        onactivate: ()
        onpress: ()
        onmove: MenuDir
        onjump: isize
        onwheel: isize
        onfocus: ()
        onblur: ()
        onrest: ()
        onrange: Span
        onroom: (f64, f64)
        onshows: f64
        onscrolled: f64
        onsecondary: ()
        ontertiary: ()
        onmenu: ()
        onview: ()
        onpage: isize
        onback: ()
        onsector: Option<u8>
        onkey: Key
        ontext: Zeroizing<String>
        onpreedit: String
        onpointer: Touched
    }
}

/// What [`super::prelude`] hands on.
#[allow(unused_imports)] // A component takes what it needs.
pub(super) mod exports {
    pub(crate) use super::{dioxus_elements, send, use_messages};
    pub(crate) use crate::render::{
        Absent, Align, Axis, Enter, FadesAs, Follow, Group, Input, Most, Mounted, Numbers, Page,
        Pin, Recoil, Span, Speed, Tight, To, Touched,
    };
    pub(crate) use dioxus_core::{use_hook, Element, Event, EventHandler};
    pub(crate) use dioxus_core_macro::{component, rsx, Props};
    pub(crate) use dioxus_hooks::{use_memo, use_signal};
    pub(crate) use dioxus_signals::{Memo, ReadableExt, Signal, WritableExt};
    pub(crate) use punktfunk_core::quic::v2::msg::Zeroizing;
}
