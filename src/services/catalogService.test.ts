import { expect, it, vi } from "vitest";
import { catalogProjectId, searchCatalog } from "./catalogService";
import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

it("routes CurseForge searches through Rust and keeps the provider in download IDs", async () => {
  vi.mocked(invoke).mockResolvedValue({ data: [{ id: 314, name: "Snow" }] });
  const [item] = await searchCatalog({
    source: "CurseForge", tab: "mods", loader: "Fabric",
    query: "snow & ice", sort: "p",
  });
  expect(invoke).toHaveBeenCalledWith("search_curseforge", {
    params: expect.objectContaining({
      gameId: "432", classId: "6", modLoaderType: "4", searchFilter: "snow & ice",
    }),
  });
  expect(catalogProjectId(item)).toBe("cf:314");
  expect(catalogProjectId({ id: "314", source: "Modrinth" })).toBe("314");
});
