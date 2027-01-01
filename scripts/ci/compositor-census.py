#!/usr/bin/env python3
"""
Compositor census: the lines outside a compositor's row that name one.

Usage:  python3 -I scripts/ci/compositor-census.py [--check | --update | --self-test]

It is a grep. It counts, per file, the lines outside tests that name a variant of `Compositor::`,
`CompositorPref::` or `DisplayKind::`, in every .rs file under crates/, tools/ and clients/. Two
counts per file, by the shape of the line:

  decides  the variant sits in an `==` or `!=` compare, in a match or `if let` arm before its
           `=>`, in a `matches!`, in a `.contains(&...)`, or in an or-pattern.
  names    any other line: a value passed, built or listed.

That stops the plain compare, which is what grew the host's compares. A fact asked through a
helper or a predicate on the row passes it, and so does a match on a value whose type it can't
see: a glob import (`use Compositor::*`) hides the variants. A type imported `as` another name
counts under that name in its file. To ask a new question of a compositor, add a column to its
row (crates/host/pf-vdisplay/src/vdisplay/compositor.rs) and ask the column.

`--check` fails (exit 1, one line per file) when a file counts more than scripts/ci/
compositor-census-baseline.json, or has a count and no entry there. `--update` rewrites the
baseline to lower counts and refuses (exit 1) if any count would rise. `--self-test` plants a
compare and then a naming line in memory, and exits 0 only if the check fails on both and passes
on the tree as it is. With no flag it prints the counts.

Not counted:
  tests       a file named tests.rs or *_tests.rs, a file under a tests/ folder, and each
              `#[cfg(test)] mod name { ... }` block (or `#[cfg(all(test, ...))]`) of any other file.
  the rows    crates/host/pf-vdisplay/src/vdisplay/compositor.rs, and the declaration block of
              CompositorPref in crates/core/punktfunk-core/src/config.rs, found by its markers.
  a backend   its own files, listed in BACKEND below. A file shared by several backends, such as
              vdisplay/linux/panel_dpms.rs, is counted.
  test double the files listed in TEST_DOUBLES below, which build under cfg(test) only.
"""
import json
import os
import re
import sys

ROOTS = ("crates", "tools", "clients")
BASELINE = "scripts/ci/compositor-census-baseline.json"
METRIC = "lines outside tests, a compositor's row and its backend that name a compositor"
SKIP_DIRS = {".git", ".build", "build", "node_modules", "target", "tests", "vendor"}

DISPLAY = "crates/host/pf-vdisplay/src/vdisplay/"
ROW = DISPLAY + "compositor.rs"
CORE_ROWS = "crates/core/punktfunk-core/src/config.rs"
CORE_ROWS_FROM = "macro_rules! compositor_names {"
CORE_ROWS_INVOKED = "compositor_names! {"
TEST_DOUBLES = (
    DISPLAY + "fake.rs",
    "crates/host/punktfunk-host/src/native/stream/fake_desk.rs",
)
# A path ending in `/` is a folder.
BACKEND = (
    DISPLAY + "linux/gamescope/",
    DISPLAY + "linux/gamescope.rs",
    DISPLAY + "linux/gnome_windows.rs",
    DISPLAY + "linux/hyprland.rs",
    DISPLAY + "linux/kwin/",
    DISPLAY + "linux/kwin_windows.rs",
    DISPLAY + "linux/aqueous/",
    DISPLAY + "linux/mango/",
    DISPLAY + "linux/mutter/",
    DISPLAY + "linux/mutter.rs",
    DISPLAY + "linux/niri/",
    DISPLAY + "linux/umbriel/",
    DISPLAY + "linux/wlroots.rs",
    DISPLAY + "macos.rs",
    DISPLAY + "macos_virtual.rs",
    DISPLAY + "windows/",
)

