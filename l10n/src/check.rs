//! `pf-l10n check`: the rules on top of the format. Each rule is a small function over one
//! message, file or list, tested on its own; [`run`] applies them all to an l10n directory.
//! TypeScript-only parts get the key and placeholder rules, and the length budget when
//! `budgets.parts` gives them one; Paraglide owns the rest.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::apple::{self, camel};
use crate::catalog::{self, Catalog, File, Message, Part};
use crate::json::{self, Json};
use crate::plural;

/// Lengths by key suffix, and the length of a key without one.
type Budget = (Vec<(String, usize)>, usize);

#[derive(Clone)]
pub struct Rules {
    roles: Vec<(String, usize)>,
    label: usize,
    slack: f64,
    /// A part's own budget, from `budgets.parts`.
    parts: Vec<(String, Budget)>,
    banned: Vec<Banned>,
    retired: Vec<(String, String)>,
    debt: Vec<String>,
    /// `parts.apple`: the parts an Apple app reads, where SwiftUI renders Markdown.
    apple: Vec<String>,
    /// `read_elsewhere`: a key, or a prefix ending in `_`, and the repository that reads it.
    elsewhere: Vec<(String, String)>,
    /// `twins`: keys that may say what another key says, each with its reason.
    twins: Vec<String>,
}

#[derive(Clone)]
struct Banned {
    text: String,
    at_end: bool,
    why: String,
}

/// A budget object's `roles` (key suffix to length) and `label`.
fn budget_of(b: &Json) -> Option<Budget> {
    let roles = b
        .get("roles")?
        .as_obj()?
        .iter()
        .map(|(k, n)| Some((k.clone(), n.as_f64()? as usize)))
        .collect::<Option<_>>()?;
    Some((roles, b.get("label")?.as_f64()? as usize))
}

impl Rules {
    pub fn from_json(v: &Json) -> Result<Rules, String> {
        let field = |v: &Json, k: &str| v.get(k).and_then(Json::as_str).map(str::to_owned);
        let b = v.get("budgets").ok_or("budgets is missing")?;
        let (roles, label) =
            budget_of(b).ok_or("budgets needs roles, a key suffix to a length, and label")?;
        let slack = b
            .get("translation_slack")
            .and_then(Json::as_f64)
            .ok_or("budgets.translation_slack is a factor")?;
        let parts = match b.get("parts") {
            None => Vec::new(),
            Some(p) => p
                .as_obj()
                .and_then(|o| {
                    o.iter()
                        .map(|(name, b)| Some((name.clone(), budget_of(b)?)))
                        .collect()
                })
                .ok_or("budgets.parts maps a part to its own roles and label")?,
        };
        let list = |k: &str| v.get(k).and_then(Json::as_arr).unwrap_or_default();
        let banned = list("banned")
            .iter()
            .map(|e| {
                let at_end = match field(e, "at")?.as_str() {
                    "end" => true,
                    "anywhere" => false,
                    _ => return None,
                };
                Some(Banned {
                    text: field(e, "text")?,
                    at_end,
                    why: field(e, "why")?,
                })
            })
            .collect::<Option<_>>()
            .ok_or("banned holds {text, at: anywhere|end, why}")?;
        let retired = list("retired")
            .iter()
            .map(|e| Some((field(e, "term")?, field(e, "use")?)))
            .collect::<Option<_>>()
            .ok_or("retired holds {term, use}")?;
        let debt = v
            .get("debt")
            .and_then(Json::as_obj)
            .ok_or("debt maps a key to its reason")?
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        let apple = v
            .get("parts")
            .and_then(|p| p.get("apple"))
            .and_then(Json::as_strs)
            .unwrap_or_default();
        let elsewhere = match v.get("read_elsewhere") {
            None => Vec::new(),
            Some(o) => o
                .as_obj()
                .and_then(|o| {
                    o.iter()
                        .map(|(k, repo)| Some((k.clone(), repo.as_str()?.to_owned())))
                        .collect()
                })
                .ok_or("read_elsewhere maps a key, or a prefix ending in _, to a repository")?,
        };
        let twins = match v.get("twins") {
            None => Vec::new(),
            Some(o) => o
                .as_obj()
                .ok_or("twins maps a key to its reason")?
                .iter()
                .map(|(k, _)| k.clone())
                .collect(),
        };
        Ok(Rules {
            roles,
            label,
            slack,
            parts,
            banned,
            retired,
            debt,
            apple,
            elsewhere,
            twins,
        })
    }

    /// The rules for `part` when `budgets.parts` gives it its own budget.
    fn own(&self, part: &str) -> Option<Rules> {
        let (_, (roles, label)) = self.parts.iter().find(|(name, _)| name == part)?;
        Some(Rules {
            roles: roles.clone(),
            label: *label,
            ..self.clone()
        })
    }
}

/// A key's length budget: by its role suffix, or the label's for a key without one.
fn budget(rules: &Rules, key: &str, source: bool) -> usize {
    let base = rules
        .roles
        .iter()
        .find(|(suffix, _)| key.ends_with(suffix.as_str()))
        .map_or(rules.label, |r| r.1);
    if source {
        base
    } else {
        (base as f64 * rules.slack).round() as usize
    }
}

