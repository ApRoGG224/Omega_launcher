# Omega Launcher

Omega Launcher is a native Minecraft launcher built with Rust and Slint. It manages instances, Java runtimes, accounts, servers, and game logs. The catalog supports Modrinth and CurseForge.

## Project structure

- `crates/omega-slint/` contains the desktop app, Slint screens, and Rust bindings.
- `crates/omega-core/` contains game installation and launch, account and instance management, SQLite storage, and network integrations.
- `public/` contains the wallpapers and icon used by the native app.
- `supabase/migrations/` contains the numbered database migrations.

## Development

Install stable Rust and your platform's native build tools. On Ubuntu, install `libxkbcommon-dev`, `libfontconfig1-dev`, `libdbus-1-dev`, `libssl-dev`, and `libwayland-dev`. Linux file dialogs use `zenity` or `kdialog` when installed.

```bash
cargo run --locked -p omega-slint
cargo check --locked --workspace
cargo test --locked -p omega-core --lib
cargo test --locked -p omega-slint
```

`just build` runs the checks, tests, and debug build. The live executable is `target/debug/omega-slint` (`omega-slint.exe` on Windows).

## Releases

Run `bash scripts/build-native.sh` to create a release archive in `build/`. GitHub Actions builds archives for Linux, Windows, and macOS and attaches them to a draft release when a `v*` tag is pushed.

- On macOS, extract `Omega Launcher.app`, move it to Applications, then open it from Finder. The app is ad hoc signed. For Finder launches, put Supabase configuration in `.env` under `~/Library/Application Support/omega-launcher/` or the existing `com.soroqn.omega-launcher/` data directory.
- On Linux and Windows, extract the executable together with `backgrounds/`, then run `omega-slint` or `omega-slint.exe`.

Set `OMEGA_GEMINI_OAUTH_CLIENT_FILE` to the Google Desktop OAuth client JSON when packaging a Gemini-enabled build. The packaged configuration belongs to the Google Cloud project responsible for consent and quota. For local testing, place `gemini_oauth_client.json` in the launcher's Minecraft data directory.

## Omega accounts and database

Configure `VITE_SUPABASE_URL` and `VITE_SUPABASE_ANON_KEY` in `.env` for Supabase accounts and friends. The Node.js migration helper uses the same project URL and `SUPABASE_ACCESS_TOKEN`. Create new numbered SQL files with `just migration-new <name>` and apply them with `just migration`.
