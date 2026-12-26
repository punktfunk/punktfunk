//! A title's details (design/linux-client-overhaul.md §2.5): its cover and facts, what this
//! device has played of it, and what it does — play, favorite, the preset it always streams
//! with, its link. An `AdwDialog`, so a narrow window gets it as a bottom sheet.

use super::{LibraryMsg, Shelf, View};
use crate::store::Store;
use adw::prelude::*;
use pf_client_core::library::{age_line, host_line, store_label};
use pf_client_core::library_layout::stats_line;
use pf_l10n::{client, desktop};
use std::rc::Rc;

/// Presents title `id`'s details over `parent`; `None` for a title the shelf does not list.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    view: &Rc<View>,
    store: &Rc<Store>,
    shelf: &Shelf,
    id: &str,
) -> Option<adw::Dialog> {
    let games = view.games.borrow();
    let g = games.iter().find(|g| g.id == id)?;
    let running = view.running.borrow().get(id).cloned();
    let dialog = adw::Dialog::builder()
        .title(&g.title)
        .content_width(440)
        .build();

    let cover = gtk::Picture::new();
    cover.set_content_fit(gtk::ContentFit::Cover);
    cover.set_size_request(180, 270);
    cover.set_halign(gtk::Align::Center);
    cover.add_css_class("pf-poster");
    cover.set_overflow(gtk::Overflow::Hidden);
    view.art.show(g, &cover);
    // A title without a cover shows none, not an empty box.
    cover.set_visible(cover.paintable().is_some() || view.art.may_arrive(g));

    let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
    body.set_margin_top(12);
    body.set_margin_bottom(24);
    body.set_margin_start(24);
    body.set_margin_end(24);
    body.append(&cover);
    body.append(
        &gtk::Label::builder()
            .label(&g.title)
            .css_classes(["title-2"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .margin_top(6)
            .build(),
    );
    let year = g.release_year.map(|y| y.to_string());
    let facts: Vec<&str> = [
        Some(store_label(&g.store)),
        g.platform.as_deref(),
        year.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();
    let dim = |text: &str| {
        gtk::Label::builder()
            .label(text)
            .css_classes(["dim-label"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build()
    };
    body.append(&dim(&facts.join(" \u{b7} ")));
    if let Some(dev) = g.developer.as_deref().filter(|d| !d.is_empty()) {
        body.append(&dim(dev));
    }
    if !g.genres.is_empty() {
        body.append(&dim(&g.genres.join(", ")));
    }
    if let Some(line) = age_line(&g.age_ratings) {
        body.append(&dim(&line));
    }
    if let Some(line) = g.overrides.as_ref().and_then(host_line) {
        body.append(&dim(&line));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    if let Some(line) = g.stats.as_ref().and_then(|s| stats_line(s, now)) {
        body.append(&dim(&line));
    }

    let play = gtk::Button::builder()
        .label(view.play_act(id).label())
        .css_classes(["pill", "suggested-action"])
        .build();
    {
        let (sender, id, dialog) = (view.sender.clone(), g.id.clone(), dialog.clone());
        play.connect_clicked(move |_| {
            sender.emit(LibraryMsg::Play(id.clone()));
            dialog.close();
        });
    }
    let heart = gtk::ToggleButton::builder()
        .child(&crate::widgets::lucide::row_icon("heart"))
        .active(view.favorites.borrow().contains(&g.id))
        .tooltip_text(client::lib_favorite())
        .css_classes(["circular"])
        .valign(gtk::Align::Center)
        .build();
    {
        let (sender, id) = (view.sender.clone(), g.id.clone());
        heart.connect_toggled(move |_| sender.emit(LibraryMsg::ToggleFavorite(id.clone())));
    }
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    buttons.set_halign(gtk::Align::Center);
    buttons.set_margin_top(12);
    buttons.set_margin_bottom(12);
    buttons.append(&play);
    buttons.append(&heart);
    body.append(&buttons);

    let group = adw::PreferencesGroup::new();
    group.add(&preset_row(store, shelf, &g.id));
    let row = |title: &str, msg: fn(String) -> LibraryMsg, close: bool| {
        let r = adw::ActionRow::builder()
            .title(title)
            .activatable(true)
            .build();
        let (sender, id, dialog) = (view.sender.clone(), g.id.clone(), dialog.clone());
        r.connect_activated(move |_| {
            sender.emit(msg(id.clone()));
            if close {
                dialog.close();
            }
        });
        r
    };
    group.add(&row(
        client::hostcard_copy_link(),
        LibraryMsg::CopyLink,
        false,
    ));
    group.add(&row(
        desktop::desktop_hostcard_create_shortcut(),
        LibraryMsg::Shortcut,
        false,
    ));
    if running.as_ref().is_some_and(|r| r.endable) {
        let end = row(client::lib_end_game(), LibraryMsg::EndGame, true);
        end.add_css_class("error");
        group.add(&end);
    }
    body.append(&group);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&body)
        .build();
    let toolbar = adw::ToolbarView::new();
    // The body names the title under its cover.
    toolbar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    toolbar.set_content(Some(&scroll));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
    Some(dialog)
}

/// The preset this title always streams with, beating the host's own binding; "Same as the
/// host" clears it. The session resolves it on every launch of the title
/// (design/linux-client-overhaul.md D6).
fn preset_row(store: &Rc<Store>, shelf: &Shelf, id: &str) -> adw::ComboRow {
    let presets: Vec<(String, String)> = store
        .presets()
        .presets
        .iter()
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect();
    let bound = {
        let known = store.hosts();
        shelf
            .host
            .index(&known)
            .and_then(|i| known.hosts[i].preset_for_game(id).map(str::to_string))
    };
    let mut labels = vec![client::lib_title_preset_same()];
    labels.extend(presets.iter().map(|(_, n)| n.as_str()));
    let combo = crate::widgets::combo::row(
        client::lib_title_preset_row(),
        client::lib_title_preset_row_hint(),
        &labels,
    );
    let at = bound
        .and_then(|b| presets.iter().position(|(pid, _)| *pid == b))
        .map_or(0, |i| i + 1);
    combo.set_selected(at as u32);
    let (store, host, id) = (store.clone(), shelf.host.clone(), id.to_string());
    combo.connect_selected_notify(move |row| {
        let pick = (row.selected() as usize)
            .checked_sub(1)
            .and_then(|i| presets.get(i))
            .map(|(pid, _)| pid.clone());
        let saved = store.update_hosts(|known| {
            if let Some(i) = host.index(known) {
                known.hosts[i].bind_game_preset(&id, pick.as_deref());
            }
        });
        if let Err(e) = saved {
            tracing::warn!(error = %format!("{e:#}"), "title preset not saved");
        }
    });
    combo
}
