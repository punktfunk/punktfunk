//! A row of choices, drawn as pills, over a notice whose button leads elsewhere.

use super::*;
use crate::theme::Tone;
use crate::view::kit::{Notice, Pill};
use crate::widgets::{Look, Size};

const WORDS: [&str; 3] = ["Recent", "A-Z", "Size"];

/// The chosen one of [`WORDS`], and what focus reached.
struct Choices {
    chosen: usize,
    /// A press on one is OK only where focus is on it.
    aims: bool,
    reached: Vec<&'static str>,
}

struct On(&'static str);

impl ScreenState for Choices {
    type Msg = On;

    fn step(&mut self, On(what): On, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        self.reached.push(what);
        None
    }

    fn title(&self) -> String {
        "Choices".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

#[component]
fn Row_(chosen: usize, aims: Option<Option<&'static str>>) -> Element {
    rsx! {
        row { gap: 6,
            for (i, word) in WORDS.into_iter().enumerate() {
                Pill {
                    key: "{word}",
                    id: word,
                    size: Size::Filter,
                    label: word,
                    chosen: i == chosen,
                    aims: aims.map(|on| on == Some(word)),
                    onpress: |()| send(On("OK")),
                    onfocus: move |()| send(On(word)),
                }
            }
        }
        Notice {
            title: "No games",
            buttons: vec!["Retry".to_owned()],
            id: "retry",
            onfocus: |_| send(On("Retry")),
        }
    }
}

impl Drawn for Choices {
    type Props = Row_Props;
    const COMPONENT: fn(Row_Props) -> Element = Row_;

    fn props(&self, _: &Ctx) -> Row_Props {
        Row_Props {
            chosen: self.chosen,
            aims: self.aims.then(|| self.reached.last().copied()),
        }
    }
}

/// A choice draws its words alone, in the ink of what it is, and shows that it has focus. It says so
/// too, as a notice's button does.
#[test]
fn a_choice_is_its_words_in_the_ink_of_its_state() {
    let choices = Choices {
        chosen: 1,
        aims: false,
        reached: Vec::new(),
    };
    let mut bed = Testbed::new(Hosted::of(choices), &[]);
    crate::textprobe::set_bare(true);
    bed.settle();
    bed.go(Down);
    bed.settle();
    let shot = Shot::of(&mut bed);
    let places = WORDS.map(|w| bed.place(w));
    let (ui, fonts) = (&bed.ui, crate::theme::test_fonts(&[]));
    let mut left = 0.0;
    for (i, at) in places.into_iter().enumerate() {
        let ink = match i {
            1 => ui.on_accent(),
            _ => ui.ink(Tone::SECOND),
        };
        let pill = crate::widgets::Pill::new(Size::Filter, Look::Quiet, WORDS[i]).ink(ink);
        let wide = pill.measure(&fonts, 1.0) as f32;
        let room = Rect::from_xywh(left, at.top, wide, at.height());
        left += wide + 6.0;
        bed.surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
        pill.content(bed.surface.canvas(), ui, &fonts, room, 1.0);
        let own = Shot::read(&mut bed.surface);
        assert!(shot.brightest(at) > 0, "{} shows", WORDS[i]);
        assert!(shot.same(&own, at), "{}", WORDS[i]);
    }
    bed.go(Up);
    bed.settle();
    let on = bed.focus().unwrap();
    let at = bed.place(&on);
    assert!(!Shot::of(&mut bed).same(&shot, at), "focus shows on {on}");
    crate::textprobe::set_bare(false);
    assert_eq!(bed.screen.reached, ["Recent", "Retry", &*on]);
}

/// A press on a choice that aims brings focus there, and is OK where focus is.
#[test]
fn a_press_on_a_choice_that_aims_is_ok_once_it_has_focus() {
    for (aims, heard) in [(false, ["Size", "OK"]), (true, ["Recent", "Size"])] {
        let choices = Choices {
            chosen: 1,
            aims,
            reached: Vec::new(),
        };
        let mut bed = Testbed::new(Hosted::of(choices), &[]);
        bed.frames(1);
        let at = bed.place("Size").center();
        assert!(bed.point(at, crate::pointer::PointerKind::Press));
        assert!(
            bed.screen.reached.ends_with(&heard),
            "{:?}",
            bed.screen.reached
        );
        bed.frames(1);
        bed.point(at, crate::pointer::PointerKind::Press);
        assert!(bed.screen.reached.ends_with(&["OK"]), "{aims}");
    }
}

#[component]
fn Fitted(fit: f64) -> Element {
    rsx! {
        Pill { size: Size::Chip, look: Look::Video, label: "End stream", fit }
    }
}

/// A pill of half its size on a screen of twice the scale is the same as a whole one on this screen,
/// down to its words.
#[test]
fn a_smaller_pill_is_one_of_a_smaller_scale() {
    let draw = |fit: f64, k: f64| {
        let mut host = Host::new(Fitted);
        let (ui, rect) = (Frame::default(), Rect::from_wh(200.0, 60.0));
        let mut surface = skia_safe::surfaces::raster_n32_premul((200, 60)).unwrap();
        let canvas = surface.canvas();
        let (props, fonts) = (FittedProps { fit }, crate::theme::test_fonts(&[]));
        let step = |_: &mut Host<FittedProps>, _: ()| FittedProps { fit };
        Host::frame(
            &mut host,
            |h| h,
            props,
            canvas,
            &ui,
            &fonts,
            rect,
            k,
            0.0,
            step,
        );
        Shot::read(&mut surface)
    };
    let (small, whole) = (draw(0.5, 2.0), draw(1.0, 1.0));
    let all = Rect::from_wh(200.0, 60.0);
    assert!(whole.brightest(all) > 200, "it shows");
    assert!(small.same(&whole, all));
}
