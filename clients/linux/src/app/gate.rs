//! The trust dialogs in front of a connect: TOFU, the SPAKE2 PIN ceremony, delegated
//! (request-access) approval, and joining through an invite. The trust gate itself is
//! `Connect::gate`; `AppModel::gate` opens these surfaces for it, each resolving into typed
//! [`AppMsg`]s.

use crate::app::{AppModel, AppMsg};
use crate::hosts::ConnectRequest;
use crate::store::Store;
use crate::trust;
use adw::prelude::*;
use gtk::glib;
use pf_client_core::connect::HostTarget;
use pf_client_core::orchestrate::{wake_and_wait, wake_parked_line, WhoPlays, Woken};
use pf_l10n::{client, common, desktop};
use relm4::prelude::*;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Offers to keep this device's Wi-Fi on one access point during a stream. Any answer is kept,
/// Escape as a no, so neither this app nor the console asks again.
pub fn wifi_lock_dialog(window: &adw::ApplicationWindow, store: Rc<Store>) {
    let dialog = adw::AlertDialog::new(
        Some(client::player_wifi_lock_offer_title()),
        Some(client::player_wifi_lock_offer_body()),
    );
    dialog.add_responses(&[
        ("decline", client::player_wifi_lock_offer_decline()),
        ("lock", client::player_wifi_lock_offer_confirm()),
    ]);
    dialog.set_response_appearance("lock", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("lock"));
    dialog.set_close_response("decline");
    dialog.connect_response(None, move |_, response| {
        store.update_settings(|s| s.answer_wifi_lock(response == "lock"));
    });
    dialog.present(Some(window));
}

/// The waiting dialog plus its Cancel handler. Both halves are needed to dismiss it: a bare
/// `close()` emits the close response, so the dialog must be disconnected first or the code
/// path that closes it fires the user's own Cancel.
pub type WaitingSlot = Rc<std::cell::RefCell<Option<(adw::AlertDialog, glib::SignalHandlerId)>>>;

/// Wake-and-wait: the FALLBACK after a failed dial to a non-advertising saved host with a
/// known MAC (`AppMsg::WakeConnect` dials first — mDNS absence ≠ unreachable). The wait is
/// [`wake_and_wait`] on a worker thread, and a woken host's connect goes back into the trust
/// gate ([`AppMsg::Woken`]). The "Waking…" dialog offers Cancel; on a timeout it parks with
/// Retry, a fresh wake of the same request.
pub fn wake_and_connect(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    req: ConnectRequest,
) {
    let (waiting, cancel) = waking_dialog(window, &req.host.name);
    let (tx, rx) = async_channel::bounded(1);
    let host = req.host.clone();
    std::thread::spawn(move || {
        let woken = wake_and_wait(&host, |_| !cancel.load(Ordering::SeqCst));
        let _ = tx.send_blocking(woken);
    });
    let (window, sender) = (window.clone(), sender.clone());
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Woken::At(at)) => {
                waiting.close();
                sender.input(AppMsg::Woken {
                    key: req.card_key(),
                    at,
                });
            }
            Ok(Woken::TimedOut) => {
                // Park in the same dialog. Cancel stays its close response.
                waiting.set_heading(Some(&wake_parked_line(&req.host.name)));
                waiting.set_body(client::dial_wake_parked_hint());
                waiting.add_response("retry", common::common_retry());
                waiting.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
                waiting.set_default_response(Some("retry"));
                waiting.connect_response(Some("retry"), move |_, _| {
                    wake_and_connect(&window, &sender, req.clone())
                });
            }
            Ok(Woken::Stopped) | Err(_) => {
                waiting.close();
            }
        }
    });
}

