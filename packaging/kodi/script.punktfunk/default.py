"""Hands the screen to punktfunk-kodi: queues its unit, then has Kodi restart.

The unit outlives Kodi. `session.sh` keeps Kodi stopped while it runs and starts it again after.
"""

import json
import os
import subprocess

import xbmc
import xbmcaddon
import xbmcgui
import xbmcvfs


def audio_device():
    """Kodi's output as ALSA names it: `ALSA:surround71:CARD=X,DEV=0|Name` is the setting."""
    request = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "Settings.GetSettingValue",
        "params": {"setting": "audiooutput.audiodevice"},
    }
    reply = json.loads(xbmc.executeJSONRPC(json.dumps(request)))
    sink, _, name = reply["result"]["value"].partition(":")
    return name.split("|")[0] if sink == "ALSA" else "default"


def main():
    addon = xbmcaddon.Addon()
    # The Amlogic video plane. Without it, Kodi would only restart.
    if not os.path.exists("/dev/amvideo"):
        # Kodi's own "The add-on is not compatible with this version of Kodi."
        xbmcgui.Dialog().ok(addon.getAddonInfo("name"), xbmc.getLocalizedString(24152))
        return
    root = addon.getAddonInfo("path").rstrip("/")
    data = xbmcvfs.translatePath(addon.getAddonInfo("profile"))
    session = f"/bin/sh {root}/session.sh"
    command = [
        "systemd-run", "--unit=punktfunk-kodi", "--description=Punktfunk", "--collect",
        "--no-block", "--property=SyslogIdentifier=punktfunk-kodi",
        # It holds the remote's receiver, which the client reads itself.
        "--property=Conflicts=eventlircd.service",
        f"--property=ExecStartPre={session} begin",
        f"--property=ExecStopPost={session} end",
        f"{root}/bin/ld-linux-aarch64.so.1", "--library-path", f"{root}/lib",
        f"{root}/bin/punktfunk-kodi",
        "--data-dir", data,
        "--audio-device", audio_device(),
        "--language", xbmc.getLanguage(xbmc.ISO_639_1, region=True),
    ]  # fmt: skip
    subprocess.run(command, check=True)
    # Any other way out sends the TV to standby over CEC.
    xbmc.executebuiltin("RestartApp")


main()