/// Whether `c` is East Asian Wide or Fullwidth: it draws about two Latin letters wide.
// A hand table of the common Wide blocks. Emoji, Yi and the rare blocks count 1; use
// `unicode-width` when pf-l10n may take a dependency.
fn is_wide(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x115F // Hangul Jamo
        | 0x2E80..=0x303E // CJK radicals, Kangxi, CJK punctuation
        | 0x3041..=0x33FF // kana, Bopomofo, Hangul compatibility Jamo, enclosed CJK
        | 0x3400..=0x4DBF // CJK ideographs, extension A
        | 0x4E00..=0x9FFF // CJK ideographs
        | 0xA960..=0xA97F // Hangul Jamo extended A
        | 0xAC00..=0xD7A3 // Hangul syllables
        | 0xF900..=0xFAFF // CJK compatibility ideographs
        | 0xFE30..=0xFE6F // CJK compatibility and small forms
        | 0xFF01..=0xFF60 // fullwidth forms
        | 0xFFE0..=0xFFE6 // fullwidth signs
        | 0x20000..=0x3FFFD // CJK ideographs, extension B onward
    )
}

/// The length a budget counts: a character is 1, a wide one 2. Latin text counts as
/// `chars().count()`.
fn width(text: &str) -> usize {
    text.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum()
}

fn over_budget(rules: &Rules, key: &str, text: &str, source: bool) -> Option<String> {
    let (len, max) = (width(text), budget(rules, key, source));
    let wide = if len == text.chars().count() {
        ""
    } else {
        " (a CJK character counts 2)"
    };
    (len > max).then(|| format!("{len} characters, over the budget of {max}{wide}"))
}

