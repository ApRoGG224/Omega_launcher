import { useRef, useState } from "react";
import { useLanguage } from "../../../context/LanguageContext";
import type { MenusCustomizationState } from "../../../types/menuCustomization";
import {
  THEMES,
  THEME_FILE_LIMIT,
  ZONES,
  readTheme,
  writeTheme,
} from "../../../utils/themeFile";
import { ThemeWorkshop } from "./ThemeWorkshop";
import "./theme-library.css";

import {
  activePackageKey as ACTIVE,
  resetLocalTheme,
  safeThemeMode,
  themeRestartUrl,
} from "../../../utils/themeRecovery";

interface Props {
  current: MenusCustomizationState;
  onApply: (theme: MenusCustomizationState) => void;
}

export function ThemeLibrary({ current, onApply }: Props) {
  const { lang } = useLanguage();
  const label = (uk: string, ru: string, en: string) =>
    lang === "uk" ? uk : lang === "ru" ? ru : en;
  const [draft, setDraft] = useState<{
    name: string;
    theme: MenusCustomizationState;
    id?: string;
  } | null>(null);
  const [message, setMessage] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const request = useRef(0);

  const [activeId, setActiveId] = useState(() => {
    try {
      return safeThemeMode() ? null : localStorage.getItem(ACTIVE);
    } catch {
      return null;
    }
  });

  function apply(theme: MenusCustomizationState, id?: string) {
    try {
      if (id) localStorage.setItem(ACTIVE, id);
      else localStorage.removeItem(ACTIVE);
    } catch {
      setMessage(
        label("Помилка запису.", "Ошибка записи.", "Could not save changes."),
      );
      return;
    }
    request.current++;
    setActiveId(id ?? null);
    setDraft(null);
    setMessage(label("Тему застосовано", "Тема применена", "Theme applied"));
    onApply(theme);
  }

  function preview(name: string, theme: MenusCustomizationState, id?: string) {
    request.current++;
    setDraft({ name, theme, id });
    setMessage("");
  }

  async function importFile(file: File) {
    const id = ++request.current;
    setDraft(null);
    setMessage("");
    try {
      if (file.size > THEME_FILE_LIMIT) throw new Error("Theme too large");
      const theme = readTheme(await file.text());
      if (id === request.current) preview(file.name, theme);
    } catch {
      if (id === request.current)
        setMessage(
          label(
            "Виберіть тему Omega у форматі JSON до 16 КіБ.",
            "Выберите тему Omega в формате JSON до 16 КиБ.",
            "Choose an Omega JSON theme up to 16 KiB.",
          ),
        );
    }
  }

  function exportFile() {
    try {
      const link = document.createElement("a");
      const url = URL.createObjectURL(
        new Blob([writeTheme(current)], { type: "application/json" }),
      );
      link.href = url;
      link.download = "omega-theme.json";
      link.click();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch {
      setMessage(
        label(
          "Не вдалося зберегти тему.",
          "Не удалось сохранить тему.",
          "Could not save theme.",
        ),
      );
    }
  }

  if (safeThemeMode()) {
    return (
      <section className="theme-library">
        <strong>
          {label("Безпечний режим", "Безопасный режим", "Safe mode")}
        </strong>
        <p>
          {label(
            "Тему тимчасово вимкнено. Скидання збереже встановлені пакети.",
            "Тема временно отключена. При сбросе установленные пакеты сохранятся.",
            "Your theme is temporarily disabled. Resetting keeps installed packages.",
          )}
        </p>
        <div className="theme-choices">
          <button
            className="set-b"
            type="button"
            onClick={() => {
              try {
                resetLocalTheme();
                window.location.replace(themeRestartUrl(false));
              } catch {
                setMessage(
                  label("Помилка скидання", "Сброс не удался", "Reset failed"),
                );
              }
            }}
          >
            {label(
              "Скинути тему й перезапустити",
              "Сбросить тему и перезапустить",
              "Reset theme and restart",
            )}
          </button>
          <button
            className="set-b"
            type="button"
            onClick={() => window.location.replace(themeRestartUrl(false))}
          >
            {label(
              "Запустити зі своєю темою",
              "Запустить со своей темой",
              "Restart with my theme",
            )}
          </button>
        </div>
        <div role="status">{message}</div>
      </section>
    );
  }

  const theme = draft?.theme ?? current;
  const zoneNames = [
    label("Верхня панель", "Верхняя панель", "Top bar"),
    label("Фон", "Фон", "Background"),
    label("Каталог", "Каталог", "Catalog"),
  ];
  return (
    <section className="theme-library">
      <div className="theme-choices">
        {Object.entries(THEMES).map(([name, value]) => (
          <button
            key={name}
            type="button"
            className="set-b"
            aria-pressed={draft?.theme === value}
            onClick={() => preview(name, value)}
          >
            {name}
          </button>
        ))}
      </div>
      <strong>
        {draft?.name ?? label("Поточна тема", "Текущая тема", "Current theme")}
      </strong>
      <div className="theme-samples">
        {ZONES.map((zone, index) => (
          <div key={zone}>
            <span style={{ backgroundColor: theme[zone].color }} />
            <b>{zoneNames[index]}</b>
            <small>
              {theme[zone].color} · {theme[zone].intensity}%
            </small>
          </div>
        ))}
      </div>
      <div className="theme-choices">
        <button
          className="set-b"
          type="button"
          disabled={!draft}
          onClick={() => {
            if (!draft) return;
            apply(draft.theme, draft.id);
          }}
        >
          {label("Застосувати", "Применить", "Apply")}
        </button>
        {draft && (
          <button
            type="button"
            className="set-b"
            onClick={() => setDraft(null)}
          >
            {label("Скасувати", "Отмена", "Cancel")}
          </button>
        )}
        <input
          hidden
          ref={input}
          type="file"
          accept=".json,application/json"
          onChange={(event) => {
            const file = event.target.files?.[0];
            event.target.value = "";
            if (file) void importFile(file);
          }}
        />
        <button
          type="button"
          className="set-b"
          onClick={() => input.current?.click()}
        >
          {label("Імпорт JSON", "Импорт JSON", "Import JSON")}
        </button>
        <button type="button" className="set-b" onClick={exportFile}>
          {label(
            "Експорт поточної теми",
            "Экспорт текущей темы",
            "Export current theme",
          )}
        </button>
      </div>
      <small role="status">{message}</small>
      <ThemeWorkshop
        current={current}
        onPreview={preview}
        activeId={activeId}
        onApply={apply}
        onChangePackage={(id) => {
          if (draft?.id === id) setDraft(null);
        }}
      />
    </section>
  );
}
