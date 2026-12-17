import { it, expect } from "vitest";
import { THEMES } from "./themeFile";
import {
  createPackage,
  installPackage,
  loadPackages,
  packTheme,
  savePackages,
  unpackTheme,
  validatePackage,
} from "./themePackage";

const item = createPackage(
  {
    id: "omega.night",
    version: 1,
    author: "Test",
    name: "Night",
    description: "Темная тема",
  },
  THEMES.Midnight,
);

it("round trips a compressed data-only theme", async () => {
  const blob = await packTheme(item);
  expect(await unpackTheme(blob)).toEqual(item);
});

it("limits decompressed data and rejects corrupt files", async () => {
  const stream = new Response(" ".repeat(1024 * 64)).body!.pipeThrough(
    new CompressionStream("gzip"),
  );
  await expect(unpackTheme(await new Response(stream).blob())).rejects.toThrow(
    "Package too large",
  );
  await expect(
    unpackTheme(await new Response("no gzip").blob()),
  ).rejects.toThrow();
  await expect(unpackTheme(new Blob(["x".repeat(25 * 1024)]))).rejects.toThrow(
    "Archive too large",
  );
});

it("rejects unknown permissions, scripts, dependencies, versions and invalid colors", () => {
  for (const change of [
    { permissions: ["theme", "disk"] },
    { script: "x" },
    { dependencies: ["unverified"] },
    { launcher: "9.9.9" },
    { id: "../bad" },
    { author: "\u202eabc" },
    {
      zones: {
        ...item.zones,
        topbar: { ...item.zones.topbar, color: "url(test)" },
      },
    },
  ]) {
    expect(() => validatePackage({ ...item, ...change })).toThrow();
  }
});

it("allows only explicit newer replacements by the same named author", () => {
  const next = { ...item, version: 2 };
  expect(() => installPackage([item], item)).toThrow();
  expect(() => installPackage([next], item)).toThrow();
  expect(() =>
    installPackage([item], { ...next, author: "Someone else" }),
  ).toThrow();
  savePackages(installPackage([item], next));
  expect(loadPackages()).toEqual([next]);
  savePackages([]);
  expect(loadPackages()).toEqual([]);
});
