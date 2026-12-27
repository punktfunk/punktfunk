//! Install: this run's phases as a checklist, filled in as the executor reports. Warnings and
//! the failure always show; the command transcript waits behind Show details.

use super::*;

/// Segoe Fluent glyphs for a finished phase.
const GLYPH_DONE: &str = "\u{EC61}";
const GLYPH_WARNED: &str = "\u{E7BA}";
const GLYPH_FAILED: &str = "\u{EB90}";

/// The icon column; the title starts past it.
const ICON_W: f64 = 28.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mark {
    Pending,
    Running,
    Done,
    Warned,
    Failed,
}

/// The log split at its phase headings: the executor announces each plan phase in order, so
/// the n-th heading opens phase n. Lines before the first heading have no phase and drop.
pub(super) fn group(log: &[LogLine]) -> Vec<Vec<&LogLine>> {
    let mut groups: Vec<Vec<&LogLine>> = Vec::new();
    for line in log {
        if line.kind == LineKind::Phase {
            groups.push(Vec::new());
        } else if let Some(open) = groups.last_mut() {
            open.push(line);
        }
    }
    groups
}

/// Phase `i`'s mark, given the groups reported so far and the run's state.
pub(super) fn mark(i: usize, groups: &[Vec<&LogLine>], install: InstallPhase) -> Mark {
    let Some(lines) = groups.get(i) else {
        return Mark::Pending;
    };
    let warned = lines.iter().any(|l| l.kind == LineKind::Warn);
    let last = i + 1 == groups.len();
    match install {
        InstallPhase::Running if last => Mark::Running,
        InstallPhase::Failed if last => Mark::Failed,
        _ if warned => Mark::Warned,
        _ => Mark::Done,
    }
}

fn icon(w: &Wizard, mark: Mark) -> View {
    let glyph = |glyph: &str, brush: Brush| -> View {
        FontIcon::new()
            .glyph(glyph)
            .font_size(16.0)
            .foreground(brush)
            .into()
    };
    match mark {
        Mark::Pending => Ellipse::new()
            .stroke(MUTED)
            .stroke_thickness(1.5)
            .width(14.0)
            .height(14.0)
            .into(),
        Mark::Running => ProgressRing::new()
            .is_active(true)
            .is_indeterminate(true)
            .width(16.0)
            .height(16.0)
            .into(),
        Mark::Done => glyph(GLYPH_DONE, ThemeBrush::Accent.into()),
        Mark::Warned => glyph(GLYPH_WARNED, w.palette.get(Token::SystemCaution)),
        Mark::Failed => glyph(GLYPH_FAILED, ThemeBrush::SystemCritical.into()),
    }
}

/// One reported line under its phase. `None` hides it: a summary keeps only what went wrong.
fn line_view(w: &Wizard, line: &LogLine, all: bool) -> Option<View> {
    let text = |text: &str, brush: Brush, size: f64| -> TextBlock {
        TextBlock::new()
            .text(text)
            .font_size(size)
            .text_wrapping(TextWrapping::Wrap)
            .is_text_selection_enabled(true)
            .foreground(brush)
    };
    let view: View = match line.kind {
        LineKind::Warn => text(&line.text, w.palette.get(Token::SystemCaution), 12.5).into(),
        LineKind::Fail => text(&line.text, ThemeBrush::SystemCritical.into(), 12.5).into(),
        _ if !all => return None,
        LineKind::Cmd => text(&line.text, w.palette.get(Token::TertiaryText), 11.5)
            .font_family(MONO)
            .into(),
        LineKind::Text if line.text.is_empty() => return None,
        _ => text(&line.text, w.palette.get(Token::SecondaryText), 12.0).into(),
    };
    Some(view)
}