TYPES = ("Compositor", "CompositorPref", "DisplayKind")
ALIAS = re.compile(r"\b(?:" + "|".join(TYPES) + r")\s+as\s+(\w+)")
COMPARE = re.compile(r"==|!=")
MATCHES = re.compile(r"\bmatches!\s*\(")
CONTAINS = re.compile(r"\.contains\(\s*&")
IF_LET = re.compile(r"\b(?:if|while)\s+let\b")
TEST_CFG = re.compile(r"#\[cfg\(\s*(?:test|all\(\s*test\b[^\]]*)\s*\)\]")
INLINE_MOD = re.compile(r"(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
RAW_STRING = re.compile(r"(?<![A-Za-z0-9_])b?r(#*)\"")
CHAR = re.compile(r"'(?:\\.[^']*|[^\\'])'")


def code_only(src):
    """`src` with comments and the inside of string and char literals blanked, newlines kept."""
    out, i, n = [], 0, len(src)
    blank = lambda s: re.sub(r"[^\n]", " ", s)
    while i < n:
        c = src[i]
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            out.append(" " * (j - i))
            i = j
        elif src.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            out.append(blank(src[i:j]))
            i = j
        elif (raw := RAW_STRING.match(src, i)) is not None:
            end = src.find('"' + raw.group(1), raw.end())
            j = n if end < 0 else end + 1 + len(raw.group(1))
            out.append(blank(src[i:j]))
            i = j
        elif c == '"':
            j = i + 1
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            out.append('"' + blank(src[i + 1 : j]) + '"')
            i = j + 1
        elif c == "'":
            # A char literal ('x', '\n', '\u{1f600}') or a lifetime ('a).
            m = CHAR.match(src, i)
            if m:
                out.append("''")
                i = m.end()
            else:
                out.append(c)
                i += 1
        else:
            out.append(c)
            i += 1
    return "".join(out)


def production_lines(code):
    """The lines of `code` outside its inline test modules, `#[cfg(test)] mod name { ... }`."""
    lines = code.split("\n")
    keep = [True] * len(lines)
    k = 0
    while k < len(lines):
        if TEST_CFG.fullmatch(lines[k].strip()):
            j = k + 1
            while j < len(lines) and (not lines[j].strip() or lines[j].strip().startswith("#[")):
                j += 1
            if j < len(lines) and INLINE_MOD.match(lines[j].strip()):
                depth, end = 0, len(lines) - 1
                for e in range(j, len(lines)):
                    depth += lines[e].count("{") - lines[e].count("}")
                    if depth <= 0:
                        end = e
                        break
                keep[k : end + 1] = [False] * (end + 1 - k)
                k = end
        k += 1
    return [line for line, kept in zip(lines, keep) if kept]


def count_text(src):
    """(decides, names) of the production lines of `src`."""
    lines = production_lines(code_only(src))
    aliases = {m.group(1) for line in lines for m in ALIAS.finditer(line)}
    variant = re.compile(r"\b(?:" + "|".join(TYPES + tuple(sorted(aliases))) + r")::[A-Z]\w*")
    decides = names = 0
    for k, line in enumerate(lines):
        found = list(variant.finditer(line))
        if not found:
            continue
        text = line.strip()
        nxt = next((s.strip() for s in lines[k + 1 :] if s.strip()), "")
        arrow = line.find("=>")
        if (
            COMPARE.search(line)
            or MATCHES.search(line)
            or CONTAINS.search(line)
            or IF_LET.search(line)
            or (arrow >= 0 and found[0].start() < arrow)
            or (text.endswith("|") and not text.endswith("||"))
            or (text.startswith("|") and not text.startswith("||"))
            or (nxt.startswith("|") and not nxt.startswith("||"))
        ):
            decides += 1
        else:
            names += 1
    return decides, names


def core_rows_cut(src):
    """`src` of core's config.rs without the CompositorPref declaration block."""
    lines = src.split("\n")
    start = next((k for k, s in enumerate(lines) if s.startswith(CORE_ROWS_FROM)), None)
    invoked = next((k for k, s in enumerate(lines) if s.startswith(CORE_ROWS_INVOKED)), None)
    end = None
    if invoked is not None:
        end = next((k for k in range(invoked, len(lines)) if lines[k] == "}"), None)
    if start is None or end is None:
        sys.exit(f"{CORE_ROWS}: can't find the CompositorPref rows ({CORE_ROWS_FROM!r} ... {CORE_ROWS_INVOKED!r})")
    return "\n".join(lines[:start] + [""] * (end - start + 1) + lines[end + 1 :])


def is_test_file(path):
    name = os.path.basename(path)
    return name == "tests.rs" or name.endswith("_tests.rs") or "/tests/" in "/" + path


def is_row_or_backend(path):
    if path == ROW or path in TEST_DOUBLES:
        return True
    return any(path.startswith(b) if b.endswith("/") else path == b for b in BACKEND)


def rust_files(root):
    for top in ROOTS:
        for here, dirs, files in os.walk(os.path.join(root, top)):
            dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS and not d.startswith("target-"))
            for f in sorted(files):
                if f.endswith(".rs"):
                    yield os.path.relpath(os.path.join(here, f), root).replace(os.sep, "/")


def read(root, path):
    with open(os.path.join(root, path), encoding="utf-8", errors="replace") as f:
        return f.read()


def scan(root, planted=None):
    """{path: {"decides": n, "names": m}} for every file with a count. `planted` maps a path to
    text that stands in for the file's own."""
    counts = {}
    for path in rust_files(root):
        if is_test_file(path) or is_row_or_backend(path):
            continue
        src = (planted or {}).get(path)
        if src is None:
            src = read(root, path)
        if path == CORE_ROWS:
            src = core_rows_cut(src)
        decides, names = count_text(src)
        if decides or names:
            counts[path] = {"decides": decides, "names": names}
    return counts


def failures(counts, baseline):
    """One line per file that counts more than its baseline."""
    bad = []
    for path, now in sorted(counts.items()):
        was = baseline.get(path, {"decides": 0, "names": 0})
        rose = [f"{k} {now[k]} > {was[k]}" for k in ("decides", "names") if now[k] > was[k]]
        if rose:
            note = "" if path in baseline else " (not in the baseline)"
            bad.append(f"{path}: {', '.join(rose)}{note}")
    return bad


