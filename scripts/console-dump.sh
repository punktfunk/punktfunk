#!/bin/sh
# Dump every console screen at the five sizes the console is judged at, one folder per size, for
# console-dump-diff.sh to compare against another tree's dump. The five runs go in parallel.
#
#   sh scripts/console-dump.sh <outdir> [size]
#
# `size` is one label below, to dump that size alone. Each run is the ignored dump tests of
# pf-console-ui with PF_CONSOLE_DUMP, PF_DUMP_SIZE and PF_DUMP_SCALE set (crates/client/
# pf-console-ui/src/dump.rs); a size with no scale takes the shell's rule on the height. A run's
# output is <outdir>/<size>.log. A screen the walk cannot reach at a size is a `dump:` line there
# and in this script's summary. Exit 1 when any run fails.
set -u

# label:WxH:scale, in pixels; `-` leaves the scale to the shell. The only list of sizes.
SIZES="base:1280x800:- half:710x800:- quarter:960x540:0.9 phone:780x1688:2 k3:2130x2400:3"

[ $# -ge 1 ] && [ $# -le 2 ] || { echo "usage: console-dump.sh <outdir> [size]" >&2; exit 2; }
mkdir -p "$1" && out=$(cd "$1" && pwd) || exit 2
only=${2:-}
cd "$(dirname "$0")/.." || exit 2

if [ -n "$only" ]; then
    case " $SIZES " in
        *" $only:"*) ;;
        *) echo "console-dump: no size $only; one of: $SIZES" >&2; exit 2 ;;
    esac
fi
unset PF_DUMP_SIZE PF_DUMP_SCALE

cargo test -p pf-console-ui --lib --locked --no-run || exit 1

# One run: the dump tests, bar the theme lab (it rewrites a tracked file) and the comparison.
run() {
    dir=$out/$1
    mkdir -p "$dir"
    rm -f "$dir"/*.png
    export PF_CONSOLE_DUMP="$dir" PF_DUMP_SIZE="$2"
    [ "$3" = - ] || export PF_DUMP_SCALE="$3"
    start=$(date +%s)
    cargo test -p pf-console-ui --lib --locked -- --ignored --nocapture \
        dump_ --skip dump_theme_lab --skip dump_diff >"$out/$1.log" 2>&1
    status=$?
    echo "ran in $(($(date +%s) - start)) s" >>"$out/$1.log"
    exit $status
}

pids=
for spec in $SIZES; do
    label=${spec%%:*}
    [ -z "$only" ] || [ "$only" = "$label" ] || continue
    rest=${spec#*:}
    run "$label" "${rest%%:*}" "${rest#*:}" &
    pids="$pids $label:$!"
done

failed=0
for job in $pids; do
    label=${job%%:*}
    wait "${job#*:}" || { failed=1; echo "console-dump: $label failed, see $out/$label.log" >&2; }
    echo "$label: $(find "$out/$label" -name '*.png' | wc -l | tr -d ' ') frames, $(tail -n 1 "$out/$label.log")"
done
grep -h '^dump: ' "$out"/*.log 2>/dev/null | sort -u
exit $failed
