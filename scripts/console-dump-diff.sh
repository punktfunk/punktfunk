#!/bin/sh
# Compare two dumps from console-dump.sh, frame by frame, over every size folder both hold.
#
#   sh scripts/console-dump-diff.sh <a> <b> [allow-file]
#
# Prints one line per frame that is not equal: its pixel count and largest channel difference
# (0-255), or that one side lacks it, or that the sizes differ. Then one summary line. Exit 0
# only when every frame is equal or listed in the allow-file: one `<size>/<frame>.png` per
# line, `#` starts a comment. A frame that is listed and does differ is marked `allowed`.
# The comparison itself is the ignored test `dump_diff` in pf-console-ui (src/dump.rs).
set -u

[ $# -ge 2 ] && [ $# -le 3 ] || { echo "usage: console-dump-diff.sh <a> <b> [allow-file]" >&2; exit 2; }
a=$(cd "$1" && pwd) && b=$(cd "$2" && pwd) || exit 2
allow=
if [ $# -eq 3 ]; then
    [ -f "$3" ] || { echo "console-dump-diff: no allow-file $3" >&2; exit 2; }
    allow=$(cd "$(dirname "$3")" && pwd)/$(basename "$3")
fi
cd "$(dirname "$0")/.." || exit 2

sizes=
for dir in "$a"/*/; do
    label=$(basename "$dir")
    [ -d "$b/$label" ] && sizes="$sizes $label"
done
[ -n "$sizes" ] || { echo "console-dump-diff: $a and $b share no size folder" >&2; exit 2; }

cargo test -p pf-console-ui --lib --locked --no-run || exit 1
logs=$(mktemp -d "${TMPDIR:-/tmp}/pf-dump-diff.XXXXXX")
trap 'rm -rf "$logs"' EXIT

pids=
for label in $sizes; do
    PF_DUMP_A=$a/$label PF_DUMP_B=$b/$label \
        cargo test -p pf-console-ui --lib --locked -- --ignored --nocapture dump_diff \
        >"$logs/$label.log" 2>&1 &
    pids="$pids $label:$!"
done
failed=0
for job in $pids; do
    wait "${job#*:}" || { failed=1; echo "console-dump-diff: ${job%%:*} did not finish" >&2; tail -n 20 "$logs/${job%%:*}.log" >&2; }
done
[ $failed -eq 0 ] || exit 1

# Each log line holds `dump-diff <frame>: <verdict>`, after whatever libtest printed before it.
awk -v allow="$allow" '
    BEGIN {
        while (allow != "" && (getline line < allow) > 0) {
            sub(/[ \t]*#.*/, "", line)
            gsub(/^[ \t]+|[ \t]+$/, "", line)
            if (line != "") listed[line] = 1
        }
    }
    FNR == 1 { label = FILENAME; sub(/.*\//, "", label); sub(/\.log$/, "", label) }
    {
        i = index($0, "dump-diff ")
        if (!i) next
        rest = substr($0, i + 10)
        j = index(rest, ": ")
        frame = substr(rest, 1, j - 1)
        verdict = substr(rest, j + 2)
        seen++
        if (verdict == "equal") { same++; next }
        key = label "/" frame
        mark = ""
        if (key in listed) { mark = " (allowed)"; allowed++ } else { bad++ }
        if (match(verdict, /difference [0-9]+$/)) {
            d = substr(verdict, RSTART + 11) + 0
            if (d > largest) largest = d
        }
        print key ": " verdict mark
    }
    END {
        printf "console-dump-diff: %d frames compared, %d equal, %d differing (%d allowed), largest difference %d\n",
            seen, same, seen - same, allowed, largest
        exit (seen == 0 || bad > 0) ? 1 : 0
    }
' "$logs"/*.log
