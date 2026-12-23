//! The driver's `resources` folder against [`SENSE`] and [`TOUCH`]: the input profile names what the
//! driver creates, the remapping file turns each input into the one in its place and leaves no Touch
//! name behind, the bindings give older games and the dashboard every action, each render model is
//! one SteamVR can load and holds the profile's poses, and every path leads somewhere.
//! `scripts/ci/check-steamvr-driver.sh` checks that a built driver folder holds these files.

use super::tests::activated;
use super::{Kind, HAPTIC, SENSE, TOUCH};
use crate::pose::GRIP_IN_RAW;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const HANDS: [&str; 2] = ["left", "right"];

/// What Oculus Touch's own profile, or a game's binding for it, names beside [`TOUCH`]'s inputs:
/// both hands, then left alone and right alone. `application_menu` is what an OpenXR game's
/// `menu` is to the remapping.
const TOUCH_MORE: [&[&str]; 3] = [
    &[
        "/input/thumbrest",
        "/pose/raw",
        "/pose/base",
        "/pose/handgrip",
        "/pose/tip",
        "/pose/openxr_aim",
        "/pose/openxr_grip",
    ],
    &["/input/application_menu", "/input/skeleton/left"],
    &["/input/skeleton/right"],
];

/// What an input of another controller becomes on the Sense, by where a finger finds it; `""` for
/// none. `@` is each hand. An input that has the same name there is not in the list.
type Becomes = &'static [(&'static str, &'static str)];

/// The remapping file's layouts, the first choice first: the controller a game has a binding for,
/// whether the game is told of that controller, and the inputs.
const LAYOUTS: [(&str, bool, Becomes); 5] = [
    (
        "oculus_touch",
        true,
        &[
            ("left/joystick", "left/left_stick"),
            ("right/joystick", "right/right_stick"),
            ("left/trigger", "left/l2"),
            ("right/trigger", "right/r2"),
            ("left/grip", "left/l1"),
            ("right/grip", "right/r1"),
            ("left/x", "left/square"),
            ("left/y", "left/triangle"),
            ("right/a", "right/cross"),
            ("right/b", "right/circle"),
            ("left/application_menu", "left/create"),
            ("left/application_menu", "right/options"),
            ("@/thumbrest", ""),
            ("left/skeleton/left", ""),
            ("right/skeleton/right", ""),
        ],
    ),
    (
        "khr_generic_controller",
        false,
        &[
            ("left/trigger", "left/l2"),
            ("right/trigger", "right/r2"),
            ("left/grip", "left/l1"),
            ("right/grip", "right/r1"),
            ("left/thumbstick", "left/left_stick"),
            ("right/thumbstick", "right/right_stick"),
            ("left/primary", "left/square"),
            ("left/secondary", "left/triangle"),
            ("right/primary", "right/cross"),
            ("right/secondary", "right/circle"),
        ],
    ),
    (
        "knuckles",
        true,
        &[
            ("left/trigger", "left/l2"),
            ("right/trigger", "right/r2"),
            ("left/grip", "left/l1"),
            ("right/grip", "right/r1"),
            ("left/pinch", "left/l2"),
            ("right/pinch", "right/r2"),
            ("left/thumbstick", "left/left_stick"),
            ("right/thumbstick", "right/right_stick"),
            ("left/a", "left/square"),
            ("left/b", "left/triangle"),
            ("right/a", "right/cross"),
            ("right/b", "right/circle"),
            ("@/trackpad", ""),
            ("left/skeleton/left", ""),
            ("right/skeleton/right", ""),
        ],
    ),
    (
        "vive_controller",
        true,
        &[
            ("left/trigger", "left/l2"),
            ("right/trigger", "right/r2"),
            ("left/grip", "left/l1"),
            ("right/grip", "right/r1"),
            ("left/trackpad", "left/left_stick"),
            ("right/trackpad", "right/right_stick"),
            ("left/application_menu", "left/triangle"),
            ("left/application_menu", "left/create"),
            ("right/application_menu", "right/circle"),
            ("right/application_menu", "right/options"),
        ],
    ),
    (
        "khr_simple_controller",
        false,
        &[
            ("left/select", "left/l2"),
            ("right/select", "right/r2"),
            ("left/menu", "left/create"),
            ("right/menu", "right/options"),
        ],
    ),
];

