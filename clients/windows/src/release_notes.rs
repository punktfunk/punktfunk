//! What changed in an update, as the signed feed carries it: Markdown bullets and bold.

/// One paragraph of the notes: runs of text, each bold or not.
#[derive(Debug, PartialEq)]
pub(crate) struct Paragraph {
    /// A list item, drawn after a bullet.
    pub(crate) bullet: bool,
    pub(crate) runs: Vec<(String, bool)>,
}

/// `notes` as paragraphs. A line that starts with `- ` or `* ` is a list item, a blank line
/// ends a paragraph, and `**` turns bold on and off. Every other character is text.
pub(crate) fn paragraphs(notes: &str) -> Vec<Paragraph> {
    let mut blocks: Vec<(bool, String)> = Vec::new();
    let mut open = false;
    for line in notes.lines().map(str::trim) {
        if line.is_empty() {
            open = false;
            continue;
        }
        let item = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
        match (item, blocks.last_mut()) {
            (None, Some((_, text))) if open => {
                text.push(' ');
                text.push_str(line);
            }
            _ => blocks.push((item.is_some(), item.unwrap_or(line).to_string())),
        }
        open = true;
    }
    blocks
        .into_iter()
        .map(|(bullet, text)| Paragraph {
            bullet,
            runs: runs(&text),
        })
        .collect()
}

/// Bold and plain runs of one paragraph. A last `**` without a partner stays text.
fn runs(text: &str) -> Vec<(String, bool)> {
    let mut parts: Vec<String> = text.split("**").map(String::from).collect();
    if parts.len().is_multiple_of(2) {
        let last = parts.pop().unwrap_or_default();
        if let Some(before) = parts.last_mut() {
            before.push_str("**");
            before.push_str(&last);
        }
    }
    parts
        .into_iter()
        .enumerate()
        .filter(|(_, p)| !p.is_empty())
        .map(|(i, p)| (p, i % 2 == 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(s: &str) -> (String, bool) {
        (s.into(), false)
    }

    fn bold(s: &str) -> (String, bool) {
        (s.into(), true)
    }

    #[test]
    fn bullets_and_bold_lose_their_marks() {
        let notes =
            "Works with 0.48 apps.\nSee below.\n\n- **Post-quantum pairings.** Apps move.\n\
                     * The library updates **by itself**\n  in every app.\n\n**Update soon.**";
        let p = paragraphs(notes);
        assert_eq!(
            p,
            [
                Paragraph {
                    bullet: false,
                    runs: vec![plain("Works with 0.48 apps. See below.")],
                },
                Paragraph {
                    bullet: true,
                    runs: vec![bold("Post-quantum pairings."), plain(" Apps move.")],
                },
                Paragraph {
                    bullet: true,
                    runs: vec![
                        plain("The library updates "),
                        bold("by itself"),
                        plain(" in every app."),
                    ],
                },
                Paragraph {
                    bullet: false,
                    runs: vec![bold("Update soon.")],
                },
            ]
        );
    }

    #[test]
    fn an_unpaired_mark_and_other_markdown_stay_text() {
        let p = paragraphs("**8** and [x](y) and **9");
        assert_eq!(p[0].runs, [bold("8"), plain(" and [x](y) and **9")]);
        assert_eq!(paragraphs("a **b")[0].runs, [plain("a **b")]);
        assert!(paragraphs("\n  \n").is_empty());
    }
}
