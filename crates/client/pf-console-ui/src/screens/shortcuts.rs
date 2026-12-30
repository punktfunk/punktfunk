//! Settings → Input → Shortcuts: what a press does while a stream runs. One row per binding
//! of [`pf_client_core::shortcuts`], under the device it is pressed on, and an Add row for
//! each device; touch and remote rows are listed, fixed. A binding opens
//! [`ShortcutRowScreen`]: its action (one of the dial's), its buttons or keys, press or hold,
//! remove. [`view`] is what both look like.
//!
//! Writes go through a [`Scope`]: the device's settings, or a preset's. The page reads the
//! blob each frame, so a save on the row screen shows when it pops.
//!
//! A pad is recorded from the input test's feed ([`crate::model::ConsoleCmd::PadTest`]): the
//! chord is what was held when the first button lifted. Only shells that feed it record
//! ([`super::players::can_test`]); elsewhere a grid of buttons stands in. The console's key
//! events carry no letters or modifiers, so a key is always chosen on the key grid.

use super::preset::Scope;
use super::ring_editor::{ring_config, ring_platform};
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::model::PadTestState;
use crate::platform::Platform;
use crate::screens::{Ctx, Focus, Outbox, Screen, ScreenState};
use crate::view::Hosted;
use crate::widgets::RowSpec;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::overlay_actions::{
    catalogue, key_legend, CatalogueEntry, CatalogueGroup, GroupId, OverlayConfig, SlotId,
};
use pf_client_core::shortcuts::{
    button_bit, defaults, resolve, Action, Binding, Client, Conflict, Device, Kind, Press,
    Shortcuts, Trigger, MODIFIERS,
};
use pf_client_core::trust::Settings;
use pf_l10n::{client as c, common, console as con};
use std::collections::BTreeSet;
use std::sync::Mutex;

mod view;

/// This build's bindings family.
pub(crate) fn client(platform: Platform) -> Client {
    platform.facts().client
}

/// The desktop session shares this process, so its gamescope is ours to see. No other
/// client's defaults depend on Game Mode.
fn game_mode(platform: Platform) -> bool {
    platform == Platform::Desktop && pf_client_core::gamescope::under_gamescope()
}

/// The bindings `s` streams with: its blob, or this client's defaults.
pub(crate) fn bindings(s: &Settings, client: Client, platform: Platform) -> Shortcuts {
    resolve(&s.shortcuts, client, game_mode(platform), &s.guide_gesture)
}

/// What a shortcut can do: the dial's catalogue with `s`'s key combinations, Quick actions
/// itself first under Input, and no empty slot.
fn actions(s: &Settings, platform: Platform) -> Vec<CatalogueGroup> {
    let cfg = ring_config(&s.overlay_actions, platform);
    let mut groups = catalogue(&cfg, ring_platform(platform));
    groups.retain(|g| g.id != GroupId::Empty);
    if let Some(input) = groups.iter_mut().find(|g| g.id == GroupId::Input) {
        let open = CatalogueEntry {
            id: Action::Ring.id(),
            label: c::ring_open_ring().into(),
            note: String::new(),
        };
        input.entries.insert(0, open);
    }
    groups
}

/// An action's name; `None` where this device has no such action.
fn action_label(groups: &[CatalogueGroup], action: &Action) -> Option<String> {
    let id = action.id();
    (groups.iter().flat_map(|g| &g.entries))
        .find(|e| e.id == id)
        .map(|e| e.label.clone())
}

/// [`RowSpec::header`] and [`Press`] hold `&'static str`: a heading or chord is kept for the
/// process, one string per distinct text.
fn keep(s: &str) -> &'static str {
    static KEPT: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = kept.get(s) {
        return k;
    }
    let k: &'static str = Box::leak(s.to_owned().into_boxed_str());
    kept.insert(k);
    k
}

/// Whether `client` lists keys at all, so its Add row for keys stays when none is bound.
fn has_keyboard(client: Client, touchscreen: bool) -> bool {
    (defaults(client, false, "auto")
        .rows(client, touchscreen)
        .iter())
    .any(|g| g.kind == Kind::Keyboard)
}

