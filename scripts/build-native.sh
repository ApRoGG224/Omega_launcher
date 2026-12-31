#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

binary=omega-slint
case "$(uname -s)" in
    Linux) platform=linux ;;
    Darwin) platform=macos ;;
    MINGW*|MSYS*|CYGWIN*) platform=windows; binary=omega-slint.exe ;;
    *) printf 'Unsupported build platform\n' >&2; exit 1 ;;
esac

cargo build --locked --release -p omega-slint

staging=$(mktemp -d)
trap 'rm -rf "$staging"' EXIT
executable="${CARGO_TARGET_DIR:-target}/release/$binary"
if [[ "$platform" == macos ]]; then
    bash scripts/bundle-macos.sh "$executable" "$staging/Omega Launcher.app"
else
    cp "$executable" "$staging/"
    cp -R public/backgrounds "$staging/"
    cp public/icons/128x128.png "$staging/icon.png"
    if [[ -n "${OMEGA_GEMINI_OAUTH_CLIENT_FILE:-}" ]]; then
        cp "$OMEGA_GEMINI_OAUTH_CLIENT_FILE" "$staging/gemini_oauth_client.json"
    fi
fi

mkdir -p build
archive="build/omega-slint-$platform-$(uname -m).tar.gz"
tar -czf "$archive" -C "$staging" .
printf '%s\n' "$archive"