/// `needle` in `hay` as a whole word or phrase, ignoring case.
fn contains_word(hay: &str, needle: &str) -> bool {
    let (hay, needle) = (hay.to_lowercase(), needle.to_lowercase());
    hay.match_indices(&needle).any(|(i, m)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + m.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

fn banned(rules: &Rules, text: &str) -> Option<String> {
    let hit = rules.banned.iter().find(|b| {
        if b.at_end {
            text.trim_end().ends_with(b.text.as_str())
        } else {
            contains_word(text, &b.text)
        }
    })?;
    Some(format!("\"{}\": {}", hit.text, hit.why))
}

/// Markdown SwiftUI renders in a localized string instead of showing it: `*`, a backtick,
/// `~~`, `](` and an `_emphasis_` run.
fn markdown(text: &str) -> Option<&'static str> {
    let hit = ["*", "`", "~~", "]("]
        .into_iter()
        .find(|m| text.contains(m));
    let chars: Vec<char> = text.chars().collect();
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
    let open = |i: usize| {
        let before = i.checked_sub(1).and_then(|b| chars.get(b));
        chars[i] == '_' && !word(before) && chars.get(i + 1).is_some_and(|c| !c.is_whitespace())
    };
    let close = |i: usize| {
        let before = i.checked_sub(1).and_then(|b| chars.get(b));
        chars[i] == '_' && before.is_some_and(|c| !c.is_whitespace()) && !word(chars.get(i + 1))
    };
    let emphasis = (0..chars.len())
        .filter(|&i| open(i))
        .any(|i| (i + 2..chars.len()).any(close));
    hit.or(emphasis.then_some("_"))
}

fn retired(rules: &Rules, text: &str) -> Option<String> {
    let (term, instead) = rules
        .retired
        .iter()
        .find(|(term, _)| contains_word(text, term))?;
    Some(format!("\"{term}\" is retired; write \"{instead}\""))
}

/// A plural's variants against the categories `lang` needs. Silent for a language without a
/// rule: `shipped_rules` reports that where it matters.
fn categories(lang: &str, msg: &Message) -> Option<String> {
    let Message::Plural { cases, .. } = msg else {
        return None;
    };
    let need = plural::categories(lang)?;
    let mut have: Vec<plural::Category> = cases.iter().map(|(c, _)| *c).collect();
    have.sort();
    let names =
        |cs: &[plural::Category]| cs.iter().map(|c| c.name()).collect::<Vec<_>>().join(", ");
    (have != need).then(|| {
        format!(
            "{lang} plurals need {}; this has {}",
            names(need),
            names(&have)
        )
    })
}

/// A translation's placeholders against the source's.
fn placeholders(source: &Message, tr: &Message) -> Option<String> {
    let (want, have) = (source.placeholders(), tr.placeholders());
    let list = |s: &std::collections::BTreeSet<&str>| {
        s.iter()
            .map(|p| format!("{{{p}}}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    (want != have).then(|| {
        format!(
            "placeholders are {}, the source has {}",
            or_none(list(&have)),
            or_none(list(&want))
        )
    })
}

fn or_none(s: String) -> String {
    if s.is_empty() {
        "none".into()
    } else {
        s
    }
}

/// Keys a translation has and the source does not.
fn orphans(source: &File, tr: &File) -> Vec<String> {
    tr.entries
        .iter()
        .filter(|e| source.get(&e.key).is_none())
        .map(|e| format!("{}: {}: not in {}", tr.path, e.key, source.path))
        .collect()
}

/// A key in more than one part.
fn duplicates(parts: &[Part]) -> Vec<String> {
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    let mut out = Vec::new();
    for part in parts {
        for e in &part.source.entries {
            match seen.get(e.key.as_str()) {
                Some(first) => {
                    out.push(format!("{}: {}: also in {first}", part.source.path, e.key))
                }
                None => {
                    seen.insert(&e.key, &part.source.path);
                }
            }
        }
    }
    out
}

/// Notes for keys the part lacks, and messages with placeholders that have no note.
fn notes(part: &Part) -> Vec<String> {
    let Some(notes) = &part.notes else {
        return Vec::new();
    };
    let path = format!("messages/{}/notes.json", part.name);
    let stale = notes
        .iter()
        .filter(|(k, _)| part.source.get(k).is_none())
        .map(|(k, _)| format!("{path}: {k}: no message has this key"));
    let lacking = part
        .source
        .entries
        .iter()
        .filter(|e| !e.msg.placeholders().is_empty() && !notes.iter().any(|(k, _)| *k == e.key))
        .map(|e| format!("{path}: {}: has placeholders, so it needs a note", e.key));
    stale.chain(lacking).collect()
}

fn shipped_rules(shipped: &[String]) -> Vec<String> {
    shipped
        .iter()
        .filter(|l| plural::categories(l).is_none())
        .map(|l| format!("locales.json: {l} ships without a plural rule in src/plural.rs"))
        .collect()
}

const WEB_SETTINGS: &str = "web/project.inlang/settings.json";

/// The web console compiles the languages its inlang project lists, so that list is
/// `locales.json`'s source and shipped languages, no more and no fewer.
fn web_locales(shipped: &[String], settings: &str) -> Vec<String> {
    let listed = match json::parse(settings) {
        Ok(v) => v.get("locales").and_then(Json::as_strs),
        Err(e) => return vec![format!("{WEB_SETTINGS}: {e}")],
    };
    let Some(listed) = listed else {
        return vec![format!("{WEB_SETTINGS}: needs locales, a list of tags")];
    };
    let only = |a: &[String], b: &[String]| a.iter().filter(|l| !b.contains(l)).cloned().collect();
    let (lacks, extra): (Vec<String>, Vec<String>) =
        (only(shipped, &listed), only(&listed, shipped));
    let mut out = Vec::new();
    if !lacks.is_empty() {
        out.push(format!(
            "{WEB_SETTINGS}: locales lacks {}, which locales.json ships",
            lacks.join(", ")
        ));
    }
    if !extra.is_empty() {
        out.push(format!(
            "{WEB_SETTINGS}: locales lists {}, which locales.json does not ship",
            extra.join(", ")
        ));
    }
    out
}

/// [`web_locales`] for the web console beside `root`. A tree without a `web/` directory, such as
/// a test fixture, has nothing to check.
fn web_settings(root: &Path, shipped: &[String]) -> Vec<String> {
    let Some(repo) = root.parent().filter(|r| r.join("web").is_dir()) else {
        return Vec::new();
    };
    match std::fs::read_to_string(repo.join(WEB_SETTINGS)) {
        Ok(text) => web_locales(shipped, &text),
        Err(e) => vec![format!("{WEB_SETTINGS}: {e}")],
    }
}

fn stale_debt(rules: &Rules, parts: &[Part]) -> Vec<String> {
    rules
        .debt
        .iter()
        .filter(|k| !parts.iter().any(|p| p.source.get(k).is_some()))
        .map(|k| format!("rules.json: debt: {k}: no part has this key"))
        .collect()
}

/// Whether a `read_elsewhere` entry covers `key`: the key itself, or a prefix ending in `_`.
fn covers(entry: &str, key: &str) -> bool {
    match entry.strip_suffix('_') {
        Some(_) => key.starts_with(entry),
        None => key == entry,
    }
}

fn stale_elsewhere(rules: &Rules, parts: &[Part]) -> Vec<String> {
    let keys = parts.iter().flat_map(|p| &p.source.entries);
    rules
        .elsewhere
        .iter()
        .filter(|(entry, _)| !keys.clone().any(|e| covers(entry, &e.key)))
        .map(|(entry, _)| format!("rules.json: read_elsewhere: {entry}: no key has this name"))
        .collect()
}

/// A sentence of four words or more is written once: a second key with its text reads the
/// first. Text equal to a `common` message lives only in `common`. `twins` lists the keys
/// allowed to repeat one.
fn duplicate_texts(rules: &Rules, parts: &[Part]) -> Vec<String> {
    let mut by_text: BTreeMap<Vec<String>, Vec<(&Part, &catalog::Entry)>> = BTreeMap::new();
    for part in parts {
        for e in &part.source.entries {
            by_text.entry(e.msg.texts()).or_default().push((part, e));
        }
    }
    let mut out = Vec::new();
    for (texts, keys) in by_text.iter().filter(|(_, k)| k.len() > 1) {
        let shared = keys.iter().find(|(p, _)| p.name == "common");
        let long = texts.iter().map(|t| t.split_whitespace().count()).max() >= Some(4);
        let mut first = None;
        for (part, e) in keys {
            if part.name == "common" || rules.twins.contains(&e.key) {
                continue;
            }
            let other = match (shared, first) {
                (Some((_, c)), _) => &c.key,
                (None, Some(f)) if long => f,
                _ => {
                    first = Some(&e.key);
                    continue;
                }
            };
            out.push(format!(
                "{}: {}: says what {other} says; read that one, or list it in rules.json twins with why",
                part.source.path, e.key
            ));
        }
    }
    out
}

/// `twins` entries that name no key, or a key whose text no other key has.
fn stale_twins(rules: &Rules, parts: &[Part]) -> Vec<String> {
    let entries: Vec<&catalog::Entry> = parts.iter().flat_map(|p| &p.source.entries).collect();
    rules
        .twins
        .iter()
        .filter_map(|k| {
            let Some(e) = entries.iter().find(|e| e.key == *k) else {
                return Some(format!("rules.json: twins: {k}: no part has this key"));
            };
            let texts = e.msg.texts();
            let shared = entries
                .iter()
                .any(|o| o.key != *k && o.msg.texts() == texts);
            (!shared).then(|| format!("rules.json: twins: {k}: no other key says this; drop it"))
        })
        .collect()
}

fn glossary(root: &Path) -> Vec<String> {
    let v = match std::fs::read_to_string(root.join("glossary.json")) {
        Ok(text) => json::parse(&text),
        Err(e) => Err(e.to_string()),
    };
    match v {
        Ok(v)
            if v.get("terms").and_then(Json::as_arr).is_some()
                && v.get("never_translate").and_then(Json::as_strs).is_some() =>
        {
            Vec::new()
        }
        Ok(_) => vec![
            "glossary.json: needs terms, a list, and never_translate, a list of strings".into(),
        ],
        Err(e) => vec![format!("glossary.json: {e}")],
    }
}

/// Budgets, banned patterns and retired terms, for one file of a shared part.
fn policy(rules: &Rules, file: &File, source: bool) -> Vec<String> {
    let mut out = Vec::new();
    for e in file.entries.iter().filter(|e| !rules.debt.contains(&e.key)) {
        for text in e.msg.texts() {
            let mut found = vec![over_budget(rules, &e.key, &text, source)];
            if source {
                found.push(banned(rules, &text));
                found.push(retired(rules, &text));
            }
            out.extend(
                found
                    .into_iter()
                    .flatten()
                    .map(|why| format!("{}: {}: {why}", file.path, e.key)),
            );
        }
    }
    out
}

/// The apostrophe each language writes between two letters, and the one it never writes there.
const APOSTROPHE: [(&str, char, char); 3] =
    [("en", '\'', '’'), ("fr", '’', '\''), ("it", '’', '\'')];

/// `mark` between two letters; a placeholder's brace counts as a letter.
fn apostrophe(text: &str, mark: char) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.windows(3).any(|w| {
        w[1] == mark
            && (w[0].is_alphabetic() || w[0] == '}')
            && (w[2].is_alphabetic() || w[2] == '{')
    })
}

/// How a lone error sentence starts (writing.md §4).
const ERROR_LEADS: [&str; 4] = ["Couldn't", "Can't", "Wrong", "Something went wrong"];

/// One sentence: no stop with more text after it.
fn lone(text: &str) -> bool {
    !text.trim_end().char_indices().any(|(i, c)| {
        matches!(c, '.' | '!' | '?' | '…')
            && text[i + c.len_utf8()..].starts_with(char::is_whitespace)
    })
}

/// writing.md's style rules, in every language of every part. `source` is the part's English:
/// a key whose English is a lone error sentence ends without a full stop in every language. An
/// armed line is a label and a dash, never a question; English alone is held to it.
fn style(source: &File, file: &File) -> Vec<String> {
    let mark = APOSTROPHE.iter().find(|(lang, ..)| *lang == file.lang);
    let mut out = Vec::new();
    for e in &file.entries {
        let texts = e.msg.texts();
        if let Some((_, right, wrong)) = mark {
            if texts.iter().any(|t| apostrophe(t, *wrong)) {
                out.push(format!(
                    "{}: {}: write the apostrophe as {right}",
                    file.path, e.key
                ));
            }
        }
        let error = source.get(&e.key).is_some_and(|m| {
            m.texts()
                .iter()
                .any(|t| lone(t) && ERROR_LEADS.iter().any(|l| t.starts_with(l)))
        });
        if file.lang == "en" && texts.iter().any(|t| t.contains("? Press again")) {
            out.push(format!(
                "{}: {}: an armed line reads \"End game — press again\" (writing.md §4d)",
                file.path, e.key
            ));
        }
        if error && texts.iter().any(|t| lone(t) && t.ends_with('.')) {
            out.push(format!(
                "{}: {}: a lone error sentence ends without a full stop (writing.md §4)",
                file.path, e.key
            ));
        }
    }
    out
}

/// `markdown` over one file of a part an Apple app reads.
fn markdown_in(rules: &Rules, file: &File) -> Vec<String> {
    let mut out = Vec::new();
    for e in file.entries.iter().filter(|e| !rules.debt.contains(&e.key)) {
        for text in e.msg.texts() {
            out.extend(markdown(&text).map(|m| {
                format!(
                    "{}: {}: \"{m}\" reads as Markdown on Apple; reword it",
                    file.path, e.key
                )
            }));
        }
    }
    out
}

/// Budgets alone, for a TypeScript-only part with a budget of its own.
fn lengths(rules: &Rules, file: &File, source: bool) -> Vec<String> {
    let mut out = Vec::new();
    for e in file.entries.iter().filter(|e| !rules.debt.contains(&e.key)) {
        for text in e.msg.texts() {
            out.extend(
                over_budget(rules, &e.key, &text, source)
                    .map(|why| format!("{}: {}: {why}", file.path, e.key)),
            );
        }
    }
    out
}

/// Keys each translation lacks, for every language any part has or ships.
fn missing(cat: &Catalog) -> Vec<String> {
    let mut langs: Vec<&str> = cat
        .parts
        .iter()
        .flat_map(|p| p.translations.iter().map(|f| f.lang.as_str()))
        .collect();
    langs.extend(
        cat.shipped
            .iter()
            .map(String::as_str)
            .filter(|l| *l != cat.source),
    );
    langs.sort();
    langs.dedup();
    let mut out = Vec::new();
    for part in &cat.parts {
        for lang in &langs {
            let tr = part.translations.iter().find(|f| f.lang == *lang);
            for e in part
                .source
                .entries
                .iter()
                .filter(|e| tr.is_none_or(|f| f.get(&e.key).is_none()))
            {
                out.push(format!(
                    "messages/{}/{lang}.json: {}: not translated",
                    part.name, e.key
                ));
            }
        }
    }
    out
}

/// File extensions whose text can name a message: Rust `key()`, Kotlin and XML `R.string.key`
/// or `@string/key`, Swift `L10n.camelKey`, TypeScript `m.key(`, a packaging script's key.
const SOURCES: [&str; 10] = [
    "rs", "kt", "java", "swift", "ts", "tsx", "js", "jsx", "xml", "sh",
];

/// Keys of `parts` that a text in `texts` names as a whole word, snake_case or camelCase.
fn named<'p>(parts: &'p [Part], texts: &[String]) -> BTreeSet<&'p str> {
    let mut want: BTreeMap<String, &str> = BTreeMap::new();
    for e in parts.iter().flat_map(|p| &p.source.entries) {
        want.insert(e.key.clone(), &e.key);
        want.insert(camel(&e.key), &e.key);
    }
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    texts
        .iter()
        .flat_map(|t| t.split(|c| !word(c)))
        .filter_map(|token| want.get(token).copied())
        .collect()
}

