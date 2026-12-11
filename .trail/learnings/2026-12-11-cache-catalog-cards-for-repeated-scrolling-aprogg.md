---
title: Cache catalog cards for repeated scrolling
author: ApRoGG
date: 2026-12-11
branch: native-slint
id: l-e077d84b
scope: repo
status: active
src: agent
touches:
  - crates/omega-slint/ui/screens/modrinth.slint
---

## Decided
- In `crates/omega-slint/ui/screens/modrinth.slint`, enable `cache-rendering-hint` on populated cards so the renderer can reuse their composited content while the scroll viewport moves.
- In repeated Intel UHD Wayland runs with warm icon files, one-page scrolling used about 47% of one logical CPU core instead of 50–51%. With two pages loaded, it used 48–49% instead of 52–53%. The timed runs that included loading pages did not improve and sometimes consumed more CPU.

## Tried and ruled out
- A fixed grid that reused a small pool of card rows regressed CPU during warm scrolling. Restricting row rebinding to changes in the buffered row range brought the one-page case down from 86% to 73%, but the two-page case still used 87%. The normal catalog layout is kept and only rendering is cached.