/// What a game on OpenVR's older input calls each input of a Touch, `left_` or `right_` before it.
/// [`super::set_props`] tells such a game of the same buttons and axes. The system button is not
/// here: SteamVR keeps it.
const OLDER: [(&str, &[&str]); 17] = [
    ("@/joystick/position", &["axis0_value"]),
    ("@/joystick/click", &["axis0_press"]),
    ("@/joystick/touch", &["axis0_touch"]),
    ("@/trigger/pull", &["axis1_value"]),
    ("@/trigger/click", &["axis1_press"]),
    ("@/trigger/touch", &["axis1_touch"]),
    ("@/grip/pull", &["axis2_value1"]),
    ("@/grip/click", &["axis2_press", "grip_press"]),
    ("@/grip/touch", &["axis2_touch", "grip_touch"]),
    ("left/x/click", &["a_press"]),
    ("left/x/touch", &["a_touch"]),
    ("left/y/click", &["applicationmenu_press"]),
    ("left/y/touch", &["applicationmenu_touch"]),
    ("right/a/click", &["a_press"]),
    ("right/a/touch", &["a_touch"]),
    ("right/b/click", &["applicationmenu_press"]),
    ("right/b/touch", &["applicationmenu_touch"]),
];

/// What each input of the Sense does in SteamVR's dashboard. The hand without the pointer has the
/// set `lasermouse_secondary`, and SteamVR's room setup has its own.
const DASHBOARD: [(&str, &str); 25] = [
    ("@/system/single", "system/in/toggledashboard"),
    ("@/pose/tip", "lasermouse/in/pointer"),
    ("@/output/haptic", "lasermouse/out/haptic"),
    ("left/l2/click", "lasermouse/in/leftclick"),
    ("right/r2/click", "lasermouse/in/leftclick"),
    ("left/l2/click", "lasermouse/in/lockmouseposition"),
    ("right/r2/click", "lasermouse/in/lockmouseposition"),
    ("left/square/click", "lasermouse/in/leftclick"),
    ("right/cross/click", "lasermouse/in/leftclick"),
    ("left/triangle/click", "lasermouse/in/back"),
    ("right/circle/click", "lasermouse/in/back"),
    ("left/left_stick/click", "lasermouse/in/rightclick"),
    ("right/right_stick/click", "lasermouse/in/rightclick"),
    ("left/l2/click", "lasermouse_secondary/in/switchlaserhand"),
    ("right/r2/click", "lasermouse_secondary/in/switchlaserhand"),
    ("left/left_stick/scroll", "scroll_discrete/in/scroll"),
    ("right/right_stick/scroll", "scroll_discrete/in/scroll"),
    ("left/left_stick/scroll", "scroll_smooth/in/scroll"),
    ("right/right_stick/scroll", "scroll_smooth/in/scroll"),
    ("left/square/click", "roomsetup/in/accept"),
    ("right/cross/click", "roomsetup/in/accept"),
    ("left/triangle/click", "roomsetup/in/back"),
    ("right/circle/click", "roomsetup/in/back"),
    ("left/left_stick/position", "roomsetup/in/floorfineadjust"),
    ("right/right_stick/position", "roomsetup/in/floorfineadjust"),
];

/// The actions a binding may name, as published system reports and other drivers' bindings spell
/// them; `@` is each hand. SteamVR passes over a name it does not know.
const ACTIONS: [&str; 30] = [
    "legacy/in/@_a_press",
    "legacy/in/@_a_touch",
    "legacy/in/@_applicationmenu_press",
    "legacy/in/@_applicationmenu_touch",
    "legacy/in/@_axis0_press",
    "legacy/in/@_axis0_touch",
    "legacy/in/@_axis0_value",
    "legacy/in/@_axis1_press",
    "legacy/in/@_axis1_touch",
    "legacy/in/@_axis1_value",
    "legacy/in/@_axis2_press",
    "legacy/in/@_axis2_touch",
    "legacy/in/@_axis2_value1",
    "legacy/in/@_grip_press",
    "legacy/in/@_grip_touch",
    "legacy/in/@_pose",
    "legacy/out/@_haptic",
    "system/in/toggledashboard",
    "lasermouse/in/back",
    "lasermouse/in/leftclick",
    "lasermouse/in/lockmouseposition",
    "lasermouse/in/pointer",
    "lasermouse/in/rightclick",
    "lasermouse/out/haptic",
    "lasermouse_secondary/in/switchlaserhand",
    "scroll_discrete/in/scroll",
    "scroll_smooth/in/scroll",
    "roomsetup/in/accept",
    "roomsetup/in/back",
    "roomsetup/in/floorfineadjust",
];

