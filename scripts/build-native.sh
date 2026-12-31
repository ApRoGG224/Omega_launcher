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
cp "${CARGO_TARGET_DIR:-target}/release/$binary" "$staging/"
cp -R public/backgrounds "$staging/"
cp public/icons/128x128.png "$staging/icon.png"

mkdir -p build
archive="build/omega-slint-$platform-$(uname -m).tar.gz"
tar -czf "$archive" -C "$staging" .
printf '%s\n' "$archive"
