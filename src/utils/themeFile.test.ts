import { describe, expect, it } from "vitest";
import { THEMES, readTheme, writeTheme, THEME_FILE_LIMIT } from "./themeFile";

describe("theme files", () => {
  it("round trips every preset without persisting other launcher settings", () => {
    for (const theme of Object.values(THEMES)) {
      expect(readTheme(writeTheme(theme))).toEqual(theme);
    }
  });
  it.each([
    { color: "url(file:///private)" },
    { intensity: -1 },
    { numDots: 23 },
    { command: "run" },
    { mode: "auto" },
    { distance: 99 },
  ])("rejects unsafe fields %o", (patch) => {
    const zones = {
      ...THEMES.Omega,
      topbar: { ...THEMES.Omega.topbar, ...patch },
    };
    expect(() => readTheme(JSON.stringify({ schema: 1, zones }))).toThrow();
  });
  it("rejects unsupported, incomplete or excessive files", () => {
    for (const text of [
      "null",
      "{",
      JSON.stringify({ schema: 2, zones: THEMES.Blue }),
      JSON.stringify({ schema: 1, zones: {} }),
      " ".repeat(THEME_FILE_LIMIT) + writeTheme(THEMES.Green),
    ]) {
      expect(() => readTheme(text)).toThrow();
    }
  });
});
