# Omega Launcher agent context

Follow the repository rules in [AGENTS.md](../AGENTS.md). The launcher uses Slint for the interface and Rust for the desktop bindings and core logic. See [project context](../context.md) for the code layout.

Keep Slint changes small and preserve the existing component and asset structure. Run blocking I/O and expensive work away from the UI event loop. Keep the interface consistent with the existing matte Minecraft palette and keyboard interaction.

Review the relevant installed skills before changing the app. Use the build and restart steps in the repository rules. Explain changes to the user in clear Russian and keep source comments in English.
