//! The profile picker in front of a paired host's connect, the wait for a seat that is
//! starting, and the rejections that follow.

use super::connect::Slot;
use super::*;
use pf_client_core::profiles::{self, Ask, Relisted, SeatGate};
use pf_l10n::{client, common, desktop};
use std::sync::atomic::Ordering;

/// A seat coming up: the dialog that shows it, the flag that stops its poll, and the dial
/// that follows once it is ready.
pub(super) struct SeatWait {
    dialog: adw::AlertDialog,
    stop: Arc<AtomicBool>,
    req: ConnectRequest,
    fp_hex: String,
    id: String,
    redial: bool,
}

impl AppModel {
    /// Asks the host for its profiles off the UI thread. A connect holds the card in its
    /// connecting state meanwhile; `switch` only opens the picker. A connect to a host
    /// [`profiles::asks`] leaves out decides at once, with no list.
    pub(super) fn ask_profile(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        switch: bool,
        sender: &ComponentSender<Self>,
    ) {
        let asks = profiles::asks(self.store.hosts().find_by_fp(&fp_hex));
        if !switch && !asks {
            return self.profile_asked(req, fp_hex, false, None, sender);
        }
        if !switch {
            let key = req.card_key();
            self.flights.hold(&key);
            self.show_card(&key);
        }
        self.fetch_profiles(req, fp_hex, sender, move |req, fp_hex, listed| {
            AppMsg::ProfileAsked {
                req,
                fp_hex,
                switch,
                listed,
            }
        });
    }

    /// Reads the host's list within [`profiles::ASK_BUDGET`] and posts `done` with it. `None`:
    /// the read failed or ran late.
    pub(super) fn fetch_profiles(
        &self,
        req: ConnectRequest,
        fp_hex: String,
        sender: &ComponentSender<Self>,
        done: impl FnOnce(ConnectRequest, String, Option<Option<Vec<ProfileRow>>>) -> AppMsg
            + Send
            + 'static,
    ) {
        let mgmt = self.mgmt_port(&fp_hex);
        let (identity, out) = (self.identity.clone(), sender.input_sender().clone());
        let pin = trust::parse_hex32(&fp_hex);
        std::thread::spawn(move || {
            let (addr, port) = (&req.host.addr, req.host.port);
            let budget = profiles::ASK_BUDGET;
            let listed = profiles::fetch_within(addr, mgmt, port, &identity, pin, budget);
            let _ = out.send(done(req, fp_hex, listed));
        });
    }

    fn mgmt_port(&self, fp_hex: &str) -> u16 {
        self.store
            .hosts()
            .find_by_fp(fp_hex)
            .map_or(pf_client_core::library::DEFAULT_MGMT_PORT, |h| {
                h.effective_mgmt_port()
            })
    }

    /// The list came back, or a connect's host isn't asked. "Switch profile…" opens the picker
    /// over it. A connect to an idle host asks [`profiles::ask`] who plays and saves that pick
    /// first. One to a host this device streams from does what [`next_step`] says and saves
    /// nothing.
    pub(super) fn profile_asked(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        switch: bool,
        listed: Option<Option<Vec<ProfileRow>>>,
        sender: &ComponentSender<Self>,
    ) {
        let record = self.store.hosts().find_by_fp(&fp_hex).cloned();
        let saved = record.as_ref().and_then(|h| h.profile.clone());
        if switch {
            let rows = listed.map(Option::unwrap_or_default);
            return self.profile_dialog(req, fp_hex, rows, saved, None, false, sender);
        }
        let key = req.card_key();
        self.flights.release(&key);
        self.show_card(&key);
        let streaming = self.flights.streaming_as(&key);
        let in_use: Vec<Option<&str>> = streaming.iter().map(Option::as_deref).collect();
        let beside = !in_use.is_empty();
        let loaded = listed.is_some() || !profiles::asks(record.as_ref());
        let rows = listed.clone().flatten().unwrap_or_default();
        let (ask, remember) = profiles::ask(record.as_ref(), req.profile.as_deref(), || listed);
        if remember != saved && saves_pick(true, beside) {
            self.save_profile(&req.host.dialing(&fp_hex), remember.clone());
        }
        match next_step(ask, loaded, &rows, &in_use, req.profile.is_some()) {
            Next::Pick { gone } => {
                self.profile_dialog(req, fp_hex, Some(rows), remember, gone, true, sender)
            }
            Next::Dial { send, row } => {
                self.dial_profile(req, fp_hex, send, row.as_deref(), false, sender)
            }
            Next::Running => {
                self.flights.of(&key).connect = None;
                self.toast(client::link_session_running());
            }
            Next::NotLoaded => {
                self.flights.of(&key).connect = None;
                self.toast(client::profile_load_failed());
            }
        }
    }

