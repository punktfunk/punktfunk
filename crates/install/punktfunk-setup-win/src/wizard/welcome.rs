//! Welcome: the lockup, the Recommended / Custom choice, and the manage-mode buttons.

use super::*;
use std::time::Duration;

/// One of the two setup options on Welcome: a radio in a card, the whole card tappable. The
/// chosen one shows an accent ring drawn OVER the card (a stroke-only border, so taps pass
/// through) that fades in and out — the card itself never changes size, so nothing shifts.
fn option_card(
    w: &Wizard,
    cx: &ViewContext<Wizard>,
    custom: bool,
    title: &str,
    detail: &str,
) -> Grid {
    let selected = w.custom == custom;
    let card = Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(10.0))
        .padding(Thickness::new(16.0, 12.0, 16.0, 14.0))
        .on_pointer_released(cx.callback(move |_| Msg::Choose(custom)))
        .content(
            StackPanel::new().spacing(2.0).children((
                RadioButton::new()
                    .content(title)
                    .group_name("setup")
                    .is_checked(selected)
                    .on_checked(cx.callback(move |_| Msg::Choose(custom))),
                note(w, detail)
                    .font_size(12.5)
                    .margin(Thickness::new(30.0, 0.0, 0.0, 0.0)),
            )),
        );
    let ring = Border::new()
        .border_brush(ThemeBrush::Accent)
        .border_thickness(Thickness::uniform(2.0))
        .corner_radius(CornerRadius::uniform(10.0))
        .opacity(if selected { 1.0 } else { 0.0 })
        .opacity_transition(Duration::from_millis(180));
    Grid::new().children((card, ring))
}

/// The brand lockup — the mark above the "funk" wordmark — with the website's one-shot
/// intro (punktfunk-website `BrandMark.tsx` / `Wordmark.tsx`) at progress `t` (0 → 1 over 1.3 s):
/// the two circles orbit once on an axis into the screen, scaling in antiphase with a
/// small diagonal sway that vanishes at rest, the lens highlight fades in over the tail,
/// and the letters slide in from the right, staggered. Everything lands on the static mark,
/// in the accent's `shades`.
fn lockup(t: f64, shades: brand::Shades) -> View {
    use std::f64::consts::{FRAC_1_SQRT_2, TAU};
    // The site's geometry: circles r=194.41 in a 1000 box, cropped to the mark's own box.
    const R: f64 = 194.41;
    const BOX: f64 = 583.776;
    const ORIGIN: (f64, f64) = (208.627, 208.443);
    let k = MARK / BOX;
    let angle = TAU * (1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(4));
    let circle = |cx: f64, cy: f64, side: f64, color: Color| -> (f64, View) {
        let z = side * angle.sin() * 0.34;
        let p = 1.05 / (1.05 - z);
        let mag = side * 0.06 * (angle.cos() - 1.0);
        let (tx, ty) = (
            mag * -FRAC_1_SQRT_2 * 1000.0 * p,
            mag * FRAC_1_SQRT_2 * 1000.0 * p,
        );
        let d = 2.0 * R * k * p;
        let x = (cx - ORIGIN.0 + tx) * k - d / 2.0;
        let y = (cy - ORIGIN.1 + ty) * k - d / 2.0;
        (
            p,
            Ellipse::new()
                .fill(color)
                .width(d)
                .height(d)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(x, y, 0.0, 0.0))
                .into(),
        )
    };
    let light = circle(403.037, 597.262, 1.0, shades.light);
    let deep = circle(597.808, 402.853, -1.0, shades.deep);
    // The nearer circle paints on top; the crisp overlap only reads once they settle.
    let mut layers: Vec<View> = if light.0 <= deep.0 {
        vec![light.1, deep.1]
    } else {
        vec![deep.1, light.1]
    };
    let h = ((t - 0.6) / 0.346).clamp(0.0, 1.0);
    let h = 1.0 - (1.0 - h).powi(3);
    let size = MARK * (0.6 + 0.4 * h);
    layers.push(
        Image::new()
            .source_svg(brand::lens(shades.lens))
            .stretch(Stretch::Uniform)
            .width(size)
            .height(size)
            .opacity(h)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
    );
    let mark = Grid::new().width(MARK).height(MARK).children(layers);

    // Letters: each slides in from its own width, 0.55 s from 0.15 s + 90 ms per letter.
    const LETTER_W: [f64; 4] = [108.54, 133.33, 142.87, 141.79];
    let wk = WORD / 579.0;
    let wh = 136.0 * wk;
    let letters: Vec<View> = (0..4)
        .map(|i| {
            let start = (0.15 + 0.09 * i as f64) / 1.3;
            let e = ((t - start) / (0.55 / 1.3)).clamp(0.0, 1.0);
            let e = 1.0 - (1.0 - e).powi(5);
            let off = (1.0 - e) * LETTER_W[i] * wk;
            Image::new()
                .source_svg(brand::letter(shades.letters, i))
                .stretch(Stretch::Uniform)
                .width(WORD)
                .height(wh)
                .opacity(e)
                .margin(Thickness::new(off, 0.0, -off, 0.0))
                .into()
        })
        .collect();
    let word = Grid::new().width(WORD).height(wh).children(letters);
    StackPanel::new()
        .spacing(10.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .children((mark, word))
        .into()
}

