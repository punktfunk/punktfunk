//! Open-source licences, on every platform that shows the row. The console's own texts are compiled
//! in: Punktfunk's licence and the Geist typeface it embeds, whose OFL has to travel with it. Each
//! host adds what it bundles ([`LicenseSection`]), asked for with [`ConsoleCmd::LoadLicenses`] when
//! the screen opens. [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, LicenseSection};
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use std::sync::Arc;

mod view;

pub(crate) struct LicensesScreen {
    /// The host's sections; `None` until they arrive.
    host: Option<Arc<Vec<LicenseSection>>>,
}

/// The host's sections arrived.
pub(crate) struct Loaded(pub(crate) Arc<Vec<LicenseSection>>);

impl LicensesScreen {
    /// Opens asking the host for its sections; the shell hands them over once in.
    pub(crate) fn new(fx: &mut Outbox) -> LicensesScreen {
        fx.cmds.push(ConsoleCmd::LoadLicenses);
        LicensesScreen { host: None }
    }

    pub(crate) fn waiting(&self) -> bool {
        self.host.is_none()
    }
}

impl ScreenState for LicensesScreen {
    type Msg = Loaded;

    fn step(&mut self, Loaded(host): Loaded, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        self.host = Some(host);
        None
    }

    fn title(&self) -> String {
        pf_l10n::client::about_licenses_title().into()
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("info")
    }

    /// Nothing in it takes focus.
    fn announcement(&self, _: &Ctx) -> Option<String> {
        Some(self.title())
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Adjust, pf_l10n::console::console_hint_page()),
            Hint::new(HintKey::Back, pf_l10n::common::common_done()),
        ]
    }
}

/// Greedy word wrap. A word wider than `width` on its own is cut by characters, so no
/// text is ever clipped. An empty line stays one empty line.
pub(crate) fn wrap(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    if text.is_empty() || measure(text) <= width {
        return vec![text.to_string()];
    }
    let indent: String = text.chars().take_while(|c| *c == ' ').collect();
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let candidate = if line.is_empty() {
            format!("{indent}{word}")
        } else {
            format!("{line} {word}")
        };
        if measure(&candidate) <= width {
            line = candidate;
            continue;
        }
        if !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        // Alone and still too wide: cut it.
        let mut piece = String::new();
        for c in word.chars() {
            piece.push(c);
            if measure(&piece) > width && piece.chars().count() > 1 {
                piece.pop();
                out.push(std::mem::take(&mut piece));
                piece.push(c);
            }
        }
        line = piece;
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::Testbed;
    use crate::view::Hosted;

    /// One unit per character, so widths read as column counts.
    fn cols(s: &str) -> f32 {
        s.chars().count() as f32
    }

    #[test]
    fn a_short_line_stays_whole() {
        assert_eq!(wrap("MIT License", 40.0, cols), vec!["MIT License"]);
        assert_eq!(wrap("", 40.0, cols), vec![""]);
    }

    #[test]
    fn a_long_line_breaks_between_words_and_keeps_its_indent() {
        let got = wrap("    the quick brown fox jumps", 14.0, cols);
        assert_eq!(got, vec!["    the quick", "brown fox", "jumps"]);
        assert!(got.iter().all(|l| cols(l) <= 14.0));
    }

    #[test]
    fn a_word_too_wide_for_the_line_is_cut_not_clipped() {
        let url = "https://example.com/a/very/long/path";
        let got = wrap(url, 10.0, cols);
        assert!(got.iter().all(|l| cols(l) <= 10.0));
        assert_eq!(got.concat(), url);
    }

    #[test]
    fn opening_asks_the_host_for_its_sections() {
        let mut fx = Outbox::default();
        let mut bed = Testbed::new(Hosted::of(LicensesScreen::new(&mut fx)), &[]);
        assert_eq!(fx.cmds, vec![ConsoleCmd::LoadLicenses]);
        assert!(bed.screen.waiting());
        let section = LicenseSection {
            heading: "Third-party software".into(),
            text: "serde — MIT".into(),
        };
        bed.with(|s, ctx, fx| s.tell(Loaded(Arc::new(vec![section])), ctx, fx));
        assert!(!bed.screen.waiting());
    }
}