    /// A circle in the picker was chosen. `saves`: it becomes the host's pick ([`saves_pick`]).
    pub(super) fn profile_picked(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        row: ProfileRow,
        connect: bool,
        saves: bool,
        sender: &ComponentSender<Self>,
    ) {
        if saves {
            self.save_profile(&req.host.dialing(&fp_hex), Some(row.pick()));
        }
        if connect {
            let id = Some(row.id.clone());
            self.dial_profile(req, fp_hex, id, Some(&row), false, sender);
        }
    }

    /// Dials as profile `id` (`None` names none). `row` is its row in the list it came from:
    /// a profile somebody else uses is asked about first, then its seat decides between dialing, waiting for the seat and stopping, and its unlock
    /// whether the password prompt comes first. `redial` marks the one retry after a refusal.
    fn dial_profile(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        id: Option<String>,
        row: Option<&ProfileRow>,
        redial: bool,
        sender: &ComponentSender<Self>,
    ) {
        let connect = self.flights.of(&req.card_key()).connect.as_ref();
        if let Some(row) = row
            && let Some(body) = connect.and_then(|c| c.take_over_question(row))
        {
            return self.ask_take_over(req, fp_hex, row.clone(), &body, redial, sender);
        }
        match row.map(|r| (r, profiles::seat_gate(r))) {
            Some((row, SeatGate::Wake)) => {
                self.wait_for_seat(req, fp_hex, row, true, redial, sender)
            }
            Some((row, SeatGate::Wait { .. })) => {
                self.wait_for_seat(req, fp_hex, row, false, redial, sender)
            }
            Some((_, SeatGate::Refuse(line))) => {
                self.flights.of(&req.card_key()).connect = None;
                self.hosts.emit(HostsMsg::ShowError(line));
            }
            Some((_, SeatGate::Dial)) | None => {
                self.dial_unlocked(req, fp_hex, id, row, redial, sender)
            }
        }
    }