/// An action this device can't run: an id from a newer client, or a key combination that
/// is gone from the dial.
fn missing(action: &Action, cfg: &OverlayConfig) -> bool {
    match action {
        Action::Unknown(_) => true,
        Action::Slot(SlotId::Shortcut(id)) => !cfg.shortcuts.iter().any(|s| &s.id == id),
        Action::Slot(_) | Action::Ring => false,
    }
}

/// A binding's row: `label` is its item's text, the chord on the right.
fn binding_row(b: &Binding, label: String, cfg: &OverlayConfig, names: Client) -> RowSpec {
    let mut r = RowSpec::field(label, b.trigger.label(names), "");
    if missing(&b.action, cfg) {
        r.enabled = false;
        r.note = Some(c::shortcuts_not_on_device().into());
    }
    r
}

/// The pad family whose buttons the page names: the frame's, where a pad drives it. A chord
/// here is a pad's even while keys drive, so then the first pad's, else Xbox letters.
fn pad_style(ctx: &Ctx) -> GlyphStyle {
    match ctx.ui.glyphs {
        GlyphStyle::Keyboard | GlyphStyle::Remote => {
            (ctx.pads.first()).map_or(GlyphStyle::Letters, |p| GlyphStyle::from_pref(Some(p.pref)))
        }
        pad => pad,
    }
}

/// Whose names `t`'s chord takes. A pad's buttons take those of the pad family
/// ([`pad_style`]): a DualSense names them by shape and a Switch pad by its own letters, as
/// the PS5 and Switch clients' chords do. Keys, and Xbox letters, keep `client`'s.
fn names_for(t: &Trigger, ctx: &Ctx, client: Client) -> Client {
    match t.device() {
        Device::Pad => pad_names(ctx, client),
        Device::Keyboard => client,
    }
}

/// [`names_for`] a pad's buttons.
fn pad_names(ctx: &Ctx, client: Client) -> Client {
    match pad_style(ctx) {
        GlyphStyle::Shapes => Client::Ps5,
        GlyphStyle::Nintendo | GlyphStyle::GameCube => Client::Switch,
        _ => client,
    }
}

/// The button grid's legend in `names`.
fn grid_legend(names: Client) -> impl Fn(&str) -> String {
    move |n| {
        let buttons = button_bit(n).into_iter().collect();
        Trigger::Pad {
            buttons,
            hold: false,
        }
        .chord(names)
    }
}

// --- the page --------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Binding(usize),
    Fixed,
    Add(Device),
    Reset,
}

pub(crate) struct ShortcutsScreen {
    scope: Scope,
    client: Client,
    /// The row that has focus.
    on: Line,
    /// Reset fires on the second press, with no other row between.
    reset_armed: bool,
}

/// What a player does on the page, by a row's place in it.
pub(crate) enum PageMsg {
    On(usize),
    Choose(usize),
}

impl ShortcutsScreen {
    pub(crate) fn new(ctx: &Ctx, scope: Scope) -> ShortcutsScreen {
        let mut page = ShortcutsScreen {
            scope,
            client: client(ctx.device.platform),
            on: Line::Reset,
            reset_armed: false,
        };
        page.on = page.lines(ctx)[0].0;
        page
    }