/// The part whose ids the host builds from a code at run time; its `message_ids` test owns it.
const HOST: &str = "host";

/// Keys of `parts` that `seen` lacks, no `read_elsewhere` entry covers and the Apple generator
/// does not read, one line each. The host's part is left to the host.
fn unused_in(parts: &[Part], seen: &BTreeSet<&str>, elsewhere: &[(String, String)]) -> Vec<String> {
    let read = |key: &str| {
        seen.contains(key) || apple::reads(key) || elsewhere.iter().any(|(e, _)| covers(e, key))
    };
    let mut out = Vec::new();
    for part in parts.iter().filter(|p| p.name != HOST) {
        for e in part.source.entries.iter().filter(|e| !read(&e.key)) {
            out.push(format!(
                "{}: {}: no source file names this key; delete it in every language",
                part.source.path, e.key
            ));
        }
    }
    out
}

/// The text of each file `git ls-files` lists in `dir` that can name a message, outside `skip`.
fn tracked(dir: &Path, skip: Option<&Path>) -> Result<Vec<String>, String> {
    let listed = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "-z"])
        .output()
        .map_err(|e| format!("run git ls-files in {}: {e}", dir.display()))?;
    if !listed.status.success() {
        return Err(format!("git ls-files in {} failed", dir.display()));
    }
    Ok(String::from_utf8_lossy(&listed.stdout)
        .split('\0')
        .map(Path::new)
        .filter(|p| skip.is_none_or(|s| !p.starts_with(s)))
        .filter(|p| {
            let ext = p.extension().and_then(|e| e.to_str());
            ext.is_some_and(|e| SOURCES.contains(&e))
        })
        .filter_map(|p| std::fs::read_to_string(dir.join(p)).ok())
        .collect())
}

