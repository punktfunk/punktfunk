#!/usr/bin/env python3
"""Codec census: every place Rust code decides by video codec, and the two that must not be.

A `match` that names one codec and has a leftover arm (`_ =>` or a bare binding) answers the next
codec in silence: nothing stops the build when a codec is added. The rule is

  no wildcard arm on a codec enum, and no match on a codec byte (a `CODEC_*` constant).

Name every codec the arm stands for. A match on a codec and something else reads the codec
first, then the rest inside. To read a peer's byte, ask `Codec::from_bit` and match its answer.

Usage: python3 -I scripts/ci/codec-census.py <tree> [--pad] [--tsv] [--tests]
       python3 -I scripts/ci/codec-census.py <tree> [--pad] --baseline <path> | --write-baseline <path>
       python3 -I scripts/ci/codec-census.py --self-test [--pad]

With no flag it prints the counts of every kind of match. With --pad it counts the pad kind
(`GamepadPref` and the enums that share its variants) the same way, and its ratchet holds only
the wildcard arms on `GamepadPref`: the other pad enums and the device-type bytes are not gated.

`--baseline` is the CI ratchet. Per file, the wildcard arms on a codec enum and the matches on a
codec byte in production code must EQUAL the committed file. A rise fails; so does a baseline
left above today's count, because that slack is where a later rise hides. A file at zero is not
in the file. `--write-baseline` regenerates it.

A `match` counts when one of its arm patterns names a codec: an enum variant
(`Codec::H264`, `BitstreamCodec::Av1`, ...), a wire constant (`CODEC_HEVC`) or a codec name
as a string. Each is printed with its file:line, what the patterns name, its arm count and
its leftover arm:

  none     every arm names its case; a new variant stops the build (an enum) or is not
           reachable (a string or a byte needs a leftover, and has none here)
  full     `_ =>` or a bare binding: a new codec gets this arm's answer in silence
  partial  a tuple or struct arm with `_` in it and no codec name

`matches!` and `==`/`!=` on a codec are the same silence in another spelling and are
counted beside the matches, not against the rule: one compare asks one question.
Tests are left out unless --tests: a file under tests/ or named *_tests.rs, tests.rs, a
`#[cfg(test)] mod`, benches, fuzz, examples.

It reads source text, not types: a match on a sum type keyed by codec
(`AnyPlanner::H264(p)`) counts like a match on the tag. The summary splits the two by the
enum's name, with TAG_ENUMS below as the tags.
"""
import argparse
import json
import os
import re
import sys

if "--pad" in sys.argv:
    VARIANT = (r"(?:Xbox360|XboxOne|XboxElite2?|DualSense|DualSenseEdge|DualShock4|SteamController2?|"
               r"SteamController2Puck|SteamDeck|SwitchPro|EightBitDo\w+|HoripadSteam|JoyConPair|JoyConLeft|"
               r"JoyConRight|Switch2Pro|Switch2GameCube|RazerKishi\w+)")
    CONST = re.compile(r"\b(?:PUNKTFUNK_GAMEPAD_(?!BTN_)[A-Z0-9_]+|DEVTYPE_[A-Z0-9_]+|PREF_[A-Z0-9_]+)\b")
    NAME = re.compile(r'"(?:xbox360|xboxone|xboxelite|dualsense|dualsenseedge|dualshock4|steamdeck|'
                      r'steamcontroller2?|steamcontroller2puck|switchpro|joyconpair|switch2pro|'
                      r'switch2gamecube|8bitdo\w+|horipadsteam|razerkishi\w+)"')
    # `K` and `P` are the local names files give `GamepadPref`.
    TAG_ENUMS = {"GamepadPref", "K", "P", "GamepadType", "PadKind", "UsbKind"}
    WHAT = ("`GamepadPref`", "a pad kind number", " --pad")
    METRIC = "wildcard arms on GamepadPref in production code"
    GATED, GATE_BYTES = {"GamepadPref", "K", "P"}, False
    HINT = "Name each pad kind the arm stands for."