    /// Every row: each device's group under its heading, each with its Add, then Reset.
    fn lines(&self, ctx: &Ctx) -> Vec<(Line, RowSpec)> {
        let s = self.scope.settings(ctx);
        let platform = ctx.device.platform;
        let list = bindings(&s, self.client, platform);
        let cfg = ring_config(&s.overlay_actions, platform);
        let touchscreen = !ctx.device.tv;
        // An iPhone's or iPad's keys wait for a keyboard.
        let keys_shown = self.client != Client::Apple || ctx.keyboard;
        let add = |device| (Line::Add(device), RowSpec::action(c::shortcuts_add(), true));
        // A device with nothing bound has no group of its own; its Add keeps a heading.
        let mut keys_owed = keys_shown && has_keyboard(self.client, touchscreen);
        let mut out = Vec::new();
        for g in list.rows_in(&cfg, self.client, touchscreen) {
            if g.kind == Kind::Keyboard && !keys_shown {
                continue;
            }
            if keys_owed && matches!(g.kind, Kind::Touch | Kind::Pad) {
                let (line, row) = add(Device::Keyboard);
                out.push((line, row.with_header(c::controls_group_keyboard())));
            }
            keys_owed &= g.kind == Kind::Remote;
            let mut rows = Vec::new();
            for item in &g.items {
                let Some(i) = item.binding else {
                    let row = RowSpec::field(item.text(), item.keys.to_string(), "");
                    rows.push((Line::Fixed, row.locked(c::shortcuts_fixed())));
                    continue;
                };
                let row = |b: &Binding| {
                    let names = names_for(&b.trigger, ctx, self.client);
                    binding_row(b, item.text().into_owned(), &cfg, names)
                };
                rows.push((Line::Binding(i), row(&list.bindings[i])));
                // An Either row is two bindings; each gets its own row to open.
                if let (Press::Either(..), Some(j)) = (item.keys, list.partner(i)) {
                    rows.push((Line::Binding(j), row(&list.bindings[j])));
                }
            }
            match g.kind {
                Kind::Pad => rows.push(add(Device::Pad)),
                Kind::Keyboard => rows.push(add(Device::Keyboard)),
                Kind::Touch | Kind::Remote => {}
            }
            if let Some((_, first)) = rows.first_mut() {
                first.header = Some(keep(&g.heading()));
            }
            out.extend(rows);
        }
        let reset = if self.reset_armed {
            c::ring_reset_confirm()
        } else {
            c::shortcuts_reset()
        };
        out.push((Line::Reset, RowSpec::action(reset, true)));
        out
    }

    fn choose(&mut self, line: Line, ctx: &mut Ctx, fx: &mut Outbox) -> MenuPulse {
        let armed = std::mem::take(&mut self.reset_armed);
        let row = match line {
            Line::Fixed => return MenuPulse::Boundary,
            Line::Reset if !armed => {
                self.reset_armed = true;
                return MenuPulse::Boundary;
            }
            Line::Reset => {
                self.scope
                    .write("shortcuts", ctx, fx, |s| s.shortcuts.clear());
                return MenuPulse::Confirm;
            }
            Line::Binding(i) => ShortcutRowScreen::edit(ctx, self.scope.clone(), self.client, i),
            Line::Add(device) => {
                ShortcutRowScreen::add(ctx, self.scope.clone(), self.client, device)
            }
        };
        fx.push(Screen::ShortcutRow(Hosted::of(row)));
        MenuPulse::Confirm
    }
}

impl ScreenState for ShortcutsScreen {
    type Msg = PageMsg;

    fn step(&mut self, msg: PageMsg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let (PageMsg::On(i) | PageMsg::Choose(i)) = msg;
        let line = self.lines(ctx).get(i)?.0;
        Some(match msg {
            PageMsg::On(_) => {
                self.on = line;
                self.reset_armed = false;
                MenuPulse::Move
            }
            PageMsg::Choose(_) => self.choose(line, ctx, fx),
        })
    }

    fn title(&self) -> String {
        c::player_shortcuts().into()
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("keyboard")
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        let confirm = match self.on {
            Line::Binding(_) => Some(common::common_edit()),
            Line::Add(_) => Some(common::common_add()),
            Line::Reset => Some(common::common_reset()),
            Line::Fixed => None,
        };
        (confirm.map(|l| Hint::new(HintKey::Confirm, l)).into_iter())
            .chain([Hint::new(HintKey::Back, common::common_back())])
            .collect()
    }
}

// --- one shortcut ----------------------------------------------------------------------------

/// Every pad button by its stored name, laid out by where it sits on a pad.
const PAD_GRID: [&[&str]; 5] = [
    &["a", "b", "x", "y"],
    &["lb", "rb", "ls", "rs"],
    &["up", "down", "left", "right"],
    &["select", "start", "guide", "touchpad"],
    &["misc1", "misc2", "paddle1", "paddle2", "paddle3", "paddle4"],
];

/// A pad chord as it is pressed: what was held when the first button lifted.
#[derive(Default)]
struct Recorder {
    /// Buttons count once every button is up, or once a reading lacks A: an A still held is
    /// the press that opened the recorder.
    armed: bool,
    /// In the order they went down.
    chord: Vec<u32>,
}

