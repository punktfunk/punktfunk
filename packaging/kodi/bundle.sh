#!/bin/sh
# Builds the Kodi add-on around a punktfunk-kodi built with `--features bundled`.
#
#   packaging/kodi/bundle.sh <punktfunk-kodi> <version> <out-dir>
#
# Leaves <out-dir>/script.punktfunk, its zip, the repository's index of it and the zip of the
# repository add-on, which keeps a version of its own. The add-on carries its own loader and
# libraries: CoreELEC 21 has a 64-bit kernel and no 64-bit libraries. They come from the
# machine this runs on, so run it where the program was built. STRIP names the target's strip.
set -eu
bin=$1
version=$2
out=$3
here=$(dirname "$0")
repo=$here/../..
libs=${LIBS:-/usr/lib/aarch64-linux-gnu}
loader=ld-linux-aarch64.so.1
addon=$out/script.punktfunk

mkdir -p "$addon/bin" "$addon/lib" "$addon/licenses"
cp "$here/script.punktfunk/default.py" "$here/script.punktfunk/session.sh" "$addon/"
sed "s/@VERSION@/$version/" "$here/script.punktfunk/addon.xml" >"$addon/addon.xml"
cp "$repo/clients/decky/assets/icon.png" "$addon/icon.png"
cp "$repo/LICENSE-MIT" "$repo/LICENSE-APACHE" "$addon/"
"${STRIP:-strip}" -o "$addon/bin/punktfunk-kodi" "$bin"

needed() {
    readelf -d "$1" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'
}
# A library, and the licence its package ships.
add() {
    file=$(readlink -f "$libs/$1")
    install -m 755 "$file" "$2"
    package=$(dpkg-query -S "$file" "${file#/usr}" 2>/dev/null | head -n 1 | cut -d: -f1)
    install -m 644 "/usr/share/doc/$package/copyright" "$addon/licenses/$1.txt"
}
# SDL opens the first two by name at run time.
todo="libasound.so.2 libudev.so.1 $(needed "$bin")"
while [ -n "$todo" ]; do
    next=
    for name in $todo; do
        # Kodi makes what is in `bin` executable when it installs an add-on.
        if [ "$name" = $loader ]; then to=$addon/bin/$name; else to=$addon/lib/$name; fi
        [ -e "$to" ] && continue
        add "$name" "$to"
        next="$next $(needed "$to")"
    done
    todo=${next# }
done
[ -e "$addon/bin/$loader" ] || add $loader "$addon/bin/$loader"

zip=script.punktfunk-$version.zip
# The index is the add-on's own description, plus where its zip is: a folder per version.
{
    echo '<?xml version="1.0" encoding="UTF-8"?>'
    echo '<addons>'
    sed "1d; s|^ *<platform>|    <path>$version/$zip</path>\n&|" "$addon/addon.xml"
    echo '</addons>'
} >"$out/addons.xml"
cp "$addon/icon.png" "$out/icon.png"
mkdir -p "$out/repository.punktfunk"
cp "$here/repository.punktfunk/addon.xml" "$addon/icon.png" "$out/repository.punktfunk/"
repository=$(sed -n 's/^<addon .* version="\([^"]*\)".*/\1/p' "$here/repository.punktfunk/addon.xml")
cd "$out"
python3 -m zipfile -c "$zip" script.punktfunk
python3 -m zipfile -c "repository.punktfunk-$repository.zip" repository.punktfunk
for file in "$zip" addons.xml; do
    sha256sum "$file" >"$file.sha256"
done
