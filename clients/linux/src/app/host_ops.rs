//! What the shell asks of a host besides a stream: a speed test, its log bundle, its own
//! actions (sleep, restart, shut down).

use super::*;
use pf_l10n::{client, common, desktop};

impl AppModel {
    pub(super) fn send_logs(
        &self,
        req: ConnectRequest,
        mgmt_port: Option<u16>,
        sender: &ComponentSender<Self>,
    ) {
        // Blocking network (the library agent's 5 s connect / 10 s global budgets) —
        // a worker thread, with the outcome routed back as a Toast.
        let identity = self.identity.clone();
        let mgmt = mgmt_port.unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT);
        self.toast(&client::hostcard_sending_logs(&req.host.name));
        let out = sender.input_sender().clone();
        std::thread::Builder::new()
            .name("punktfunk-sendlogs".into())
            .spawn(move || {
                let msg = pf_client_core::logring::send_bundle(
                    "punktfunk-client",
                    &req.host.name,
                    &req.host.addr,
                    (mgmt, req.host.port),
                    &identity,
                    req.host.pin_or_empty(),
                )
                .unwrap_or_else(|e| e);
                let _ = out.send(AppMsg::Toast(msg));
            })
            .ok();
    }

    pub(super) fn host_action(
        &self,
        req: ConnectRequest,
        mgmt: Option<u16>,
        action_id: String,
        label: String,
        danger: bool,
        sender: &ComponentSender<Self>,
    ) {
        let mgmt = mgmt.unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT);
        // An action that loses something running on that machine asks first, as Forget does.
        // Sleep is reversible from the same menu ("Wake host"), so it goes straight through.
        if danger {
            let dialog = adw::AlertDialog::new(
                Some(&pf_l10n::host::host_power_confirm_title(&label)),
                Some(&pf_client_core::host_actions::confirm_body(
                    &action_id,
                    &req.host.name,
                )),
            );
            dialog.add_responses(&[("cancel", common::common_cancel()), ("go", &label)]);
            dialog.set_response_appearance("go", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let out = sender.input_sender().clone();
            let (req, action_id, label) = (req.clone(), action_id.clone(), label.clone());
            dialog.connect_response(Some("go"), move |_, _| {
                out.send(AppMsg::HostAction {
                    req: req.clone(),
                    mgmt: Some(mgmt),
                    action_id: action_id.clone(),
                    label: label.clone(),
                    // Asked and answered.
                    danger: false,
                })
                .ok();
            });
            dialog.present(Some(&self.window));
            return;
        }
        // Blocking network on a worker, outcome as a toast — the SendLogs recipe.
        let identity = self.identity.clone();
        self.toast(&client::hostcard_action_asking(&label, &req.host.name));
        let out = sender.input_sender().clone();
        std::thread::Builder::new()
            .name("punktfunk-hostaction".into())
            .spawn(move || {
                let msg = pf_client_core::host_actions::run(
                    &req.host.name,
                    &req.host.addr,
                    mgmt,
                    req.host.port,
                    &identity,
                    req.host.pin_or_empty(),
                    &action_id,
                    &label,
                )
                .unwrap_or_else(|e| e);
                let _ = out.send(AppMsg::Toast(msg));
            })
            .ok();
    }

    /// The speed-test page. The test needs the link to itself, so it holds the whole shell
    /// until it ends, and says why it can't start while anything else runs.
    pub(super) fn speed_test(&mut self, req: ConnectRequest, sender: &ComponentSender<AppModel>) {
        if let Some(why) = speed_test_refused(&mut self.flights) {
            self.toast(why);
            return;
        }
        let sender = sender.clone();
        crate::hosts::speed::push(
            &self.nav,
            self.store.clone(),
            self.identity.clone(),
            req,
            &self.toasts,
            move || sender.input(AppMsg::SpeedTestDone),
        );
    }
}

/// Takes the shell for a speed test, or says why it can't start.
fn speed_test_refused(flights: &mut connect::Flights) -> Option<&'static str> {
    (!flights.hold_alone()).then(desktop::desktop_speedtest_stream_running)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::connect::CardKey;

    /// A speed test that can't start while a stream runs says why; one that starts takes the
    /// shell.
    #[test]
    fn a_speed_test_says_why_it_waits_for_a_stream() {
        let mut flights = connect::Flights::default();
        let at = connect::SessionKey {
            card: CardKey::parse("10.0.0.2:9777"),
            profile: None,
        };
        flights.sessions.entry(at).or_default().slot =
            connect::Slot::Session(CancelHandle::default(), None);
        assert_eq!(
            speed_test_refused(&mut flights),
            Some(desktop::desktop_speedtest_stream_running())
        );
        flights.sessions.clear();
        assert_eq!(speed_test_refused(&mut flights), None);
        assert!(flights.any(), "the test holds the shell");
    }
}
