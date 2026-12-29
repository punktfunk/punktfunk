#!/usr/bin/env bash
# punktfunk — remove a Steam Deck HOST build: the user units, the build container, what install.sh
# and update.sh put in your home, /opt/punktfunk and their files in /etc. The guided installer's
# --uninstall runs it.
#
#   bash scripts/steamdeck/uninstall.sh
#
# Kept: ~/.config/punktfunk, the groups, linger, the source checkout with its build, the toolchains
# in your home, and the seat homes on /home. A file in /etc that differs from what this checkout
# installs is an edit: it stays, and the run names it.
set -euo pipefail
# shellcheck source-path=SCRIPTDIR source=lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
[ -d "$SRC/packaging/linux" ] || die "no punktfunk source at $SRC (set PUNKTFUNK_SRC)"
L=$SRC/packaging/linux

log "Turning off the services"
systemctl --user disable --now punktfunk-host punktfunk-web punktfunk-scripting \
    punktfunk-rebuild-check 2>/dev/null || true
rm -f "$UNITS"/punktfunk-{host,web,scripting,rebuild-check}.service \
    "$UNITS/punktfunk-host.service.d/steamdeck.conf"
rmdir "$UNITS/punktfunk-host.service.d" 2>/dev/null || true
systemctl --user daemon-reload 2>/dev/null || true

log "Removing the build container and the files in your home"
if have distrobox; then distrobox rm -f "$BOX" >/dev/null 2>&1 || true; fi
rm -f "$HOME"/.local/bin/punktfunk-{scripting,gamescope,tray} \
    "$HOME/.local/share/punktfunk/gamescope.stamp" \
    "$HOME"/.local/share/applications/io.unom.punktfunk.{host,starthost}.desktop \
    "$HOME/.config/autostart/io.unom.punktfunk.tray.desktop" \
    "$HOME"/.local/share/icons/hicolor/*/apps/punktfunk-tray*.png
rm -rf "$HOME/.local/lib/punktfunk" "$HOME/.local/lib/punktfunk-scripting" \
    "$HOME/.local/share/punktfunk-scripting" "$HOME/.local/share/doc/punktfunk-gamescope"

acquire_sudo "sudo needs your password to remove /opt/punktfunk and the files in /etc:"
if [ "$SUDO_OK" != 1 ]; then
    warn "no sudo — /opt/punktfunk and the files in /etc stay. Run this script again in Konsole."
    exit 1
fi

# Removes $1 while it matches the copy on stdin.
rm_same() {
    if sudo cmp -s - "$1"; then
        sudo rm -f "$1"
    elif sudo test -e "$1"; then
        warn "kept $1: it differs from what the install wrote"
    fi
}

log "Removing Reachable without logging in"
door_paths "$L/door-remove.sh" | sudo sh
sudo systemctl disable --now punktfunk-web-door.service punktfunk-door.service \
    punktfunk-seats.service 2>/dev/null || true
for d in punktfunk punktfunk-seats; do
    unit=$(systemd-escape -p --suffix=mount "/var/lib/$d")
    sudo systemctl disable --now "$unit" 2>/dev/null || true
    sudo rm -f "/etc/systemd/system/$unit"
done
for f in punktfunk-seats.service punktfunk-seat@.service punktfunk-door.service \
    punktfunk-web-door.service punktfunk-door-on@.service punktfunk-door-off@.service; do
    door_paths "$L/$f" | rm_same "/etc/systemd/system/$f"
done
sudo rm -f /etc/systemd/system/punktfunk-seat@.service.d/50-steamos.conf
sudo rmdir /etc/systemd/system/punktfunk-seat@.service.d 2>/dev/null || true
for f in punktfunk-scripting.service punktfunk-scripting-seat@.service punktfunk-seat-desk@.service; do
    door_paths "$SRC/scripts/$f" | rm_same "/etc/systemd/user/$f"
done
# Its program is in /opt, so an edited copy goes too.
sudo rm -f /etc/udev/rules.d/65-punktfunk-seats.rules
rm_same /etc/systemd/system/user@.service.d/50-punktfunk-seats.conf < "$L/punktfunk-seats-user.conf"
rm_same /etc/pam.d/punktfunk-seat < "$L/punktfunk-seat.pam"
rm_same /etc/polkit-1/rules.d/49-punktfunk-door.rules < "$L/49-punktfunk-door.rules"
rm_same /etc/tmpfiles.d/punktfunk-seats.conf < "$L/punktfunk-seats.tmpfiles"
sudo rm -rf "$PF_OPT"

log "Removing the system tuning"
rm_same /etc/sysctl.d/99-punktfunk-net.conf < "$SRC/scripts/99-punktfunk-net.conf"
rm_same /etc/systemd/system/user@.service.d/50-punktfunk-nice.conf < "$L/50-punktfunk-nice.conf"
rm_same /etc/NetworkManager/dispatcher.d/90-punktfunk-frame-adapter < "$L/90-punktfunk-frame-adapter"
rm_same /etc/udev/rules.d/60-punktfunk.rules < "$SRC/scripts/60-punktfunk.rules"
rm_same /etc/modules-load.d/punktfunk.conf < "$SRC/scripts/punktfunk-modules.conf"
rm_same /etc/atomic-update.conf.d/punktfunk.conf < "$SRC/scripts/punktfunk-atomic-keep.conf"
sudo udevadm control --reload-rules 2>/dev/null || true
sudo systemctl daemon-reload || true

ok "removed the build. The source and its build stay in $SRC: rm -rf $SRC removes them."
