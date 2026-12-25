import { createPackage, THEMES, packTheme, unpackTheme } from "./dist/index.js";
import { writeFile } from "node:fs/promises";
import assert from "node:assert/strict";

const theme = createPackage(
  {
    id: "studio.forest",
    name: "Forest",
    author: "Studio",
    version: 1,
    description: "A cool green palette.",
  },
  THEMES.Green,
);
const file = await packTheme(theme);
assert.deepEqual(await unpackTheme(file), theme);
await writeFile(new URL("dist/forest.omega.gz", import.meta.url), new Uint8Array(await file.arrayBuffer()));
