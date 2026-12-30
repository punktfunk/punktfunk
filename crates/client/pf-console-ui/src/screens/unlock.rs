//! The prompt in front of a dial to a profile on a person's own account, which asks for its
//! password, or to a locked profile, which asks for its PIN; and its return when the host
//! refuses the unlock. The rules are `pf_client_core::unlock`. The console holds no device
//! key, so its one switch is "Stay signed in on this device".
//!
//! What was typed lives in one wiping buffer with room for the longest password the wire
//! takes, so typing never moves it, and goes when Sign In takes it or the screen closes. The
//! console's keyboard types it on every device, even where the device's own one types other
//! fields; for a PIN it is a number pad. Rows, announcements and the host's `EditField` show dots
//! or nothing. Back dials nothing.
//!
//! [`Unlock`] is the screen's state, and [`Unlock::step`] the one place it acts. [`view`] is what it
//! looks like.

use crate::glyphs::{Hint, HintKey};
use crate::screens::card_menu::host_mark;
use crate::screens::{ConnectIntent, Ctx, Focus, Outbox, ScreenState};
use crate::view::kit::{Typed, Typing};
use crate::view::shell::Title;
use crate::widgets::Entry;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::unlock;
use pf_l10n::client;
use punktfunk_core::quic::v2::msg::{Zeroizing, UNLOCK_PASSWORD_MAX};

mod view;

/// What takes focus: the field, the switch and Sign In. [`view`] gives each its name.
const PASSWORD: usize = 0;
const STAY: usize = 1;
const SIGN_IN: usize = 2;
/// What the field is called in the tree.
const FIELD: &str = "field";

pub(crate) struct Unlock {
    /// The dial this prompt opens, its profile named. Boxed, as every other screen would take as much
    /// room.
    intent: Box<ConnectIntent>,
    /// The profile's name, and its host's.
    name: String,
    host: String,
    /// The password, or the PIN.
    password: Zeroizing<String>,
    /// The profile opens with its PIN, not an account password.
    pin: bool,
    /// Set while the field is open.
    open: Option<Typing>,
    /// What has focus: the field for as long as it is open.
    on: usize,
    stay: bool,
    /// The host's sentence after a refusal, or why the password can't be sent.
    error: Option<String>,
}

pub(crate) enum Msg {
    /// Focus came to one of them.
    On(usize),
    /// OK on one.
    Pick(usize),
    Typed(Typed),
}

/// An empty buffer that holds the longest password without growing.
fn buffer() -> Zeroizing<String> {
    Zeroizing::new(String::with_capacity(UNLOCK_PASSWORD_MAX))
}

/// The field takes `ch` while the password stays inside the wire's bound, so the buffer never
/// reallocates and leaves a copy behind. Nothing typed is changed.
fn admits(text: &str, ch: char) -> bool {
    text.len() + ch.len_utf8() <= UNLOCK_PASSWORD_MAX
}

/// The PIN field takes a digit, a full-width one too, while it holds fewer than the longest PIN.
fn admits_digit(text: &str, ch: char) -> bool {
    let digit = ch.is_ascii_digit() || ('\u{FF10}'..='\u{FF19}').contains(&ch);
    digit && text.chars().count() < *unlock::PIN_LEN.end()
}

impl Unlock {
    /// The prompt for `intent`'s profile `name` on `host`, for its PIN when `pin`. `error` says why the
    /// last try was refused.
    pub(crate) fn new(
        intent: ConnectIntent,
        (name, host): (String, String),
        pin: bool,
        error: Option<String>,
    ) -> Unlock {
        Unlock {
            intent: Box::new(intent),
            name,
            host,
            password: buffer(),
            pin,
            open: None,
            on: PASSWORD,
            stay: false,
            error,
        }
    }

