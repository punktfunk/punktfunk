# PlayStation VR2 Sense render models

Our own models, built for this driver. A scan was the reference; none of its surface is in these files.

| The scan | |
|---|---|
| Page | <https://www.printables.com/model/407719-psvr2-sense-controller> |
| File | `controller250k.stl`, 499,996 triangles |
| SHA-256 | `8c41d9e7a2b9c63bd7033536b63f7a8588f202eeec3a398ba31696c8591d2382` |
| Licence | Public domain, on the word of the project's owner, who read the page on 2026-12-23 |
| Author | Not recorded: the site refused an automated fetch, so nothing here was read from the page |

How the models were made:

- The scan is a right controller. It was placed by the 17 lights of the tracking ring.
- The body was rebuilt as one closed surface of quads, and the stick, the buttons and the trigger as
  parts in wells of their own. Each was fitted to the scan's measured shape.
- Left out: the PS mark, the button symbols, the scan's noise and its holes.
- Added where the scan has none: the wells, the walls of the parts, and a plain round PS button.
- The left model is the right one mirrored. The texture is one flat grey.

Each `.json` places the controller's poses in the device's raw pose. `openxr_grip` is `GRIP_IN_RAW`
in `drivers/steamvr/src/pose.rs`. The other poses follow Monado's PlayStation VR2 Sense driver
(`pssense_driver.c`, BSL-1.0), and `base` is the measured end of the handle.

Monado has `tip` at +37.4 and the hand model at +39.4 degrees, in a block it does not compile. Ours
are negative, like the aim Monado does use: -39.4 by the same function, and by our client, whose aim
is 60 degrees below the grip's +20.6. A `tip` of +37.4 would point 77 degrees above that aim.

Each `_thumbnail.png` is our own render of the model beside it, cut to a square and scaled to 256
pixels.

## Regenerating the files

The scan and the master are not in this repository. The maintainer keeps the master: a Blender file
and the scripts that build it from the scan. Its `make.sh` fits the body to the prepared scan, builds
the parts and writes the files of this folder, the same bytes each time. Change the master, never an
`.obj` by hand. It writes neither the `_thumbnail.png` files nor the `thumbnail` line of each `.json`:
put both back after a run.

The model's place in the hand is one transform, `LIGHTS_IN_RAW` in the master's `finish.py`: a turn
of -39 degrees about x, then (±14.32, 7.713, 103.99) mm, x positive for the right hand.
