use super::*;
use crate::input::Key;
use crate::model::HostRow;
use crate::screens::card_menu::tests::typing_leads_out;
use crate::screens::{Device, Nav, ScreenView};
use crate::testbed::Testbed;
use crate::view::{Drawn, Hosted};
use pf_client_core::menu_nav::MenuDir::{self, Down, Right, Up};
use pf_client_core::menu_nav::MenuEvent;
use punktfunk_core::quic::v2::msg::UNLOCK_PASSWORD;

const TYPED: &str = " Tr0ub4dor&3 ";

type Bed = Testbed<Hosted<Unlock>>;

fn prompt() -> Bed {
    form(false)
}

fn kid() -> ConnectIntent {
    ConnectIntent {
        profile: Some("kid".into()),
        ..ConnectIntent::to_host(&HostRow::fixture("aa11", "Den"), None)
    }
}

/// The prompt for Kid on Den, for its PIN when `pin`.
fn form(pin: bool) -> Bed {
    let unlock = Unlock::new(kid(), ("Kid".into(), "Den".into()), pin, None);
    let mut bed = Testbed::new(Hosted::of(unlock), &[]);
    bed.settle();
    bed
}

/// What the screen asks for after `ev` alone.
fn press(bed: &mut Bed, ev: MenuEvent) -> Outbox {
    bed.fx = Outbox::default();
    bed.pad(ev);
    std::mem::take(&mut bed.fx)
}

/// The value of the field's row.
fn field(bed: &mut Bed) -> Option<String> {
    bed.with(|s, ctx, _| s.props(ctx)).rows[PASSWORD]
        .value
        .clone()
}

/// Everything the prompt hands anyone else to show or speak.
fn shown(bed: &mut Bed) -> Vec<String> {
    let shows = bed.with(|s, ctx, _| s.props(ctx));
    let mut out: Vec<String> = (shows.rows.iter())
        .flat_map(|r| r.value.clone().into_iter().chain([r.spoken()]))
        .collect();
    out.extend([shows.intro, bed.screen.title()]);
    out.extend(bed.spoken());
    let field = bed.screen.edit_field();
    out.extend(field.iter().map(|f| format!("{f:?}")));
    out.extend(field.iter().map(|f| serde_json::to_string(f).unwrap()));
    out
}

/// The buffer holds what was typed, as typed; the row shows one dot per character, and no
/// row, title, announcement or host field ever carries the text.
#[test]
fn the_field_holds_the_password_and_shows_only_dots() {
    let mut bed = prompt();
    press(&mut bed, MenuEvent::Confirm);
    assert!(bed.screen.open.is_some(), "OK on the field opens it");
    bed.text(TYPED);
    assert_eq!(bed.screen.password.as_str(), TYPED, "never trimmed");
    let dots = "\u{2022}".repeat(TYPED.chars().count());
    assert_eq!(field(&mut bed).as_deref(), Some(dots.as_str()));
    // Drawn on the CPU too: the pixels come from the same rows.
    bed.frames(1);
    let host = bed.screen.edit_field().unwrap();
    assert!(host.secure && host.text.is_empty() && !host.digits);
    for line in shown(&mut bed) {
        assert!(!line.contains("Tr0ub"), "{line:?}");
    }
}

/// Back closes the field, then leaves without a dial; nothing typed goes anywhere.
#[test]
fn cancel_dials_nothing() {
    let mut bed = prompt();
    press(&mut bed, MenuEvent::Confirm);
    bed.text("secret");
    let fx = press(&mut bed, MenuEvent::Back);
    assert!(
        bed.screen.open.is_none() && fx.nav.is_none(),
        "Back puts the field away first"
    );
    let fx = press(&mut bed, MenuEvent::Back);
    assert!(matches!(fx.nav, Some(Nav::Pop)));
    assert!(fx.connect.is_none() && fx.unlock.is_none());
}

