---
title: "Roadmap"
description: "What is planned for Punktfunk, where to vote for it, and what isn't."
---

See what is planned, what is being built and what is done on
[improve unom](https://improve.unom.io/p/punktfunk/roadmap). You can vote there for what you want, or
post an idea of your own.

- **What works today:** [Support matrix](/docs/support-matrix)
- **What changed in each version:** [release notes](https://git.unom.io/unom/punktfunk/releases)

## Not planned, or not possible yet [#not-planned-or-blocked-upstream]

- **HDR on a virtual display on GNOME, KDE Plasma or Sway.** These desktops can create a virtual
  display in SDR only, and that has to change there first. Windows, Mac, Hyprland and gamescope hosts
  can stream [HDR](/docs/hdr).
- **A host on an iPhone, iPad, Apple TV, Apple Vision Pro or Android device.** They can only receive a
  stream.
- **4:4:4 with HEVC on an AMD or Intel host.** AMD's encoder can't do it, and Punktfunk doesn't offer it
  for Intel. [PyroWave](/docs/pyrowave) sends 4:4:4 from both.
