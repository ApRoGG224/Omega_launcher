# Repository Guidelines

## Project Structure & Module Organization

- `crates/omega-slint/ui/` contains the native Slint interface. Its Rust bindings are in `crates/omega-slint/src/`.
- `crates/omega-core/` contains the game, persistence, account, and network logic shared by the launcher screens.
- Native assets are in `crates/omega-slint/assets/` and `public/`.

## Build, Test, and Development Commands

- `cargo run --locked -p omega-slint` — run the native launcher.
- `cargo check --locked --workspace` — check the Rust and Slint workspace.
- `just build` — check, test, and build the native launcher.
- `just package` — build the native release archive.
- `just migration` / `just migration-new <name>` / `just migration-status` / `just migration-import` — Supabase DB migrations.

## Database Migrations

- DB schema is managed via numbered SQL files in `supabase/migrations/` (applied in order by `scripts/migrations.mjs`).
- NEVER edit an already-applied migration. Add a new `NNNN_description.sql` file via `just migration-new <name>` instead.
- If a DB change was ever applied manually outside migrations, use `just migration-import` to mark current files as applied before relying on `just migration`.

## Coding Style & Naming Conventions

- Keep Slint components focused and use explicit property and callback names.
- Keep Rust code idiomatic and small. Separate pure logic from the desktop UI bindings where possible.

## Testing Guidelines

- Before opening a PR, run `just build` or the equivalent Cargo checks, tests, and build.
- Keep tests near the code they cover.

## Commit & Pull Request Guidelines

- Recent commits use short conventional prefixes like `feat:` and `fix:` with a clear scope when useful.
- Keep commits focused on one change.
- PRs should include a concise summary, validation steps, and screenshots or screen recordings for UI changes.
- Mention any platform-specific impact, especially for Windows, Linux, or macOS packaging behavior.
- **IMPORTANT: The user has requested that every change made during a working session must be committed and pushed to `origin/master` (github.com/ApRoGG224/Omega_launcher).** Validate the changes with Cargo, then run `git add -A`, commit with a conventional message, and `git push origin HEAD` from `master`. Do not wait to be asked.

## Agent-Specific Instructions

- Check for an existing `AGENTS.md` before creating or editing it.
- Avoid overwriting user changes in unrelated files.
- Prefer small, repo-local edits that preserve the current architecture.
- **Mandatory Skill Activation**: Before writing or reviewing frontend code, UI layouts, Slint templates, or optimizations, the agent MUST inspect and actively apply the installed skills in `.agents/skills/` (`slint-native`, `ui-ux-pro-max`, `react-best-practices`, `senior-frontend`, `ui-styling`, `design-system`, `unslop`, `trail`, `graft`, `ub-mode`, `prettier-validation`).
- **Mentorship Mode**: The user is learning to code. Explain how and why solutions work in clear Russian with helpful analogies, while keeping all source code comments strictly in English.
- **Live Launcher Auto-Restart**: Whenever working on the native launcher, rebuild and restart the live running process (`cargo build -p omega-slint`, terminate the old instance, run `./target/debug/omega-slint` in the background) so the user can verify it in the live window.