/// The inputs of each hand that the Sense bindings of published games and programs name: Desktop+,
/// VRTRAKILL, Penumbra, Bendy and PSVR2PlayAreaSetup.
const PUBLIC: [[&str; 6]; 2] = [
    ["l2", "l1", "left_stick", "square", "triangle", "create"],
    ["r2", "r1", "right_stick", "cross", "circle", "options"],
];

/// The status icons of each hand, each `Prop_NamedIconPathDevice…_String`, and the file of SteamVR's
/// Steam Link driver it shows. This driver ships none.
const ICONS: [(&str, &str); 9] = [
    ("Off", "off.png"),
    ("Searching", "searching.gif"),
    ("SearchingAlert", "searching.gif"),
    ("Ready", "ready.png"),
    ("ReadyAlert", "info.png"),
    ("NotReady", "error.png"),
    ("Standby", "ready.png"),
    ("StandbyAlert", "info.png"),
    ("AlertLow", "ready_low.png"),
];

fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("resources")
}

/// The file `path` names, as SteamVR resolves it: from a driver's `resources`.
fn ours(path: &str) -> PathBuf {
    let path = path.strip_prefix("{punktfunk}/");
    folder().join(path.expect("a path of this driver"))
}

fn json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

fn profile() -> Value {
    json(&ours(SENSE.profile))
}

/// `hand`'s render model: its folder, and its component file.
fn model(hand: usize) -> (PathBuf, Value) {
    let name = SENSE.render_models[hand].strip_prefix("{punktfunk}");
    let name = name.expect("a model of this driver");
    let at = folder().join("rendermodels").join(name);
    let components = json(&at.join(format!("{name}.json")));
    (at, components)
}

/// What follows `key` on each line of the text file `path` that starts with it.
fn lines(path: &Path, key: &str) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let after = |l: &str| Some(l.strip_prefix(key)?.strip_prefix(' ')?.to_string());
    text.lines().filter_map(after).collect()
}

/// The numbers of an `.obj` line, `/` between them or a space.
fn numbers<T: std::str::FromStr>(line: &str) -> Vec<T> {
    let all = line.split([' ', '/']);
    all.map(|n| n.parse().ok().expect("a number")).collect()
}

/// The names of the profile's inputs, poses and outputs `hand` has.
fn sources(profile: &Value, hand: usize) -> impl Iterator<Item = (&String, &Value)> {
    let all = profile["input_source"].as_object().expect("the inputs");
    all.iter().filter(move |(_, s)| {
        let side = s["side"].as_str();
        side.is_none_or(|side| HANDS[hand].ends_with(side))
    })
}

fn has(profile: &Value, hand: usize, name: &str) -> bool {
    sources(profile, hand).any(|(source, _)| source == name)
}

/// The input a component of `kind` belongs to: `/input/x` of `/input/x/click`.
fn inputs(kind: &Kind, hand: usize) -> BTreeSet<&str> {
    let all = kind.both.iter().chain(kind.own[hand]);
    all.map(|(path, _)| path.rsplit_once('/').expect("a component").0)
        .collect()
}

/// Every string in `v`.
fn strings<'a>(v: &'a Value, f: &mut impl FnMut(&'a str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(all) => all.iter().for_each(|v| strings(v, f)),
        Value::Object(all) => all.values().for_each(|v| strings(v, f)),
        _ => {}
    }
}

/// An input the profile lacks can't be bound, and one the driver never creates is dead.
#[test]
fn the_profile_names_what_the_driver_creates() {
    let profile = profile();
    only(
        &profile,
        &[
            "jsonid",
            "controller_type",
            "device_class",
            "remapping",
            "legacy_binding",
            "default_bindings",
            "input_bindingui_mode",
            "input_bindingui_left",
            "input_bindingui_right",
            "input_source",
        ],
    );
    assert_eq!(profile["jsonid"], "input_profile");
    assert_eq!(profile["controller_type"], SENSE.controller_type);
    for hand in [0, 1] {
        let mut named = BTreeSet::new();
        for (path, source) in sources(&profile, hand) {
            match source["type"].as_str().expect("a type") {
                "pose" => {}
                "vibration" => assert!(named.insert(path.clone())),
                kind => {
                    assert!(
                        ["trigger", "joystick", "button"].contains(&kind),
                        "{path}: {kind}"
                    );
                    let axes: &[&str] = if kind == "joystick" { &["x", "y"] } else { &[] };
                    let sensed = ["click", "touch", "value"];
                    let sensed = sensed.iter().filter(|c| source[**c] == true);
                    named.extend(axes.iter().chain(sensed).map(|c| format!("{path}/{c}")));
                }
            }
        }
        let created = BTreeSet::from_iter(activated(&SENSE, hand, 0).1);
        assert_eq!(named, created, "hand {hand}");
    }
}

