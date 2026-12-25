import { version } from "../../package.json";
import { getSupabase } from "./supabase";
import { validatePackage, type ThemePackage } from "../utils/themePackage";
import { readTheme, writeTheme } from "../utils/themeFile";
import type { MenusCustomizationState } from "../types/menuCustomization";

export interface ThemeListing {
  package: ThemePackage;
  tags: string[];
  installs: number;
  rating: number | null;
  updated_at: string;
  mine: boolean;
}
export interface ThemeComment {
  author: string;
  comment: string;
  posted_at: string;
}
export interface ThemeReport {
  theme_id: string;
  version_number: number;
  reason: string;
  blocked: boolean;
}
async function rpc<T>(name: string, args: Record<string, unknown>) {
  const { data, error } = await getSupabase()
    .rpc("omega_" + name, args)
    .abortSignal(AbortSignal.timeout(20000));
  if (error) throw new Error(error.message);
  return data as T;
}
export async function browse(query: string, ordering: string, page: number) {
  const rows = await rpc<ThemeListing[]>("browse_themes", {
    launcher: version,
    query,
    ordering,
    page,
  });
  return rows.map((row) => ({ ...row, package: validatePackage(row.package) }));
}
export function publish(item: ThemePackage, labels: string[]) {
  return rpc<void>("publish_theme", { item: validatePackage(item), labels });
}
export function feedback(
  item: ThemePackage,
  action: "install" | "comment" | "report" | "withdraw" | "rate",
  body = "",
) {
  return rpc<void>("theme_action", {
    target: item.id,
    release: item.version,
    action,
    body,
  });
}
export function comments(target: string) {
  return rpc<ThemeComment[]>("theme_comments", { target });
}
export function moderate(
  report?: ThemeReport,
  decision?: "block" | "restore" | "dismiss",
) {
  return rpc<ThemeReport[]>(
    "theme_moderate",
    report
      ? { target: report.theme_id, release: report.version_number, decision }
      : {},
  );
}
export async function syncColors(
  current?: MenusCustomizationState,
  expected?: number,
) {
  const rows = await rpc<{ zones: unknown; revision: number }[]>(
    "theme_sync",
    current ? { colors: JSON.parse(writeTheme(current)).zones, expected } : {},
  );
  if (!rows.length) return null;
  const { zones, revision } = rows[0];
  return { zones: readTheme(JSON.stringify({ schema: 1, zones })), revision };
}