/// The messages no tracked source file names. It reads the repository the l10n directory sits
/// in, outside `l10n/` itself, as `git ls-files` lists it. A key built at run time is listed too:
/// name it whole where it is built.
pub fn unused(root: &Path) -> Result<Vec<String>, String> {
    let (cat, _) = catalog::load(root, true);
    let repo = root.parent().ok_or("the l10n directory has no parent")?;
    let texts = tracked(repo, Some(root.strip_prefix(repo).unwrap_or(root)))?;
    let elsewhere = Rules::from_json(&cat.rules)
        .map(|r| r.elsewhere)
        .unwrap_or_default();
    Ok(unused_in(
        &cat.parts,
        &named(&cat.parts, &texts),
        &elsewhere,
    ))
}

/// The keys `read_elsewhere` covers that no tracked file in `dirs` names, one line each
/// (`check --also`). Run it with the checkouts of the repositories the entries name.
pub fn also(root: &Path, dirs: &[PathBuf]) -> Result<Vec<String>, String> {
    let (cat, _) = catalog::load(root, true);
    let rules = Rules::from_json(&cat.rules)?;
    let mut texts = Vec::new();
    for dir in dirs {
        texts.extend(tracked(dir, None)?);
    }
    let seen = named(&cat.parts, &texts);
    let mut out = Vec::new();
    for e in cat.parts.iter().flat_map(|p| &p.source.entries) {
        let Some((_, repo)) = rules.elsewhere.iter().find(|(x, _)| covers(x, &e.key)) else {
            continue;
        };
        if !seen.contains(e.key.as_str()) {
            out.push(format!(
                "rules.json: read_elsewhere: {}: no file in the --also folders names it, though {repo} reads it",
                e.key
            ));
        }
    }
    Ok(out)
}

pub struct Report {
    pub problems: Vec<String>,
    pub missing: Vec<String>,
}

