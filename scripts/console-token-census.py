#!/usr/bin/env python3
"""
Console token census: the look literals a contributor types in pf-console-ui.

Usage:  python3 scripts/console-token-census.py <repo-root> [--check | --update]

Counts, per directory of crates/client/pf-console-ui/src (screens, shell, view, widgets; every
other file and directory is `root`), these literals in production code:

  text    in screens, shell and widgets: a text call that takes a weight and a size,
          `W::Bold, TITLE * k`, where a style would do: `fonts.at(Type::TITLE, k)`.
          Elsewhere, a bare number as the size of a text call: `W::Bold, 15.0 * k`
  fg      an ink strength typed at the call: `ui.fg(0.62)`
  accent  an accent strength typed at the call: `ui.accent(0.14)`
  plain   `PanelStroke::Plain(`
  fade    a number as the last argument of `approach(`: `approach(a, b, dt, 0.12)`
  color   `Color4f::new(`
  size    a length typed in screens/ or view/, view/kit/ excepted. Zero and one never count.
          Three shapes, one count per number:
          a number first in the value of one of `width`, `min_width`, `max_width`, `height`,
          `min_height`, `max_height`, `gap`, `padding`, `pad`, `extent`, `high`, `size`,
          `corner`, `cut`, `focusable`, `least`, `whole`, `air`, `bleed`, `beyond`, `under`:
          `gap: 12.0`;
          a number times the scale, `13.0 * k`, `k * 13.0`, `f64::from(k)`, `self.k`;
          a top-level `const` or `static` of type f32 or f64 set to a bare number. A time, a
          share or a count under such a name is counted too.
          Not counted: a number that multiplies anything but the scale (`w * 0.06`,
          `MARK * 0.62`), an argument of a call (`.min(360.0)`), a number inside an
          expression or an array on a `const`, and a constant inside a fn or an impl.

Production code is what is left after dropping tests.rs, any tests/ directory, a file a
`#[cfg(test)] mod x;` declares, and every item under `#[cfg(test)]`. Comments and string
literals never count. For every kind but `size`, a literal on a top-level `const` or `static`
does not count: a number that has a name is not typed where it is used. theme/tokens.rs is
exempt for the same reason.

The baseline, scripts/ci/console-token-census.txt, holds one `<path> <kind> <count>` line per
file. `--check` fails when a directory's count of a kind rose above it, and names the files that
rose. `--update` rewrites the baseline. With no flag it prints the counts. A count may fall,
never rise; stdlib only.
"""
import argparse
import os
import re
import sys

SRC = "crates/client/pf-console-ui/src"
BASELINE = "scripts/ci/console-token-census.txt"
DIRS = ("screens", "shell", "view", "widgets")
# The directories whose text calls take a style.
STYLED = ("screens", "shell", "widgets")
KINDS = ("text", "fg", "accent", "plain", "fade", "color", "size")
EXEMPT = {"theme/tokens.rs"}