/// Sign In hands the shell the dial and a kind-1 unlock of the password as typed; the field
/// is empty after, and the switch decides "stay signed in".
#[test]
fn sign_in_dials_with_the_password_as_typed() {
    for stay in [false, true] {
        let mut bed = prompt();
        press(&mut bed, MenuEvent::Confirm);
        bed.text(TYPED);
        press(&mut bed, MenuEvent::Back);
        press(&mut bed, MenuEvent::Move(Down));
        if stay {
            press(&mut bed, MenuEvent::Confirm);
            assert!(bed.screen.stay);
        }
        press(&mut bed, MenuEvent::Move(Down));
        let fx = press(&mut bed, MenuEvent::Confirm);
        let u = fx.unlock.expect("an unlock");
        assert_eq!(u.kind, UNLOCK_PASSWORD);
        assert_eq!(u.secret.as_slice(), TYPED.as_bytes());
        assert_eq!(u.stay_signed_in, stay);
        let intent = fx.connect.expect("a dial");
        assert_eq!(intent.profile.as_deref(), Some("kid"));
        assert!(matches!(fx.nav, Some(Nav::Pop)));
        assert!(bed.screen.password.is_empty());
        assert!(!format!("{u:?}").contains("Tr0ub"), "Debug prints lengths");
    }
}

/// The keyboard's Done (Y) signs in from the open field.
#[test]
fn done_signs_in_from_the_field() {
    let mut bed = prompt();
    press(&mut bed, MenuEvent::Confirm);
    bed.text("pw");
    let fx = press(&mut bed, MenuEvent::Secondary);
    assert_eq!(fx.unlock.map(|u| u.secret.to_vec()), Some(b"pw".to_vec()));
}

/// Sign In with nothing typed opens the field instead of dialing, and a closed field has focus on
/// its row; Done on an empty field shows the shared line and stays.
#[test]
fn an_empty_password_never_dials() {
    let mut bed = prompt();
    bed.go(Down);
    bed.go(Down);
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert!(bed.screen.open.is_some() && fx.connect.is_none());
    assert_eq!(bed.screen.on, PASSWORD);
    let fx = press(&mut bed, MenuEvent::Secondary);
    assert!(fx.connect.is_none() && fx.unlock.is_none());
    assert_eq!(bed.screen.error(), Some("Enter the password."));
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some(FIELD));
}

/// The field stops at the wire's 512 bytes, so the buffer never grows away a copy.
#[test]
fn the_buffer_stops_at_the_wire_bound_without_growing() {
    let mut bed = prompt();
    press(&mut bed, MenuEvent::Confirm);
    let room = bed.screen.password.capacity();
    assert!(room >= UNLOCK_PASSWORD_MAX);
    bed.text(&"\u{e9}".repeat(300));
    assert_eq!(bed.screen.password.len(), UNLOCK_PASSWORD_MAX);
    bed.text("x");
    assert_eq!(bed.screen.password.len(), UNLOCK_PASSWORD_MAX);
    assert_eq!(bed.screen.password.capacity(), room);
}

/// A refusal's sentence stands under the field until the next try.
#[test]
fn the_hosts_sentence_is_the_error_line() {
    let said = Some("Wrong password.".to_string());
    let unlock = Unlock::new(kid(), ("Kid".into(), "Den".into()), false, said);
    let mut bed = Testbed::new(Hosted::of(unlock), &[]);
    assert_eq!(bed.screen.error(), Some("Wrong password."));
    assert_eq!(
        bed.with(|s, ctx, _| s.props(ctx)).error.as_deref(),
        Some("Wrong password.")
    );
    assert_eq!(bed.screen.title(), "Sign in as Kid");
}

/// The pad walks the three rows and stops at both ends.
#[test]
fn focus_walks_the_rows() {
    let mut bed = prompt();
    let mut at = |dir: MenuDir| {
        bed.go(dir);
        bed.screen.on
    };
    assert_eq!(at(Up), PASSWORD);
    assert_eq!(at(Down), STAY);
    assert_eq!(at(Down), SIGN_IN);
    assert_eq!(at(Down), SIGN_IN);
    assert_eq!(bed.spoken().as_deref(), Some(client::unlock_sign_in()));
}

/// Where the device's own keyboard types other fields (Steam's on a Deck, tvOS's), the
/// password still types on the tray: the pad presses its keys, and the legend is the tray's.
#[test]
fn a_password_types_on_the_tray_beside_a_system_keyboard() {
    let mut bed = prompt();
    bed.device = Device {
        system_keyboard: true,
        ..Device::test()
    };
    bed.pad(MenuEvent::Confirm);
    bed.frames(1);
    bed.pad(MenuEvent::Confirm);
    assert!(
        bed.screen.open.is_some() && bed.screen.password.len() == 1,
        "the tray typed a key"
    );
    assert!(bed.fx.connect.is_none());
    let legend = bed.with(|s, ctx, _| s.hints(ctx)).into_iter();
    let legend: Vec<String> = legend.map(|h| h.label).collect();
    assert_eq!(legend, ["Type", "Delete", "Done"]);
}

