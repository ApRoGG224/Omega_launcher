import { DEFAULT_MENUS_CUSTOMIZATION as defaults } from "../types/menuCustomization";
import { readTheme } from "./themeFile";

export const themeKey = "omega_menus_customization_v1";
export const activePackageKey = "omega_active_theme_package_v1";

export function safeThemeMode() {
  return new URLSearchParams(window.location.search).get("safe") === "1";
}

export function themeRestartUrl(safe: boolean) {
  const url = new URL(window.location.href);
  if (safe) url.searchParams.set("safe", "1");
  else url.searchParams.delete("safe");
  return url.href;
}

export function loadLocalTheme() {
  if (safeThemeMode()) return defaults;
  try {
    const saved = localStorage.getItem(themeKey);
    if (!saved) return defaults;
    const raw = JSON.parse(saved);
    if (raw.topbar && raw.background && raw.catalog) {
      return readTheme(JSON.stringify({ schema: 1, zones: raw }));
    }
    const zones = {
      topbar: { ...defaults.topbar, ...raw.topbar },
      background: { ...defaults.background, ...raw.background },
      catalog: { ...defaults.catalog, ...raw.catalog },
    };
    return readTheme(JSON.stringify({ schema: 1, zones }));
  } catch {
    return defaults;
  }
}

export function resetLocalTheme() {
  localStorage.removeItem(themeKey);
  localStorage.removeItem(activePackageKey);
}
