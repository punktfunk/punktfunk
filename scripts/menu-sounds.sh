#!/bin/sh
# Take the console's sound fonts from their own repository, at the commit PIN names:
#
#   sh scripts/menu-sounds.sh
#
# Builds that commit and copies what it packs over the client's files: one Ogg Opus file a font,
# and the table of where each clip stands. A changed sound is a commit there, then a new PIN
# here and a run of this script. Needs cargo and an ffmpeg with libopus. The bytes depend on
# the machine's ffmpeg, so a run on another machine changes every font's file.
#
# MENU_SOUNDS_REPO names another clone to take the commit from.
set -eu

REPO=${MENU_SOUNDS_REPO:-https://git.unom.io/unom/punktfunk-menu-sounds.git}
PIN=6457ce1b0ce69d91067293dd1b729a1ffa0a9d8a

core=$(cd "$(dirname "$0")/../crates/client/pf-client-core" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

git clone --quiet "$REPO" "$work/src"
git -C "$work/src" checkout --quiet --detach "$PIN"
cargo run --quiet --release --manifest-path "$work/src/Cargo.toml" -- "$work/out" >"$work/report.txt" || {
    cat "$work/report.txt" >&2
    exit 1
}
cp "$work"/out/pack/*.opus "$core/assets/menu-sounds/"
cp "$work/out/pack/clips.rs" "$core/src/menu_sound/clips.rs"
echo "menu-sounds: took $PIN"