impl Recorder {
    /// The chord, once a reading lets go of any of it.
    fn feed(&mut self, held: &[String]) -> Option<Vec<u32>> {
        let now: Vec<u32> = held.iter().filter_map(|n| button_bit(n)).collect();
        if !self.armed {
            let a = button_bit("a");
            self.armed = now.is_empty() || !now.iter().any(|b| Some(*b) == a);
            if !self.armed {
                return None;
            }
        }
        if self.chord.iter().all(|b| now.contains(b)) {
            for b in now {
                if !self.chord.contains(&b) {
                    self.chord.push(b);
                }
            }
            return None;
        }
        Some(std::mem::take(&mut self.chord))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Does,
    Press,
    /// The button grid, where Press records.
    Choose,
    /// [`MODIFIERS`]`[i]`, on a key.
    Modifier(usize),
    FiresOn,
    Remove,
    /// The answers while [`ShortcutRowScreen::replace`] is asked.
    Replace,
    Cancel,
}

impl Field {
    /// What its row is called.
    fn id(self) -> String {
        format!("{self:?}")
    }
}

/// What lies over the rows.
enum Over {
    /// The actions to choose from.
    Actions,
    Keys,
    Buttons,
    Recorder(Recorder),
}

/// A new binding's action until one is picked.
fn no_action() -> Action {
    Action::Unknown(String::new())
}

pub(crate) struct ShortcutRowScreen {
    scope: Scope,
    client: Client,
    /// The binding this screen edits; `None` until a new one is first saved.
    index: Option<usize>,
    draft: Binding,
    /// The action's name, empty until one is picked.
    title: String,
    /// Why the draft is not saved.
    line: Option<String>,
    /// The binding the draft would replace, asked first.
    replace: Option<usize>,
    /// The row that has focus.
    on: Field,
    over: Option<Over>,
}

/// What a player does on the screen. A row goes by its place.
pub(crate) enum RowMsg {
    On(usize),
    Choose(usize),
    /// A step to the left (−1) or right (1).
    Change(usize, i32),
    /// The action with this id is picked.
    Action(String),
    /// A key or a button of the tray is picked, by its stored name.
    Key(&'static str),
    /// Back or a press outside of what lies over the rows, or Back from the question.
    Close,
    /// What the pad holds, by the input test's names.
    Held(Vec<String>),
}

impl ShortcutRowScreen {
    fn new(ctx: &Ctx, scope: Scope, client: Client, index: Option<usize>, draft: Binding) -> Self {
        let mut row = ShortcutRowScreen {
            scope,
            client,
            index,
            draft,
            title: String::new(),
            line: None,
            replace: None,
            on: Field::Does,
            over: None,
        };
        row.title = row.action_name(ctx);
        row
    }

    /// Binding `index` of the scope's list.
    pub(crate) fn edit(ctx: &Ctx, scope: Scope, client: Client, index: usize) -> Self {
        let list = bindings(&scope.settings(ctx), client, ctx.device.platform);
        let draft = list.bindings.get(index).cloned().unwrap_or(Binding {
            trigger: Trigger::Pad {
                buttons: Vec::new(),
                hold: false,
            },
            action: no_action(),
        });
        Self::new(ctx, scope, client, Some(index), draft)
    }

    /// A new binding on `device`: the action first, then its buttons or keys.
    pub(crate) fn add(ctx: &Ctx, scope: Scope, client: Client, device: Device) -> Self {
        let trigger = match device {
            Device::Pad => Trigger::Pad {
                buttons: Vec::new(),
                hold: false,
            },
            Device::Keyboard => Trigger::Key {
                modifiers: Vec::new(),
                key: String::new(),
            },
        };
        let draft = Binding {
            trigger,
            action: no_action(),
        };
        let mut row = Self::new(ctx, scope, client, None, draft);
        row.over = Some(Over::Actions);
        row
    }

    /// Recording: the shell feeds [`Hosted::pad_test`] and keeps the pad out of menu moves.
    pub(crate) fn recording(&self) -> bool {
        matches!(self.over, Some(Over::Recorder(_)))
    }

    #[cfg(test)]
    pub(crate) fn start_recording(&mut self) {
        self.over = Some(Over::Recorder(Recorder::default()));
    }

    /// What a pad held since recording began, once it lets go of any of it.
    fn held(&mut self, held: &[String], ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let Some(Over::Recorder(recorder)) = &mut self.over else {
            return None;
        };
        let buttons = recorder.feed(held)?;
        self.over = None;
        let hold = self.draft.trigger.hold() || buttons.len() == 1;
        self.draft.trigger = Trigger::Pad { buttons, hold };
        self.commit(None, ctx, fx);
        None
    }