/// The "Waking…" dialog over `window`, and the flag its Cancel trips.
fn waking_dialog(
    window: &adw::ApplicationWindow,
    name: &str,
) -> (adw::AlertDialog, Arc<AtomicBool>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let waiting = adw::AlertDialog::new(
        Some(&client::dial_waking(name)),
        Some(&desktop::desktop_dial_wake_sent(name)),
    );
    waiting.add_responses(&[("cancel", common::common_cancel())]);
    waiting.set_close_response("cancel");
    let stop = cancel.clone();
    waiting.connect_response(Some("cancel"), move |_, _| {
        stop.store(true, Ordering::SeqCst)
    });
    waiting.present(Some(window));
    (waiting, cancel)
}

/// First contact with a discovered host that opted into TOFU: show the fingerprint the dial
/// holds the host to and let the user trust it, run the PIN ceremony instead, or walk away.
/// Trusting starts a session pinned to the advertised fingerprints; it persists once the child
/// proves the host holds that identity (`AppMsg::SessionReady` with `tofu`).
pub fn tofu_dialog(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    req: ConnectRequest,
) {
    let fp = req.host.pin_or_empty().to_string();
    let dialog = adw::AlertDialog::new(
        Some(client::trust_title()),
        Some(&format!(
            "{}\n\n{}",
            client::trust_first_connection(format!("{}:{}", req.host.addr, req.host.port)),
            client::trust_explain()
        )),
    );
    let fp_label = gtk::Label::new(Some(&trust::grouped(&req.host.shown_fp())));
    fp_label.add_css_class("monospace");
    fp_label.set_selectable(true);
    fp_label.set_justify(gtk::Justification::Center);
    fp_label.set_halign(gtk::Align::Center);
    dialog.set_extra_child(Some(&fp_label));
    dialog.add_responses(&[
        ("cancel", common::common_cancel()),
        ("pair", client::pair_use_pin()),
        ("trust", client::trust_accept()),
    ]);
    dialog.set_response_appearance("trust", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("trust"));
    dialog.set_close_response("cancel");
    let sender = sender.clone();
    dialog.connect_response(None, move |_, response| match response {
        "trust" => sender.input(AppMsg::StartSession {
            key: req.card_key(),
            fp_hex: fp.clone(),
            tofu: true,
            // A link's `as=`, as a dial of a pinned host names it.
            dial: WhoPlays {
                profile: req.profile.clone().map(Some),
                ..WhoPlays::default()
            },
            name: None,
        }),
        "pair" => sender.input(AppMsg::Pair(req.clone())),
        _ => {}
    });
    dialog.present(Some(window));
}

/// The SPAKE2 ceremony: the host is armed and displays a 4-digit PIN; proving knowledge
/// of it pins the host's certificate (and registers ours) with no offline-guessable
/// transcript. Success saves the request's host as paired, with its MACs. A link's request
/// goes on into its connect ([`AppMsg::Paired`]).
pub fn pin_dialog(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    identity: (String, String),
    req: ConnectRequest,
) {
    pin_dialog_saying(window, sender, identity, req, client::pair_intro_pin_only());
}