    /// "Play on this device instead?", with Cancel as the default, which dials nothing.
    fn ask_take_over(
        &self,
        req: ConnectRequest,
        fp_hex: String,
        row: ProfileRow,
        body: &str,
        redial: bool,
        sender: &ComponentSender<Self>,
    ) {
        let dialog = adw::AlertDialog::new(Some(client::profile_take_over_title()), Some(body));
        dialog.add_response("cancel", common::common_cancel());
        dialog.add_response("take", client::profile_take_over_confirm());
        dialog.set_response_appearance("take", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let (out, key) = (sender.input_sender().clone(), req.card_key());
        dialog.connect_response(None, move |_, response| {
            let _ = out.send(match response {
                "take" => AppMsg::TakeOver {
                    req: req.clone(),
                    fp_hex: fp_hex.clone(),
                    row: Box::new(row.clone()),
                    redial,
                },
                _ => AppMsg::ConnectCancelled(key.clone()),
            });
        });
        dialog.present(Some(&self.window));
    }

    /// The yes: every dial of the card's connect takes the profile over.
    pub(super) fn take_over(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        row: ProfileRow,
        redial: bool,
        sender: &ComponentSender<Self>,
    ) {
        let Some(connect) = self.flights.of(&req.card_key()).connect.as_mut() else {
            return;
        };
        connect.take_over();
        let id = Some(row.id.clone());
        self.dial_profile(req, fp_hex, id, Some(&row), redial, sender);
    }

    /// The host refused the profile the session dialed as unknown. A seat host also says so
    /// for a seat that went stale, so the list is read again first.
    pub(super) fn reask_profile(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        id: String,
        msg: String,
        sender: &ComponentSender<Self>,
    ) {
        let key = req.card_key();
        if !self.flights.hold(&key) {
            return self.hosts.emit(HostsMsg::ShowError(msg));
        }
        self.show_card(&key);
        self.fetch_profiles(req, fp_hex, sender, move |req, fp_hex, listed| {
            AppMsg::ProfileReasked {
                req,
                fp_hex,
                id,
                msg,
                listed,
            }
        });
    }

    /// One more dial when the profile is still listed. Otherwise the refusal stands, and the
    /// saved pick goes only when the host no longer lists the profile.
    pub(super) fn profile_reasked(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        id: String,
        msg: String,
        listed: Option<Option<Vec<ProfileRow>>>,
        sender: &ComponentSender<Self>,
    ) {
        let key = req.card_key();
        self.flights.release(&key);
        self.show_card(&key);
        match profiles::relist(&id, || listed) {
            Relisted::Listed(row) => {
                let id = Some(row.id.clone());
                self.dial_profile(req, fp_hex, id, Some(&*row), true, sender);
            }
            Relisted::Gone => {
                self.flights.of(&key).connect = None;
                self.forget_profile(&req, Some(&id));
                self.hosts.emit(HostsMsg::ShowError(msg));
            }
            Relisted::Unknown => {
                self.flights.of(&key).connect = None;
                self.hosts.emit(HostsMsg::ShowError(msg));
            }
        }
    }

    /// Opens the dialog that waits for `row`'s seat; `wake` hides its detail until the wake
    /// answers. A worker runs [`profiles::watch_seat`] and posts each row until
    /// [`AppMsg::SeatPolled`] ends the wait or the dialog's Cancel does.
    fn wait_for_seat(
        &mut self,
        req: ConnectRequest,
        fp_hex: String,
        row: &ProfileRow,
        wake: bool,
        redial: bool,
        sender: &ComponentSender<Self>,
    ) {
        let key = req.card_key();
        if self.flights.busy(&key) {
            return;
        }
        let detail = row.seat.as_ref().and_then(|s| s.detail.as_deref());
        let dialog = adw::AlertDialog::new(
            Some(&profiles::waking_line(&row.display_name)),
            detail.filter(|_| !wake),
        );
        dialog.add_response("cancel", common::common_cancel());
        dialog.set_close_response("cancel");
        let stop = Arc::new(AtomicBool::new(false));
        let (out, flag) = (sender.input_sender().clone(), stop.clone());
        dialog.connect_response(None, move |_, _| {
            flag.store(true, Ordering::Relaxed);
            let _ = out.send(AppMsg::SeatCancelled(flag.clone()));
        });
        dialog.present(Some(&self.window));

        let mgmt = self.mgmt_port(&fp_hex);
        let (identity, pin) = (self.identity.clone(), trust::parse_hex32(&fp_hex));
        let (out, flag) = (sender.input_sender().clone(), stop.clone());
        let (addr, port, watched) = (req.host.addr.clone(), req.host.port, row.clone());
        std::thread::spawn(move || {
            profiles::watch_seat(&addr, mgmt, port, &identity, pin, &watched, &flag, |row| {
                let stop = flag.clone();
                out.send(AppMsg::SeatPolled { stop, row }).is_ok()
            });
        });
        self.flights.of(&key).slot = Slot::Seat(Box::new(SeatWait {
            dialog,
            stop,
            req,
            fp_hex,
            id: row.id.clone(),
            redial,
        }));
        self.show_card(&key);
    }

    /// The wait `stop` belongs to, while it holds its host's slot.
    fn seat_wait(&self, stop: &Arc<AtomicBool>) -> Option<&SeatWait> {
        self.flights.hosts.values().find_map(|f| match &f.slot {
            Slot::Seat(wait) if Arc::ptr_eq(&wait.stop, stop) => Some(wait.as_ref()),
            _ => None,
        })
    }

    /// A poll's row: the dialog follows the seat, `ready` dials through the unlock gate,
    /// `unavailable` stops. `Err` is a line that ends the wait.
    pub(super) fn seat_polled(
        &mut self,
        stop: Arc<AtomicBool>,
        row: Result<ProfileRow, String>,
        sender: &ComponentSender<Self>,
    ) {
        let Some(wait) = self.seat_wait(&stop) else {
            return;
        };
        let gate = match &row {
            Ok(row) => profiles::seat_gate(row),
            Err(line) => SeatGate::Refuse(line.clone()),
        };
        match gate {
            SeatGate::Wait { detail } => wait.dialog.set_body(detail.as_deref().unwrap_or("")),
            SeatGate::Wake => {}
            SeatGate::Dial => {
                if let Some(w) = self.end_seat_wait(&stop) {
                    let polled = row.as_ref().ok();
                    self.dial_unlocked(w.req, w.fp_hex, Some(w.id), polled, w.redial, sender);
                }
            }
            SeatGate::Refuse(line) => {
                if let Some(w) = self.end_seat_wait(&stop) {
                    self.flights.of(&w.req.card_key()).connect = None;
                }
                self.hosts.emit(HostsMsg::ShowError(line));
            }
        }
    }

    /// The dialog closed by Cancel or Escape.
    pub(super) fn seat_cancelled(&mut self, stop: &Arc<AtomicBool>) {
        if let Some(w) = self.end_seat_wait(stop) {
            self.flights.of(&w.req.card_key()).connect = None;
        }
    }

    /// Stops `stop`'s poll, closes its dialog and frees its host's slot and card. `None`: the
    /// wait is over already.
    fn end_seat_wait(&mut self, stop: &Arc<AtomicBool>) -> Option<SeatWait> {
        let key = self.seat_wait(stop)?.req.card_key();
        let Slot::Seat(wait) = std::mem::take(&mut self.flights.of(&key).slot) else {
            return None;
        };
        wait.stop.store(true, Ordering::Relaxed);
        wait.dialog.close();
        self.show_card(&key);
        Some(*wait)
    }

    /// The host refused profile `refused` (`None`: the dial named none): its saved pick goes
    /// when [`forgets_pick`] says so. A request with no pin names no record, so nothing goes.
    pub(super) fn forget_profile(&self, req: &ConnectRequest, refused: Option<&str>) {
        let Some(pin) = req.host.pin() else {
            return;
        };
        let saved = (self.store.hosts().find_by_fp(pin)).and_then(|h| h.profile.clone());
        if forgets_pick(saved.as_ref(), refused) {
            self.save_profile(&req.host, None);
        }
    }

    /// Writes `host`'s saved pick ([`profiles::save_pick`]). A failure says so in a toast.
    fn save_profile(&self, host: &HostTarget, pick: Option<ProfilePick>) {
        match profiles::save_pick(host, pick) {
            Ok(()) => self.store.reload(Changed::Hosts),
            Err(e) => self.toast(&desktop::desktop_profile_save_failed(format!("{e:#}"))),
        }
    }

    /// The picker. `rows` is `None` when the list couldn't load. The saved pick comes first
    /// and stands out. For a connect a circle dials as its profile, and one that can't start
    /// beside the streams running now ([`profiles::seat_taken`]) takes no click. A circle saves
    /// its profile too, unless the picker opened beside a stream ([`saves_pick`]).
    #[allow(clippy::too_many_arguments)]
    fn profile_dialog(
        &self,
        req: ConnectRequest,
        fp_hex: String,
        rows: Option<Vec<ProfileRow>>,
        saved: Option<ProfilePick>,
        gone: Option<String>,
        connect: bool,
        sender: &ComponentSender<Self>,
    ) {
        let body = match (&rows, gone) {
            (None, _) => Some(client::profile_load_failed().to_string()),
            (Some(r), _) if r.is_empty() => Some(client::profile_none().to_string()),
            (_, Some(g)) => Some(client::profile_gone(g)),
            _ => None,
        };
        let dialog = adw::AlertDialog::new(
            Some(&client::profile_title(&req.host.name)),
            body.as_deref(),
        );
        dialog.add_response(
            "cancel",
            if rows.is_some() {
                common::common_cancel()
            } else {
                common::common_close()
            },
        );
        dialog.set_close_response("cancel");
        let mut rows = rows.unwrap_or_default();
        if let Some(i) = saved
            .as_ref()
            .and_then(|s| rows.iter().position(|p| p.id == s.id))
        {
            rows[..=i].rotate_right(1);
        }
        let streaming = match connect {
            true => self.flights.streaming_as(&req.card_key()),
            false => Vec::new(),
        };
        let in_use: Vec<Option<&str>> = streaming.iter().map(Option::as_deref).collect();
        // Read once, here: a stream that ends under the open picker changes nothing about it.
        let saves = saves_pick(connect, !in_use.is_empty());
        let picked = std::rc::Rc::new(std::cell::Cell::new(false));
        if connect {
            let (out, key, picked) = (
                sender.input_sender().clone(),
                req.card_key(),
                picked.clone(),
            );
            dialog.connect_response(Some("cancel"), move |_, _| {
                if !picked.get() {
                    let _ = out.send(AppMsg::ConnectCancelled(key.clone()));
                }
            });
        }
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_max_children_per_line(4);
        flow.set_halign(gtk::Align::Center);
        let all_rows = rows.clone();
        for p in rows {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
            let avatar = adw::Avatar::new(64, Some(&p.display_name), true);
            if let Some(url) = &p.avatar {
                crate::hosts::picture::show(&avatar, url, req.host.api(&self.identity));
            }
            card.append(&avatar);
            card.append(
                &gtk::Label::builder()
                    .label(&p.display_name)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .max_width_chars(12)
                    .build(),
            );
            let taken = profiles::seat_taken(&p, &all_rows, &in_use);
            let used = profiles::takeover(&p).last_used.filter(|_| !taken);
            for line in card_note(&p, taken, &in_use).into_iter().chain(used) {
                card.append(
                    &gtk::Label::builder()
                        .label(line)
                        .css_classes(["caption", "dim-label"])
                        .wrap(true)
                        .max_width_chars(14)
                        .justify(gtk::Justification::Center)
                        .build(),
                );
            }
            let is_saved = saved.as_ref().is_some_and(|s| s.id == p.id);
            let button = gtk::Button::builder()
                .child(&card)
                .css_classes([if is_saved && !taken {
                    "suggested-action"
                } else {
                    "flat"
                }])
                .sensitive(!taken)
                .build();
            let (out, req, fp_hex, dialog, picked) = (
                sender.input_sender().clone(),
                req.clone(),
                fp_hex.clone(),
                dialog.clone(),
                picked.clone(),
            );
            button.connect_clicked(move |_| {
                picked.set(true);
                let _ = out.send(AppMsg::ProfilePicked {
                    req: req.clone(),
                    fp_hex: fp_hex.clone(),
                    row: p.clone(),
                    connect,
                    saves,
                });
                dialog.close();
            });
            flow.append(&button);
        }
        dialog.set_extra_child(Some(&flow));
        dialog.present(Some(&self.window));
    }
}

/// Whether a pick becomes the host's saved one: always from "Switch profile…", and from a
/// connect to an idle host. A second profile `beside` a stream is a one-off.
fn saves_pick(connect: bool, beside: bool) -> bool {
    !connect || !beside
}

/// Whether the host refusing profile `refused` drops the `saved` pick: when it is that profile,
/// or when the dial named none.
fn forgets_pick(saved: Option<&ProfilePick>, refused: Option<&str>) -> bool {
    refused.is_none_or(|id| saved.is_some_and(|s| s.id == id))
}

/// The line under a profile in the picker. `taken`: it can't start beside the streams `in_use`,
/// because it is one of them or because one of them holds the desktop it shares.
fn card_note(row: &ProfileRow, taken: bool, in_use: &[Option<&str>]) -> Option<String> {
    match taken {
        true if in_use.contains(&Some(row.id.as_str())) => {
            Some(client::profile_streaming_here().into())
        }
        true => Some(client::profile_in_use().into()),
        false => row.note(),
    }
}

/// What a connect does once its host's list is in.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// Dial as `send`, whose row in the list is `row`.
    Dial {
        send: Option<String>,
        row: Option<Box<ProfileRow>>,
    },
    /// Open the picker. `gone` names a saved pick the host no longer lists.
    Pick { gone: Option<String> },
    /// The host has no place for what was asked.
    Running,
    /// The host's list didn't load, so nobody can tell which profile is free.
    NotLoaded,
}

