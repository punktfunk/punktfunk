#!/bin/sh
# The layers of the console UI (crates/client/pf-console-ui/src), as far as an import shows them:
#
#   A. Only view/dx.rs names a Dioxus crate. The rest of the console writes components against the
#      names view/dx.rs hands on, so a new Dioxus version is a change to one file.
#      `dioxus_elements` is a module of view/dx.rs itself: `rsx!` looks the elements up under it.
#
#   B. A hosted screen's state and step (`impl ScreenState for`) stand in a file that names nothing
#      that draws: not Skia, not the renderer, not the component macro. The file's own test module
#      may.
#
#   C. core/ decides and draws nothing: no file of it names Skia, a Dioxus crate, the renderer or a
#      view, its tests included.
#
# Textual, so a name that a glob or a nested import (`crate::{render::Tree}`) brings in is
# invisible.

set -u
cd "$(dirname "$0")/../.." || exit 2
src=crates/client/pf-console-ui/src
fail=0

named=$(grep -rnE --include='*.rs' '(^|[^A-Za-z0-9_])dioxus(_|::)' "$src" |
    grep -vE "^$src/view/dx\.rs:|dioxus_elements")
if [ -n "$named" ]; then
    printf '%s\n' "$named"
    echo "FAIL: only view/dx.rs may name a Dioxus crate" >&2
    fail=1
fi

cores=$(grep -rlE --include='*.rs' 'impl.* ScreenState for ' "$src" | grep -vE '/tests(\.rs$|/)')
if [ -z "$cores" ]; then
    echo "FAIL: no file implements ScreenState, so there is nothing to check" >&2
    exit 1
fi
# shellcheck disable=SC2086 # one file name per word
named=$(awk '
FNR == 1 { cfg = 0; tests = 0 }
/^#\[cfg\(test\)\]/ { cfg = 1; next }
cfg && /^(pub(\([a-z]+\))? )?mod [a-z_]+ \{/ { tests = 1 }
!/^#\[/ { cfg = 0 }
tests || /^[ \t]*\/\// { next }
/skia_safe|crate::render|view::prelude|view::dx|rsx!|dioxus(_|::)/ { print FILENAME ":" FNR ":" $0 }
' $cores)
if [ -n "$named" ]; then
    printf '%s\n' "$named"
    echo "FAIL: a screen's state and step may name nothing that draws" >&2
    fail=1
fi

named=$(grep -rnE --include='*.rs' 'skia_safe|dioxus(_|::)|crate::(render|view)' "$src/core" |
    grep -vE '^[^:]+:[0-9]+:[ \t]*//')
if [ -n "$named" ]; then
    printf '%s\n' "$named"
    echo "FAIL: core/ may name nothing that draws" >&2
    fail=1
fi

[ "$fail" = 0 ] && echo "console layers: ok ($(echo "$cores" | wc -l | tr -d ' ') screens)"
exit "$fail"
