---
title: A registered Fabric dependency may be missing on disk
author: ApRoGG
date: 2026-12-14
branch: native-slint
id: l-95a683c7
scope: repo
status: active
src: agent
touches:
  - crates/omega-core/src/download.rs
  - crates/omega-slint/src/bridge_crash.rs
---

A Fabric API repair was blocked with an existing-installation error even though Fabric reported a missing dependency. The instance still had an installed_mods row after its JAR disappeared. The launcher also supports disabled JARs, so checking for only the enabled filename would reinstall a dependency the player had disabled.
In the code:
- apply_crash_dependency checks both filenames recorded in SQLite or in a previous repair receipt and checks actual Fabric manifests. A missing file permits a fresh install and a new receipt for the same dependency.
- recover_fabric_failure reads an old latest.log. Check currently enabled Fabric manifests before displaying an absence from that log, because the dependency can have been installed since the failed run.
