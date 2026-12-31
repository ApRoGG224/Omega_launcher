#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 ]]; then
    printf 'Usage: %s <omega-slint executable> <new .app path>\n' "$0" >&2
    exit 1
fi

executable=$1
app=$2
if [[ ! -f "$executable" || ! -x "$executable" || "$app" != *.app ]]; then
    printf 'An executable file and a destination ending in .app are required.\n' >&2
    exit 1
fi

root=$(cd "$(dirname "$0")/.." && pwd)
version=$(sed -n 's/^version = "\([0-9][0-9.]*\)"$/\1/p' "$root/crates/omega-slint/Cargo.toml")
if [[ -z "$version" ]]; then
    printf 'Missing launcher package version.\n' >&2
    exit 1
fi

mkdir "$app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp "$executable" "$contents/MacOS/omega-slint"
cp -R "$root/public/backgrounds" "$contents/Resources/"
if [[ -n "${OMEGA_GEMINI_OAUTH_CLIENT_FILE:-}" ]]; then
    cp "$OMEGA_GEMINI_OAUTH_CLIENT_FILE" "$contents/Resources/gemini_oauth_client.json"
fi
# Keep the executable-relative resource lookup shared with the other platforms.
ln -s ../Resources/backgrounds "$contents/MacOS/backgrounds"
sips -s format icns "$root/public/icons/128x128.png" --out "$contents/Resources/OmegaLauncher.icns" >/dev/null

cat > "$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.soroqn.omega-launcher</string>
    <key>CFBundleName</key>
    <string>Omega Launcher</string>
    <key>CFBundleDisplayName</key>
    <string>Omega Launcher</string>
    <key>CFBundleExecutable</key>
    <string>omega-slint</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$version</string>
    <key>CFBundleVersion</key>
    <string>$version</string>
    <key>CFBundleIconFile</key>
    <string>OmegaLauncher.icns</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.games</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

codesign --force --sign - "$app"
