---
title: Keep Slint image handles on the UI thread
author: ApRoGG
date: 2026-12-10
branch: native-slint
id: l-e058b67a
scope: repo
status: active
src: agent
touches:
  - crates/omega-slint/src/bridge_catalog.rs
---

## Decided
- The queue can share compact project thumbnails with the catalog because both Slint models live on the UI thread. The download task gets only the row index, project ID, and project type.

## Tried and ruled out
- Moving a snapshot of the queue into Tokio compiled while rows held strings only. Once a row contained a Slint image, the future stopped implementing Send. Keep the smaller data snapshot in bridge_catalog.rs when passing work across threads.
