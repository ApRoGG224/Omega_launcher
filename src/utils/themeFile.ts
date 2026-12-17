import {
  DEFAULT_MENUS_CUSTOMIZATION,
  type MenusCustomizationState,
  type ZoneCustomizationConfig,
} from "../types/menuCustomization";
import { findZenCoordsForColor } from "./colorUtils";

export const THEME_FILE_LIMIT = 16384;
export const ZONES = ["topbar", "background", "catalog"] as const;

function preset(
  topbar: string,
  background: string,
  catalog: string,
): MenusCustomizationState {
  const zone = (name: keyof MenusCustomizationState, color: string) => ({
    ...DEFAULT_MENUS_CUSTOMIZATION[name],
    color,
    ...findZenCoordsForColor(color),
    activeSwatchIndex: undefined,
  });
  return {
    topbar: zone("topbar", topbar),
    background: zone("background", background),
    catalog: zone("catalog", catalog),
  };
}

export const THEMES = {
  Omega: DEFAULT_MENUS_CUSTOMIZATION,
  Midnight: preset("#161d31", "#0d1020", "#242b46"),
  Cyber: preset("#13515a", "#11232d", "#482455"),
  Blue: preset("#234477", "#172c50", "#315a7c"),
  Green: preset("#235342", "#152f27", "#355538"),
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

function between(n: unknown, min: number, max: number) {
  return typeof n === "number" && n >= min && n <= max;
}

function isZone(value: unknown): value is ZoneCustomizationConfig {
  if (!isRecord(value)) return false;
  const {
    enabled,
    color,
    intensity,
    patternIntensity,
    mode,
    numDots,
    baseAngle,
    distance,
    harmonyType,
    activeSwatchIndex,
  } = value;
  return (
    Object.keys(value).every((key) =>
      Object.prototype.hasOwnProperty.call(
        DEFAULT_MENUS_CUSTOMIZATION.topbar,
        key,
      ),
    ) &&
    typeof enabled === "boolean" &&
    typeof color === "string" &&
    /^#[0-9a-f]{6}$/i.test(color) &&
    between(intensity, 0, 100) &&
    between(patternIntensity, 0, 100) &&
    (mode === "dynamic" || mode === "dark" || mode === "light") &&
    (numDots === undefined ||
      numDots === 1 ||
      numDots === 2 ||
      numDots === 3) &&
    (baseAngle === undefined || between(baseAngle, -360, 360)) &&
    (distance === undefined || between(distance, 0, 38)) &&
    (activeSwatchIndex === undefined ||
      (Number.isInteger(activeSwatchIndex) &&
        between(activeSwatchIndex, -1, 23))) &&
    (harmonyType === undefined ||
      (typeof harmonyType === "string" &&
        [
          "analogous",
          "triadic",
          "complementary",
          "splitComplementary",
          "singleAnalogous",
        ].includes(harmonyType)))
  );
}

export function readTheme(text: string): MenusCustomizationState {
  if (new TextEncoder().encode(text).length > THEME_FILE_LIMIT)
    throw new Error("Theme too large");
  const raw: unknown = JSON.parse(text);
  if (
    !isRecord(raw) ||
    raw.schema !== 1 ||
    Object.keys(raw).length !== 2 ||
    !isRecord(raw.zones)
  ) {
    throw new Error("Invalid theme");
  }
  const { topbar, background, catalog } = raw.zones;
  if (
    Object.keys(raw.zones).length !== ZONES.length ||
    !isZone(topbar) ||
    !isZone(background) ||
    !isZone(catalog)
  ) {
    throw new Error("Invalid theme settings");
  }
  return { topbar, background, catalog };
}

export function writeTheme(state: MenusCustomizationState) {
  const text = JSON.stringify({ schema: 1, zones: state }, null, 2);
  readTheme(text);
  return text;
}
