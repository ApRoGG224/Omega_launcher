---
title: Use hardware acceleration for desktop scrolling when available
author: ApRoGG
date: 2026-12-10
branch: native-slint
id: l-4426f9f5
scope: repo
status: active
src: agent
touches:
  - Cargo.toml
  - crates/omega-slint/src/main.rs
  - crates/omega-slint/ui/screens/accounts.slint
  - crates/omega-slint/ui/screens/console.slint
  - crates/omega-slint/ui/screens/friends.slint
  - crates/omega-slint/ui/screens/instances.slint
  - crates/omega-slint/ui/screens/modals.slint
  - crates/omega-slint/ui/screens/modrinth.slint
  - crates/omega-slint/ui/screens/servers.slint
  - crates/omega-slint/ui/screens/settings.slint
---

## Decided
- Let Slint's winit backend select the renderer in `crates/omega-slint/src/main.rs`. On Intel UHD under Wayland, scrolling the loaded Modrinth catalog with the same sequence of wheel events averaged 44% of a logical CPU core with acceleration versus 67% with software rendering. The Wayland surface submitted 153 frames versus 33 during that run.
- Keep the `SLINT_BACKEND` override so software rendering can still be selected for diagnostics and visual snapshot tests.

## Tried and ruled out
- The optimised software renderer with Slint's standard `ScrollView` still spent much of the frame budget rasterizing the catalog during wheel input. Changing the scroll widget alone did not remove this cost.
