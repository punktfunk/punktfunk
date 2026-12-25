#!/usr/bin/env python3
"""Count the console's production lines and the structures the console UI still holds.

Usage: python3 scripts/console-line-count.py [repo]

Production skips `tests.rs`, `tests/` and every module declared under `#[cfg(test)]`, and cuts each
file at its first column-0 `#[cfg(test)]` that opens an inline module.

One measure is no pattern: a frame without a change lays nothing out. A test of the renderer holds
it, and the script says whether that test still stands.
"""

import re
import sys
from pathlib import Path

root = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).parents[1])
src = root / "crates/client/pf-console-ui/src"

TEST_MODULE = re.compile(
    r"^#\[cfg\(test\)\]\n(?:#\[.*\]\n)*(?:pub(?:\(\w+\))? )?mod \w+ \{", re.M
)
TEST_FILE = re.compile(r"^#\[cfg\(test\)\]\n(?:pub(?:\(\w+\))? )?mod (\w+);", re.M)

sources = {
    path.relative_to(src): path.read_text(encoding="utf-8") for path in sorted(src.rglob("*.rs"))
}


def tests_only():
    """What `mod` lines under `#[cfg(test)]` name: a file and the folder beside it."""
    for rel, text in sources.items():
        own = rel.name in ("lib.rs", "mod.rs")
        folder = rel.parent if own else rel.with_suffix("")
        for name in TEST_FILE.findall(text):
            yield folder / name


def production():
    skip = set(tests_only())
    for rel, text in sources.items():
        parts = [rel.with_suffix(""), *rel.parents]
        if "tests" in rel.with_suffix("").parts or skip.intersection(parts):
            continue
        cut = TEST_MODULE.search(text)
        yield rel, text[: cut.start()] if cut else text


def body(text, opening):
    """The text between the braces of the first item `opening` matches."""
    start = text.index("{", re.search(opening, text).start()) + 1
    depth = 1
    for i in range(start, len(text)):
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        if depth == 0:
            return text[start:i]
    raise SystemExit(f"unbalanced braces after {opening}")


files = dict(production())
per_top = {}
for rel, text in files.items():
    top = rel.parts[0] + ("/" if len(rel.parts) > 1 else "")
    per_top[top] = per_top.get(top, 0) + len(text.splitlines())

print(f"production lines: {sum(per_top.values())} in {len(files)} files")
for top, lines in sorted(per_top.items(), key=lambda kv: (-kv[1], kv[0])):
    print(f"  {lines:6}  {top}")

render = r"\bfn render\(\s*&mut self\b"
pointer = r"\bfn pointer\(\s*&mut self\b"
renders = {rel: len(re.findall(render, t)) for rel, t in files.items()}
own = [rel for rel, t in files.items() if re.search(pointer, t)]
in_screens = sum(n for rel, n in renders.items() if rel.parts[0] == "screens")
in_views = sum(rel.parts[0] in ("screens", "widgets") for rel in own)
trait = body(files[Path("screens.rs")], r"\btrait ScreenView\b")
methods = len(re.findall(r"^    fn \w+", trait, re.M))
sync = body(files[Path("shell.rs")], r"\bfn sync\(&mut self\)")
# A call or a branch of its own. Taking the queue out and putting it back is neither.
steps = len(re.findall(r"^        (?:self\.[\w.]+\(|if |match )", sync, re.M))
shell = body(files[Path("shell.rs")], r"\bstruct Shell\b")
FIELDS = re.compile(r"((?:^    ///.*\n)*)^    (?:pub(?:\(\w+\))? )?(\w+):", re.M)
SAW = re.compile(r"\blast (?:saw|told|seen|said|asked)\b|\blast pad list said\b")
mirrors = [f for doc, f in FIELDS.findall(shell) if re.search("_gen$|_seen$", f) or SAW.search(doc)]
# Whoever draws the lines of statistics draws a HUD.
huds = {rel.parts[0] for rel, t in files.items() if re.search(r"\bHudLine\b", t)}
keys = [rel for rel, t in files.items() if re.search(r"\bstruct DrawnKey\b|\bfn damage\(", t)]
idle = "a_frame_with_no_edit_lays_nothing_out"
held = any(f"fn {idle}(" in t for t in sources.values())
dioxus = [str(rel) for rel, t in files.items() if re.search(r"\bdioxus_(?!elements)", t)]
FIELD = re.compile(r"^    (?:pub(?:\(\w+\))? )?(\w+): (?:\w+<)*(?:Rect|Spring)\b", re.M)
kept = [
    f"{rel}: {name}"
    for rel, t in files.items()
    if rel.parts[0] == "screens" and re.search(r"\bimpl Screen(?:State|View) for\b", t)
    for item in re.findall(r"^(?:pub(?:\(\w+\))? )?struct \w+ \{\n.*?^\}", t, re.M | re.S)
    for name in FIELD.findall(item)
]
tests = sum(len(re.findall(r"^\s*#\[test\]", t, re.M)) for t in sources.values())

print(f"`fn render(&mut self` under screens/: {in_screens} (crate: {sum(renders.values())})")
print(f"files with their own `fn pointer(&mut self`: {len(own)} (screens/, widgets/: {in_views})")
print(f"`ScreenView` methods: {methods}")
print(f"steps in `Shell::sync`: {steps}")
print(f"fields of the shell that say what it last saw: {len(mirrors)}")
print(f"HUD implementations: {len(huds)}")
print(f"files with a redraw key of their own over a stream: {len(keys)}")
print(f"layout passes in an unchanged frame: {f'0, held by {idle}' if held else 'no test holds it'}")
print(f"files that name a Dioxus crate: {len(dioxus)}")
print(f"fields of a screen's state that are a rectangle or a spring: {len(kept)}")
print(f"tests: {tests}")
