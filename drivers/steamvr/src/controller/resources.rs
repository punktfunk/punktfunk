//! The driver's `resources` folder against [`SENSE`] and [`TOUCH`]: the input profile names what the
//! driver creates, the remapping file turns each input into the one in its place and leaves no Touch
//! name behind, and every path leads somewhere.
//! `scripts/ci/check-steamvr-driver.sh` checks that a built driver folder holds these files.

use super::tests::activated;
use super::{Kind, HAPTIC, SENSE, TOUCH};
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
            ("@/trigger", "@/trigger_sensor"),
            ("@/grip", "@/grip_sensor"),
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
            ("@/trigger", "@/trigger_sensor"),
            ("@/grip", "@/grip_sensor"),
            ("@/thumbstick", "@/joystick"),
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
            ("@/trigger", "@/trigger_sensor"),
            ("@/grip", "@/grip_sensor"),
            ("@/pinch", "@/trigger_sensor"),
            ("@/thumbstick", "@/joystick"),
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
            ("@/trigger", "@/trigger_sensor"),
            ("@/grip", "@/grip_sensor"),
            ("@/trackpad", "@/joystick"),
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
            ("@/select", "@/trigger_sensor"),
            ("left/menu", "left/create"),
            ("right/menu", "right/options"),
        ],
    ),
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

/// Every path to a file names one, no file is in the folder unnamed, and each hand has its icons.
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
    let found: BTreeSet<PathBuf> = ["", "input", "icons"]
        .iter()
        .flat_map(|dir| std::fs::read_dir(folder().join(dir)).expect("a folder"))
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(named, found);
}
