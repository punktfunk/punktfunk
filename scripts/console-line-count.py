#!/usr/bin/env python3
"""Count the console's production lines and the structures the console UI still holds.

Usage: python3 scripts/console-line-count.py [repo]

Production skips `tests.rs`, `tests/`, `dump*.rs` and `textprobe.rs`, and cuts each file at its
first column-0 `#[cfg(test)]` that opens an inline module.
"""

import re
import sys
from pathlib import Path

root = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).parents[1])
src = root / "crates/client/pf-console-ui/src"

TEST_MODULE = re.compile(
    r"^#\[cfg\(test\)\]\n(?:#\[.*\]\n)*(?:pub(?:\(\w+\))? )?mod \w+ \{", re.M
)


def production():
    for path in sorted(src.rglob("*.rs")):
        rel = path.relative_to(src)
        name = rel.name
        if name in ("tests.rs", "textprobe.rs") or name.startswith("dump"):
            continue
        if "tests" in rel.parts[:-1]:
            continue
        text = path.read_text(encoding="utf-8")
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
steps = len(re.findall(r"^        (?:self\.|if )", sync, re.M))
dioxus = sum("dioxus_" in t for t in files.values())

print(f"`fn render(&mut self` under screens/: {in_screens} (crate: {sum(renders.values())})")
print(f"files with their own `fn pointer(&mut self`: {len(own)} (screens/, widgets/: {in_views})")
print(f"`ScreenView` methods: {methods}")
print(f"steps in `Shell::sync`: {steps}")
print(f"files that name `dioxus_`: {dioxus}")
