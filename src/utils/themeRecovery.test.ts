import { afterEach, expect, it } from "vitest";
import { THEMES } from "./themeFile";
import {
  activePackageKey,
  loadLocalTheme,
  resetLocalTheme,
  themeKey,
  themeRestartUrl,
} from "./themeRecovery";

afterEach(() => {
  history.replaceState(null, "", "/");
  localStorage.clear();
});

it("bypasses a theme for one safe session and preserves the route", () => {
  history.replaceState(null, "", "/?instance=123#settings");
  localStorage.setItem(themeKey, JSON.stringify(THEMES.Cyber));
  expect(loadLocalTheme()).toEqual(THEMES.Cyber);
  history.replaceState(null, "", themeRestartUrl(true));
  expect(loadLocalTheme()).toEqual(THEMES.Omega);
  history.replaceState(null, "", themeRestartUrl(false));
  expect(location.search + location.hash).toBe("?instance=123#settings");
  expect(loadLocalTheme()).toEqual(THEMES.Cyber);
});

it("falls back for invalid settings and resets only the active theme", () => {
  localStorage.setItem(themeKey, '{"catalog":{"color":null}}');
  localStorage.setItem(activePackageKey, "night");
  localStorage.setItem("library", "keep");
  expect(loadLocalTheme()).toEqual(THEMES.Omega);
  expect(localStorage.getItem(themeKey)).toBeTruthy();
  resetLocalTheme();
  expect(localStorage.getItem(themeKey)).toBeNull();
  expect(localStorage.getItem(activePackageKey)).toBeNull();
  expect(localStorage.getItem("library")).toBe("keep");
});
