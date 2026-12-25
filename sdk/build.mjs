import { build } from "vite";
import { fileURLToPath } from "node:url";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

const dir = fileURLToPath(new URL(".", import.meta.url));
const outDir = join(dir, "dist");
const { version } = JSON.parse(await readFile(join(dir, "../package.json"), "utf8"));
await build({
  configFile: false,
  publicDir: false,
  build: {
    target: "es2020",
    outDir,
    emptyOutDir: true,
    lib: {
      entry: join(dir, "index.ts"),
      formats: ["es"],
      fileName: () => "index.js",
    },
  },
});
await writeFile(join(outDir, "package.json"), JSON.stringify({
  name: "@omega-launcher/theme-sdk",
  version,
  type: "module",
  exports: "./index.js",
  engines: { node: ">=20" },
}, null, 2));
