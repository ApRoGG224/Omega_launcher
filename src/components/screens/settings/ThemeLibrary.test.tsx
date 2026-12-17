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
