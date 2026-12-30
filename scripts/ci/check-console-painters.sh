#!/bin/sh
# What a screen of the console UI (crates/client/pf-console-ui/src/screens) draws by itself.
#
# A screen puts pieces of the kit (view/kit) together. A painter of its own is a shape that no other
# page has, so it stands in OWN below, by its file and name. A shape that a second page needs goes into
# the kit. A line of OWN whose painter is gone fails too, so the list only gets shorter by itself.

set -u
cd "$(dirname "$0")/../.." || exit 2
screens=crates/client/pf-console-ui/src/screens

OWN='home/tile.rs Glass
home/tile.rs HostCard
input_test/view.rs Live
key_combo_editor/view.rs Preview
map/view.rs Cell
map/view.rs Face
map/view.rs NewRow
map/view.rs Words
profiles/view.rs Caption
profiles/view.rs Face
profiles/view.rs Nobody
ring_editor/view.rs Plate
shortcuts/view.rs Chord'

# shellcheck disable=SC2016 # the dollars are for awk
painters=$(find "$screens" -name '*.rs' | grep -vE '/tests(\.rs$|/)' | sort | xargs awk '
FNR == 1 { cfg = 0; tests = 0 }
/^#\[cfg\(test\)\]/ { cfg = 1; next }
cfg && /^(pub(\([a-z]+\))? )?mod [a-z_]+ \{/ { tests = 1 }
!/^#\[/ { cfg = 0 }
!tests && /^[ \t]*impl(<[^>]*>)? ([a-z_]+::)*Painter for / {
    name = $0
    sub(/.*Painter for /, "", name)
    sub(/[^A-Za-z0-9_].*/, "", name)
    print substr(FILENAME, length(screens) + 2) " " name
}' screens="$screens")

if [ "$(printf '%s\n' "$painters" | LC_ALL=C sort)" = "$(printf '%s\n' "$OWN" | LC_ALL=C sort)" ]; then
    echo "console painters: ok ($(printf '%s\n' "$OWN" | wc -l | tr -d ' ') in screens/)"
    exit 0
fi
printf '%s\n' "$painters" | while read -r one; do
    printf '%s\n' "$OWN" | grep -qxF "$one" || echo "not in the list: $one"
done
printf '%s\n' "$OWN" | while read -r one; do
    printf '%s\n' "$painters" | grep -qxF "$one" || echo "in the list, but gone: $one"
done
echo "FAIL: a painter belongs in view/kit, unless its shape is on one page alone" >&2
exit 1
