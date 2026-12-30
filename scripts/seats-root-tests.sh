#!/bin/sh
# Run pf-seats' root-only tests (#[ignore], "needs root") in a throwaway container over this
# machine's own root filesystem. systemd-nspawn --ephemeral runs on a btrfs snapshot of `/` that
# it deletes on exit, so the accounts, PAM files and /run state the tests make vanish, and a box
# with punktfunk installed (whose PAM file and login socket the tests refuse to replace) stays as
# it was. A root that isn't btrfs would be copied whole, so it is refused.
#
#   sh scripts/seats-root-tests.sh [test filter...]     e.g. linux::login::
#
# Builds as you, runs the container through sudo as host-userns root over a snapshot of `/`
# (isolates trusted dev tests from host state; not a sandbox for untrusted code). Needs
# systemd-nspawn (systemd-container on Debian and Fedora). With no filter it runs every ignored
# Linux test of the crate except the one that needs a controller.
#
# With SELinux enforcing, no password can be set in the container and the three login tests fail.
# `sudo setenforce 0` before the run and `sudo setenforce 1` after it avoid that.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
command -v systemd-nspawn >/dev/null || {
  echo "seats-root-tests: systemd-nspawn not found (systemd-container)" >&2
  exit 2
}

[ "$(stat -f -c %T /)" = btrfs ] || {
  echo "seats-root-tests: / is not btrfs; run the tests as root on a spare machine instead" >&2
  exit 2
}

# The helper the login tests copy sits next to the test binary's deps/ directory.
cargo build -p punktfunk-seats
json=$(cargo test -p pf-seats --lib --no-run --message-format=json-render-diagnostics)
bin=$(printf '%s\n' "$json" |
  sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -n1)
[ -x "$bin" ] || {
  echo "seats-root-tests: no pf-seats test binary built" >&2
  exit 1
}
target=$(dirname "$(dirname "$bin")")

# systemd-nspawn --bind-ro splits on ':' and interprets '\' escapes.
case "$repo$target" in
  *:*|*\\*)
    echo "seats-root-tests: repo or target path contains ':' or '\\'" >&2
    exit 2
    ;;
esac

[ "$#" -gt 0 ] || set -- linux:: --skip an_attached_pad

# The login test refuses an existing PAM file; removing it only affects the snapshot. Its own
# network keeps a running host's ports free, --as-pid2 keeps Ctrl-C and reaping working, and
# nspawn hands its payload inheritable capabilities that systemd never gives the helper.
inner='set -eu
rm -f /usr/lib/pam.d/punktfunk-seat /etc/pam.d/punktfunk-seat
bin=$1; shift
exec setpriv --inh-caps=-all --ambient-caps=-all -- "$bin" --ignored --test-threads=1 "$@"'

case "$target" in
  "$repo"/*)
    exec sudo systemd-nspawn --quiet --directory=/ --ephemeral --as-pid2 --private-network \
      --bind-ro="$repo" --chdir="$repo" -- sh -c "$inner" _ "$bin" "$@"
    ;;
  *)
    exec sudo systemd-nspawn --quiet --directory=/ --ephemeral --as-pid2 --private-network \
      --bind-ro="$repo" --bind-ro="$target" --chdir="$repo" -- sh -c "$inner" _ "$bin" "$@"
    ;;
esac