/// SteamVR uses a game's own Sense binding before it converts one. An input under a name such a
/// binding does not use is dead in that game. None of them binds PS.
#[test]
fn a_games_own_sense_binding_finds_its_inputs() {
    let profile = profile();
    for (hand, ps) in ["left_ps", "right_ps"].into_iter().enumerate() {
        let named = sources(&profile, hand).map(|(path, _)| path);
        let named: BTreeSet<_> = named.filter(|path| path.starts_with("/input/")).collect();
        let want = PUBLIC[hand].iter().chain([&ps, &"system"]);
        let want: BTreeSet<_> = want.map(|name| format!("/input/{name}")).collect();
        assert_eq!(named, want.iter().collect(), "{}", HANDS[hand]);
    }
}

/// The remapping file is [`LAYOUTS`], and each rule keeps the thresholds a game's binding sets.
#[test]
fn each_input_becomes_the_one_in_its_place() {
    let profile = profile();
    let remapping = json(&ours(profile["remapping"].as_str().expect("a path")));
    assert_eq!(remapping["to_controller_type"], SENSE.controller_type);
    let layouts = remapping["layouts"].as_array().expect("layouts");
    let first = |l: &Value| std::cmp::Reverse(l["priority"].as_u64().expect("a priority"));
    assert!(
        layouts.is_sorted_by(|a, b| first(a) < first(b)),
        "the order"
    );
    assert_eq!(layouts.len(), LAYOUTS.len());
    for (layout, (from, told, becomes)) in layouts.iter().zip(LAYOUTS) {
        assert_eq!(layout["from_controller_type"], from);
        for what in ["controller_type", "render_model", "HMD"] {
            assert_eq!(layout[format!("simulate_{what}")], told, "{from}: {what}");
        }
        let hand = |path: &str, hand: &str| match path.replace('@', hand).split_once('/') {
            Some((hand, name)) => format!("/user/hand/{hand}/input/{name}"),
            None => String::new(),
        };
        let mut want: Vec<_> = (becomes.iter())
            .flat_map(|(a, b)| HANDS.map(|h| (hand(a, h), hand(b, h))))
            .collect();
        want.sort();
        want.dedup();
        for (_, to) in want.iter().filter(|(_, to)| !to.is_empty()) {
            let (to, name) = to["/user/hand/".len()..].split_once('/').expect("a hand");
            let hand = HANDS.iter().position(|h| *h == to).expect("a hand");
            assert!(
                has(&profile, hand, &format!("/{name}")),
                "{from}: {to} {name}"
            );
        }
        assert_eq!(rules(layout), want, "{from}");
    }
}

/// What `layout` turns each input into, sorted, with the rules SteamVR mirrors written out.
fn rules(layout: &Value) -> Vec<(String, String)> {
    let mut all = Vec::new();
    let mut add = |rule: &Value, from: &str, to: &str| {
        all.push((from.to_string(), to.to_string()));
        if rule["mirror"] != false {
            let other = |path: &str| match path.strip_prefix("/user/hand/right/") {
                Some(rest) => format!("/user/hand/left/{rest}"),
                None => path.replace("/user/hand/left/", "/user/hand/right/"),
            };
            all.push((other(from), other(to)));
        }
    };
    let list = |kind: &str| layout[kind].as_array().into_iter().flatten();
    for rule in list("autoremappings") {
        only(rule, &["from", "to", "mirror"]);
        let from = rule["from"].as_str().expect("a path");
        match &rule["to"] {
            Value::Array(to) => {
                (to.iter()).for_each(|to| add(rule, from, to.as_str().expect("a path")))
            }
            to => add(rule, from, to.as_str().expect("a path")),
        }
    }
    let mut groups = BTreeSet::new();
    for rule in list("remappings") {
        only(
            rule,
            &["from", "to", "mirror", "remapping_mode", "multiple_group"],
        );
        only(&rule["from"], &["path"]);
        let from = rule["from"]["path"].as_str().expect("a path");
        let twins = list("remappings")
            .filter(|r| r["from"] == rule["from"])
            .count();
        // SteamVR uses one rule for an input unless each says it is one of several.
        match rule["remapping_mode"].as_str() {
            Some("delete") => {
                assert!(rule["to"].is_null() && twins == 1, "{from}");
                add(rule, from, "");
                continue;
            }
            Some("multiple") => {
                assert!(groups.insert(rule["multiple_group"].as_str().expect("a group")));
            }
            mode => assert!(mode.is_none() && twins == 1, "{from}"),
        }
        only(&rule["to"], &["path", "parameters_mode"]);
        assert_eq!(rule["to"]["parameters_mode"], "copy", "{from}");
        add(rule, from, rule["to"]["path"].as_str().expect("a path"));
    }
    all.sort();
    all
}

