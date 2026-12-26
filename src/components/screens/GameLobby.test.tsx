import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { GameLobby, invitationAddress } from "./GameLobby";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../context/LanguageContext", () => ({
  useLanguage: () => ({ lang: "ru" }),
}));

it("checks host and port before handing the invitation to Minecraft", () => {
  for (const input of [
    "MC1-127.0.0.1:25565",
    "10.0.0.1:70000",
    "example.net:22",
    "256.1.1.1:3000",
  ]) {
    expect(invitationAddress(input)).toBe("");
  }
  expect(invitationAddress("MC1-0.tcp.eu.ngrok.io:43121")).toBe(
    "0.tcp.eu.ngrok.io:43121",
  );
  vi.mocked(invoke).mockResolvedValue(null);
  const join = vi.fn();
  render(<GameLobby onJoin={join} />);
  fireEvent.change(screen.getByLabelText("Код друга"), {
    target: { value: "MC1-192.168.1.9:25565" },
  });
  fireEvent.click(screen.getByText("Подключиться"));
  expect(join).toHaveBeenCalledWith("Omega LAN", "192.168.1.9:25565");
});

it("requires fresh consent when changing public ports and closes the active lobby", async () => {
  let addr: string | null = null;
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "open_game_lobby") addr = "192.0.2.1:44555";
    if (command === "close_game_lobby") addr = null;
    return addr;
  });
  render(<GameLobby onJoin={vi.fn()} />);
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "upnp" } });
  const port = screen.getByLabelText("Порт игры");
  fireEvent.change(port, { target: { value: "25565" } });
  const start = screen.getByText("Создать лобби");
  expect(start).toBeDisabled();
  fireEvent.click(screen.getByRole("checkbox"));
  expect(start).toBeEnabled();
  fireEvent.change(port, { target: { value: "25566" } });
  expect(start).toBeDisabled();
  fireEvent.click(screen.getByRole("checkbox"));
  fireEvent.click(start);
  expect(invoke).toHaveBeenCalledWith("open_game_lobby", {
    mode: "upnp",
    port: 25566,
    confirmed: true,
  });
  fireEvent.click(
    await screen.findByText("Закрыть лобби", {}, { timeout: 5000 }),
  );
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("close_game_lobby"));
});