def load_baseline(root, may_be_absent=False):
    path = os.path.join(root, BASELINE)
    if may_be_absent and not os.path.exists(path):
        return None
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)["files"]
    except (OSError, ValueError, KeyError) as e:
        sys.exit(f"{BASELINE}: {e}")


def totals(counts):
    return {k: sum(c[k] for c in counts.values()) for k in ("decides", "names")}


def self_test(root):
    here = scan(root)
    host = "crates/host/punktfunk-host/src/vdisplay.rs"
    src = read(root, host)
    cases = (
        ("a planted compare", "fn planted(c: Compositor) -> bool { c == Compositor::Gamescope }\n" + src),
        ("a planted naming line", "const PLANTED: Compositor = Compositor::Gamescope;\n" + src),
    )
    ok = True
    for what, text in cases:
        if not failures(scan(root, {host: text}), here):
            print(f"self-test: the check passes {what}")
            ok = False
    if failures(here, here):
        print("self-test: the check fails the tree as it is")
        ok = False
    for text, want in SHAPES:
        got = count_text(text)
        if got != want:
            print(f"self-test: {text!r} counts {got}, wanted {want}")
            ok = False
    print("self-test: ok" if ok else "self-test: FAILED")
    return 0 if ok else 1


# (source text, (decides, names)): what each shape counts.
SHAPES = (
    ("if c == Compositor::Gamescope {}", (1, 0)),
    ("if Compositor::Kwin != c {}", (1, 0)),
    ("matches!(c, Compositor::Kwin | Compositor::Niri)", (1, 0)),
    ("Compositor::Kwin => 1,", (1, 0)),
    ("DisplayKind::Own(c) => c,", (1, 0)),
    ("if let DisplayKind::Mirror(c) = kind {}", (1, 0)),
    ("all.contains(&Compositor::Niri)", (1, 0)),
    ("Compositor::Kwin\n    | Compositor::Niri => 1,", (2, 0)),
    ("x => Compositor::Kwin,", (0, 1)),
    ("open_for(Compositor::Gamescope, mode)", (0, 1)),
    ("let c = CompositorPref::Auto;", (0, 1)),
    ("// c == Compositor::Gamescope", (0, 0)),
    ('log("c == Compositor::Gamescope");', (0, 0)),
    ("/* Compositor::Kwin\n == Compositor::Niri */", (0, 0)),
    ("let p = Placing::Compositor;", (0, 0)),
    ("use x::Compositor as C;\nmatch c { C::Kwin => 1, C::Niri => 2 }", (1, 0)),
    ("match c { C::Kwin => 1 }", (0, 0)),
    ("let c = Compositor::all();", (0, 0)),
    ("fn a() { Compositor::Kwin }\n#[cfg(test)]\nmod tests {\n    fn t() { Compositor::Kwin }\n}", (0, 1)),
    ("#[cfg(test)]\nmod t {\n    fn t() { Compositor::Kwin }\n}\nfn b() { Compositor::Niri }", (0, 1)),
    ("#[cfg(test)]\nmod tests;\nfn a() { Compositor::Kwin }", (0, 1)),
)


def main(argv):
    root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    modes = [a for a in argv if a in ("--check", "--update", "--self-test")]
    if len(modes) != len(argv) or len(modes) > 1:
        sys.exit("usage: compositor-census.py [--check | --update | --self-test]")
    mode = modes[0] if modes else None
    if mode == "--self-test":
        return self_test(root)
    counts = scan(root)
    total = totals(counts)
    if mode is None:
        for path, c in sorted(counts.items()):
            print(f"{c['decides']:4} {c['names']:4}  {path}")
        print(f"{total['decides']:4} {total['names']:4}  total (decides, names) in {len(counts)} files")
        return 0
    baseline = load_baseline(root, may_be_absent=mode == "--update")
    if mode == "--check":
        bad = failures(counts, baseline)
        for line in bad:
            print(line)
        if bad:
            print(
                f"compositor census: {len(bad)} file(s) name a compositor outside its row. Ask a "
                "column of the row (compositor.rs) instead of naming the variant."
            )
            return 1
        lower = sum(1 for p, b in baseline.items() if any(counts.get(p, {}).get(k, 0) < b[k] for k in b))
        note = f"; {lower} file(s) count below the baseline, run --update" if lower else ""
        print(f"compositor census: {total['decides']} decide, {total['names']} name{note}")
        return 0
    bad = failures(counts, baseline) if baseline is not None else []
    if bad:
        print("\n".join(bad))
        print("compositor census: --update only lowers a count")
        return 1
    rows = ",\n".join(
        f'    {json.dumps(path)}: {{"decides": {c["decides"]}, "names": {c["names"]}}}'
        for path, c in sorted(counts.items())
    )
    with open(os.path.join(root, BASELINE), "w", encoding="utf-8") as f:
        f.write(
            f'{{\n  "metric": {json.dumps(METRIC)},\n'
            f'  "totals": {{"decides": {total["decides"]}, "names": {total["names"]}}},\n'
            f'  "files": {{\n{rows}\n  }}\n}}\n'
        )
    print(f"compositor census: baseline is {total['decides']} decide, {total['names']} name in {len(counts)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