/// SteamVR passes over a key it does not know, so a misspelt one is a rule left out.
fn only(v: &Value, keys: &[&str]) {
    let all = v.as_object().expect("an object");
    let odd = all.keys().find(|key| !keys.contains(&key.as_str()));
    assert_eq!(odd, None, "{v}");
}

/// SteamVR copies a binding's line that no rule names as it stands, so each name a game's Touch
/// binding can hold is one of the Sense's too, or has a rule. What a rule turns an input into has
/// each component the driver gives a Touch.
#[test]
fn no_touch_name_is_left_behind() {
    let (profile, both) = (profile(), TOUCH_MORE[0]);
    let (_, _, becomes) = LAYOUTS[0];
    for hand in [0, 1] {
        let more = both.iter().chain(TOUCH_MORE[hand + 1]).copied();
        let created = activated(&SENSE, hand, 0).1;
        for name in inputs(&TOUCH, hand).into_iter().chain(more).chain([HAPTIC]) {
            let rule = becomes.iter().find(|(from, _)| {
                let (at, from) = from.split_once('/').expect("a hand");
                (at == "@" || at == HANDS[hand]) && name.strip_prefix("/input/") == Some(from)
            });
            assert_eq!(
                has(&profile, hand, name),
                rule.is_none(),
                "{} {name}",
                HANDS[hand]
            );
            let to = match rule {
                Some((_, "")) => continue,
                Some((_, to)) => format!("/input/{}", to.split_once('/').expect("a hand").1),
                None => name.to_string(),
            };
            for (path, _) in TOUCH.both.iter().chain(TOUCH.own[hand]) {
                let Some(part) = path.strip_prefix(name).filter(|part| part.starts_with('/'))
                else {
                    continue;
                };
                // A finger on the system button is no input of the Sense, and no game's.
                let there = created.contains(&format!("{to}{part}"));
                assert_eq!(there, *path != "/input/system/touch", "{path} on {to}");
            }
        }
    }
}

/// The profile's binding for SteamVR's dashboard: its path, and the file.
fn dashboard() -> (PathBuf, Value) {
    let profile = profile();
    let all = profile["default_bindings"].as_array().expect("bindings");
    let [named] = all.as_slice() else {
        panic!("one binding: {all:?}");
    };
    only(named, &["app_key", "binding_url"]);
    assert_eq!(named["app_key"], "openvr.component.vrcompositor");
    // The name is relative to the profile.
    let url = named["binding_url"].as_str().expect("a name");
    let path = ours(SENSE.profile).with_file_name(url);
    let binding = json(&path);
    assert_eq!(binding["app_key"], named["app_key"]);
    (path, binding)
}

/// What `binding` ties together: each input as `hand/name/input`, and the action without
/// `/actions/`. SteamVR passes over an input it does not find, so each is one the profile names,
/// with the components the driver creates for it. Each action is one of [`ACTIONS`].
fn bound(binding: &Value) -> BTreeSet<(String, String)> {
    assert_eq!(binding["controller_type"], SENSE.controller_type);
    let profile = profile();
    let mut all = BTreeSet::new();
    let mut add = |set: &str, path: &Value, input: &str, parts: &[&str], action: &Value| {
        let path = path.as_str().and_then(|p| p.strip_prefix("/user/hand/"));
        let (side, name) = path.and_then(|p| p.split_once('/')).expect("a hand");
        let hand = HANDS.iter().position(|h| *h == side).expect("a hand");
        assert!(has(&profile, hand, &format!("/{name}")), "{side} {name}");
        let created = activated(&SENSE, hand, 0).1;
        for part in parts {
            let part = format!("/{name}/{part}");
            assert!(created.contains(&part), "{side} {part}");
        }
        let action = action
            .as_str()
            .and_then(|a| a.strip_prefix(set)?.strip_prefix('/'));
        let action = format!(
            "{}/{}",
            &set["/actions/".len()..],
            action.expect("its set's")
        );
        let known = action.replace(&format!("/{side}_"), "/@_");
        assert!(ACTIONS.contains(&known.as_str()), "{action}");
        let name = name.strip_prefix("input/").unwrap_or(name);
        let input = format!("{side}/{name}{input}");
        assert!(all.insert((input.clone(), action)), "{input} twice");
    };
    for (set, held) in binding["bindings"].as_object().expect("the sets") {
        only(held, &["poses", "haptics", "sources"]);
        let list = |what: &str| held[what].as_array().into_iter().flatten();
        for one in list("poses").chain(list("haptics")) {
            only(one, &["path", "output"]);
            add(set, &one["path"], "", &[], &one["output"]);
        }
        for source in list("sources") {
            only(source, &["path", "mode", "inputs", "parameters"]);
            let mode = source["mode"].as_str().expect("a mode");
            for (input, action) in source["inputs"].as_object().expect("inputs") {
                only(action, &["output"]);
                let parts: &[&str] = match (mode, input.as_str()) {
                    ("joystick", "position") | ("scroll", "scroll") => &["x", "y"],
                    ("trigger", "pull") => &["value"],
                    ("button", "click" | "single") => &["click"],
                    ("button", "touch") => &["touch"],
                    odd => panic!("{odd:?}"),
                };
                let action_name = action["output"].as_str().expect("an action");
                let path = source["path"].as_str().expect("a path");
                assert_eq!(source["parameters"], told(path, action_name), "{source}");
                add(
                    set,
                    &source["path"],
                    &format!("/{input}"),
                    parts,
                    &action["output"],
                );
            }
        }
    }
    all
}