/// [`pin_dialog`] with `body` over the fields.
fn pin_dialog_saying(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    identity: (String, String),
    req: ConnectRequest,
    body: &str,
) {
    let entry = gtk::Entry::builder()
        .input_purpose(gtk::InputPurpose::Digits)
        .placeholder_text(client::pair_pin_placeholder())
        .activates_default(true)
        .build();
    // The label the HOST stores this client under — prefilled with the hostname.
    let name_entry = gtk::Entry::builder()
        .text(glib::host_name().as_str())
        .activates_default(true)
        .build();
    let name_caption = gtk::Label::new(Some(client::pair_device_name()));
    name_caption.add_css_class("caption");
    name_caption.add_css_class("dim-label");
    name_caption.set_halign(gtk::Align::Start);
    let fields = gtk::Box::new(gtk::Orientation::Vertical, 6);
    fields.append(&name_caption);
    fields.append(&name_entry);
    let pin_caption = gtk::Label::new(Some(client::pair_pin()));
    pin_caption.add_css_class("caption");
    pin_caption.add_css_class("dim-label");
    pin_caption.set_halign(gtk::Align::Start);
    fields.append(&pin_caption);
    fields.append(&entry);
    let dialog = adw::AlertDialog::new(Some(&client::pair_title(&req.host.name)), Some(body));
    dialog.set_extra_child(Some(&fields));
    dialog.add_responses(&[
        ("cancel", common::common_cancel()),
        ("pair", client::pair_action()),
    ]);
    dialog.set_response_appearance("pair", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("pair"));
    dialog.set_close_response("cancel");
    let sender = sender.clone();
    dialog.connect_response(Some("pair"), move |_, _| {
        let pin = entry.text().to_string();
        let req = req.clone();
        let identity = identity.clone();
        let sender = sender.clone();
        let (tx, rx) = async_channel::bounded::<Result<trust::Paired, String>>(1);
        let device = name_entry.text().trim().to_string();
        let name = if device.is_empty() {
            glib::host_name().to_string()
        } else {
            device
        };
        let host = req.host.clone();
        std::thread::spawn(move || {
            // Cause-specific wording (wrong PIN vs not-armed vs unreachable vs a typed host
            // rejection) — never blame the PIN for a dead network path.
            let at = trust::listed_at(&trust::KnownHosts::load(), &host);
            let result = trust::pair_and_save(&at, &identity, &pin, &name)
                .map_err(|e| trust::pair_error_message(&e));
            let _ = tx.send_blocking(result);
        });
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(paired)) => report_paired(&sender, &req, paired),
                Ok(Err(msg)) => sender.input(AppMsg::Toast(msg)),
                Err(_) => {}
            }
        });
    });
    dialog.present(Some(window));
}

/// Says that `req`'s host is paired. A link's request goes on into its connect.
fn report_paired(sender: &ComponentSender<AppModel>, req: &ConnectRequest, paired: trust::Paired) {
    let link = req.from_link;
    sender.input(AppMsg::Toast(match &paired.saved {
        Ok(()) if link => desktop::desktop_pair_paired_connecting().into(),
        Ok(()) => client::pair_paired(&req.host.name),
        Err(e) => client::pair_saved_failed(format!("{e:#}")),
    }));
    if link {
        sender.input(AppMsg::Paired {
            key: req.card_key(),
            fp_hex: paired.fp_hex,
        });
    }
}

/// A fresh host that requires pairing: "Request access" (wait for the operator to click
/// Approve in the host's console — delegated approval) or the PIN ceremony. `offers` is the
/// route's `TrustRoute::offers_request`: without it, Request access pairs by PIN.
pub fn approval_dialog(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    waiting_slot: WaitingSlot,
    identity: (String, String),
    req: ConnectRequest,
    offers: bool,
) {
    let dialog = adw::AlertDialog::new(
        Some(client::pair_required_title()),
        Some(&format!(
            "{}\n\n{}",
            client::pair_required_body(&req.host.name),
            client::pair_intro()
        )),
    );
    dialog.add_responses(&[
        ("cancel", common::common_cancel()),
        ("pin", client::pair_use_pin()),
        ("request", client::pair_request_access()),
    ]);
    dialog.set_response_appearance("request", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("request"));
    dialog.set_close_response("cancel");
    let parent = window.clone();
    let window = window.clone();
    let sender = sender.clone();
    dialog.connect_response(None, move |_, response| match response {
        "request" => request_access(
            &window,
            &sender,
            waiting_slot.clone(),
            identity.clone(),
            req.clone(),
            offers,
        ),
        "pin" => sender.input(AppMsg::Pair(req.clone())),
        _ => {}
    });
    dialog.present(Some(&parent));
}

/// The widget name of an open [`join_dialog`].
const JOIN_DIALOG: &str = "pf-join";