    fn can_record(ctx: &Ctx) -> bool {
        super::players::can_test(ctx.device.platform) && !ctx.pads.is_empty()
    }

    fn list_now(&self, ctx: &Ctx) -> Shortcuts {
        bindings(&self.scope.settings(ctx), self.client, ctx.device.platform)
    }

    fn fields(&self, ctx: &Ctx) -> Vec<Field> {
        if self.replace.is_some() {
            return vec![Field::Replace, Field::Cancel];
        }
        let mut f = vec![Field::Does, Field::Press];
        match self.draft.trigger {
            Trigger::Pad { .. } if Self::can_record(ctx) => f.push(Field::Choose),
            Trigger::Pad { .. } => {}
            Trigger::Key { .. } => f.extend((0..MODIFIERS.len()).map(Field::Modifier)),
        }
        f.push(Field::FiresOn);
        if self.index.is_some() {
            f.push(Field::Remove);
        }
        f
    }

    fn spec(&self, field: Field, ctx: &Ctx) -> RowSpec {
        let (press, hold) = (c::shortcuts_fires_press(), c::shortcuts_fires_hold());
        match field {
            Field::Does => {
                let s = self.scope.settings(ctx);
                let cfg = ring_config(&s.overlay_actions, ctx.device.platform);
                let mut r = RowSpec::field(
                    c::shortcuts_does(),
                    self.action_name(ctx),
                    con::console_shortcut_key_choose(),
                );
                if self.draft.action != no_action() && missing(&self.draft.action, &cfg) {
                    r.note = Some(c::shortcuts_not_on_device().into());
                }
                r
            }
            Field::Press => {
                let chord = match &self.draft.trigger {
                    Trigger::Pad { buttons, .. } if buttons.is_empty() => String::new(),
                    Trigger::Key { key, .. } if key.is_empty() => String::new(),
                    t => t.chord(names_for(t, ctx, self.client)),
                };
                let mut r = RowSpec::field(
                    c::shortcuts_press(),
                    chord,
                    con::console_shortcut_key_choose(),
                );
                r.note = self.line.clone();
                r
            }
            Field::Choose => RowSpec::action(pf_l10n::common::common_choose(), true),
            Field::Modifier(i) => {
                let on = matches!(&self.draft.trigger,
                    Trigger::Key { modifiers, .. } if modifiers.iter().any(|m| m == MODIFIERS[i]));
                let value = if on {
                    con::console_shortcut_modifier_on()
                } else {
                    con::console_shortcut_modifier_off()
                };
                RowSpec::choice(key_legend(MODIFIERS[i]), value)
            }
            Field::FiresOn => match &self.draft.trigger {
                // The engine has no keyboard holds.
                Trigger::Key { .. } => RowSpec::field(c::shortcuts_fires_on(), press.into(), ""),
                Trigger::Pad { buttons, .. } if buttons.len() == 1 => {
                    RowSpec::field(c::shortcuts_fires_on(), hold.into(), "")
                        .locked(c::shortcuts_one_button_hold())
                }
                Trigger::Pad { hold: on, .. } => {
                    RowSpec::choice(c::shortcuts_fires_on(), if *on { hold } else { press })
                }
            },
            Field::Remove => RowSpec::action(pf_l10n::common::common_remove(), true),
            Field::Replace => RowSpec::action(c::shortcuts_replace(), true),
            Field::Cancel => RowSpec::action(common::common_cancel(), true),
        }
    }

    /// The action's name, its id where this device has none, empty until one is picked.
    fn action_name(&self, ctx: &Ctx) -> String {
        if self.draft.action == no_action() {
            return String::new();
        }
        let groups = actions(&self.scope.settings(ctx), ctx.device.platform);
        action_label(&groups, &self.draft.action).unwrap_or_else(|| self.draft.action.id())
    }

    /// The buttons or keys of the binding: recorded where the shell can, else chosen.
    fn ask_trigger(&mut self, ctx: &Ctx) {
        self.over = Some(match self.draft.trigger {
            Trigger::Pad { .. } if Self::can_record(ctx) => Over::Recorder(Recorder::default()),
            Trigger::Pad { .. } => Over::Buttons,
            Trigger::Key { .. } => Over::Keys,
        });
    }