/// The parameters of the binding of the input at `path` to `action`. SteamVR buzzes on each pull of
/// a trigger or grip unless the amplitude is 0. The trigger holds the pointer still from a light
/// pull on, so a click lands where the player aimed.
fn told(path: &str, action: &str) -> Value {
    let (_, name) = path.rsplit_once('/').expect("an input");
    match action.trim_start_matches("/actions/") {
        "system/in/toggledashboard" => serde_json::json!({"sub_mode": "complex"}),
        "scroll_discrete/in/scroll" => serde_json::json!({"scroll_mode": "discrete"}),
        "scroll_smooth/in/scroll" => serde_json::json!({"scroll_mode": "smooth"}),
        "lasermouse/in/lockmouseposition" => serde_json::json!({
            "click_activate_threshold": "0.15",
            "click_deactivate_threshold": "0.1",
            "haptic_amplitude": "0",
        }),
        "lasermouse_secondary/in/switchlaserhand" => serde_json::json!({"haptic_amplitude": "0"}),
        a if a.starts_with("legacy/") && ["l2", "l1", "r2", "r1"].contains(&name) => {
            serde_json::json!({"haptic_amplitude": "0"})
        }
        _ => Value::Null,
    }
}

/// Each row of a table for each hand it is about, `@` written out.
fn by_hand(row: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    let hands = [0, 1].into_iter();
    let of = hands.filter(move |h| row.starts_with('@') || row.starts_with(HANDS[*h]));
    of.map(move |h| (h, row.replace('@', HANDS[h])))
}

/// A game on OpenVR's older input is told of a Touch, and each action a Touch serves is on the Sense
/// input a newer game's Touch binding moves to. Create and Options are a second menu button.
#[test]
fn an_older_game_finds_every_input_of_a_touch() {
    let file = profile()["legacy_binding"].clone();
    let binding = json(&ours(file.as_str().expect("a path")));
    let keys = [
        "name",
        "description",
        "controller_type",
        "options",
        "bindings",
    ];
    only(&binding, &keys);
    let (told, true, becomes) = LAYOUTS[0] else {
        panic!("a game with a Touch binding is told of a Touch");
    };
    let options = serde_json::json!({
        "simulated_controller_type": told, "simulate_rendermodel": true, "simulate_hmd": true,
    });
    assert_eq!(binding["options"], options);

    let mut want = BTreeSet::new();
    for (row, actions) in OLDER {
        for (hand, input) in by_hand(row) {
            let (of_touch, part) = input.rsplit_once('/').expect("an input");
            let rule = becomes.iter().find_map(|(from, to)| {
                let to = by_hand(to).find(|(h, _)| *h == hand)?.1;
                by_hand(from)
                    .any(|(_, from)| from == of_touch)
                    .then_some(to)
            });
            let input = format!("{}/{part}", rule.as_deref().unwrap_or(of_touch));
            for action in actions {
                want.insert((input.clone(), format!("legacy/in/{}_{action}", HANDS[hand])));
            }
        }
    }
    for (hand, menu) in ["left/create", "right/options"].into_iter().enumerate() {
        let side = HANDS[hand];
        let mut add = |input, action| want.insert((input, format!("legacy/{action}")));
        add(
            format!("{menu}/click"),
            format!("in/{side}_applicationmenu_press"),
        );
        add(format!("{side}/pose/raw"), format!("in/{side}_pose"));
        add(
            format!("{side}/output/haptic"),
            format!("out/{side}_haptic"),
        );
        // The table leaves out no input of a Touch, and none of its actions.
        for (path, _) in TOUCH.both.iter().chain(TOUCH.own[hand]) {
            let (name, part) = path["/input/".len()..]
                .split_once('/')
                .expect("a component");
            let part = match part {
                "x" | "y" => "position",
                "value" => "pull",
                part => part,
            };
            let row = format!("{side}/{name}/{part}");
            let known = OLDER.iter().any(|(r, _)| by_hand(r).any(|(_, r)| r == row));
            assert_eq!(known, name != "system", "{row}");
        }
        for name in ["a", "applicationmenu", "grip", "axis0", "axis1", "axis2"] {
            for how in ["press", "touch"] {
                let action = format!("legacy/in/{side}_{name}_{how}");
                assert!(want.iter().any(|(_, a)| *a == action), "{action}");
            }
        }
    }
    assert_eq!(bound(&binding), want);
}