/// The screen an invite link opens, before anything is sent: what joining does, who learns
/// this device's address, and Join, which connects. The host's name is the link's text, which
/// the dialog shows as written: it reads no markup unless told to. It takes the place of the
/// question another invite left open.
pub fn join_dialog(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    req: ConnectRequest,
) {
    let Some(invite) = &req.host.invite else {
        return;
    };
    let words = invite.join_words(&req.host.name);
    let body = format!("{}\n\n{}", words.approval, words.address);
    if let Some(open) = (window.visible_dialog()).filter(|d| d.widget_name() == JOIN_DIALOG) {
        open.force_close();
    }
    let dialog = adw::AlertDialog::new(Some(&words.title), Some(&body));
    dialog.set_widget_name(JOIN_DIALOG);
    if let Some(label) = words.privacy_policy {
        let link = gtk::LinkButton::with_label(trust::PRIVACY_POLICY_URL, label);
        dialog.set_extra_child(Some(&link));
    }
    dialog.add_responses(&[("cancel", common::common_cancel()), ("join", words.join)]);
    let sender = sender.clone();
    dialog.connect_response(Some("join"), move |_, _| {
        sender.input(AppMsg::Connect(req.clone()));
    });
    present_leading(window, &dialog, "join");
}

/// A join that did not get in: `msg` says why. `again` offers the same join once more.
pub fn not_joined_dialog(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    req: ConnectRequest,
    msg: &str,
    again: bool,
) {
    let title = client::join_failed_title(&req.host.name);
    let dialog = adw::AlertDialog::new(Some(&title), Some(msg));
    dialog.add_responses(&[("cancel", common::common_close())]);
    if !again {
        return present_leading(window, &dialog, "cancel");
    }
    dialog.add_responses(&[("retry", common::common_retry())]);
    let sender = sender.clone();
    dialog.connect_response(Some("retry"), move |_, _| {
        sender.input(AppMsg::Connect(req.clone()));
    });
    present_leading(window, &dialog, "retry");
}

/// Presents `dialog` with `lead` as its default and focused button and Escape as "cancel".
/// Without the focus set here, a link among the dialog's content takes it, and Enter opens the
/// link.
fn present_leading(window: &adw::ApplicationWindow, dialog: &adw::AlertDialog, lead: &str) {
    if lead != "cancel" {
        dialog.set_response_appearance(lead, adw::ResponseAppearance::Suggested);
    }
    dialog.set_default_response(Some(lead));
    dialog.set_close_response("cancel");
    dialog.set_focus(dialog.default_widget().as_ref());
    dialog.present(Some(window));
}

/// The "Waiting for approval" dialog over `window`, filed in `waiting_slot`; its Cancel runs
/// `on_cancel`. `close()` emits the close response, so whoever closes it disconnects the
/// handler first ([`super::connect::Flight::close_waiting`]). `code` is the one the host's
/// operator sees beside this device, `None` until the host reports it ([`show_code`]): a small
/// check for one who is at hand, and large with a Copy button for one who sent an invite, who
/// has to be sent it.
pub fn present_waiting(
    window: &adw::ApplicationWindow,
    waiting_slot: &WaitingSlot,
    host: &HostTarget,
    code: Option<String>,
    on_cancel: impl Fn() + 'static,
) -> adw::AlertDialog {
    let words = (host.invite.as_ref()).map(|i| i.join_words(&host.name));
    let body = match &words {
        Some(w) => format!("{}\n\n{}", w.send_code, w.starts_itself),
        None => client::dial_approve_no_pin(&host.name),
    };
    let waiting = adw::AlertDialog::new(Some(client::pair_waiting_for_approval()), Some(&body));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    waiting.set_extra_child(Some(&content));
    content.append(&spinner());
    match (code, words) {
        (Some(code), Some(words)) => {
            let label = gtk::Label::builder()
                .label(&code)
                .css_classes(["title-1", "numeric"])
                .selectable(true)
                .build();
            let said = client::pair_device_code(&code);
            label.update_property(&[gtk::accessible::Property::Label(&said)]);
            let copy = gtk::Button::builder()
                .label(words.copy_code)
                .halign(gtk::Align::Center)
                .css_classes(["pill"])
                .build();
            // The dialog dims the window's toasts, so the button itself says that it copied.
            copy.connect_clicked(move |b| {
                b.clipboard().set_text(&code);
                b.set_label(words.code_copied);
            });
            content.prepend(&copy);
            content.prepend(&label);
            // The selectable code takes the focus otherwise, and Enter there is Cancel.
            waiting.set_focus(Some(&copy));
        }
        (Some(code), None) => show_code(&waiting, &code),
        (None, _) => {}
    }
    present_wait(window, waiting_slot, waiting, on_cancel)
}

