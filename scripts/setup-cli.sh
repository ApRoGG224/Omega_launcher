#!/usr/bin/env bash
set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR="$HOME/.local/bin"
CLI_PATH="$BIN_DIR/omega"

mkdir -p "$BIN_DIR"

cat << EOF > "$CLI_PATH"
#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$PROJECT_ROOT"
BIN_PATH="\$PROJECT_DIR/target/debug/omega-slint"

cd "\$PROJECT_DIR"

if [ "\${1:-}" = "--release" ]; then
    shift
    BIN_PATH="\$PROJECT_DIR/target/release/omega-slint"
    if [ ! -x "\$BIN_PATH" ]; then
        cargo build --release -p omega-slint
    fi
elif [ "\${1:-}" = "--build" ]; then
    shift
    cargo build -p omega-slint
elif [ ! -x "\$BIN_PATH" ]; then
    cargo build -p omega-slint
fi

exec "\$BIN_PATH" "\$@"
EOF

chmod +x "$CLI_PATH"
echo "✅ Installed 'omega' command (launching Slint omega-slint) to $CLI_PATH"
