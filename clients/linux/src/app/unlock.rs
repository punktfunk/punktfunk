//! The prompt in front of a dial to a profile on a person's own account, which asks for its
//! password, or to a locked profile, which asks for its PIN; and its return when the host
//! refuses the unlock. The rules are `pf_client_core::unlock`. Linux has no device keys, so the
//! prompt's one switch is "Stay signed in on this device".

use super::*;
use pf_client_core::profiles::{self, Relisted};
use pf_client_core::unlock::{self, Gate};
use pf_l10n::{client, common};
use punktfunk_core::quic::v2::msg::Zeroizing;

impl AppModel {
    /// Dials as `id` (`None` names none) once `row`'s unlock allows: the password prompt
    /// first where the profile needs one, else at once. `redial` marks the one retry after an
    /// unknown-profile refusal.
    pub(super) fn dial_unlocked(
        &self,
        req: ConnectRequest,
        fp_hex: String,
        id: Option<String>,
        row: Option<&ProfileRow>,
        redial: bool,
        sender: &ComponentSender<Self>,
    ) {
        if let Some(row) = row
            && let Gate::Prompt { error } = unlock::before_dial(row.unlock, false)
        {
            return self.unlock_prompt(req, fp_hex, row.clone(), redial, error, sender);
        }
        // With no row, as when the list came late, only the saved pick can name the profile.
        let saved = (self.store.hosts().find_by_fp(&fp_hex)).and_then(|h| h.profile.clone());
        let name = match row {
            Some(row) => Some(row.display_name.clone()),
            None => (saved.filter(|p| Some(&p.id) == id.as_ref())).map(|p| p.display_name),
        };
        sender.input(AppMsg::StartSession {
            key: req.card_key(),
            fp_hex,
            tofu: false,
            dial: WhoPlays {
                profile: Some(id),
                redial,
                ..WhoPlays::default()
            },
            name,
        });
    }

    /// The host closed profile `id`'s dial with `ProfileLocked`; `sent`: it carried an
    /// unlock. Its list is read again for the profile's row, then the prompt opens with `error`.
    pub(super) fn reask_unlock(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        id: String,
        error: Option<String>,
        sent: bool,
        sender: &ComponentSender<Self>,
    ) {
        let key = req.card_key();
        if !self.flights.hold(&key) {
            return self
                .hosts
                .emit(HostsMsg::ShowError(error.unwrap_or_else(|| {
                    trust::connect_reject_message(
                        punktfunk_core::reject::RejectReason::ProfileLocked,
                    )
                })));
        }
        self.show_card(&key);
        self.fetch_profiles(req, fp_hex, sender, move |req, fp_hex, listed| {
            AppMsg::UnlockReasked {
                req,
                fp_hex,
                id,
                error,
                sent,
                listed,
            }
        });
    }

    /// The prompt for the refused profile ([`unlock::after_refusal`]; without device keys it
    /// is always the prompt). One the host no longer lists, or a list that didn't load,
    /// leaves the refusal on the banner.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn unlock_reasked(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        id: String,
        error: Option<String>,
        sent: bool,
        listed: Option<Option<Vec<ProfileRow>>>,
        sender: &ComponentSender<Self>,
    ) {
        let key = req.card_key();
        self.flights.release(&key);
        self.show_card(&key);
        match profiles::relist(&id, || listed) {
            Relisted::Listed(row) => {
                let error = match unlock::after_refusal(row.unlock, None, sent, error) {
                    Gate::Prompt { error } => error,
                    Gate::Dial | Gate::Key => None,
                };
                self.unlock_prompt(req, fp_hex, *row, false, error, sender)
            }
            Relisted::Gone | Relisted::Unknown => {
                self.flights.of(&key).connect = None;
                self.hosts
                    .emit(HostsMsg::ShowError(error.unwrap_or_else(|| {
                        trust::connect_reject_message(
                            punktfunk_core::reject::RejectReason::ProfileLocked,
                        )
                    })))
            }
        }
    }

    /// The prompt: a masked field for the password, or the PIN where `row` is locked, the one
    /// switch (off), and `error` from the host above the field. Sign In spawns the session with
    /// the unlock on its stdin; what was typed is wiped then. Cancel and Escape dial nothing.
    pub(super) fn unlock_prompt(
        &self,
        req: ConnectRequest,
        fp_hex: String,
        row: ProfileRow,
        redial: bool,
        error: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        let pin = row.unlock.pin();
        let Prompt {
            dialog,
            entry,
            stay,
        } = prompt((&row.display_name, &req.host.name), pin, error.as_deref());
        let (out_cancel, key_cancel) = (sender.input_sender().clone(), req.card_key());
        dialog.connect_response(Some("cancel"), move |_, _| {
            let _ = out_cancel.send(AppMsg::ConnectCancelled(key_cancel.clone()));
        });
        let out = sender.input_sender().clone();
        dialog.connect_response(Some("unlock"), move |_, _| {
            let typed = take_password(&entry);
            let made = match pin {
                true => unlock::pin_unlock(&typed, stay.is_active(), None),
                false => unlock::prompt_unlock(typed, stay.is_active(), None),
            };
            let msg = match made {
                Ok(u) => AppMsg::StartSession {
                    key: req.card_key(),
                    fp_hex: fp_hex.clone(),
                    tofu: false,
                    dial: WhoPlays {
                        profile: Some(Some(row.id.clone())),
                        redial,
                        unlock: Some(u),
                    },
                    name: Some(row.display_name.clone()),
                },
                Err(line) => AppMsg::UnlockPrompt {
                    req: req.clone(),
                    fp_hex: fp_hex.clone(),
                    row: row.clone(),
                    redial,
                    error: Some(line.to_string()),
                },
            };
            let _ = out.send(msg);
        });
        dialog.present(Some(&self.window));
    }
}