/// Either hand can open the dashboard, point, click and scroll in it, and take the pointer over.
#[test]
fn the_dashboard_works_from_either_hand() {
    let (_, binding) = dashboard();
    let keys = [
        "name",
        "description",
        "app_key",
        "controller_type",
        "bindings",
    ];
    only(&binding, &keys);
    let rows = DASHBOARD.iter();
    let want = rows.flat_map(|(row, action)| by_hand(row).map(|(_, i)| (i, action.to_string())));
    assert_eq!(bound(&binding), want.collect());
}

/// The three numbers under `what` of the component `pose` of a render model.
fn placed(model: &Value, pose: &str, what: &str) -> [f64; 3] {
    let at = &model["components"][pose]["component_local"][what];
    [0, 1, 2].map(|i| at[i].as_f64().expect("a number"))
}

/// SteamVR takes a pose from the render model's component of its name. Valve documents `/pose/tip` as
/// the raw pose of a model without a `tip`: a game that aims by it would point 37 degrees too high.
/// The model goes with this driver's profile and with Touch's own.
#[test]
fn each_model_holds_the_poses() {
    let profile = profile();
    for hand in [0, 1] {
        let (_, model) = model(hand);
        let mut posed = BTreeSet::new();
        for (name, part) in model["components"].as_object().expect("components") {
            if !part["filename"].is_null() {
                only(part, &["filename"]);
                continue;
            }
            only(part, &["component_local"]);
            only(&part["component_local"], &["origin", "rotate_xyz"]);
            posed.insert(format!("/pose/{name}"));
        }
        let poses = sources(&profile, hand).filter(|(_, s)| s["type"] == "pose");
        for (pose, _) in poses.filter(|(pose, _)| *pose != "/pose/raw") {
            assert!(posed.contains(pose), "{} {pose}", HANDS[hand]);
        }
        let touch = TOUCH_MORE[0].iter().filter(|n| n.starts_with("/pose/"));
        for pose in touch.filter(|pose| **pose != "/pose/raw") {
            assert!(posed.contains(*pose), "{} Touch's {pose}", HANDS[hand]);
        }
        // The driver places the raw pose by the grip, so the two must agree on where the grip is.
        let ([x, y, z], turn) = GRIP_IN_RAW;
        let x = if hand == 0 { x } else { -x };
        let grip = &model["components"]["openxr_grip"]["component_local"];
        assert_eq!(grip["origin"], serde_json::json!([x, y, z]));
        assert_eq!(grip["rotate_xyz"], serde_json::json!([turn, 0.0, 0.0]));
        // The client's aim is 60 degrees below its grip: `AIM_TO_GRIP_DEG` in `pf-psvr2`.
        for (pose, within) in [
            ("openxr_aim", 0.01),
            ("tip", 5.0),
            ("openxr_handmodel", 5.0),
        ] {
            let turned = placed(&model, pose, "rotate_xyz");
            let off = [turned[0] - (turn - 60.0), turned[1], turned[2]];
            assert!(off.iter().all(|d| d.abs() < within), "{pose}: {turned:?}");
        }
    }
    // Mirrored, x and the turns about y and z change their sign. The turn about x keeps it.
    let [left, right] = [0, 1].map(|hand| model(hand).1);
    for (name, part) in left["components"].as_object().expect("components") {
        if part["component_local"].is_null() {
            continue;
        }
        let [l, r] = [&left, &right].map(|m| placed(m, name, "origin"));
        assert_eq!(l, [-r[0], r[1], r[2]], "{name}");
        let [l, r] = [&left, &right].map(|m| placed(m, name, "rotate_xyz"));
        let odd = [l[0] - r[0], (l[1] + r[1]) % 360.0, (l[2] + r[2]) % 360.0];
        assert_eq!(odd, [0.0; 3], "{name}: {l:?}, {r:?}");
    }
}