pub(super) fn welcome_page(w: &Wizard, cx: &ViewContext<Wizard>) -> View {
    // One accent button per page: what most people opened this page for.
    let action = |label: &str, primary: bool, msg: Msg| -> View {
        let button = Button::new()
            .content(label)
            .min_width(if primary { 124.0 } else { 92.0 })
            .on_click(cx.message(msg));
        if primary {
            button.style(ButtonStyle::Accent).into()
        } else {
            button.into()
        }
    };
    // Manage mode (D9): an installed box re-titles Welcome and offers Update when this
    // installer is newer, Reconfigure, and Uninstall. The last opens the page the uninstaller
    // exe (D6) starts on, so the box that deletes the data never stands beside Update.
    let installed = w.screen.facts.installed_for(w.preset.artifact);
    let subtitle = installed.map(|inst| match (&inst.version, w.preset.artifact) {
        (Some(v), Artifact::Host) => tools::wizard_installed_host_version(v),
        (Some(v), Artifact::Client) => tools::wizard_installed_client_version(v),
        (None, Artifact::Host) => tools::wizard_installed_host().to_string(),
        (None, Artifact::Client) => tools::wizard_installed_client().to_string(),
    });
    let fresh_install = !w.uninstall && installed.is_none();
    let updating = !w.uninstall && w.offer == Offer::Update;
    let version = w.seams.version();
    let host = w.preset.artifact == Artifact::Host;
    // The sentence names what an uninstall leaves, so it follows the box under it.
    let delete_data = w.screen.choices.delete_data;
    let (sentence, buttons): (String, Vec<View>) = if w.uninstall {
        let mut buttons = vec![action(tools::wizard_uninstall(), true, Msg::Uninstall)];
        if !w.preset.uninstall {
            buttons.insert(0, back_button(cx, WizStep::Welcome));
        }
        let sentence = match (delete_data, host) {
            (false, _) => tools::wizard_welcome_uninstall().to_string(),
            (true, false) => tools::wizard_welcome_uninstall_all().to_string(),
            // A host's emulators and seat accounts go with its data.
            (true, true) => format!(
                "{} {}",
                tools::wizard_welcome_uninstall_all(),
                tools::wizard_delete_data_saves()
            ),
        };
        (sentence, buttons)
    } else if !fresh_install {
        let mut buttons = vec![
            action(tools::wizard_uninstall(), false, Msg::Uninstall),
            action(tools::wizard_reconfigure(), !updating, Msg::Reconfigure),
        ];
        if updating {
            buttons.push(action(tools::wizard_update(), true, Msg::Update));
        }
        let sentence = match w.offer {
            Offer::Update if host => tools::wizard_welcome_update_host().to_string(),
            Offer::Update => tools::wizard_welcome_update_client().to_string(),
            Offer::Older => tools::wizard_welcome_older(version),
            Offer::Same | Offer::Install => tools::wizard_welcome_manage().to_string(),
        };
        (sentence, buttons)
    } else {
        (
            if host {
                tools::wizard_welcome_host()
            } else {
                tools::wizard_welcome_client()
            }
            .to_string(),
            vec![continue_button(
                cx,
                WizStep::Welcome,
                w.go_label(WizStep::Welcome),
            )],
        )
    };
    let mut children: Vec<View> = vec![lockup(w.logo.linear(), brand::Shades::of(&w.palette))];
    if updating {
        children.push(
            TextBlock::new()
                .text(tools::wizard_update_title(version))
                .font_size(20.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        );
    }
    if let Some(subtitle) = subtitle {
        children.push(
            note(w, subtitle)
                .font_size(16.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .text_alignment(TextAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        );
    }
    children.push(
        note(w, sentence)
            .font_size(15.0)
            .text_alignment(TextAlignment::Center)
            .horizontal_alignment(HorizontalAlignment::Center)
            .max_width(520.0)
            .into(),
    );
    if w.uninstall {
        // Off at every start: deleting is this run's answer, never a remembered one.
        children.push(
            CheckBox::new()
                .content(tools::wizard_delete_data())
                .is_checked(delete_data)
                .on_is_checked_changed(
                    cx.callback(|on: Option<bool>| Msg::DeleteData(on == Some(true))),
                )
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        );
    }
    if fresh_install {
        let (recommended, custom) = match w.preset.artifact {
            Artifact::Host => (
                tools::wizard_recommended_host(),
                tools::wizard_custom_host(),
            ),
            Artifact::Client => (
                tools::wizard_recommended_client(),
                tools::wizard_custom_client(),
            ),
        };
        children.push(
            Grid::new()
                .columns([GridLength::STAR, GridLength::STAR])
                .column_spacing(12.0)
                .max_width(720.0)
                .margin(Thickness::new(0.0, 10.0, 0.0, 0.0))
                .children((
                    option_card(w, cx, false, tools::wizard_recommended(), recommended)
                        .grid_column(0),
                    option_card(w, cx, true, tools::wizard_custom(), custom).grid_column(1),
                ))
                .into(),
        );
    }
    let content = StackPanel::new()
        .spacing(16.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .children(children);
    frame(w, WizStep::Welcome, content, buttons)
}