fn phase_row(w: &Wizard, title: &str, mark: Mark, lines: &[&LogLine]) -> View {
    let all = w.details || mark == Mark::Failed;
    let mut body: Vec<View> = vec![{
        let title = TextBlock::new()
            .text(title)
            .font_size(14.0)
            .text_wrapping(TextWrapping::Wrap);
        match mark {
            Mark::Pending => title.foreground(w.palette.get(Token::TertiaryText)),
            Mark::Running | Mark::Failed => title.font_weight(FontWeight::SEMI_BOLD),
            _ => title,
        }
        .into()
    }];
    body.extend(lines.iter().filter_map(|l| line_view(w, l, all)));
    Grid::new()
        .columns([GridLength::Pixel(ICON_W), GridLength::STAR])
        .children((
            Border::new()
                .width(18.0)
                .height(20.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .grid_column(0)
                .content(icon(w, mark)),
            StackPanel::new().spacing(3.0).grid_column(1).children(body),
        ))
        .into()
}

pub(super) fn install_page(w: &Wizard, cx: &ViewContext<Wizard>) -> View {
    let groups = group(&w.log);
    let rows: Vec<View> = w
        .phases
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let lines = groups.get(i).map(Vec::as_slice).unwrap_or_default();
            phase_row(w, title, mark(i, &groups, w.install), lines)
        })
        .collect();
    let failed = w.install == InstallPhase::Failed;
    let status = if failed {
        tools::wizard_install_failed()
    } else if w.uninstall {
        tools::wizard_removing()
    } else if w.offer == Offer::Update {
        tools::wizard_updating()
    } else {
        tools::wizard_installing()
    };
    let status = if failed {
        TextBlock::new()
            .text(status)
            .foreground(ThemeBrush::SystemCritical)
    } else {
        note(w, status)
    };
    let head = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .grid_row(0)
        .children((
            status
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(0),
            HyperlinkButton::new()
                .content(if w.details {
                    tools::wizard_details_hide()
                } else {
                    tools::wizard_details_show()
                })
                .on_click(cx.message(Msg::Details(!w.details)))
                .grid_column(1),
        ));
    // A Star row bounds the card, so the list scrolls inside it; a ratio of 1 keeps the end in
    // view while lines arrive.
    let list = card(
        ScrollView::new().vertical_anchor_ratio(1.0).content(
            StackPanel::new()
                .spacing(12.0)
                .margin(Thickness::new(0.0, 4.0, 12.0, 4.0))
                .children(rows),
        ),
    )
    .padding(Thickness::new(18.0, 14.0, 6.0, 14.0))
    .grid_row(2);
    let content = Grid::new()
        .rows([GridLength::Auto, GridLength::Auto, GridLength::STAR])
        .row_spacing(10.0)
        .children((
            head,
            // Range 0–100 is the widget's default; the value eases in `Wizard::bar`.
            ProgressBar::new().value(w.bar.eased() * 100.0).grid_row(1),
            list,
        ));
    let buttons = if failed {
        vec![Button::new()
            .content(common::common_close())
            .min_width(92.0)
            .on_click(cx.message(Msg::Exit(1)))
            .into()]
    } else {
        vec![] // no cancel mid-plan: the executor's steps are not interruptible-safe
    };
    frame(w, WizStep::Install, content, buttons)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(kind: LineKind, text: &str) -> LogLine {
        LogLine {
            kind,
            text: text.into(),
        }
    }

    #[test]
    fn phases_fill_in_as_the_executor_reports() {
        let log = [
            line(LineKind::Phase, "a"),
            line(LineKind::Cmd, "reg add"),
            line(LineKind::Phase, "b"),
            line(LineKind::Warn, "driver leg"),
            line(LineKind::Phase, "c"),
            line(LineKind::Fail, "exited 1"),
        ];
        let groups = group(&log);
        let marks = |install| -> Vec<Mark> { (0..4).map(|i| mark(i, &groups, install)).collect() };
        use Mark::*;
        assert_eq!(
            marks(InstallPhase::Running),
            [Done, Warned, Running, Pending]
        );
        assert_eq!(marks(InstallPhase::Failed), [Done, Warned, Failed, Pending]);
        assert_eq!(
            groups[2].len(),
            1,
            "the failure lands in the phase it stopped"
        );
    }
}