pub fn run(root: &Path) -> Report {
    let (cat, mut problems) = catalog::load(root, true);
    problems.extend(glossary(root));
    problems.extend(shipped_rules(&cat.shipped));
    problems.extend(web_settings(root, &cat.shipped));
    problems.extend(duplicates(&cat.parts));
    let rules = match Rules::from_json(&cat.rules) {
        Ok(rules) => Some(rules),
        Err(e) => {
            if cat.rules != Json::Null {
                problems.push(format!("rules.json: {e}"));
            }
            None
        }
    };
    if let Some(rules) = &rules {
        problems.extend(stale_debt(rules, &cat.parts));
        problems.extend(stale_elsewhere(rules, &cat.parts));
        problems.extend(duplicate_texts(rules, &cat.parts));
        problems.extend(stale_twins(rules, &cat.parts));
    }
    for part in &cat.parts {
        for tr in &part.translations {
            problems.extend(orphans(&part.source, tr));
            for e in &tr.entries {
                let Some(src) = part.source.get(&e.key) else {
                    continue;
                };
                problems.extend(
                    placeholders(src, &e.msg).map(|why| format!("{}: {}: {why}", tr.path, e.key)),
                );
            }
        }
        let own = rules.as_ref().and_then(|r| r.own(&part.name));
        let files = || std::iter::once(&part.source).chain(&part.translations);
        for file in files() {
            problems.extend(style(&part.source, file));
        }
        if part.ts_only {
            if let Some(own) = &own {
                for file in files() {
                    problems.extend(lengths(own, file, file.lang == cat.source));
                }
            }
            continue;
        }
        problems.extend(notes(part));
        for file in files() {
            for e in &file.entries {
                problems.extend(
                    categories(&file.lang, &e.msg)
                        .map(|why| format!("{}: {}: {why}", file.path, e.key)),
                );
            }
            if let Some(rules) = own.as_ref().or(rules.as_ref()) {
                problems.extend(policy(rules, file, file.lang == cat.source));
                if rules.apple.contains(&part.name) {
                    problems.extend(markdown_in(rules, file));
                }
            }
        }
    }
    Report {
        problems,
        missing: missing(&cat),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{parse_message, parse_pattern, Entry};

    fn rules() -> Rules {
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/rules.json")).unwrap();
        Rules::from_json(&json::parse(&text).unwrap()).unwrap()
    }

    fn plain(s: &str) -> Message {
        Message::Plain(parse_pattern(s).unwrap())
    }

    fn file(path: &str, lang: &str, entries: &[(&str, &str)]) -> File {
        let entries = entries
            .iter()
            .map(|(k, v)| Entry {
                key: (*k).into(),
                msg: plain(v),
            })
            .collect();
        File {
            lang: lang.into(),
            path: path.into(),
            entries,
        }
    }

    fn part(name: &str, entries: &[(&str, &str)], notes: &[(&str, &str)]) -> Part {
        Part {
            name: name.into(),
            ts_only: false,
            source: file(&format!("messages/{name}/en.json"), "en", entries),
            translations: Vec::new(),
            notes: Some(
                notes
                    .iter()
                    .map(|(k, v)| ((*k).into(), (*v).into()))
                    .collect(),
            ),
        }
    }

    #[test]
    fn budgets_by_role() {
        let r = rules();
        assert_eq!(budget(&r, "player_bitrate_hint", true), 110);
        assert_eq!(budget(&r, "pair_title", true), 60);
        assert_eq!(budget(&r, "notice_saved_body", true), 200);
        assert_eq!(budget(&r, "player_bitrate", true), 200);
        assert_eq!(budget(&r, "player_bitrate", false), 240);
        assert!(over_budget(&r, "player_bitrate", &"x".repeat(200), true).is_none());
        assert_eq!(
            over_budget(&r, "player_bitrate", &"é".repeat(201), true).unwrap(),
            "201 characters, over the budget of 200"
        );
    }

    #[test]
    fn latin_counts_as_characters() {
        for text in [
            "Statistics size",
            "Größe der Statistik… — wählen",
            "Tamaño: ¿está bien? ñ",
            "Размер статистики",
            "Ελληνικά ✓ ½ ‹x›",
            "e\u{301} combining",
            "ｱｲｳ halfwidth",
        ] {
            assert_eq!(width(text), text.chars().count(), "{text}");
        }
    }

    #[test]
    fn wide_characters_count_twice() {
        for (text, want) in [
            ("日本語", 6),
            ("ひらがなカタカナ", 16),
            ("한국어", 6),
            ("設定，ＯＫ。", 12),
            ("\u{3400}\u{20000}", 4),
            ("Wi-Fi 設定", 10),
        ] {
            assert_eq!(width(text), want, "{text}");
        }
        let r = rules();
        assert!(over_budget(&r, "player_bitrate", &"日".repeat(100), true).is_none());
        assert_eq!(
            over_budget(&r, "player_bitrate", &"日".repeat(101), true).unwrap(),
            "202 characters, over the budget of 200 (a CJK character counts 2)"
        );
    }

    #[test]
    fn a_part_keeps_its_own_budget() {
        let r = rules();
        let web = r.own("web").expect("rules.json gives web its own budget");
        assert_eq!(budget(&web, "store_install_note", true), 110);
        assert_eq!(budget(&web, "store_install_title", true), 200);
        assert_eq!(budget(&web, "store_install_title", false), 240);
        assert!(r.own("client").is_none());
        let v = json::parse(&format!("\"{}\"", "x".repeat(111))).unwrap();
        let f = File {
            lang: "en".into(),
            path: "messages/web/en.json".into(),
            entries: vec![Entry {
                key: "web_x_hint".into(),
                msg: parse_message(&v, true).unwrap(),
            }],
        };
        assert_eq!(
            lengths(&web, &f, true),
            ["messages/web/en.json: web_x_hint: 111 characters, over the budget of 110"]
        );
    }

    #[test]
    fn banned_patterns() {
        let r = rules();
        assert!(banned(&r, "Wait here, please.").unwrap().contains("please"));
        assert!(banned(&r, "It worked!").unwrap().contains("exclamation"));
        assert!(banned(&r, "The host failed to wake.").is_some());
        assert!(banned(&r, "The host cannot wake.").is_some());
        assert!(banned(&r, "Couldn't wake the host — it may be asleep.").is_none());
        assert!(banned(&r, "Is it on? Yes!?").is_none());
        assert!(banned(&r, "Displeased hosts").is_none());
    }

    #[test]
    fn unused_keys_are_listed() {
        let parts = [part(
            "a",
            &[
                ("a_rust", "1"),
                ("a_swift", "2"),
                ("a_none", "3"),
                ("a_part", "4"),
            ],
            &[],
        )];
        let sources = [
            "let t = client::a_rust();",
            "Text(L10n.aSwift)",
            "m.a_part_extra()",
        ]
        .map(String::from);
        let seen = named(&parts, &sources);
        let line = |k: &str| {
            format!("messages/a/en.json: {k}: no source file names this key; delete it in every language")
        };
        assert_eq!(
            unused_in(&parts, &seen, &[]),
            [line("a_none"), line("a_part")]
        );
        let elsewhere = [("a_none".into(), "r".into()), ("a_p_".into(), "r".into())];
        assert_eq!(unused_in(&parts, &seen, &elsewhere), [line("a_part")]);
        let host = [part("host", &[("apierr_x", "1")], &[])];
        assert!(unused_in(&host, &seen, &[]).is_empty());
        let generated = [part("apple", &[("apple_usage_microphone", "1")], &[])];
        assert!(unused_in(&generated, &seen, &[]).is_empty());
    }

    #[test]
    fn each_language_writes_one_apostrophe() {
        let en = file(
            "messages/a/en.json",
            "en",
            &[
                ("a_ok", "Couldn't reach {host}'s desk"),
                ("a_bad", "{host}’s desk"),
            ],
        );
        assert_eq!(
            style(&en, &en),
            ["messages/a/en.json: a_bad: write the apostrophe as '"]
        );
        let fr = file(
            "messages/a/fr.json",
            "fr",
            &[("a_ok", "L’hôte de {host}"), ("a_bad", "l'{host}")],
        );
        assert_eq!(
            style(&en, &fr),
            ["messages/a/fr.json: a_bad: write the apostrophe as ’"]
        );
        let de = file(
            "messages/a/de.json",
            "de",
            &[("a_quoted", "Die Netzwerke '{names}' sind")],
        );
        assert!(style(&en, &de).is_empty());
    }

    #[test]
    fn a_lone_error_sentence_has_no_full_stop() {
        let en = file(
            "messages/a/en.json",
            "en",
            &[
                ("a_lone", "Couldn't reach {host}."),
                ("a_two", "Couldn't reach it. Wake it first."),
                ("a_ok", "Couldn't reach it"),
            ],
        );
        let de = file(
            "messages/a/de.json",
            "de",
            &[
                ("a_lone", "{host} war nicht erreichbar."),
                ("a_ok", "Nicht erreichbar"),
            ],
        );
        let said = |path: &str| {
            format!(
                "{path}: a_lone: a lone error sentence ends without a full stop (writing.md §4)"
            )
        };
        assert_eq!(style(&en, &en), [said("messages/a/en.json")]);
        assert_eq!(style(&en, &de), [said("messages/a/de.json")]);
    }

    #[test]
    fn an_armed_line_is_no_question() {
        let en = file(
            "messages/a/en.json",
            "en",
            &[
                ("a_asked", "End game? Press again"),
                ("a_armed", "End game — press again"),
            ],
        );
        assert_eq!(
            style(&en, &en),
            ["messages/a/en.json: a_asked: an armed line reads \"End game — press again\" (writing.md §4d)"]
        );
    }

    #[test]
    fn a_sentence_is_written_once() {
        let parts = [
            part("common", &[("common_off", "Off")], &[]),
            part(
                "a",
                &[
                    ("a_off", "Off"),
                    ("a_one", "Pick a host to start."),
                    ("a_two", "Pick a host to start."),
                    ("a_short", "Not now"),
                    ("a_brief", "Not now"),
                ],
                &[],
            ),
        ];
        let mut r = rules();
        r.twins.clear();
        let said = |k: &str, o: &str| {
            format!("messages/a/en.json: {k}: says what {o} says; read that one, or list it in rules.json twins with why")
        };
        assert_eq!(
            duplicate_texts(&r, &parts),
            [said("a_off", "common_off"), said("a_two", "a_one")]
        );
        r.twins = vec![
            "a_off".into(),
            "a_two".into(),
            "a_gone".into(),
            "a_short".into(),
        ];
        assert!(duplicate_texts(&r, &parts).is_empty());
        assert_eq!(
            stale_twins(&r, &parts),
            ["rules.json: twins: a_gone: no part has this key"]
        );
    }

    #[test]
    fn every_key_is_read() {
        let lines = unused(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(lines.is_empty(), "{}", lines.join("\n"));
    }

    #[test]
    fn elsewhere_covers_a_key_or_a_prefix() {
        assert!(covers("a_x", "a_x"));
        assert!(!covers("a_x", "a_x_y"));
        assert!(covers("a_", "a_x_y"));
        assert!(!covers("a_", "b_a_x"));
        let mut r = rules();
        r.elsewhere = vec![("a_x".into(), "r".into()), ("b_".into(), "r".into())];
        assert_eq!(
            stale_elsewhere(&r, &[part("a", &[("a_x", "x")], &[])]),
            ["rules.json: read_elsewhere: b_: no key has this name"]
        );
    }

    #[test]
    fn markdown_is_found() {
        for bad in [
            "a *b* c", "run `ls`", "~~gone~~", "[a](b)", "a _b_ c", "_b c_", "_b_",
        ] {
            assert!(markdown(bad).is_some(), "{bad}");
        }
        for fine in [
            "snake_case and a_b_c",
            "{host_name} left",
            "a _ b",
            "_a",
            "Use ~ for home",
            "Up to {rate} Mbit/s",
        ] {
            assert!(markdown(fine).is_none(), "{fine}");
        }
        let mut r = rules();
        let msgs = [("a_x", "*B*"), ("a_y", "ok")];
        let f = file("messages/apple/en.json", "en", &msgs);
        assert_eq!(
            markdown_in(&r, &f),
            ["messages/apple/en.json: a_x: \"*\" reads as Markdown on Apple; reword it"]
        );
        r.debt = vec!["a_x".into()];
        assert!(markdown_in(&r, &f).is_empty());
    }

    #[test]
    fn retired_terms() {
        let r = rules();
        assert_eq!(
            retired(&r, "Up to 80 Mbps").unwrap(),
            "\"Mbps\" is retired; write \"Mbit/s\""
        );
        assert!(retired(&r, "80 Mb/s").is_some());
        assert!(retired(&r, "Stream to this iPhone.").is_some());
        assert!(retired(&r, "Up to 80 Mbit/s on this device").is_none());
    }

    #[test]
    fn plural_categories() {
        let pl = |arms: &str| {
            let src = format!(
                r#"[{{"declarations": ["local n = count: plural"], "selectors": ["n"], "match": {{{arms}}}}}]"#
            );
            parse_message(&json::parse(&src).unwrap(), false).unwrap()
        };
        assert!(categories("en", &pl(r#""n=one": "a", "n=*": "b""#)).is_none());
        assert_eq!(
            categories("en", &pl(r#""n=*": "b""#)).unwrap(),
            "en plurals need one, other; this has other"
        );
        assert!(categories(
            "pl",
            &pl(r#""n=one": "a", "n=few": "b", "n=many": "c", "n=other": "d""#)
        )
        .is_none());
        assert!(categories("ru", &pl(r#""n=one": "a", "n=other": "d""#)).is_some());
        assert!(categories("ar", &pl(r#""n=one": "a", "n=other": "d""#)).is_none());
        assert!(categories("en", &plain("x")).is_none());
    }

    #[test]
    fn other_only_plural() {
        let pl = |arms: &str| {
            let src = format!(
                r#"[{{"declarations": ["local n = count: plural"], "selectors": ["n"], "match": {{{arms}}}}}]"#
            );
            parse_message(&json::parse(&src).unwrap(), false).unwrap()
        };
        for lang in ["ja", "ko", "zh-Hans", "zh-Hant"] {
            assert!(categories(lang, &pl(r#""n=*": "d""#)).is_none(), "{lang}");
            assert!(
                categories(lang, &pl(r#""n=other": "d""#)).is_none(),
                "{lang}"
            );
            assert_eq!(
                categories(lang, &pl(r#""n=one": "a", "n=other": "d""#)).unwrap(),
                format!("{lang} plurals need other; this has one, other")
            );
        }
    }

    #[test]
    fn translation_placeholders() {
        assert!(placeholders(&plain("{a} and {b}"), &plain("{b} und {a}")).is_none());
        assert_eq!(
            placeholders(&plain("{a} x"), &plain("x")).unwrap(),
            "placeholders are none, the source has {a}"
        );
    }

    #[test]
    fn translation_orphans() {
        let src = file("messages/x/en.json", "en", &[("x_a", "A")]);
        let tr = file("messages/x/de.json", "de", &[("x_a", "A"), ("x_b", "B")]);
        assert_eq!(
            orphans(&src, &tr),
            ["messages/x/de.json: x_b: not in messages/x/en.json"]
        );
    }

    #[test]
    fn keys_in_two_parts() {
        let parts = [
            part("a", &[("x_one", "1")], &[]),
            part("b", &[("x_one", "1"), ("x_two", "2")], &[]),
        ];
        assert_eq!(
            duplicates(&parts),
            ["messages/b/en.json: x_one: also in messages/a/en.json"]
        );
    }

    #[test]
    fn notes_cover_placeholders() {
        let p = part(
            "a",
            &[("a_x", "{name} joined"), ("a_y", "Plain")],
            &[("a_gone", "stale")],
        );
        assert_eq!(
            notes(&p),
            [
                "messages/a/notes.json: a_gone: no message has this key",
                "messages/a/notes.json: a_x: has placeholders, so it needs a note"
            ]
        );
    }

    #[test]
    fn shipped_languages_have_rules() {
        let ok = ["en", "pl", "ja", "zh-Hant"].map(String::from);
        assert!(shipped_rules(&ok).is_empty());
        assert_eq!(
            shipped_rules(&["ar".into()]),
            ["locales.json: ar ships without a plural rule in src/plural.rs"]
        );
    }

    #[test]
    fn web_lists_the_shipped_languages() {
        let shipped = ["en", "de", "fr"].map(String::from);
        let settings = |locales: &str| format!(r#"{{"baseLocale": "en", "locales": {locales}}}"#);
        assert!(web_locales(&shipped, &settings(r#"["fr", "en", "de"]"#)).is_empty());
        assert_eq!(
            web_locales(&shipped, &settings(r#"["en", "de", "es"]"#)),
            [
                "web/project.inlang/settings.json: locales lacks fr, which locales.json ships",
                "web/project.inlang/settings.json: locales lists es, which locales.json does not ship"
            ]
        );
        assert_eq!(web_locales(&shipped, "{}").len(), 1);
        assert_eq!(web_locales(&shipped, "{").len(), 1);
    }

    #[test]
    fn web_settings_follow_the_repository() {
        let l10n = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(web_settings(&l10n.join("tests/fixture"), &["xx".into()]).is_empty());
        assert_eq!(web_settings(l10n, &["xx".into()]).len(), 2);
    }

    #[test]
    fn debt_names_real_keys() {
        let mut r = rules();
        r.debt = vec!["a_x".into(), "a_gone".into()];
        assert_eq!(
            stale_debt(&r, &[part("a", &[("a_x", "x")], &[])]),
            ["rules.json: debt: a_gone: no part has this key"]
        );
    }

    #[test]
    fn policy_skips_debt_and_spares_translations() {
        let mut r = rules();
        let long = "y".repeat(205);
        let f = file(
            "messages/a/en.json",
            "en",
            &[("a_x", &long), ("a_y", "Done!")],
        );
        assert_eq!(policy(&r, &f, true).len(), 2);
        assert!(policy(
            &r,
            &file(
                "messages/a/de.json",
                "de",
                &[("a_x", &long), ("a_y", "Fertig!")]
            ),
            false
        )
        .is_empty());
        r.debt = vec!["a_x".into(), "a_y".into()];
        assert!(policy(&r, &f, true).is_empty());
    }

    #[test]
    fn seed_is_clean() {
        let report = run(Path::new(env!("CARGO_MANIFEST_DIR")));
        assert!(report.problems.is_empty(), "{}", report.problems.join("\n"));
    }

    #[test]
    fn bad_fixture_matches_golden() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture-bad");
        let report = run(&root);
        let missing = report.missing.iter().map(|m| format!("missing: {m}"));
        let got: Vec<String> = report.problems.iter().cloned().chain(missing).collect();
        crate::golden("check-bad.txt", &(got.join("\n") + "\n"));
    }
}
