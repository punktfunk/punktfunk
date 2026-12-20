#!/bin/sh
# Punktfunk installer for Linux.
#
#   curl -fsSL https://punktfunk.unom.io/install.sh | sh
#
# This script downloads the punktfunk-setup program for this machine, checks its
# SHA-256 and runs it with the arguments this script was given. punktfunk-setup
# does the install. Its source is crates/install/punktfunk-setup in
# https://git.unom.io/unom/punktfunk.
#
#   sh install.sh --help      list every option
#   sh install.sh --dry-run   print each command, change nothing
#
# The checksum comes from the same server as the program. It catches a broken
# download, not a tampered server.
set -u

docs=https://docs.punktfunk.unom.io/docs
registry=${PUNKTFUNK_SETUP_REGISTRY:-https://git.unom.io/api/packages/unom/generic/punktfunk-setup}
version=${PUNKTFUNK_SETUP_VERSION:-latest}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

main() {
    [ "$(uname -s)" = Linux ] || die "This installer is for Linux. Other systems: $docs/install"

    case $(uname -m) in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) die "There is no installer for $(uname -m). Build from source: $docs/build-from-source" ;;
    esac

    # Runs a punktfunk-setup that is already on this machine. The tests use it.
    if [ -n "${PUNKTFUNK_SETUP_BIN:-}" ]; then
        exec "$PUNKTFUNK_SETUP_BIN" "$@"
    fi

    for tool in curl sha256sum; do
        command -v "$tool" >/dev/null 2>&1 || die "This installer needs $tool. Install it, then run this again."
    done

    name=punktfunk-setup_$arch
    url=$registry/$version/$name

    tmp=$(mktemp -d) || die "Couldn't make a temporary folder."
    trap 'rm -rf "$tmp"' EXIT
    # Some shells skip the EXIT trap when a signal ends them. This turns the signal into an exit.
    trap 'exit 1' HUP INT TERM

    echo "Downloading the Punktfunk installer..." >&2
    curl -fsSL -o "$tmp/$name" "$url" ||
        die "Couldn't download $url. Check the connection, or install by hand: $docs/install"
    want=$(curl -fsSL "$url.sha256") || die "Couldn't download $url.sha256"
    got=$(sha256sum "$tmp/$name") || die "Couldn't read the download."

    # Both are "<hash>" or "<hash>  <file>". Keep the hash.
    want=${want%% *}
    got=${got%% *}
    [ "$got" = "$want" ] ||
        die "$name has a checksum mismatch (expected $want, got $got). Run this again, or install by hand: $docs/install"

    chmod +x "$tmp/$name" || die "Couldn't make the download runnable."
    "$tmp/$name" "$@"
}

# Nothing runs before this line, and half of it is a syntax error: a download that stops
# partway runs nothing.
{ main "$@"; }