/// Puts `code` over the spinner of a wait from [`present_waiting`], for an operator at hand.
fn show_code(waiting: &adw::AlertDialog, code: &str) {
    let label = gtk::Label::builder()
        .label(client::pair_device_code(code))
        .css_classes(["monospace"])
        .build();
    if let Some(content) = waiting.extra_child().and_downcast::<gtk::Box>() {
        content.prepend(&label);
    }
}

/// The "Connecting to …" dialog of a join: a host joined for the first time has no card to show
/// the connect on.
pub fn present_connecting(
    window: &adw::ApplicationWindow,
    waiting_slot: &WaitingSlot,
    host_name: &str,
    on_cancel: impl Fn() + 'static,
) {
    let line = client::dial_connecting_to(host_name);
    let dialog = adw::AlertDialog::new(Some(&line), None);
    dialog.set_extra_child(Some(&spinner()));
    present_wait(window, waiting_slot, dialog, on_cancel);
}

fn spinner() -> adw::Spinner {
    let spinner = adw::Spinner::new();
    spinner.set_size_request(32, 32);
    spinner
}

/// Gives the wait dialog `waiting` its Cancel, files it in `waiting_slot` as [`present_waiting`]
/// says, and presents it.
pub(super) fn present_wait(
    window: &adw::ApplicationWindow,
    waiting_slot: &WaitingSlot,
    waiting: adw::AlertDialog,
    on_cancel: impl Fn() + 'static,
) -> adw::AlertDialog {
    waiting.add_responses(&[("cancel", common::common_cancel())]);
    waiting.set_close_response("cancel");
    let handler = waiting.connect_response(Some("cancel"), move |_, _| on_cancel());
    waiting.present(Some(window));
    *waiting_slot.borrow_mut() = Some((waiting.clone(), handler));
    waiting
}

