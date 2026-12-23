# Input files of the PlayStation VR2 Sense

What each file is for, and where the two bindings come from.

| File | What it does |
|---|---|
| `playstation_vr2_sense_profile.json` | lists the controller's inputs and names the other three |
| `playstation_vr2_sense_remapping.json` | turns a game's Touch, generic, Index or Vive binding into a Sense one |
| `legacy_bindings_playstation_vr2_sense.json` | the binding for games on OpenVR's older input |
| `vrcompositor_bindings_playstation_vr2_sense.json` | the binding for SteamVR's dashboard |

## The two bindings

Both are written by hand, entry by entry. No file of Valve's was copied or converted. They bind the
usual actions to the usual buttons, so they resemble Valve's bindings for a Touch. The maintainer
accepted that on 2026-12-23.

| What | Public source |
|---|---|
| How a profile names them, what the older input simulates, a Touch's older axes and buttons | [Driver API documentation](https://github.com/ValveSoftware/openvr/blob/master/docs/Driver_API_Documentation.md), [Input-Profiles](https://github.com/ValveSoftware/openvr/wiki/Input-Profiles) |
| The shape of a binding file | the samples of the OpenVR and SteamVR Unity repositories (BSD-3-Clause) |
| `touch` on a button or a trigger, `scroll` and `scroll_mode` | the bindings of WayVR and Vivecraft |
| The names and types of the actions | SteamVR system reports that users have published |
| A and X are the older `A`, B and Y the older menu button | VRTK 3.3, `SDK_SteamVRController.cs` |

This repository's history holds two earlier files of these names, removed on 2026-12-22 for matching
Valve's. A list of the action names in them was read, and nothing else of them. Every name used here
is also in the public reports.

Not opened for this: the bindings SteamVR installs, for a Touch or for anything else.

SteamVR has not loaded these files yet. Two things rest on inference: a scroll without a `scroll_mode`
is the smooth one, and the trigger of the hand without the pointer moves the pointer to that hand.
