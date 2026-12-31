# Omega Launcher project context

Omega Launcher is a native Minecraft launcher on `master`. [Development commands and project structure](README.md)

- `crates/omega-slint/ui/` describes the window and screens in Slint.
- The Slint event loop runs on the main thread. Rust bindings in `crates/omega-slint/src/` run background work on Tokio and return updates to the UI thread.
- `crates/omega-core/` owns Minecraft and Java installation, process control, SQLite persistence, account data, and instance operations.
- `public/backgrounds/` contains the built-in full-size wallpapers. Release archives include them next to the executable.
- Supabase provides Omega accounts and friends. The migration history lives in `supabase/migrations/`.

[Implementation and verification history](docs/plan-progress.md)
