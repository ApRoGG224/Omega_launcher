#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
cache="${GRADLE_USER_HOME:-$HOME/.gradle}/caches"
client="$cache/fabric-loom/26.3/minecraft-merged.jar"
deps="$cache/modules-2/files-2.1"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/classes/assets/omega_companion/textures"
classpath="$client"
for dep in 'fastutil-*.jar' 'fabric-rendering-v1-27*.jar' 'fabric-loader-0.20*.jar' 'fabric-api-base-2.0.7*.jar' 'gson-2*.jar' 'joml-1*.jar' 'datafixerupper-*.jar' 'brigadier-*.jar' 'netty-buffer-*.jar' 'netty-common-*.jar'; do
  jar=$(find "$deps" -name "$dep" | sort | tail -1)
  classpath="$classpath:$jar"
done
javac -J-Xmx256m --release 25 -proc:none -cp "$classpath" -d "$tmp/classes" Companion.java
cp fabric.mod.json "$tmp/classes/"
java -Xmx64m -Djava.awt.headless=true Solid.java "$tmp/classes/assets/omega_companion/textures/solid.png"
jar --create --date=2026-01-01T00:00:00Z --file ../../assets/omega-companion.jar -C "$tmp/classes" .
