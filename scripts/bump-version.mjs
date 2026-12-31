#!/usr/bin/env node

import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const manifestPath = new URL('../crates/omega-slint/Cargo.toml', import.meta.url);
const manifest = readFileSync(manifestPath, 'utf8');
const versionLine = /^version = "(\d+)\.(\d+)\.(\d+)"$/m;
const version = manifest.match(versionLine);
if (!version) {
  throw new Error('Missing launcher package version');
}

const part = process.argv[2] ?? 'patch';
if (part === '--current') {
  console.log(version.slice(1).join('.'));
  process.exit(0);
}

const parts = ['major', 'minor', 'patch'];
const index = parts.indexOf(part);
if (index === -1) {
  throw new Error('Version increment must be major, minor or patch');
}
const next = version.slice(1).map((value, position) => {
  if (position < index) return Number(value);
  return position === index ? Number(value) + 1 : 0;
}).join('.');

writeFileSync(manifestPath, manifest.replace(versionLine, `version = "${next}"`));
const result = spawnSync('cargo', ['update', '--workspace'], { cwd: root, stdio: 'inherit' });
if (result.error || result.status !== 0) {
  writeFileSync(manifestPath, manifest);
  throw result.error ?? new Error('Cargo could not update Cargo.lock');
}
console.log(next);