    #[cfg(test)]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Sign In: the dial with this password or PIN, past the checks it already passed. One
    /// the wire refuses stays in the field, and the page says why.
    fn submit(&mut self, fx: &mut Outbox) -> MenuPulse {
        self.close(fx);
        let problem = match self.pin {
            true => unlock::pin_digits(self.password.as_bytes()).err(),
            false => unlock::password_problem(self.password.as_bytes()),
        };
        if let Some(line) = problem {
            self.error = Some(line.into());
            return MenuPulse::Fail;
        }
        // The buffer itself moves into the unlock, which wipes it; no copy is made.
        let typed = std::mem::replace(
            &mut *self.password,
            String::with_capacity(UNLOCK_PASSWORD_MAX),
        );
        let typed = Zeroizing::new(typed.into_bytes());
        let made = match self.pin {
            true => unlock::pin_unlock(&typed, self.stay, None),
            false => unlock::prompt_unlock(typed, self.stay, None),
        };
        match made {
            Ok(u) => {
                fx.connect = Some((*self.intent).clone());
                fx.unlock = Some(u);
                fx.pop();
                MenuPulse::Confirm
            }
            Err(line) => {
                self.error = Some(line.into());
                MenuPulse::Fail
            }
        }
    }

    /// Puts the open field away. Focus goes to it, also where Sign In opened it.
    fn close(&mut self, fx: &mut Outbox) {
        if self.open.take().is_some() {
            fx.focus = Some(Focus::On(FIELD.into()));
        }
    }

    fn typed(&mut self, typed: Typed, fx: &mut Outbox) -> Option<MenuPulse> {
        let admits = if self.pin { admits_digit } else { admits };
        let returns = typed == Typed::Return;
        let (entry, pulse) = (self.open.as_mut()?).step(typed, &mut self.password, admits, fx);
        match entry {
            Entry::Stay => {}
            Entry::Close => {
                self.close(fx);
                // Return on a hardware keyboard leads on: the next one signs in.
                if returns && !self.password.is_empty() {
                    fx.focus = Some(Focus::On("sign in".into()));
                }
            }
            Entry::Done => return Some(self.submit(fx)),
        }
        pulse
    }
}

impl ScreenState for Unlock {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(i) => {
                self.on = i;
                return Some(MenuPulse::Move);
            }
            Msg::Typed(typed) => return self.typed(typed, fx),
            Msg::Pick(STAY) => {
                self.stay = !self.stay;
                return Some(MenuPulse::Toggle(self.stay));
            }
            Msg::Pick(SIGN_IN) if !self.password.is_empty() => return Some(self.submit(fx)),
            // The field, or Sign In with nothing typed: type first.
            Msg::Pick(_) => {
                self.on = PASSWORD;
                self.open = Some(match self.pin {
                    true => Typing::pin(),
                    false => Typing::secret(),
                });
            }
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        client::unlock_title(&self.name)
    }

    fn titled(&self, ctx: &Ctx) -> Title {
        let fp = &self.intent.fp_hex;
        let host = (ctx.hosts.iter()).find(|h| !h.fp_hex.is_empty() && h.fp_hex == *fp);
        Title {
            mark: host.map(host_mark),
            name: self.title(),
            state: vec![self.host.clone()],
            online: None,
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(open) = &self.open {
            return open.hints(ctx.device, client::unlock_sign_in());
        }
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_select()),
            Hint::new(HintKey::Back, pf_l10n::common::common_cancel()),
        ]
    }

    /// Whether something is typed, and never what.
    fn announcement(&self, _: &Ctx) -> Option<String> {
        use pf_l10n::console as m;
        let empty = self.password.is_empty();
        let said = match self.on {
            PASSWORD if self.pin && empty => m::console_unlock_pin_empty_a11y(),
            PASSWORD if self.pin => m::console_unlock_pin_entered_a11y(),
            PASSWORD if empty => m::console_unlock_password_empty_a11y(),
            PASSWORD => m::console_unlock_password_entered_a11y(),
            STAY if self.stay => m::console_unlock_stay_signed_in_on_a11y(),
            STAY => m::console_unlock_stay_signed_in_off_a11y(),
            _ => client::unlock_sign_in(),
        };
        Some(said.into())
    }
}

#[cfg(test)]
mod tests;