RAW_STRING = re.compile(r'(?:b|c)?r(#*)"')
CHAR = re.compile(r"'(?:[^\\']|\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.))'")
CFG_TEST = re.compile(r"#\[cfg\(test\)\]")
CFG_TEST_MOD = re.compile(r"#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
ATTRS_THEN_WORD = re.compile(r"\s*(?:#\[[^\]]*\]\s*)*(\w*)")
TOP_CONST = re.compile(
    r"^(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(?!fn\b|unsafe\b|async\b|extern\b)", re.M)
NUM = r"\d[\d_]*(?:\.[\d_]+)?(?:f32|f64)?"
SCALE = r"(?:(?:\w+\.)*k|f64::from\(\s*(?:\w+\.)*k\s*\))(?:\s+as\s+f(?:32|64))?"
SIZE = re.compile(rf"\(?\s*(?:{NUM}\s*\*\s*{SCALE}|{SCALE}\s*\*\s*{NUM}|{NUM})\s*\)?")
WEIGHT = re.compile(r"\bW::(?:Regular|Medium|SemiBold|Bold)\s*,\s*")
INK = re.compile(r"\.(fg|accent)\(\s*\d")
PLAIN = re.compile(r"\bPanelStroke::Plain\(")
APPROACH = re.compile(r"(?<!fn )\bapproach\(")
COLOR = re.compile(r"\bColor4f::new\(")
NUMBER = re.compile(NUM + r"$")
# A number that is a length when typed: neither zero nor one, nor part of a name or `x.0`.
LENGTH = rf"(?<![\w.])(?!(?:0|1)(?:\.0*)?(?:f32|f64)?(?![\w.]))({NUM})(?!\w)"
SIZE_ATTR = re.compile(
    r"\b(?:(?:min_|max_)?(?:width|height)|gap|padding|pad|extent|high|size|corner|cut|focusable"
    rf"|least|whole|air|bleed|beyond|under)\s*:(?!:)\s*-?{LENGTH}")
TIMES_SCALE = re.compile(rf"{LENGTH}\s*\*\s*{SCALE}(?!\w)")
# Not after a `*`: in `MARK * k * 0.7` the number is a share of a length.
SCALE_TIMES = re.compile(rf"(?<![\w.])(?<!\* ){SCALE}\s*\*\s*{LENGTH}")
NAMED_SIZE = re.compile(
    r"^(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+\w+\s*:\s*f(?:32|64)\s*=\s*-?"
    rf"{LENGTH}\s*;", re.M)


def blank(src, a, b):
    """src with [a, b) spaces, line breaks kept, so a line number still points at its line."""
    return src[:a] + re.sub(r"[^\n]", " ", src[a:b]) + src[b:]


def strip_literals(src):
    """src with comments, strings and char literals blanked."""
    out, i, n = list(src), 0, len(src)
    while i < n:
        two = src[i:i + 2]
        if two == "//":
            j = src.find("\n", i)
            j = n if j < 0 else j
        elif two == "/*":
            depth, j = 0, i
            while j < n:
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                    if depth == 0:
                        break
                else:
                    j += 1
        elif (m := RAW_STRING.match(src, i)) and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            end = src.find('"' + m.group(1), m.end())
            j = n if end < 0 else end + 1 + len(m.group(1))
        elif src[i] == '"' or src.startswith(('b"', 'c"'), i):
            j = src.index('"', i) + 1
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            j += 1
        elif (m := CHAR.match(src, i)):
            j = m.end()
        else:
            i += 1
            continue
        for k in range(i, min(j, n)):
            if out[k] != "\n":
                out[k] = " "
        i = max(j, i + 1)
    return "".join(out)


def item_end(src, i, word):
    """Where the item or statement that starts at i ends: its `;` at depth 0, or for anything
    but a `let` the `}` that closes its body. A closer with no opener ends it just before."""
    depth = 0
    for j in range(i, len(src)):
        c = src[j]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
            if depth < 0:
                return j
            if depth == 0 and c == "}" and word != "let":
                return j + 1
        elif c == ";" and depth == 0:
            return j + 1
    return len(src)


def drop_test_items(src):
    """src with every item under `#[cfg(test)]` blanked."""
    for m in list(CFG_TEST.finditer(src)):
        word = ATTRS_THEN_WORD.match(src, m.end()).group(1)
        src = blank(src, m.start(), item_end(src, m.end(), word))
    return src


def drop_top_consts(src):
    """src with every top-level `const` and `static` statement blanked."""
    for m in list(TOP_CONST.finditer(src)):
        src = blank(src, m.start(), item_end(src, m.start(), "const"))
    return src


def call_args(src, start):
    """The top-level arguments of the call whose `(` ends just before `start`."""
    args, depth, at = [], 0, start
    for j in range(start, len(src)):
        c = src[j]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            if depth == 0:
                args.append(src[at:j])
                return [a.strip() for a in args]
            depth -= 1
        elif c == "," and depth == 0:
            args.append(src[at:j])
            at = j + 1
    return []


def sized_in(rel):
    """Whether the `size` kind is counted in this file."""
    return rel.startswith(("screens/", "view/")) and not rel.startswith("view/kit/")


def literals(src, styled, sizes=False):
    """[(kind, line)] for every literal in the production text of one Rust file. `styled` is a
    file whose text calls take a style: any weight and size there counts. `sizes` counts the
    `size` kind, top constants included."""
    src = drop_test_items(strip_literals(src))
    found = []
    line = lambda pos: src.count("\n", 0, pos) + 1
    if sizes:
        # By the number's position, so one typed number counts once.
        at = {m.start(1) for rx in (SIZE_ATTR, TIMES_SCALE, SCALE_TIMES, NAMED_SIZE)
              for m in rx.finditer(src)}
        found += [("size", line(pos)) for pos in sorted(at)]
    src = drop_top_consts(src)
    for m in WEIGHT.finditer(src):
        size = (call_args(src, m.end()) or [""])[0]
        if (styled and size) or SIZE.fullmatch(size):
            found.append(("text", line(m.start())))
    for m in INK.finditer(src):
        found.append((m.group(1), line(m.start())))
    for kind, rx in (("plain", PLAIN), ("color", COLOR)):
        found += [(kind, line(m.start())) for m in rx.finditer(src)]
    for m in APPROACH.finditer(src):
        args = call_args(src, m.end())
        if len(args) == 4 and NUMBER.fullmatch(args[3]):
            found.append(("fade", line(m.start())))
    return found


def sources(repo):
    """{path relative to src: text} of the production files."""
    root = os.path.join(repo, SRC)
    found = {}
    for d, dirs, files in os.walk(root):
        dirs[:] = sorted(x for x in dirs if x != "tests")
        for f in sorted(files):
            if f.endswith(".rs") and f != "tests.rs":
                p = os.path.join(d, f)
                with open(p, encoding="utf-8") as fh:
                    found[os.path.relpath(p, root).replace(os.sep, "/")] = fh.read()
    test_only = set()
    for rel, text in found.items():
        stem = os.path.splitext(os.path.basename(rel))[0]
        base = os.path.dirname(rel) if stem in ("lib", "main", "mod") else rel[:-3]
        test_only.update((base + "/" if base else "") + m for m in CFG_TEST_MOD.findall(text))
    return {rel: text for rel, text in found.items()
            if rel not in EXEMPT
            and not any(rel == t + ".rs" or rel.startswith(t + "/") for t in test_only)}


def directory(rel):
    top = rel.split("/")[0]
    return top if "/" in rel and top in DIRS else "root"


def census(repo):
    """{(path, kind): count}, zero counts left out."""
    counts = {}
    for rel, text in sources(repo).items():
        for kind, _ in literals(text, directory(rel) in STYLED, sized_in(rel)):
            counts[(rel, kind)] = counts.get((rel, kind), 0) + 1
    return counts


def by_directory(counts):
    totals = {(d, k): 0 for d in (*DIRS, "root") for k in KINDS}
    for (rel, kind), n in counts.items():
        totals[(directory(rel), kind)] += n
    return totals


def read_baseline(repo):
    counts = {}
    try:
        with open(os.path.join(repo, BASELINE), encoding="utf-8") as f:
            for row in f:
                if row.strip() and not row.startswith("#"):
                    path, kind, n = row.split()
                    counts[(path, kind)] = int(n)
    except FileNotFoundError:
        pass
    return counts


def write_baseline(repo, counts):
    with open(os.path.join(repo, BASELINE), "w", encoding="utf-8") as f:
        f.write("# pf-console-ui look literals: <path under src> <kind> <count>, production code.\n"
                "# scripts/console-token-census.py says what counts. A count may fall, never rise;\n"
                "# python3 scripts/console-token-census.py . --update writes this file.\n")
        for (path, kind), n in sorted(counts.items()):
            f.write(f"{path} {kind} {n}\n")


def table(totals):
    rows = [f"{'':<9}" + "".join(f"{k:>8}" for k in KINDS)]
    for d in (*DIRS, "root"):
        rows.append(f"{d:<9}" + "".join(f"{totals[(d, k)]:>8}" for k in KINDS))
    rows.append(f"{'all':<9}" + "".join(
        f"{sum(totals[(d, k)] for d in (*DIRS, 'root')):>8}" for k in KINDS))
    return "\n".join(rows)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("repo")
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="fail when a count rose")
    mode.add_argument("--update", action="store_true", help="rewrite the baseline")
    args = ap.parse_args()
    repo = os.path.abspath(args.repo)
    counts = census(repo)
    if args.update:
        write_baseline(repo, counts)
    stored = read_baseline(repo)
    today, base = by_directory(counts), by_directory(stored)
    print(table(today))
    if not args.check:
        return 0
    rose = [(d, k) for (d, k), n in today.items() if n > base[(d, k)]]
    for d, k in rose:
        print(f"::error::{d} types {today[(d, k)]} `{k}` literals, baseline {base[(d, k)]}. "
              "Use a named value: an existing constant, or one added where the number is used. "
              "If the literal must stay, run --update and say why in the PR.")
        for (rel, kind), n in sorted(counts.items()):
            if kind == k and directory(rel) == d and n > stored.get((rel, kind), 0):
                print(f"  {SRC}/{rel}: {n} (baseline {stored.get((rel, kind), 0)})")
    if not rose and any(today[key] < base[key] for key in today):
        print("a count fell: lock it in with python3 scripts/console-token-census.py . --update")
    return 1 if rose else 0


if __name__ == "__main__":
    sys.exit(main())