else:
    VARIANT = r"(?:H264|H265|Hevc|HEVC|Av1|AV1|PyroWave|Pyrowave)"
    CONST = re.compile(r"\b(?:PUNKTFUNK_)?CODEC_(?:H264|HEVC|AV1|PYROWAVE)\b")
    NAME = re.compile(r'"(?:h264|h265|hevc|av1|pyrowave|avc|video/avc|video/hevc|video/av01)"', re.I)
    # Enums that only say which codec; every other enum with these variants carries a payload.
    TAG_ENUMS = {"Codec", "BitstreamCodec", "SwCodec", "ApiCodec", "CodecPref", "parity"}
    WHAT = ("a codec enum", "a codec byte", "")
    METRIC = "wildcard arms on a codec enum, and matches on a codec byte, in production code"
    GATED, GATE_BYTES = TAG_ENUMS, True
    HINT = "Name each codec the arm stands for, or read the byte through `Codec::from_bit` and match its answer."
ENUM = re.compile(r"\b(\w+)::" + VARIANT + r"\b")
SKIP_DIRS = {"target", "node_modules", ".build", ".git", ".claude", "vendor", "dist", "PunktfunkCore.xcframework"}
TEST_PATH = re.compile(r"(^|/)(tests|benches|fuzz|examples|testing|testdata)(/|$)|(_tests?|^tests?|/tests?)\.rs$")
COLUMNS = ("wildcard_arms", "byte_matches")


