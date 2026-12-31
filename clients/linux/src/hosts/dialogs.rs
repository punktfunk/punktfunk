//! The hosts page's dialogs: add a host, and where a shortcut went.

use super::form::ConnectionRows;
use super::*;
use pf_l10n::{client, common, desktop};

impl HostsPage {
    /// Write the shortcut, or hand the user the URL when sandboxed.
    pub(super) fn shortcut_result(&self, sender: &ComponentSender<Self>, label: &str, url: &str) {
        if let Some(msg) = crate::desktop::shortcuts::create(&self.widgets.stack, label, url) {
            let _ = sender.output(HostsOutput::Toast(msg));
        }
    }

    /// "+": name (optional), address, port and Wake-on-LAN MACs. Add asks who answers at the
    /// address ([`trust::add_typed`]): a saved host's address joins that host's card. Anything
    /// else, a sleeping machine too, is saved as a card whose first click runs the trust gate. A
    /// link pasted as the address opens as a clicked one does.
    pub(super) fn add_host_dialog(&self, sender: &ComponentSender<Self>) {
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let name_row = adw::EntryRow::builder()
            .title(client::hosts_field_name())
            .build();
        list.append(&name_row);
        let connection = ConnectionRows::new("", 9777, &[]);
        connection.append_to(&list);
        list.set_size_request(320, -1);

        let dialog = adw::AlertDialog::new(
            Some(client::hosts_add_title()),
            Some(client::hosts_add_invite_hint()),
        );
        dialog.set_extra_child(Some(&connection.framed(&list)));
        dialog.add_responses(&[
            ("cancel", common::common_cancel()),
            ("add", client::hosts_add_confirm()),
        ]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        connection.enable_when_valid(&dialog, "add");
        {
            let (sender, store) = (sender.clone(), self.store.clone());
            dialog.connect_response(Some("add"), move |_, _| {
                if let Some(link) = connection.link() {
                    let _ = sender.output(HostsOutput::Link(link));
                    return;
                }
                let Some(edit) = connection.edit() else {
                    return;
                };
                let edit = HostEdit {
                    name: Some(name_row.text().to_string()),
                    ..edit
                };
                let name = edit.name.as_deref().map(str::trim).unwrap_or_default();
                let shown = match name {
                    "" => edit.addr.clone().unwrap_or_default(),
                    name => name.to_string(),
                };
                let (sender, store) = (sender.clone(), store.clone());
                glib::spawn_future_local(async move {
                    let added = gio::spawn_blocking(move || trust::add_typed(&edit)).await;
                    let msg = match added {
                        Ok(Ok(trust::TypedAdd::Joined { name, .. })) => {
                            client::hosts_address_joined(name)
                        }
                        Ok(Ok(trust::TypedAdd::Saved(_))) => {
                            desktop::desktop_hosts_added_click(shown)
                        }
                        Ok(Err(e)) => desktop::desktop_hosts_save_failed(format!("{e:#}")),
                        Err(_) => return,
                    };
                    let _ = sender.output(HostsOutput::Toast(msg));
                    store.reload(Changed::Hosts);
                });
            });
        }
        dialog.present(Some(&self.widgets.stack));
    }
}