    /// Saves the draft when the list takes it. A changed trigger is checked against the
    /// others first; `drop` is a binding the player chose to replace.
    fn commit(&mut self, drop: Option<usize>, ctx: &mut Ctx, fx: &mut Outbox) {
        self.line = None;
        self.replace = None;
        let empty =
            matches!(&self.draft.trigger, Trigger::Pad { buttons, .. } if buttons.is_empty());
        if empty || self.draft.action == no_action() {
            return;
        }
        let mut list = self.list_now(ctx);
        let mut index = self.index.filter(|&i| i < list.bindings.len());
        if let Some(r) = drop.filter(|&r| r < list.bindings.len()) {
            list.bindings.remove(r);
            index = index.and_then(|i| match i.cmp(&r) {
                std::cmp::Ordering::Less => Some(i),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(i - 1),
            });
        }
        let same = index.is_some_and(|i| list.bindings[i].trigger == self.draft.trigger);
        if !same {
            let mut others = list.clone();
            if let Some(i) = index {
                others.bindings.remove(i);
            }
            if let Err(conflict) = others.validate(&self.draft) {
                self.refuse(conflict, &others, index, ctx, fx);
                return;
            }
        }
        match index {
            Some(i) => list.bindings[i] = self.draft.clone(),
            None => list.bindings.push(self.draft.clone()),
        }
        self.index = Some(index.unwrap_or(list.bindings.len() - 1));
        let json = list.to_json();
        self.scope
            .write("shortcuts", ctx, fx, move |s| s.shortcuts = json);
    }

    /// What a conflict leaves on screen. `others` is the list without the draft's own row,
    /// which sits at `index` in the whole list.
    fn refuse(
        &mut self,
        conflict: Conflict,
        others: &Shortcuts,
        index: Option<usize>,
        ctx: &Ctx,
        fx: &mut Outbox,
    ) {
        let label = |t: &Trigger| t.label(names_for(t, ctx, self.client));
        self.line = Some(match conflict {
            Conflict::Identical(j) => {
                self.replace = Some(match index {
                    Some(i) if j >= i => j + 1,
                    _ => j,
                });
                fx.focus = Some(Focus::On(Field::Replace.id()));
                return;
            }
            Conflict::PressSubset(j) => {
                let (mine, theirs) = (&self.draft.trigger, &others.bindings[j].trigger);
                let (first, second) = if mine.ids().len() < theirs.ids().len() {
                    (mine, theirs)
                } else {
                    (theirs, mine)
                };
                c::shortcuts_subset(label(first), label(second))
            }
            Conflict::SinglePress => c::shortcuts_one_button_hold().into(),
            Conflict::NoModifier => c::shortcuts_needs_modifier().into(),
            Conflict::NoKey => c::ring_shortcut_pick_key_first().into(),
        });
    }

    fn remove(&mut self, ctx: &mut Ctx, fx: &mut Outbox) {
        let mut list = self.list_now(ctx);
        if let Some(i) = self.index.filter(|&i| i < list.bindings.len()) {
            list.bindings.remove(i);
            let json = list.to_json();
            self.scope
                .write("shortcuts", ctx, fx, move |s| s.shortcuts = json);
        }
        fx.pop();
    }

    /// The question for [`Self::replace`]: what the other binding's trigger already does.
    fn question(&self, ctx: &Ctx) -> Option<String> {
        let r = self.replace?;
        let s = self.scope.settings(ctx);
        let other = self.list_now(ctx).bindings.get(r)?.action.clone();
        let groups = actions(&s, ctx.device.platform);
        let action = action_label(&groups, &other).unwrap_or_else(|| other.id());
        let t = &self.draft.trigger;
        let keys = t.label(names_for(t, ctx, self.client));
        Some(c::shortcuts_identical_replace(keys, action))
    }

    /// The modifier's new state. `None` where it stays.
    fn toggle_modifier(&mut self, i: usize, on: Option<bool>) -> Option<bool> {
        let Trigger::Key { modifiers, .. } = &mut self.draft.trigger else {
            return None;
        };
        let was = modifiers.iter().any(|m| m == MODIFIERS[i]);
        let want = on.unwrap_or(!was);
        if want == was {
            return None;
        }
        let mut set: Vec<&str> = modifiers.iter().map(String::as_str).collect();
        if want {
            set.push(MODIFIERS[i]);
        } else {
            set.retain(|m| *m != MODIFIERS[i]);
        }
        *modifiers = (MODIFIERS.iter())
            .filter(|m| set.contains(m))
            .map(|m| m.to_string())
            .collect();
        Some(want)
    }

