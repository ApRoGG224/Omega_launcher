---
title: Keep wallpaper browsing separate from full-size rendering
author: ApRoGG
date: 2026-12-10
branch: native-slint
id: l-bb77e11c
scope: repo
status: active
src: agent
touches:
  - crates/omega-slint/src/bridge_settings.rs
  - crates/omega-slint/src/wallpapers.rs
  - crates/omega-slint/src/state.rs
---

## Decided
- The gallery reads bundled or cached thumbnails. Wallpaper selection changes the selected ID without replacing the image model. Use opaque RGB for the gallery and wallpaper because the Slint software renderer can copy those pixels without per-pixel alpha blending.
- Let the stage timer use the requested 12 FPS for an idle character. Keep 24 FPS for movement and 40 FPS for dragging.

## Tried and ruled out
- Moving the full-size PNG decode to a blocking worker kept it off the UI thread but still consumed a CPU core on every visit to the wallpaper gallery. bridge_settings.rs now uses wallpapers.rs thumbnails.
- The lower FPS in character_3d.rs had no effect while the timer in state.rs forced a 20 FPS minimum.
