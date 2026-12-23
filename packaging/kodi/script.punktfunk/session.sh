#!/bin/sh
# Run by the punktfunk-kodi unit: `begin` before the client, `end` after it, crash or not.
saved=/run/punktfunk-kodi.saved

case $1 in
begin)
    # The add-on asked Kodi to restart. Kodi's unit would bring it back two seconds after.
    tries=0
    while pidof kodi.bin >/dev/null; do
        tries=$((tries + 1))
        [ $tries -lt 300 ] || exit 1
        sleep 0.1
    done
    systemctl stop kodi.service

    # What the client changes and the kernel keeps: its video settings and the display's mode.
    for file in /sys/class/tsync/enable /sys/class/video/freerun_mode \
        /sys/class/video/screen_mode /sys/class/video/axis /sys/class/video/disable_video \
        /sys/class/display/mode; do
        [ -e $file ] && echo "$file $(sed 's/:.*//;q' $file)"
    done >$saved
    ;;
end)
    [ -e $saved ] && while read -r file value; do
        [ "$(sed 's/:.*//;q' "$file")" = "$value" ] || echo "$value" >"$file"
    done <$saved
    # Not waited for: eventlircd starts only once this unit is gone.
    systemctl start --no-block eventlircd.service kodi.service
    ;;
esac
