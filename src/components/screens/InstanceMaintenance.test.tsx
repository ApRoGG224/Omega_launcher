import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { InstanceMaintenance } from "./InstanceMaintenance";

const commands = vi.hoisted(() => ({
  open: vi.fn(),
  exportOmega: vi.fn(),
  updateAllMods: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: commands.open }));
vi.mock("../../services/ipc", () => ({ ipc: commands }));
vi.mock("../../context/LanguageContext", () => ({
  useLanguage: () => ({ lang: "ru" }),
}));

const instance = {
  id: "inst_23",
  name: "Лес",
  mcVersion: "1.20.1",
  loader: "Forge" as const,
  modCount: 3,
  playTimeMinutes: 0,
  isReady: true,
};

beforeEach(() => vi.resetAllMocks());

it("exports the selected instance only after choosing a directory", async () => {
  commands.open.mockResolvedValueOnce(null).mockResolvedValueOnce("/packs");
  commands.exportOmega.mockResolvedValue("/packs/Лес.omega");
  render(<InstanceMaintenance instance={instance} />);
  const button = screen.getByRole("button", { name: "Экспорт .omega" });
  fireEvent.click(button);
  await waitFor(() => expect(button).toBeEnabled());
  expect(commands.exportOmega).not.toHaveBeenCalled();
  fireEvent.click(button);
  await screen.findByText(/Лес.omega/);
  expect(commands.exportOmega).toHaveBeenCalledExactlyOnceWith({
    instanceId: instance.id,
    instanceName: instance.name,
    mcVersion: instance.mcVersion,
    loader: instance.loader,
    exportPath: "/packs",
  });
});

it("shows the real update count and reports errors on retry", async () => {
  commands.updateAllMods
    .mockResolvedValueOnce(2)
    .mockRejectedValueOnce("HTTP 429");
  render(<InstanceMaintenance instance={instance} />);
  const button = screen.getByRole("button", { name: "Обновить моды" });
  fireEvent.click(button);
  expect(button).toBeDisabled();
  await screen.findByText("Обновлено модов · 2");
  expect(commands.updateAllMods).toHaveBeenCalledExactlyOnceWith(instance.id);
  fireEvent.click(button);
  await screen.findByText(/HTTP 429/);
  expect(button).toBeEnabled();
});
