//! How the focus plate stands to its target ([`focus::Form`](crate::render::Form)): where it lies, what of it is drawn, and how
//! it goes from one form to another.

use super::*;
use crate::render::focus::RIM;
use crate::render::PLATE_OUTSET;
use crate::view::prelude::{component, dioxus_elements, rsx, Element};
use crate::view::Host;

/// The corner of every target here.
const CORNER: f32 = 14.0;

/// What a target asks for: its name, its outset, whether it is flush and whether it is outlined. Last,
/// how far past it the middle of the plate's rim then is.
const FORMS: [(&str, Option<f32>, bool, bool, f32); 5] = [
    ("free", None, false, false, PLATE_OUTSET),
    ("nearer", Some(5.0), false, false, 5.0),
    ("edge", None, true, false, -RIM / 2.0),
    ("line", None, false, true, -RIM / 2.0),
    ("all", Some(5.0), true, true, -RIM / 2.0),
];

/// A target 200 wide and 40 high for each of [`FORMS`], with nothing drawn in any of them.
fn forms() -> Tree {
    let mut tree = Tree::default();
    let column = tree.create(Kind::Column);
    tree.set(column, Attr::Padding(Some(40.0)));
    tree.set(column, Attr::Gap(Some(5.0)));
    tree.append(tree.root(), column);
    for (name, outset, flush, outlined, _) in FORMS {
        let node = tree.create(Kind::Paint(None));
        tree.set(node, Attr::Width(Some(200.0)));
        tree.set(node, Attr::Height(Some(40.0)));
        tree.set(node, Attr::Focusable(Some(CORNER)));
        tree.set(node, Attr::Id(Some(name.into())));
        tree.set(node, Attr::Outset(outset));
        tree.set(node, Attr::Flush(flush));
        tree.set(node, Attr::Outlined(outlined));
        tree.append(column, node);
    }
    tree
}

/// The plate at rest lies as far past each target as that asks for, or on its edge, with the corner
/// that belongs there.
#[test]
fn a_plate_stands_as_its_target_asks() {
    let mut tree = forms();
    settle(&mut tree);
    for k in [1.0, 2.0] {
        for (name, .., past) in FORMS {
            assert!(tree.focus_on(name, &mut |_, _| false));
            for _ in 0..60 {
                crate::render::frame_begins();
                frame_at(&mut tree, (400.0, 400.0), k);
            }
            let [drawn] = crate::render::drawn()[..] else {
                panic!("one plate on {name}");
            };
            let (k, target) = (k as f32, tree.rect(name).unwrap());
            let edge = (past + RIM / 2.0) * k;
            assert_eq!(drawn.rect, target, "{name}");
            assert_eq!(drawn.plate, target.with_outset((edge, edge)), "{name}");
            assert_eq!(drawn.round, CORNER * k + edge, "{name}");
        }
    }
}

/// A plate past its target and one on its edge are glass with a shadow. A line is neither.
#[test]
fn a_line_has_no_glass_and_no_shadow() {
    for (name, ..) in FORMS {
        let mut tree = forms();
        settle(&mut tree);
        assert!(tree.focus_on(name, &mut |_, _| false));
        settle(&mut tree);
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let rect = Rect::from_wh(400.0, 300.0);
        FONTS.with(|fonts| {
            let (canvas, ui) = (surface.canvas(), &Frame::default());
            tree.frame(canvas, ui, fonts, rect, 1.0, DT, &mut |_, _| false);
        });
        let on = tree.rect(name).unwrap();
        let mut alpha = |y: f32| {
            let at = (on.center_x() as i32, y as i32);
            surface.peek_pixels().unwrap().get_color(at).a()
        };
        let line = ["line", "all"].contains(&name);
        assert_eq!(alpha(on.center_y()) == 0, line, "the glass of {name}");
        assert_eq!(alpha(on.bottom + 14.0) == 0, line, "the shadow of {name}");
        assert!(!line || alpha(on.top) > 200, "the line of {name}");
    }
}

/// The plate goes from each form to each other one by the rules, also when it turns round on its way.
/// In every frame there is one, whole, and nothing cuts it.
#[test]
fn a_plate_changes_its_form_by_the_rules() {
    let whole = |walk: &mut Walk, ms: usize| {
        for _ in 0..ms {
            walk.run(1);
            let drawn = crate::render::drawn();
            assert!(drawn.len() == 1 && drawn[0].shown == 1.0, "{drawn:?}");
            assert_eq!(crate::render::cut_plates(), [], "at {} ms", walk.ms);
        }
    };
    for k in [1.0, 1.35] {
        for (from, to) in [
            ("free", "edge"),
            ("nearer", "edge"),
            ("edge", "line"),
            ("line", "free"),
        ] {
            for ms in [60, 140, 900] {
                let mut walk = Walk::new(forms(), k, false, 1.0);
                walk.settle();
                for name in [from, to, from, to] {
                    walk.act(|t| t.focus_on(name, &mut |_, _| false));
                    whole(&mut walk, ms);
                }
                walk.settle();
            }
        }
    }
}

/// Boxes that take focus, one for each form. Each aims.
#[component]
fn Boxes() -> Element {
    rsx! {
        column { padding: 40.0, gap: 20.0,
            row {
                id: "flush", width: 200.0, height: 40.0,
                focusable: 14.0, flush: true, aims: true, onactivate: |_| {},
            }
            column {
                id: "nearer", width: 200.0, height: 40.0,
                focusable: 14.0, outset: 5.0, aims: true, onactivate: |_| {},
            }
            column {
                id: "outlined", width: 200.0, height: 40.0,
                focusable: 14.0, outlined: true, aims: true, onactivate: |_| {},
            }
        }
    }
}

/// A row and a column say how the plate stands to them as a painter does. A press on one that aims
/// brings focus there, and acts once focus is there.
#[test]
fn a_row_and_a_column_say_how_the_plate_stands() {
    let mut host = Host::new(|_: ()| Boxes());
    let canvas = skia_safe::utils::new_null_canvas();
    let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
    let frames = |host: &mut Host<()>| {
        for _ in 0..60 {
            crate::render::frame_begins();
            FONTS.with(|f| {
                let step = |_: &mut Host<()>, (): ()| ();
                Host::frame(
                    host,
                    |h| h,
                    (),
                    &canvas,
                    &ui,
                    f,
                    rect,
                    1.0,
                    1.0 / 60.0,
                    step,
                );
            });
        }
    };
    frames(&mut host);
    for (id, past) in [
        ("outlined", 0.0),
        ("nearer", 5.0 + RIM / 2.0),
        ("flush", 0.0),
    ] {
        let on = host.tree().rect(id).unwrap();
        let mut press = || {
            let press = at(
                on.center_x().into(),
                on.center_y().into(),
                PointerKind::Press,
            );
            let mut acts = false;
            host.tree().pointer(press, &mut |_, ev| {
                acts |= ev == Event::Activate;
                true
            });
            acts
        };
        assert_eq!([press(), press()], [false, true], "{id}");
        frames(&mut host);
        let plate = crate::render::drawn()[0].plate;
        assert_eq!(plate, on.with_outset((past, past)), "{id}");
    }
}
