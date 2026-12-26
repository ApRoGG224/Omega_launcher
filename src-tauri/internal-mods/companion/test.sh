#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
cache="${GRADLE_USER_HOME:-$HOME/.gradle}/caches"
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
cp="$PWD/../../assets/omega-companion.jar:$cache/fabric-loom/26.3/minecraft-merged.jar"
while read -r jar; do cp="$cp:$jar"; done < <(find "$cache/modules-2/files-2.1" -name '*.jar' ! -name '*-sources.jar' | sort -r)
javac -J-Xmx180m --release 25 -proc:none -cp "$cp" -d "$temp" Smoke.java
(cd "$temp" && java -Xmx200m -cp "$cp:$temp" com.omega.companion.Smoke)
