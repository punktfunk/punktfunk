#!/bin/sh
# How the console UI (crates/client/pf-console-ui/src) moves, and which clock it reads:
#
#   A. A spring's numbers and the times of a motion stand in anim.rs, the time constants of a fade in
#      theme/tokens.rs. A page, a piece of the kit or a painter names one of those. A time that is no
#      motion, as how long a button is held, is in WAITS below, by its file and a part of its line.
#
#   B. Nothing under screens/ or view/ reads the system's clock. The time of day is `Ctx::now_ms`, so
#      two pages say the same of the same moment, and a test says which one it is.
#
# Textual, and it skips tests. A number behind a constant with another name is invisible.

set -u
cd "$(dirname "$0")/../.." || exit 2
src=crates/client/pf-console-ui/src
fail=0

WAITS='shell.rs:const HOLD_S:
shell.rs:const REPEAT_S:
view/curve.rs:const RUN_ON_S:
ring/state.rs:const IDLE_CLOSE:
ring/state.rs:const HINT_LIFE:
stream/mod.rs:const EXIT_HINT:
screens/settings/rows.rs:at.elapsed() < Duration::from_secs(1)
screens/settings/view.rs:half: (ctx.t * 2.0) as u64
screens/preset/view.rs:half: (ctx.t * 2.0) as u64'

# The code of the files in $@ without comments and tests, each line after its file and number.
code() {
    awk '
    FNR == 1 { cfg = 0; tests = 0 }
    /^#\[cfg\(test\)\]/ { cfg = 1; next }
    cfg && /^(pub(\([a-z]+\))? )?mod [a-z_]+ \{/ { tests = 1 }
    !/^#\[/ { cfg = 0 }
    tests || /^[ \t]*\/\// { next }
    { print substr(FILENAME, length(src) + 2) ":" FNR ":" $0 }
    ' src="$src" "$@"
}

# shellcheck disable=SC2046 # no path of the crate has a space
files=$(find "$src/coverflow.rs" "$src/shell.rs" "$src/shell" "$src/render" "$src/ring" "$src/screens" \
    "$src/stream" "$src/theme" "$src/view" "$src/widgets" -name '*.rs' |
    grep -vE '/tests(\.rs$|/)|/theme/tokens\.rs$' | sort)
if [ -z "$files" ]; then
    echo "FAIL: found no file of the console to check" >&2
    exit 1
fi

typed='(response|damping): *[0-9]'
typed="$typed|Speed::(Spring|Eased|Over)\\( *[0-9]*\\.?0*[1-9]"
typed="$typed|const [A-Z_]*(_S|_SECS|_TAU|_RESPONSE|_DAMPING): *f(32|64) *= *[0-9]"
typed="$typed|Duration::from_[a-z0-9_]+\\( *[0-9]"
typed="$typed|approach\\(.*, *[0-9][0-9.]*\\)"
typed="$typed|(^|[^a-z_])t [*/%] [0-9]"

# shellcheck disable=SC2086 # one file name per word
found=$(code $files | grep -E "$typed")
left=$(printf '%s\n' "$found" | WAITS="$WAITS" awk '
BEGIN { n = split(ENVIRON["WAITS"], waits, "\n") }
$0 == "" { next }
{
    file = $0; sub(/:.*/, "", file)
    for (i = 1; i <= n; i++) {
        at = index(waits[i], ":")
        if (file == substr(waits[i], 1, at - 1) && index($0, substr(waits[i], at + 1))) { met[i] = 1; next }
    }
    print
}
END { for (i = 1; i <= n; i++) if (!met[i]) print "WAITS has no line for: " waits[i] }')
if [ -n "$left" ]; then
    printf '%s\n' "$left"
    echo "FAIL: a motion takes its spring and its times from anim.rs" >&2
    fail=1
fi

clock=$(grep -rnE --include='*.rs' 'SystemTime|UNIX_EPOCH|system_ms' "$src/screens" "$src/view")
if [ -n "$clock" ]; then
    printf '%s\n' "$clock"
    echo "FAIL: a page takes the time of day from Ctx::now_ms" >&2
    fail=1
fi

[ "$fail" = 0 ] && echo "console motion: ok ($(echo "$files" | wc -l | tr -d ' ') files)"
exit "$fail"
