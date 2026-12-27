//! What the licences look like: the console's own texts, then the host's, as one text to read.

use super::LicensesScreen;
use crate::model::LicenseSection;
use crate::screens::Ctx;
use crate::theme::{Tone, Type, W};
use crate::view::kit::{Passage, Prose};
use crate::view::{prelude::*, Drawn};
use pf_l10n::{client, console};
use std::sync::Arc;

const MIT: &str = include_str!("../../../../../../LICENSE-MIT");
const APACHE: &str = include_str!("../../../../../../LICENSE-APACHE");
const GEIST_OFL: &str = include_str!("../../../assets/fonts/Geist-OFL.txt");

/// A style and an ink. The reader's title and a licence's heading have sizes of this screen's own.
type Look = (Type, Tone);
const TITLE: Look = (
    Type {
        size: 26.0,
        weight: W::Bold,
    },
    Tone::FULL,
);
const HEADING: Look = (
    Type {
        size: 18.0,
        weight: W::SemiBold,
    },
    Tone::of(0.95),
);
const BODY: Look = (Type::BODY, Tone::of(0.8));
/// A licence file's own text: smaller and quieter than the prose around it.
const TEXT: Look = (Type::FINE, Tone::of(0.62));

#[derive(Clone)]
pub(crate) struct Shows {
    version: String,
    host: Option<Arc<Vec<LicenseSection>>>,
}

/// The host's sections arrive once and never change, so they are not read again each frame.
impl PartialEq for Shows {
    fn eq(&self, other: &Shows) -> bool {
        let at = |s: &Shows| s.host.as_ref().map(Arc::as_ptr);
        self.version == other.version && at(self) == at(other)
    }
}

fn licences(Shows { version, host }: Shows) -> Element {
    let title = format!("Punktfunk {version}");
    let mut all = vec![
        (TITLE, &*title),
        (BODY, client::about_license_statement()),
        (BODY, ""),
        (HEADING, "MIT License"),
        (TEXT, MIT),
        (BODY, ""),
        (HEADING, "Apache License 2.0"),
        (TEXT, APACHE),
        (BODY, ""),
        (HEADING, client::about_bundled_font()),
        (BODY, client::about_geist_license()),
        (TEXT, GEIST_OFL),
    ];
    match &host {
        Some(host) => all.extend(
            host.iter()
                .flat_map(|s| [(BODY, ""), (HEADING, &*s.heading), (TEXT, &*s.text)]),
        ),
        None => all.extend([(BODY, ""), (BODY, console::console_about_loading_notices())]),
    }
    let passage = |((style, tone), words): (Look, &str)| Passage {
        words: words.into(),
        style,
        tone,
    };
    rsx! {
        Prose { passages: all.into_iter().map(passage).collect::<Vec<_>>() }
    }
}

impl Drawn for LicensesScreen {
    type Props = Shows;
    const COMPONENT: fn(Shows) -> Element = licences;

    fn props(&self, ctx: &Ctx) -> Shows {
        Shows {
            version: ctx.device.version.clone(),
            host: self.host.clone(),
        }
    }
}