    /// Press or Hold, the first and the last of two choices. `None` where it stays: one button is
    /// always a hold, and a key always a press.
    fn set_hold(&mut self, hold: Option<bool>) -> Option<bool> {
        let Trigger::Pad { buttons, hold: was } = &mut self.draft.trigger else {
            return None;
        };
        let want = hold.unwrap_or(!*was);
        if buttons.len() == 1 || want == *was {
            return None;
        }
        *was = want;
        Some(want)
    }

    /// OK on `field`. What it opens has a pulse of its own.
    fn choose(&mut self, field: Field, ctx: &mut Ctx, fx: &mut Outbox) -> MenuPulse {
        match field {
            Field::Does => self.over = Some(Over::Actions),
            Field::Press => self.ask_trigger(ctx),
            Field::Choose => self.over = Some(Over::Buttons),
            Field::Modifier(_) | Field::FiresOn => return self.turn(field, None, ctx, fx),
            Field::Remove => self.remove(ctx, fx),
            Field::Replace => {
                self.commit(self.replace, ctx, fx);
                if self.replace.is_none() {
                    fx.focus = Some(Focus::On(Field::Press.id()));
                }
            }
            Field::Cancel => self.revert(ctx, fx),
        }
        self.went_on()
    }

    /// The pulse of a pick: another thing to pick from came up, or it was the last.
    fn went_on(&self) -> MenuPulse {
        match self.over {
            Some(_) => MenuPulse::Open,
            None => MenuPulse::Confirm,
        }
    }

    /// Leaves the question on the trigger the list holds for this row, at Press.
    fn revert(&mut self, ctx: &Ctx, fx: &mut Outbox) {
        self.replace = None;
        fx.focus = Some(Focus::On(Field::Press.id()));
        let saved = self
            .index
            .and_then(|i| self.list_now(ctx).bindings.get(i).cloned());
        if let Some(b) = saved {
            self.draft.trigger = b.trigger;
        }
    }

    /// Turns `field` to `on`, or over, and saves the draft. The pulse says where it now stands.
    fn turn(
        &mut self,
        field: Field,
        on: Option<bool>,
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> MenuPulse {
        let pulse = match field {
            Field::Modifier(i) => self.toggle_modifier(i, on).map(MenuPulse::Toggle),
            Field::FiresOn => {
                (self.set_hold(on)).map(|hold| MenuPulse::Adjust(100 * u8::from(hold)))
            }
            _ => None,
        };
        let Some(pulse) = pulse else {
            return MenuPulse::Boundary;
        };
        self.commit(None, ctx, fx);
        pulse
    }

    /// The first pick of a new binding goes on to its buttons or keys.
    fn pick_action(&mut self, id: &str, ctx: &mut Ctx, fx: &mut Outbox) {
        let new = self.draft.action == no_action();
        self.draft.action = Action::parse(id);
        self.title = self.action_name(ctx);
        self.over = None;
        self.commit(None, ctx, fx);
        if new {
            self.ask_trigger(ctx);
        }
    }

    /// A key closes its tray. A button goes in or out of the chord, and its tray stays.
    fn pick_key(&mut self, name: &str, ctx: &mut Ctx, fx: &mut Outbox) {
        match &mut self.draft.trigger {
            Trigger::Key { key, .. } => {
                *key = name.into();
                self.over = None;
                self.commit(None, ctx, fx);
            }
            Trigger::Pad { buttons, hold } => {
                let Some(bit) = button_bit(name) else { return };
                match buttons.iter().position(|b| *b == bit) {
                    Some(at) => _ = buttons.remove(at),
                    None => buttons.push(bit),
                }
                *hold |= buttons.len() == 1;
            }
        }
    }

    /// Leaves what lies over the rows, or the question. The buttons are saved as their tray closes.
    fn close(&mut self, ctx: &mut Ctx, fx: &mut Outbox) {
        match self.over.take() {
            // Leaving the first pick of a new binding leaves the binding.
            Some(Over::Actions) if self.draft.action == no_action() => fx.pop(),
            Some(Over::Buttons) => self.commit(None, ctx, fx),
            Some(Over::Actions | Over::Keys | Over::Recorder(_)) => {}
            None => self.revert(ctx, fx),
        }
    }

    fn chosen_buttons(&self) -> Vec<&'static str> {
        let Trigger::Pad { buttons, .. } = &self.draft.trigger else {
            return Vec::new();
        };
        PAD_GRID
            .iter()
            .flat_map(|r| r.iter().copied())
            .filter(|n| button_bit(n).is_some_and(|b| buttons.contains(&b)))
            .collect()
    }

