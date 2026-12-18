import { version as launcherVersion } from "../../package.json";
import type { MenusCustomizationState } from "../types/menuCustomization";
import { readTheme, writeTheme } from "./themeFile";

const LIMIT = 24 * 1024;
const KEY = "omega_theme_packages_v1_" + launcherVersion;
const CAPACITY = 50;
export interface ThemePackage {
  schema: 1;
  id: string;
  name: string;
  author: string;
  description: string;
  version: number;
  launcher: string;
  dependencies: [];
  permissions: ["theme"];
  zones: MenusCustomizationState;
}

function validText(value: unknown, min: number, max: number): value is string {
  return (
    typeof value === "string" &&
    value.trim().length >= min &&
    value.length <= max &&
    !/[\p{Cc}\p{Cf}]/u.test(value)
  );
}

export function validatePackage(input: unknown): ThemePackage {
  if (!input || typeof input !== "object" || Array.isArray(input))
    throw new Error("Invalid theme package");
  const p = input as Record<string, unknown>;
  if (
    Object.keys(p).length !== 10 ||
    p.schema !== 1 ||
    typeof p.id !== "string" ||
    !/^[a-z0-9][a-z0-9.-]{2,63}$/.test(p.id) ||
    !validText(p.name, 1, 60) ||
    !validText(p.author, 1, 60) ||
    !validText(p.description, 0, 240) ||
    typeof p.version !== "number" ||
    !Number.isSafeInteger(p.version) ||
    p.version < 1 ||
    p.launcher !== launcherVersion ||
    !Array.isArray(p.dependencies) ||
    p.dependencies.length !== 0 ||
    !Array.isArray(p.permissions) ||
    p.permissions.length !== 1 ||
    p.permissions[0] !== "theme"
  )
    throw new Error("Invalid or incompatible theme package");
  const zones = readTheme(JSON.stringify({ schema: 1, zones: p.zones }));
  return {
    schema: 1,
    id: p.id,
    name: p.name,
    author: p.author,
    description: p.description,
    version: p.version,
    launcher: launcherVersion,
    dependencies: [],
    permissions: ["theme"],
    zones,
  };
}

export function createPackage(
  metadata: Pick<
    ThemePackage,
    "name" | "author" | "description" | "id" | "version"
  >,
  current: MenusCustomizationState,
) {
  return validatePackage({
    ...metadata,
    schema: 1,
    launcher: launcherVersion,
    dependencies: [],
    permissions: ["theme"],
    zones: JSON.parse(writeTheme(current)).zones,
  });
}

export async function packTheme(item: ThemePackage) {
  const bytes = new TextEncoder().encode(JSON.stringify(validatePackage(item)));
  if (bytes.length > LIMIT) throw new Error("Package too large");
  const stream = new Response(bytes).body!.pipeThrough(
    new CompressionStream("gzip"),
  );
  const blob = await new Response(stream).blob();
  if (blob.size > LIMIT) throw new Error("Archive too large");
  return blob;
}

export async function unpackTheme(file: Blob) {
  if (file.size > LIMIT) throw new Error("Archive too large");
  const compressed =
    typeof file.stream === "function"
      ? file.stream()
      : new Response(
          await new Promise<ArrayBuffer>((resolve, reject) => {
            const input = new FileReader();
            input.onload = () => resolve(input.result as ArrayBuffer);
            input.onerror = () => reject(input.error);
            input.onabort = () => reject(new Error("Read aborted"));
            input.readAsArrayBuffer(file);
          }),
        ).body!;
  const reader = compressed
    .pipeThrough(new DecompressionStream("gzip"))
    .getReader();
  const bytes = new Uint8Array(LIMIT);
  let length = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value.byteLength > LIMIT - length)
        throw new Error("Package too large");
      bytes.set(value, length);
      length += value.byteLength;
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
  return validatePackage(
    JSON.parse(
      new TextDecoder("utf-8", { fatal: true }).decode(
        bytes.subarray(0, length),
      ),
    ),
  );
}

export function installPackage(items: ThemePackage[], input: ThemePackage) {
  const item = validatePackage(input);
  const previous = items.find((entry) => entry.id === item.id);
  if (
    previous &&
    (previous.author !== item.author || previous.version >= item.version)
  )
    throw new Error("Package conflict");
  if (!previous && items.length >= CAPACITY) throw new Error("Library full");
  return [item, ...items.filter((entry) => entry.id !== item.id)];
}

interface LocalLibrary {
  items: ThemePackage[];
  previous: ThemePackage[];
}

function validatedList(raw: unknown) {
  if (!Array.isArray(raw) || raw.length > CAPACITY)
    throw new Error("Invalid library");
  const items = raw.map(validatePackage);
  if (new Set(items.map((item) => item.id)).size !== items.length)
    throw new Error("Duplicate package");
  return items;
}

export function loadLibrary(): LocalLibrary {
  try {
    const value = localStorage.getItem(KEY);
    if (value && value.length <= (CAPACITY * 2 + 1) * LIMIT) {
      const parsed: unknown = JSON.parse(value);
      if (Array.isArray(parsed))
        return { items: validatedList(parsed), previous: [] };
      if (
        parsed &&
        typeof parsed === "object" &&
        "items" in parsed &&
        "previous" in parsed
      ) {
        const items = validatedList(parsed.items);
        const previous = validatedList(parsed.previous).filter((old) =>
          items.some(
            (item) =>
              item.id === old.id &&
              item.author === old.author &&
              item.version !== old.version,
          ),
        );
        return { items, previous };
      }
    }
  } catch {
    // An unreadable entry must not prevent opening the default theme.
  }
  return { items: [], previous: [] };
}

export function loadPackages() {
  return loadLibrary().items;
}

export function savePackages(
  next: ThemePackage[],
  library = loadLibrary(),
): LocalLibrary {
  const items = validatedList(next);
  const previous: ThemePackage[] = [];
  for (const item of items) {
    const sameAuthor = (p: ThemePackage) =>
      p.id === item.id && p.author === item.author;
    const current = library.items.find(sameAuthor);
    if (!current) continue;
    const backup =
      current.version !== item.version
        ? current
        : library.previous.find(sameAuthor);
    if (backup) previous.push(backup);
  }
  const updated = { items, previous };
  // A single storage write keeps the live version and its rollback copy in sync.
  localStorage.setItem(KEY, JSON.stringify(updated));
  return updated;
}