/// What a connect does beside this device's streams from the same host, `in_use`. With none it
/// follows `ask`. Beside one, only a free profile a link named (`named`) dials, and a click
/// always picks. `loaded`: `listed` is the host's answer, not a failed read.
fn next_step(
    ask: Ask,
    loaded: bool,
    listed: &[ProfileRow],
    in_use: &[Option<&str>],
    named: bool,
) -> Next {
    let beside = !in_use.is_empty();
    if beside && !loaded {
        return Next::NotLoaded;
    }
    if beside && !profiles::second_seat(Some(listed), in_use) {
        return Next::Running;
    }
    match ask {
        Ask::Pick { gone, .. } => Next::Pick { gone },
        Ask::Dial { .. } if beside && !named => Next::Pick { gone: None },
        Ask::Dial { row: Some(row), .. } if profiles::seat_taken(&row, listed, in_use) => {
            Next::Running
        }
        Ask::Dial { send, row } => Next::Dial {
            send,
            row: row.map(Box::new),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::profiles::{Seat, SeatKind};

    /// A profile with no seat, which plays on the box's own session.
    fn plain(id: &str) -> ProfileRow {
        ProfileRow {
            id: id.into(),
            display_name: id.into(),
            ..ProfileRow::default()
        }
    }

    fn seated(id: &str, kind: SeatKind, take_turns: bool) -> ProfileRow {
        ProfileRow {
            seat: Some(Seat {
                kind,
                take_turns,
                ..Seat::default()
            }),
            ..plain(id)
        }
    }

    fn named(row: &ProfileRow) -> Ask {
        Ask::Dial {
            send: Some(row.id.clone()),
            row: Some(row.clone()),
        }
    }

    /// Host × the streams on it → which profiles the picker keeps open, and the line under each
    /// closed one. Shared and take-turns seats are the box's one session, as no seat is.
    #[test]
    fn the_picker_closes_what_cannot_start_beside_the_streams() {
        let (own, shared) = (SeatKind::Desktop, SeatKind::Shared);
        let here = client::profile_streaming_here();
        let held = client::profile_in_use();
        let box_host = [plain("owner"), plain("guest"), seated("kid", own, false)];
        let door = [
            seated("owner", shared, false),
            seated("guest", shared, false),
            seated("kid", own, false),
        ];
        let turns = [plain("owner"), seated("kid", own, true)];
        type Row<'a> = (
            &'a [ProfileRow],
            &'a [Option<&'a str>],
            &'a [Option<&'a str>],
        );
        let rows: &[Row] = &[
            (&box_host, &[], &[None, None, None]),
            (&box_host, &[Some("owner")], &[Some(here), Some(held), None]),
            (&box_host, &[Some("kid")], &[None, None, Some(here)]),
            (&box_host, &[None], &[Some(held), Some(held), None]),
            (&door, &[Some("owner")], &[Some(here), Some(held), None]),
            (&door, &[Some("kid")], &[None, None, Some(here)]),
            (&turns, &[Some("kid")], &[Some(held), Some(here)]),
            (&turns, &[Some("owner")], &[Some(here), Some(held)]),
        ];
        for &(listed, in_use, want) in rows {
            let notes: Vec<_> = (listed.iter())
                .map(|p| {
                    let taken = profiles::seat_taken(p, listed, in_use);
                    let note = card_note(p, taken, in_use);
                    assert_eq!(taken, note.is_some(), "{} beside {in_use:?}", p.id);
                    note
                })
                .collect();
            let notes: Vec<_> = notes.iter().map(Option::as_deref).collect();
            assert_eq!(notes, want, "{in_use:?}");
        }
    }

    /// An idle host dials the saved pick. On a streaming one a click picks, a link dials the
    /// free profile it names, and a host with no place left, or no list, says so.
    #[test]
    fn a_connect_picks_dials_or_says_why_not() {
        let shared = |id| seated(id, SeatKind::Shared, false);
        let kid = seated("kid", SeatKind::Desktop, false);
        let door = [shared("owner"), shared("guest"), kid.clone()];
        let owner: &[Option<&str>] = &[Some("owner")];
        let dial = |row: &ProfileRow| Next::Dial {
            send: Some(row.id.clone()),
            row: Some(Box::new(row.clone())),
        };
        let gone = Some("Ada".to_string());
        let pick = Ask::Pick {
            listed: door.to_vec(),
            gone: gone.clone(),
        };
        let blind = Ask::Dial {
            send: Some("kid".into()),
            row: None,
        };
        let pick_any = || Next::Pick { gone: None };
        type Row<'a> = (
            Ask,
            bool,
            &'a [ProfileRow],
            &'a [Option<&'a str>],
            bool,
            Next,
        );
        let rows: Vec<Row> = vec![
            // Idle: the saved pick or the picker, and a dial by id where no list came.
            (named(&door[0]), true, &door, &[], false, dial(&door[0])),
            (
                blind.clone(),
                false,
                &[],
                &[],
                false,
                Next::Dial {
                    send: Some("kid".into()),
                    row: None,
                },
            ),
            // A click picks, whatever the saved pick is.
            (named(&door[0]), true, &door, owner, false, pick_any()),
            (named(&kid), true, &door, owner, false, pick_any()),
            (pick.clone(), true, &door, owner, false, Next::Pick { gone }),
            // A link names its profile: free, streaming here, on the held desktop.
            (named(&kid), true, &door, owner, true, dial(&kid)),
            (named(&door[0]), true, &door, owner, true, Next::Running),
            (named(&door[1]), true, &door, owner, true, Next::Running),
            // Everyone shares the held desktop, or the host lists nobody.
            (pick, true, &door[..2], owner, false, Next::Running),
            (blind.clone(), true, &[], owner, true, Next::Running),
            // The read failed or ran late.
            (blind.clone(), false, &[], owner, false, Next::NotLoaded),
            (blind, false, &[], owner, true, Next::NotLoaded),
        ];
        for (ask, loaded, listed, in_use, by_link, want) in rows {
            let said = format!("{ask:?}, loaded {loaded}, beside {in_use:?}, link {by_link}");
            let got = next_step(ask, loaded, listed, in_use, by_link);
            assert_eq!(got, want, "{said}");
        }
    }

    /// The saved pick is the first stream's: a second profile neither replaces it nor takes it
    /// down when the host refuses that second one.
    #[test]
    fn a_second_profile_leaves_the_saved_pick() {
        // (connect, beside a stream) → saved.
        for (connect, beside, want) in [
            (true, false, true),
            (true, true, false),
            (false, false, true),
            (false, true, true),
        ] {
            assert_eq!(saves_pick(connect, beside), want, "{connect}, {beside}");
        }
        let anna = plain("anna").pick();
        for (saved, refused, want) in [
            (Some(&anna), Some("anna"), true),
            (Some(&anna), Some("ben"), false),
            (None, Some("ben"), false),
            (Some(&anna), None, true),
        ] {
            assert_eq!(forgets_pick(saved, refused), want, "{refused:?}");
        }
    }
}
