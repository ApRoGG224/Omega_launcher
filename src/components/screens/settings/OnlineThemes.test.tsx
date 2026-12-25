import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { THEMES } from "../../../utils/themeFile";
import {
  createPackage,
  loadPackages,
  savePackages,
} from "../../../utils/themePackage";
import { ThemeLibrary } from "./ThemeLibrary";

const rpc = vi.hoisted(() => vi.fn());
vi.mock("../../../services/supabase", () => ({
  getSupabase: () => ({
    rpc: (...args: unknown[]) => ({ abortSignal: () => rpc(...args) }),
  }),
}));
vi.mock("../../../context/LanguageContext", () => ({
  useLanguage: () => ({ lang: "ru" }),
}));
vi.mock("../../../hooks/useOmegaAuth", () => ({
  useOmegaAuth: () => ({
    configured: true,
    loading: false,
    profile: { username: "Test" },
  }),
}));

const pkg = createPackage(
  {
    id: "night",
    version: 1,
    name: "Sky",
    author: "Tess",
    description: "Stars",
  },
  THEMES.Blue,
);
const click = async (name: string) =>
  fireEvent.click(
    await screen.findByRole("button", { name }, { timeout: 15000 }),
  );

afterEach(() => {
  savePackages([]);
  rpc.mockReset();
});

it("loads a community theme only on request and installs after confirmation", async () => {
  rpc
    .mockResolvedValueOnce({
      data: [
        {
          package: pkg,
          tags: ["sky"],
          rating: 5,
          installs: 12,
          updated_at: "2026-12-25",
        },
      ],
    })
    .mockResolvedValueOnce({ data: [] })
    .mockResolvedValueOnce({ data: null });
  const apply = vi.fn();
  render(<ThemeLibrary current={THEMES.Omega} onApply={apply} />);
  expect(rpc).not.toHaveBeenCalled();
  await click("Темы сообщества");
  await click("Найти темы");
  await click("Sky · v1");
  await click("Просмотреть перед установкой");
  expect(loadPackages()).toEqual([]);
  await click("Установить");
  expect(loadPackages()).toEqual([pkg]);
  expect(apply).not.toHaveBeenCalled();
  await waitFor(() =>
    expect(rpc).toHaveBeenCalledWith("omega_theme_action", {
      action: "install",
      release: 1,
      target: "night",
      body: "",
    }),
  );
}, 30000);

it("rejects unknown remote permissions and private colors with invalid settings", async () => {
  const { browse, syncColors } =
    await import("../../../services/themeWorkshop");
  rpc
    .mockResolvedValueOnce({
      data: [{ package: { ...pkg, permissions: ["scripts"] } }],
    })
    .mockResolvedValueOnce({
      data: [{ revision: 2, zones: { ...pkg.zones, extra: true } }],
    });
  await expect(browse("", "recent", 0)).rejects.toThrow();
  await expect(syncColors()).rejects.toThrow();
  expect(loadPackages()).toEqual([]);
});
