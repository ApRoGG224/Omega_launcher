---
title: Measure Metal memory during scrolling and after the window settles
author: ApRoGG
date: 2027-01-02
branch: master
id: l-475cbc2a
scope: repo
status: active
src: agent
touches:
  - crates/omega-slint/src/stage_gpu.rs
  - crates/omega-slint/ui/screens/modrinth.slint
  - crates/omega-core/src/cache.rs
---

## Decided

- Use Skia over the same wgpu Metal device as the character on macOS. Limit Slint delegates to visible rows and cache their composited content. The last odd card still needs a matching empty column.
- Compare the macOS process footprint during actual wheel input. Resident size excludes some GPU allocations. In a 960 × 590 Retina window, stopping input released about 60 MiB of graphics allocations within two seconds while RSS barely moved.
- For comparisons, use warm icons and the same window geometry, enter the catalog after the home scene, allow four seconds for loading and dispatch vertical wheel events every 16 ms for seven seconds. Measure process CPU time divided by elapsed time over the moving interval. Test 10 and 100 projects separately. Keep the build and profiler out of the timed interval.

## Tried and ruled out

- On this Mac, software rendering reduced physical footprint but raised CPU time for repeated scrolling. OpenGL lost the shared wgpu preview. Coalescing wheel events in card hit areas had little effect and interfered with native gesture handling.
- Measuring only after a transition or relying on the launch-time RSS value hid the cost of active graphics buffers.
