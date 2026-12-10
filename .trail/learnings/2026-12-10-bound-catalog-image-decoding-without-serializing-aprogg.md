---
title: Bound catalog image decoding without serializing downloads
author: ApRoGG
date: 2026-12-10
branch: native-slint
id: l-34f09369
scope: repo
status: active
src: agent
touches:
  - crates/omega-slint/src/bridge_catalog.rs
---

## Decided
- In `crates/omega-slint/src/bridge_catalog.rs`, overlap catalog icon downloads with one named image worker. The bounded queue lets the worker handle decoding, resizing and backdrop generation without competing decoder threads. Jobs from replaced requests skip decoding before starting.
- Send the prepared pixel data back to Slint's UI thread. Preserve result order while network requests are pending so pagination and search ordering do not depend on download completion order.

## Tried and ruled out
- Serializing decoding alone did not reduce overall CPU in an Intel UHD Wayland comparison with warm icon files. Clearing the native scroll workload requires a separate change. Loaded-card scrolling used about 53% and 51% of one logical core before and after, and paging down used about 79% and 82%. The patched run reached slightly farther through the catalog, so these totals are a workload comparison rather than a per-page CPU estimate.
