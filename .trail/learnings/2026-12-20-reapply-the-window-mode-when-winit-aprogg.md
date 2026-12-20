---
title: Reapply the window mode when Winit remaps a Wayland window
author: ApRoGG
date: 2026-12-20
branch: native-slint
id: l-f0218b7a
scope: repo
status: active
src: agent
touches:
  - crates/omega-slint/src/bridge_launch.rs
  - crates/omega-slint/src/window_geometry.rs
---

## Decided
- Clear Slint’s fullscreen and maximized flags after hiding the window because Winit drops the Wayland surface and replaces its attributes with defaults. Reapplying the same value without clearing it can skip setting the mode on the newly mapped surface.

## In the code
- `crates/omega-slint/src/window_geometry.rs` captures the compositor frame before hide and consumes the snapshot after the next successful show. F11 separately preserves the mode and frame from before fullscreen.