/// The prompt's dialog and the two widgets Sign In reads.
struct Prompt {
    dialog: adw::AlertDialog,
    entry: gtk::PasswordEntry,
    stay: gtk::Switch,
}

/// The dialog for profile `name` on `host`, asking for its PIN when `pin`. Its responses are
/// `cancel`, also its close response, and `unlock`.
fn prompt((name, host): (&str, &str), pin: bool, error: Option<&str>) -> Prompt {
    let fields = gtk::Box::new(gtk::Orientation::Vertical, 6);
    if let Some(error) = error {
        fields.append(
            &gtk::Label::builder()
                .label(error)
                .wrap(true)
                .xalign(0.0)
                .css_classes(["error"])
                .build(),
        );
    }
    let caption = gtk::Label::builder()
        .label(match pin {
            true => client::unlock_pin(),
            false => client::unlock_password(),
        })
        .halign(gtk::Align::Start)
        .css_classes(["caption", "dim-label"])
        .build();
    let mut entry = gtk::PasswordEntry::builder()
        .show_peek_icon(true)
        .activates_default(true);
    if pin {
        entry = entry.placeholder_text(client::unlock_pin_placeholder());
    }
    let entry = entry.build();
    // A touch keyboard opens on its digits.
    let text = entry.delegate().and_downcast::<gtk::Text>();
    if let Some(text) = text.filter(|_| pin) {
        text.set_input_purpose(gtk::InputPurpose::Pin);
    }
    entry.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        caption.upcast_ref()
    ])]);
    fields.append(&caption);
    fields.append(&entry);
    let stay_label = gtk::Label::builder()
        .label(client::unlock_stay_signed_in())
        .hexpand(true)
        .xalign(0.0)
        .wrap(true)
        .build();
    let stay = gtk::Switch::builder().valign(gtk::Align::Center).build();
    stay.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        stay_label.upcast_ref()
    ])]);
    let stay_line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    stay_line.set_margin_top(6);
    stay_line.append(&stay_label);
    stay_line.append(&stay);
    fields.append(&stay_line);

    let intro = match pin {
        true => client::unlock_pin_intro(host),
        false => client::unlock_intro(host),
    };
    let dialog = adw::AlertDialog::new(Some(&client::unlock_title(name)), Some(&intro));
    dialog.set_extra_child(Some(&fields));
    dialog.add_responses(&[
        ("cancel", common::common_cancel()),
        ("unlock", client::unlock_sign_in()),
    ]);
    dialog.set_response_appearance("unlock", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("unlock"));
    dialog.set_close_response("cancel");
    dialog.set_focus(Some(&entry));
    Prompt {
        dialog,
        entry,
        stay,
    }
}

/// The entry's text, copied once into a wiping buffer, then cleared. GTK keeps a password
/// entry's text in its own wiping buffer; `text()` would leave an unwiped copy behind.
#[allow(unsafe_code)]
fn take_password(entry: &gtk::PasswordEntry) -> Zeroizing<Vec<u8>> {
    use gtk::glib::translate::ToGlibPtr;
    let editable: &gtk::Editable = entry.upcast_ref();
    // SAFETY: `gtk_editable_get_text` returns the editable's own NUL-terminated text, never
    // null, valid until the text changes. It is copied out before `set_text` changes it.
    let password = unsafe {
        let raw = gtk::ffi::gtk_editable_get_text(editable.to_glib_none().0);
        Zeroizing::new(std::ffi::CStr::from_ptr(raw).to_bytes().to_vec())
    };
    entry.set_text("");
    password
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// The field reads once, as typed, and is empty after. The switch starts off, and closing
    /// the prompt in code is its Cancel, which never reaches Sign In.
    #[test]
    #[ignore = "needs a Wayland/X display"]
    fn the_prompt_reads_its_password_once_and_cancel_sends_nothing() {
        assert!(gtk::init().is_ok(), "no display");
        adw::init().unwrap();
        let p = prompt(("Kid", "Desk"), false, Some("Wrong password."));
        assert!(!p.stay.is_active());
        p.entry.set_text(" s3cret pw ");
        assert_eq!(take_password(&p.entry).as_slice(), b" s3cret pw ");
        assert!(p.entry.text().is_empty());

        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        p.dialog
            .connect_response(None, move |_, r| log.borrow_mut().push(r.to_string()));
        let window = gtk::Window::new();
        window.present();
        p.dialog.present(Some(&window));
        p.dialog.close();
        while gtk::glib::MainContext::default().iteration(false) {}
        assert_eq!(*seen.borrow(), ["cancel"]);
    }
}