/// The no-PIN "request access" flow: ask the host, which parks the request until the
/// operator approves it in the console, under a cancelable "waiting" dialog. Approval
/// saves the request's host as paired, with its MACs; only a link's goes on to stream. A host
/// that takes a PIN only answers at once, and its words head the PIN dialog. The dialog shows
/// the device's code once the host holds the request.
///
/// The host is held to its advertised fingerprints (defence against an impostor while we wait),
/// so one the route offers no request for (`offers`), a typed one among them, pairs with a PIN.
fn request_access(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    waiting_slot: WaitingSlot,
    identity: (String, String),
    req: ConnectRequest,
    offers: bool,
) {
    if !offers {
        sender.input(AppMsg::Toast(desktop::desktop_pair_no_advert().into()));
        sender.input(AppMsg::Pair(req));
        return;
    }
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let waiting = {
        let cancel = cancel.clone();
        present_waiting(window, &waiting_slot, &req.host, None, move || {
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        })
    };

    enum Heard {
        Code(String),
        Answer(Result<trust::Paired, punktfunk_core::PunktfunkError>),
    }
    let (tx, rx) = async_channel::unbounded();
    let host = req.host.clone();
    let asked = cancel.clone();
    let pin_identity = identity.clone();
    std::thread::spawn(move || {
        let device = trust::device_name();
        let held = tx.clone();
        let on_pending = move |code| {
            let _ = held.send_blocking(Heard::Code(code));
        };
        let r = trust::request_access_and_save(&host, &identity, &device, Some(asked), on_pending);
        let _ = tx.send_blocking(Heard::Answer(r));
    });
    let (sender, window) = (sender.clone(), window.clone());
    glib::spawn_future_local(async move {
        let result = loop {
            match rx.recv().await {
                Ok(Heard::Code(code)) => show_code(&waiting, &code),
                Ok(Heard::Answer(result)) => break result,
                Err(_) => return,
            }
        };
        // A later request may own the slot by now; only close this one's dialog.
        let mine = waiting_slot.borrow_mut().take_if(|(w, _)| *w == waiting);
        if let Some((w, handler)) = mine {
            w.disconnect(handler);
            w.close();
        }
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        match result {
            Ok(paired) => report_paired(&sender, &req, paired),
            Err(e) => {
                let said = trust::access_error_message(&e);
                if trust::request_needs_pin(&e) {
                    pin_dialog_saying(&window, &sender, pin_identity, req, &said);
                } else {
                    sender.input(AppMsg::Toast(said));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::connect::Flight;

    /// Closing the Wi-Fi offer is a no, and the no is kept. `PUNKTFUNK_CONFIG_DIR` must name a
    /// scratch folder.
    #[test]
    #[ignore = "needs a Wayland/X display"]
    fn a_closed_wifi_offer_is_a_no() {
        assert!(gtk::init().is_ok() && adw::init().is_ok(), "no display");
        assert!(std::env::var_os("PUNKTFUNK_CONFIG_DIR").is_some());
        let settle = || {
            for _ in 0..25 {
                while glib::MainContext::default().iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let store = Store::open();
        store.update_settings(|s| {
            s.reset_to_defaults();
            s.note_wifi_scan_stall()
        });
        assert!(store.settings().wifi_lock_asks());
        let window = adw::ApplicationWindow::builder()
            .content(&gtk::Button::with_label("a host"))
            .build();
        window.present();
        settle();
        wifi_lock_dialog(&window, store.clone());
        settle();
        window.visible_dialog().expect("the offer is up").close();
        settle();
        let kept = pf_client_core::trust::Settings::load();
        assert!(!kept.wifi_lock && !kept.wifi_lock_asks());
    }

    /// The wait on an invite follows the "Connecting…" one. It puts the focus on its Copy button,
    /// so Enter copies the code exactly as it is displayed and the button says so.
    #[test]
    #[ignore = "needs a Wayland/X display"]
    fn the_join_code_copies_as_displayed() {
        assert!(gtk::init().is_ok() && adw::init().is_ok(), "no display");
        // A dialog takes its focus a few frames after it is presented.
        let settle = || {
            for _ in 0..50 {
                while glib::MainContext::default().iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let content = gtk::Button::with_label("a host");
        let window = adw::ApplicationWindow::builder().content(&content).build();
        window.present();
        settle();
        let mut host = HostTarget::typed("Desk".into(), "10.0.0.2".into(), 9777);
        host.invite = Some(Box::new(trust::HostInvite {
            server: "a.example".into(),
            code: [0; 20],
            pq: [0; 32],
            rejoin: None,
            ended: false,
        }));
        let code = || Some("4F2A 91C3 07BE D512".to_string());
        let flight = Flight::default();
        present_connecting(&window, &flight.waiting, &host.name, || {});
        settle();
        flight.close_waiting();
        let waiting = present_waiting(&window, &flight.waiting, &host, code(), || {});
        settle();

        let button = gtk::prelude::RootExt::focus(&window)
            .and_downcast::<gtk::Button>()
            .expect("a button has the focus");
        assert_eq!(button.label().as_deref(), Some(client::join_copy_code()));
        button.emit_clicked();
        assert_eq!(button.label().as_deref(), Some(client::join_code_copied()));
        let copied = button.clipboard().content().expect("a copied text");
        let copied = copied.value(glib::Type::STRING).unwrap();
        let shown = (waiting.extra_child().unwrap().first_child())
            .and_downcast::<gtk::Label>()
            .expect("the code's label");
        assert_eq!(copied.get::<String>().unwrap(), shown.text().as_str());
    }
}
