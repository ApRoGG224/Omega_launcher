import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { LanguageProvider } from "../../../context/LanguageContext";
import { THEMES } from "../../../utils/themeFile";
import { ThemeLibrary } from "./ThemeLibrary";

it("previews and cancels a preset without changing the active theme", () => {
  localStorage.setItem("omega_launcher_lang", "ru");
  const apply = vi.fn();
  render(
    <LanguageProvider>
      <ThemeLibrary current={THEMES.Omega} onApply={apply} />
    </LanguageProvider>,
  );
  const click = (name: string) =>
    fireEvent.click(screen.getByRole("button", { name }));
  click("Midnight");
  expect(screen.getByText(/#161d31/)).toBeInTheDocument();
  click("Отмена");
  expect(apply).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: "Применить" })).toBeDisabled();
  click("Blue");
  click("Применить");
  expect(apply).toHaveBeenCalledExactlyOnceWith(THEMES.Blue);
  localStorage.removeItem("omega_launcher_lang");
});

it("asks before installing a local archive and tracks identical themes separately", async () => {
  const { createPackage, packTheme, loadPackages, savePackages } =
    await import("../../../utils/themePackage");
  const item = createPackage(
    {
      id: "night-preset",
      version: 1,
      author: "Tess",
      name: "Night",
      description: "Example",
    },
    THEMES.Midnight,
  );
  savePackages([{ ...item, id: "other-night", name: "Other" }]);
  localStorage.setItem("omega_launcher_lang", "ru");
  const apply = vi.fn();
  const view = (theme: typeof THEMES.Omega) => (
    <LanguageProvider>
      <ThemeLibrary current={theme} onApply={apply} />
    </LanguageProvider>
  );
  const { container, rerender } = render(view(THEMES.Omega));
  const blob = Object.assign(await packTheme(item), {
    name: "example.omega.gz",
  });
  const input = container.querySelector('input[accept*="gzip"]')!;
  fireEvent.change(input, { target: { files: [blob] } });
  const confirm = await screen.findByRole("button", { name: "Установить" });
  expect(loadPackages()).toHaveLength(1);
  fireEvent.click(confirm);
  expect(loadPackages()).toHaveLength(2);
  expect(apply).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText(/Night · Tess/));
  fireEvent.click(screen.getAllByText("Включить")[0]);
  expect(apply).toHaveBeenCalledWith(item.zones);
  rerender(view(item.zones));
  expect(screen.getAllByText("Выключить")).toHaveLength(1);
  fireEvent.click(screen.getAllByText("Удалить")[0]);
  expect(apply).toHaveBeenLastCalledWith(THEMES.Omega);
  expect(loadPackages().map((p) => p.id)).toEqual(["other-night"]);
  savePackages([]);
  localStorage.removeItem("omega_launcher_lang");
});