def mask(src):
    """Two copies the length of src: `code` without comments, `skel` also without the
    contents of string and char literals."""
    code = list(src)
    skel = list(src)
    i, n = 0, len(src)

    def blank(buf, a, b):
        for k in range(a, b):
            if buf[k] != "\n":
                buf[k] = " "

    while i < n:
        c = src[i]
        two = src[i:i + 2]
        if two == "//":
            j = src.find("\n", i)
            j = n if j < 0 else j
            blank(code, i, j)
            blank(skel, i, j)
            i = j
        elif two == "/*":
            depth, j = 1, i + 2
            while j < n and depth:
                if src[j:j + 2] == "/*":
                    depth, j = depth + 1, j + 2
                elif src[j:j + 2] == "*/":
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(code, i, j)
            blank(skel, i, j)
            i = j
        elif c == '"' or (c in "rb" and re.match(r'(?:b?r#*"|b")', src[i:i + 8]) and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_"))):
            m = re.match(r'(b?)(r?)(#*)"', src[i:i + 8])
            raw, hashes = bool(m.group(2)), m.group(3)
            j = i + m.end()
            end = '"' + hashes
            if raw:
                k = src.find(end, j)
                k = n if k < 0 else k
            else:
                k = j
                while k < n and src[k] != '"':
                    k += 2 if src[k] == "\\" else 1
            blank(skel, j, min(k, n))
            i = min(k, n) + len(end)
        elif c == "'":
            m = re.match(r"'(?:\\.[^']*|[^\\'])'", src[i:i + 12])
            if m:
                blank(skel, i + 1, i + m.end() - 1)
                i += m.end()
            else:
                i += 1
        else:
            i += 1
    return "".join(code), "".join(skel)


def close_of(skel, open_at):
    """Index of the bracket that closes the one at open_at."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    stack = []
    for i in range(open_at, len(skel)):
        ch = skel[i]
        if ch in pairs:
            stack.append(pairs[ch])
        elif ch in ")]}":
            if not stack:
                return -1
            stack.pop()
            if not stack:
                return i
    return -1


def test_spans(skel):
    spans = []
    for m in re.finditer(r"#\[cfg\((?:all\()?test\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{", skel):
        a = m.end() - 1
        b = close_of(skel, a)
        if b > 0:
            spans.append((m.start(), b))
    return spans


def arms(code, skel, a, b):
    """(pattern, body, offset) for each arm of the block skel[a..b]."""
    out = []
    i = a + 1
    while i < b:
        depth, j = 0, i
        while j < b:
            ch = skel[j]
            if ch in "([{":
                depth += 1
            elif ch in ")]}":
                depth -= 1
            elif depth == 0 and skel[j:j + 2] == "=>":
                break
            j += 1
        if j >= b:
            break
        pat = code[i:j].strip()
        k = j + 2
        while k < b and skel[k].isspace():
            k += 1
        if k < b and skel[k] == "{":
            e = close_of(skel, k)
            body_end = e + 1
        else:
            depth, e = 0, k
            while e < b:
                ch = skel[e]
                if ch in "([{":
                    depth += 1
                elif ch in ")]}":
                    depth -= 1
                elif depth == 0 and ch == ",":
                    break
                e += 1
            body_end = e
        out.append((pat, " ".join(code[k:body_end].split()), i + (len(code[i:j]) - len(code[i:j].lstrip()))))
        i = body_end
        while i < b and (skel[i].isspace() or skel[i] == ","):
            i += 1
    return out


def drop_guard(pat):
    depth = 0
    for i, ch in enumerate(pat):
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif depth == 0 and re.match(r"\sif\s", pat[i:i + 4]):
            return pat[:i].strip()
    return pat.strip()


def names_in(text):
    got = {m.group(1) for m in ENUM.finditer(text)}
    if CONST.search(text):
        got.add("CONST")
    if NAME.search(text):
        got.add('"name"')
    return got


def scan(path, rel, want_tests):
    with open(path, encoding="utf-8", errors="replace") as f:
        src = f.read()
    return scan_source(src, rel, want_tests)


def scan_source(src, rel, want_tests):
    if not (ENUM.search(src) or CONST.search(src) or NAME.search(src)):
        return [], []
    code, skel = mask(src)
    spans = test_spans(skel)
    path_is_test = bool(TEST_PATH.search(rel))

    def is_test(off):
        return path_is_test or any(a <= off <= b for a, b in spans)

    def line(off):
        return src.count("\n", 0, off) + 1

    matches, compares = [], []
    for m in re.finditer(r"\bmatch\b", skel):
        depth, i = 0, m.end()
        while i < len(skel):
            ch = skel[i]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
            elif ch == "{" and depth == 0:
                break
            elif ch == ";" and depth == 0:
                i = -1
                break
            i += 1
        if i < 0 or i >= len(skel):
            continue
        end = close_of(skel, i)
        if end < 0:
            continue
        rows = arms(code, skel, i, end)
        named = set()
        for pat, _, _ in rows:
            named |= names_in(drop_guard(pat))
        if not named:
            continue
        test = is_test(m.start())
        if test and not want_tests:
            continue
        left, left_body = "none", ""
        for pat, body, _ in rows:
            bare = drop_guard(pat)
            if bare == "_" or re.fullmatch(r"(?:ref\s+|mut\s+)*[a-z_][a-z0-9_]*", bare):
                left, left_body = "full", body
            elif left == "none" and re.search(r"(?<![\w])_(?![\w])", bare) and not names_in(bare):
                left, left_body = "partial", body
        scrut = " ".join(code[m.end():i].split())
        matches.append((rel, line(m.start()), test, sorted(named), len(rows), left, left_body[:90], scrut[:60]))
    for m in re.finditer(r"\bmatches!\s*\(", skel):
        a = m.end() - 1
        b = close_of(skel, a)
        if b < 0:
            continue
        named = names_in(code[a:b])
        test = is_test(m.start())
        if named and (want_tests or not test):
            compares.append((rel, line(m.start()), test, "matches!", sorted(named)))
    for m in re.finditer(r"[=!]=", skel):
        lo = max(src.rfind("\n", 0, m.start()), m.start() - 80)
        left_side = code[max(lo, 0):m.start()]
        right_side = code[m.end():m.end() + 80].split("\n")[0]
        named = set()
        ml = re.search(r"((?:\w+::)*\w+::" + VARIANT + r"|(?:\w+::)*" + CONST.pattern + r")\s*$", left_side)
        mr = re.match(r"\s*((?:\w+::)*\w+::" + VARIANT + r"\b|(?:\w+::)*" + CONST.pattern + r")", right_side)
        for hit in (ml, mr):
            if hit:
                named |= names_in(hit.group(1))
        test = is_test(m.start())
        if named and (want_tests or not test):
            compares.append((rel, line(m.start()), test, src[m.start():m.end()], sorted(named)))
    return matches, compares


def kind(named):
    enums = [x for x in named if x not in ("CONST", '"name"')]
    if any(e in TAG_ENUMS for e in enums):
        return "tag enum"
    if enums:
        return "sum type keyed by codec"
    return "wire constant" if "CONST" in named else "name string"


# ---------------------------------------------------------------- ratchet

def baseline_files(matches):
    """Per file, the two counts the rule forbids, with the lines they sit on:
    ({file: {column: count}}, {(file, column): [line, ...]}). A file at zero is left out."""
    counts, sites = {}, {}
    for rel, ln, test, named, _, left, _, _ in matches:
        if test:
            continue
        if left != "none" and any(e in GATED for e in named):
            col = "wildcard_arms"
        elif GATE_BYTES and kind(named) == "wire constant":
            col = "byte_matches"
        else:
            continue
        counts.setdefault(rel, dict.fromkeys(COLUMNS, 0))[col] += 1
        sites.setdefault((rel, col), []).append(ln)
    return {f: counts[f] for f in sorted(counts)}, sites


def baseline_diff(today, base):
    """(file, column, today, baseline) for each count that differs."""
    rows = []
    for f in sorted(set(today) | set(base)):
        for col in COLUMNS:
            t, b = today.get(f, {}).get(col, 0), base.get(f, {}).get(col, 0)
            if t != b:
                rows.append((f, col, t, b))
    return rows


def check_baseline(today, sites, path):
    with open(path, encoding="utf-8") as f:
        rows = baseline_diff(today, json.load(f)["files"])
    total = sum(sum(c.values()) for c in today.values())
    if not rows:
        print(f"codec-census: {total} against the rule, baseline matches")
        return 0
    print(f"{'file':<72}{'column':<15}{'today':>6}{'baseline':>9}")
    for f, col, t, b in rows:
        print(f"{f:<72}{col:<15}{t:>6}{b:>9}")
    for f, col, t, b in rows:
        if t > b:
            at = ", ".join(f"{f}:{ln}" for ln in sites.get((f, col), []))
            what = f"a wildcard arm on {WHAT[0]}" if col == "wildcard_arms" else f"a match on {WHAT[1]}"
            print(f"::error::{f} gained {what} ({b} -> {t}), at {at}. {HINT}")
        else:
            print(f"::error::baseline stale for {f} {col} ({b} -> {t}). Regenerate the baseline.")
    if any(t < b for _, _, t, b in rows):
        print(f"regenerate: python3 scripts/ci/codec-census.py .{WHAT[2]} --write-baseline "
              f"{os.path.relpath(path)}")
    return 1


def write_baseline(today, path):
    with open(path, "w", encoding="utf-8") as f:
        json.dump({"metric": METRIC, "files": today}, f, indent=2)
        f.write("\n")


# ---------------------------------------------------------------- driver

def walk(trees, want_tests):
    all_m, all_c = [], []
    for tree in trees:
        for root, dirs, files in os.walk(tree):
            dirs[:] = [d for d in dirs if d not in SKIP_DIRS and not d.startswith("target")]
            for name in files:
                if name.endswith(".rs"):
                    p = os.path.join(root, name)
                    m, c = scan(p, os.path.relpath(p, tree), want_tests)
                    all_m += m
                    all_c += c
    return all_m, all_c


def summary(all_m, all_c):
    print(f"{'kind':28} {'matches':>8} {'none':>6} {'full':>6} {'partial':>8}")
    for k in ("tag enum", "wire constant", "name string", "sum type keyed by codec"):
        rows = [r for r in all_m if kind(r[3]) == k]
        print(f"{k:28} {len(rows):>8} {sum(r[5] == 'none' for r in rows):>6} "
              f"{sum(r[5] == 'full' for r in rows):>6} {sum(r[5] == 'partial' for r in rows):>8}")
    print(f"{'all':28} {len(all_m):>8} {sum(r[5] == 'none' for r in all_m):>6} "
          f"{sum(r[5] == 'full' for r in all_m):>6} {sum(r[5] == 'partial' for r in all_m):>8}")
    ops = {}
    for _, _, _, op, _ in all_c:
        ops[op] = ops.get(op, 0) + 1
    print("compares:", ", ".join(f"{k} {v}" for k, v in sorted(ops.items())))


def main(argv):
    ap = argparse.ArgumentParser(description="Codec census; see the module docstring.")
    ap.add_argument("trees", nargs="*")
    ap.add_argument("--pad", action="store_true")
    ap.add_argument("--tsv", action="store_true")
    ap.add_argument("--tests", action="store_true")
    ap.add_argument("--self-test", action="store_true")
    # Resolved here, so a relative path means the caller's directory.
    ap.add_argument("--baseline", type=os.path.abspath, metavar="PATH")
    ap.add_argument("--write-baseline", type=os.path.abspath, metavar="PATH")
    args = ap.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.trees:
        ap.error("a tree to scan is required")
    gated = args.baseline or args.write_baseline
    if gated and (args.tests or args.tsv or len(args.trees) != 1):
        ap.error("--baseline and --write-baseline take one tree, production code, and no --tsv")
    all_m, all_c = walk(args.trees, args.tests)
    if gated:
        today, sites = baseline_files(all_m)
        if args.write_baseline:
            write_baseline(today, args.write_baseline)
            return 0
        return check_baseline(today, sites, args.baseline)
    if args.tsv:
        for rel, ln, test, named, n, left, body, scrut in sorted(all_m):
            print("\t".join(["match", f"{rel}:{ln}", "test" if test else "prod", ",".join(named), str(n), left, scrut, body]))
        for rel, ln, test, op, named in sorted(all_c):
            print("\t".join([op, f"{rel}:{ln}", "test" if test else "prod", ",".join(named), "", "", "", ""]))
        return 0
    summary(all_m, all_c)
    return 0


def self_test():
    # One source per mode: a leftover arm, a full list, a bare binding on a byte, comments and
    # strings that only look like a match, and a test module.
    if "--pad" in sys.argv:
        e, one, two, three, byte = "GamepadPref", "Xbox360", "DualSense", "SteamDeck", "PREF_XBOX360"
    else:
        e, one, two, three, byte = "Codec", "H264", "H265", "Av1", "CODEC_H264"
    src = f'''
fn a(c: {e}) -> u8 {{ match c {{ {e}::{one} => 1, {e}::{two} => 2, _ => 0 }} }}
fn b(c: {e}) -> u8 {{ match c {{ {e}::{one} => 1, {e}::{two} | {e}::{three} => 2 }} }}
fn c(b: u8) -> {e} {{ match b {{ {byte} => {e}::{one}, other => {{ let _ = other; {e}::{two} }} }} }}
// match c {{ {e}::{one} => 1, _ => 0 }}
fn d(s: &str) {{ let _ = "match x {{ {e}::{one} => 1, _ => 2 }}"; if matches!(c, {e}::{three}) || c == {e}::{one} {{}} }}
#[cfg(test)]
mod tests {{ fn t(c: {e}) {{ match c {{ {e}::{one} => (), _ => () }} }} }}
'''
    m, c = scan_source(src, "x.rs", False)
    got = [(r[1], r[5]) for r in sorted(m)]
    assert got == [(2, "full"), (3, "none"), (4, "full")], got
    assert sorted((r[1], r[3]) for r in c) == [(6, "=="), (6, "matches!")], c
    # Only the leftover arm on an enum and the match on a byte are counted, and only in production.
    counts, sites = baseline_files(m)
    if GATE_BYTES:
        assert counts == {"x.rs": {"wildcard_arms": 1, "byte_matches": 1}}, counts
        assert sites == {("x.rs", "wildcard_arms"): [2], ("x.rs", "byte_matches"): [4]}, sites
    else:
        assert counts == {"x.rs": {"wildcard_arms": 1, "byte_matches": 0}}, counts
        assert sites == {("x.rs", "wildcard_arms"): [2]}, sites
        # Another pad enum's leftover arm is counted by the census and not gated.
        other = f"fn o(k: PadKind) -> u8 {{ match k {{ PadKind::{one} => 1, _ => 0 }} }}"
        assert baseline_files(scan_source(other, "o.rs", False)[0]) == ({}, {})
    # Tests in a file under tests/ add nothing.
    assert baseline_files(scan_source(src, "crates/x/tests/y.rs", False)[0]) == ({}, {})
    # A tuple match on a codec is a wildcard arm when its codec position has `_`.
    tuple = f"fn f(c: {e}, d: bool) {{ match (c, d) {{ ({e}::{one}, false) => 1, (_, _) => 0 }} }}"
    assert [r[5] for r in scan_source(tuple, "t.rs", False)[0]] == ["partial"]
    # The ratchet: equal passes; a rise and a stale baseline both fail, per file and column.
    a = {"a.rs": {"wildcard_arms": 2, "byte_matches": 0}}
    assert baseline_diff(a, a) == []
    assert baseline_diff({"a.rs": {"wildcard_arms": 3, "byte_matches": 0}}, a) == [("a.rs", "wildcard_arms", 3, 2)]
    assert baseline_diff({"a.rs": {"wildcard_arms": 1, "byte_matches": 0}}, a) == [("a.rs", "wildcard_arms", 1, 2)]
    assert baseline_diff({"a.rs": a["a.rs"], "new.rs": {"wildcard_arms": 0, "byte_matches": 1}}, a) == [("new.rs", "byte_matches", 1, 0)]
    assert baseline_diff({}, a) == [("a.rs", "wildcard_arms", 0, 2)]
    print("codec-census self-test ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