    fn take(&mut self, msg: RowMsg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let field = |row: &Self, i: usize, ctx: &Ctx| row.fields(ctx).get(i).copied();
        match msg {
            RowMsg::On(i) => {
                self.on = field(self, i, ctx)?;
                return Some(MenuPulse::Move);
            }
            RowMsg::Choose(i) => {
                let field = field(self, i, ctx)?;
                return Some(self.choose(field, ctx, fx));
            }
            RowMsg::Change(i, by) => {
                let field = field(self, i, ctx)?;
                return Some(self.turn(field, Some(by > 0), ctx, fx));
            }
            RowMsg::Held(held) => return self.held(&held, ctx, fx),
            RowMsg::Action(id) => {
                self.pick_action(&id, ctx, fx);
                return Some(self.went_on());
            }
            RowMsg::Key(name) => self.pick_key(name, ctx, fx),
            RowMsg::Close => {
                self.close(ctx, fx);
                return Some(MenuPulse::Back);
            }
        }
        Some(MenuPulse::Confirm)
    }
}

impl ScreenState for ShortcutRowScreen {
    type Msg = RowMsg;

    /// What closes over the rows leads back to the row that has it, also where it was up before them.
    fn step(&mut self, msg: RowMsg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let covered = self.over.is_some();
        let pulse = self.take(msg, ctx, fx);
        if covered && self.over.is_none() {
            fx.focus.get_or_insert(Focus::On(self.on.id()));
        }
        pulse
    }

    fn title(&self) -> String {
        if self.title.is_empty() {
            c::shortcuts_add().into()
        } else {
            self.title.clone()
        }
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("keyboard")
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let back = |label| Hint::new(HintKey::Back, label);
        let confirm = |label| Hint::new(HintKey::Confirm, label);
        match self.over {
            Some(Over::Recorder(_)) => return vec![back(common::common_cancel())],
            Some(Over::Actions) => {
                return vec![
                    confirm(common::common_choose()),
                    back(common::common_cancel()),
                ]
            }
            Some(Over::Keys) => {
                return vec![
                    confirm(common::common_choose()),
                    back(common::common_close()),
                ]
            }
            Some(Over::Buttons) => {
                return vec![
                    confirm(con::console_hint_toggle()),
                    back(common::common_done()),
                ]
            }
            None => {}
        }
        let mut hints = Vec::with_capacity(3);
        match self.on {
            Field::Does => hints.push(confirm(common::common_change())),
            Field::Press
                if matches!(self.draft.trigger, Trigger::Pad { .. }) && Self::can_record(ctx) =>
            {
                hints.push(confirm(c::shortcuts_record()))
            }
            Field::Press | Field::Choose | Field::Replace | Field::Cancel => {
                hints.push(confirm(common::common_choose()))
            }
            Field::Modifier(_) => {
                hints.push(Hint::new(HintKey::Adjust, common::common_change()));
                hints.push(confirm(con::console_hint_toggle()));
            }
            Field::FiresOn if self.spec(Field::FiresOn, ctx).adjustable => {
                hints.push(Hint::new(HintKey::Adjust, common::common_change()))
            }
            Field::FiresOn => {}
            Field::Remove => hints.push(confirm(common::common_remove())),
        }
        hints.push(back(common::common_back()));
        hints
    }
}

impl Hosted<ShortcutRowScreen> {
    /// A reading of the input test while recording.
    pub(crate) fn pad_test(&mut self, state: &PadTestState, ctx: &mut Ctx, fx: &mut Outbox) {
        self.tell(RowMsg::Held(state.held.clone()), ctx, fx);
    }
}

#[cfg(test)]
mod tests;
