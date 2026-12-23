# Input files of the PlayStation VR2 Sense

What each file is for, and where the two bindings come from.

| File | What it does |
|---|---|
| `playstation_vr2_sense_profile.json` | lists the controller's inputs and names the other three |
| `playstation_vr2_sense_remapping.json` | turns a game's Touch, generic, Index or Vive binding into a Sense one |
| `legacy_bindings_playstation_vr2_sense.json` | the binding for games on OpenVR's older input |
| `vrcompositor_bindings_playstation_vr2_sense.json` | the binding for SteamVR's dashboard |

## The names of the inputs

SteamVR uses a game's own Sense binding before it converts one, so the inputs have the names such
bindings use: `l2`, `l1`, `left_stick`, `square`, `triangle` and `create` on the left, `r2`, `r1`,
`right_stick`, `cross`, `circle` and `options` on the right. They were read in the bindings of
Desktop+, VRTRAKILL, Penumbra VR framework, Bendy VR and PSVR2PlayAreaSetup. FitOSC uses others for
the stick and the grip. None of them binds PS; `left_ps` and `right_ps` are from OpenVR-CloudXR.

## The two bindings

Both are written by hand, entry by entry. No file of Valve's was copied or converted. They bind the
usual actions to the usual buttons, so they resemble Valve's bindings for a Touch. The maintainer
accepted that on 2026-12-23.

| What | Public source |
|---|---|
| How a profile names them, what the older input simulates, a Touch's older axes and buttons | [Driver API documentation](https://github.com/ValveSoftware/openvr/blob/master/docs/Driver_API_Documentation.md), [Input-Profiles](https://github.com/ValveSoftware/openvr/wiki/Input-Profiles) |
| The shape of a binding file | the samples of the OpenVR and SteamVR Unity repositories (BSD-3-Clause) |
| `touch` on a button or a trigger | the bindings of WayVR |
| `scroll_mode` | the bindings of Desktop+, the etee driver and OpenVR-CloudXR |
| `haptic_amplitude` and the click thresholds | the bindings of OpenVR-CloudXR, rift-s-linux and pico4-monado, [openvr issue 1678](https://github.com/ValveSoftware/openvr/issues/1678) |
| The names and types of the actions | SteamVR system reports that users have published |
| The names in `roomsetup` | the bindings of Quest1-SteamOS, rift-s-linux and pico4-monado |
| A and X are the older `A`, B and Y the older menu button | VRTK 3.3, `SDK_SteamVRController.cs` |

Two earlier files of these names were taken out in review on 2026-12-22 and never merged. A list of
their action names was read, and nothing else of them. Every name used here is in a public source.

Not opened for this: the bindings SteamVR installs, for a Touch or for anything else.

SteamVR has not loaded these files yet. One thing rests on inference: the trigger of the hand without
the pointer moves the pointer to that hand.