/// The PIN form takes digits alone, full-width ones too, eight at most, and shows and says
/// none of them; Done sends them as the wire carries them, and the field is empty after.
#[test]
fn the_pin_form_takes_digits_and_sends_them() {
    let mut bed = form(true);
    press(&mut bed, MenuEvent::Confirm);
    bed.frames(1);
    let host = bed.screen.edit_field().unwrap();
    assert!(host.secure && host.digits && host.text.is_empty());
    assert_eq!(
        (host.label.as_str(), bed.screen.title()),
        ("PIN", "Sign in as Kid".into())
    );
    bed.text("2a4\u{FF16}8 13579");
    assert_eq!(bed.screen.password.as_str(), "24\u{FF16}81357");
    assert_eq!(
        field(&mut bed).as_deref(),
        Some("\u{2022}".repeat(8).as_str())
    );
    for line in shown(&mut bed) {
        assert!(!line.contains("24") && !line.contains("1357"), "{line:?}");
    }
    assert_eq!(bed.spoken().as_deref(), Some("PIN, entered"));
    let fx = press(&mut bed, MenuEvent::Secondary);
    let u = fx.unlock.expect("an unlock");
    assert_eq!(
        (u.kind, u.secret.as_slice()),
        (UNLOCK_PASSWORD, &b"24681357"[..])
    );
    assert!(bed.screen.password.is_empty() && fx.connect.is_some());
}

#[test]
fn every_stop_shows_the_plate_and_leads_out() {
    for pin in [true, false] {
        typing_leads_out(|| form(pin), &[FIELD, "stay", "sign in"]);
    }
}

/// Return on a hardware keyboard closes the field, and the next one signs in.
#[test]
fn a_second_return_signs_in() {
    let mut bed = prompt();
    press(&mut bed, MenuEvent::Confirm);
    bed.text("pw");
    bed.key(Key::Return);
    assert!(bed.screen.open.is_none() && bed.fx.unlock.is_none());
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("sign in"));
}

/// A PIN short of four digits stays in the field with the line that says why.
#[test]
fn a_short_pin_never_dials() {
    let mut bed = form(true);
    press(&mut bed, MenuEvent::Confirm);
    bed.text("246");
    let fx = press(&mut bed, MenuEvent::Secondary);
    assert!(fx.connect.is_none() && fx.unlock.is_none());
    assert_eq!(bed.screen.error(), Some("A PIN is 4 to 8 digits."));
    assert_eq!(bed.screen.password.as_str(), "246");
}

/// A PIN types on a number pad, 1 first, and a password on the letters, q first. Moving through
/// the pad keeps the screen reader on the field, which never reads what was typed.
#[test]
fn the_pin_tray_is_a_number_pad() {
    for (pin, first) in [(true, "1"), (false, "q")] {
        let mut bed = form(pin);
        press(&mut bed, MenuEvent::Confirm);
        bed.frames(1);
        press(&mut bed, MenuEvent::Confirm);
        assert_eq!(bed.screen.password.as_str(), first, "pin {pin}");
    }
    let mut bed = form(true);
    press(&mut bed, MenuEvent::Confirm);
    bed.frames(1);
    for dir in [Down, Right, Down] {
        bed.go(dir);
    }
    press(&mut bed, MenuEvent::Confirm);
    assert_eq!(bed.screen.password.as_str(), "8");
    assert_eq!(bed.spoken().as_deref(), Some("PIN, entered"));
}

/// The keyboard rises under the rows and sinks again, from either way to close it.
#[test]
fn the_keyboard_comes_and_goes_by_the_rules() {
    let open = || {
        let mut bed = prompt();
        bed.settle();
        bed.pad(MenuEvent::Confirm);
        bed
    };
    let steps: [fn(&mut Bed); 3] = [
        |bed| _ = bed.text("secret"),
        |bed| _ = bed.key(Key::Return),
        |bed| _ = bed.go(Down),
    ];
    Testbed::walk(open, 400, &steps);
}