/// SteamVR loads one object of triangles with texture coordinates and at most 65,000 vertices, in
/// metres. It makes a vertex of each different corner. The left model is the right one mirrored.
#[test]
fn each_model_is_one_steamvr_loads() {
    let points = [0, 1].map(|hand| {
        let (at, model) = model(hand);
        let file = model["components"]["body"]["filename"].as_str();
        let obj = at.join(file.expect("the body's file"));
        assert_eq!(lines(&obj, "o").len(), 1);
        let points: Vec<Vec<f64>> = lines(&obj, "v").iter().map(|l| numbers(l)).collect();
        let counts = [
            points.len(),
            lines(&obj, "vt").len(),
            lines(&obj, "vn").len(),
        ];
        let mut corners = BTreeSet::new();
        for face in lines(&obj, "f") {
            let face = numbers::<usize>(&face);
            assert_eq!(face.len(), 9, "a triangle of point, texture and normal");
            for corner in face.chunks(3) {
                assert!(corner.iter().zip(counts).all(|(i, n)| (1..=n).contains(i)));
                corners.insert(corner.to_vec());
            }
        }
        assert!(corners.len() <= 65_000, "{} vertices", corners.len());
        // A controller is 10 to 15 cm each way.
        for axis in [0, 1, 2] {
            let all = points.iter().map(|p| p[axis]);
            let size = all.clone().fold(f64::MIN, f64::max) - all.fold(f64::MAX, f64::min);
            assert!((0.10..0.15).contains(&size), "axis {axis}: {size} m");
        }
        points
    });
    let mirrored = |(l, r): (&Vec<f64>, &Vec<f64>)| l[0] == -r[0] && l[1..] == r[1..];
    assert_eq!(points[0].len(), points[1].len());
    assert!(points[0].iter().zip(&points[1]).all(mirrored));
}

/// Every path to a file names one, no file is in the folder unnamed, and each hand has its icons and
/// its render model.
#[test]
fn every_path_leads_somewhere() {
    let icons = json(&folder().join("driver.vrresources"));
    assert_eq!(icons["jsonid"], "vrresources");
    for (model, hand) in SENSE.models.iter().zip(HANDS) {
        let want = ICONS.map(|(state, file)| {
            let path = format!("{{vrlink}}/icons/{hand}_psvr2_{file}");
            (
                format!("Prop_NamedIconPathDevice{state}_String"),
                path.into(),
            )
        });
        assert_eq!(
            icons["statusicons"][model],
            Value::Object(want.into_iter().collect())
        );
    }
    // SteamVR finds `driver.vrresources` by its place, and the table names the profile.
    let mut named = BTreeSet::from([folder().join("driver.vrresources"), ours(SENSE.profile)]);
    strings(&profile(), &mut |s| {
        if s.starts_with('{') {
            named.insert(ours(s));
        }
    });
    let mut dirs = ["", "input", "icons", "rendermodels"]
        .map(|d| folder().join(d))
        .to_vec();
    named.insert(folder().join("rendermodels/PROVENANCE.md"));
    named.insert(folder().join("input/PROVENANCE.md"));
    named.insert(dashboard().0);
    for hand in [0, 1] {
        let (at, model) = model(hand);
        named.insert(at.join(format!("{}.json", at.file_name().unwrap().display())));
        named.insert(at.join(model["thumbnail"].as_str().expect("a thumbnail")));
        for part in model["components"]
            .as_object()
            .expect("components")
            .values()
        {
            let Some(obj) = part["filename"].as_str().map(|file| at.join(file)) else {
                continue;
            };
            let mtl = lines(&obj, "mtllib")
                .iter()
                .map(|m| at.join(m))
                .collect::<Vec<_>>();
            let textures = mtl.iter().flat_map(|m| lines(m, "map_Kd"));
            named.extend(textures.map(|t| at.join(t)).collect::<Vec<_>>());
            named.extend(mtl);
            named.insert(obj);
        }
        dirs.push(at);
    }
    let found: BTreeSet<PathBuf> = dirs
        .iter()
        .flat_map(|dir| std::fs::read_dir(dir).expect("a folder"))
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(named, found);
}
