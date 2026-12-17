import { useRef, useState } from "react";
import { useLanguage } from "../../../context/LanguageContext";
import type { MenusCustomizationState } from "../../../types/menuCustomization";
import { THEMES, ZONES } from "../../../utils/themeFile";
import {
  createPackage,
  installPackage,
  loadPackages,
  packTheme,
  savePackages,
  unpackTheme,
  type ThemePackage,
} from "../../../utils/themePackage";

const ACTIVE = "omega_active_theme_package_v1";

interface Props {
  current: MenusCustomizationState;
  onPreview: (name: string, theme: MenusCustomizationState) => void;
  onApply: (theme: MenusCustomizationState) => void;
}

export function ThemeWorkshop({ current, onPreview, onApply }: Props) {
  const { lang } = useLanguage();
  const l = (uk: string, ru: string, en: string) =>
    lang === "uk" ? uk : lang === "ru" ? ru : en;
  const [items, setItems] = useState(loadPackages);
  const [activeId, setActiveId] = useState(() => {
    try {
      return localStorage.getItem(ACTIVE);
    } catch {
      return null;
    }
  });
  function activate(item: ThemePackage | null) {
    try {
      if (item) localStorage.setItem(ACTIVE, item.id);
      else localStorage.removeItem(ACTIVE);
    } catch {
      setMessage(
        l("Помилка запису.", "Ошибка записи.", "Could not save changes."),
      );
      return;
    }
    setActiveId(item?.id ?? null);
    onApply(item?.zones ?? THEMES.Omega);
  }
  const [candidate, setCandidate] = useState<{
    source: string;
    item: ThemePackage;
  } | null>(null);
  const [message, setMessage] = useState("");
  const [query, setQuery] = useState("");
  const [editingId, setEditingId] = useState("");
  const editing = items.find((item) => item.id === editingId);
  const input = useRef<HTMLInputElement>(null);
  const request = useRef(0);
  const previous =
    candidate && items.find((entry) => entry.id === candidate.item.id);
  const filtered = items.filter((item) =>
    [item.name, item.author, item.description, item.id]
      .join(" ")
      .toLowerCase()
      .includes(query.trim().toLowerCase()),
  );
  const matches = (item: ThemePackage) =>
    item.id === activeId &&
    ZONES.every((zone) => {
      const saved = item.zones[zone];
      const actual = current[zone];
      return (
        Object.keys(THEMES.Omega[zone]) as Array<keyof typeof saved>
      ).every(
        (key) =>
          (saved[key] ?? THEMES.Omega[zone][key]) ===
          (actual[key] ?? THEMES.Omega[zone][key]),
      );
    });

  async function inspect(file: File) {
    const id = ++request.current;
    setCandidate(null);
    setMessage("");
    try {
      const item = await unpackTheme(file);
      if (id === request.current) setCandidate({ item, source: file.name });
    } catch {
      if (id === request.current)
        setMessage(
          l(
            "Пошкоджений або несумісний архів.",
            "Повреждённый или несовместимый архив.",
            "Damaged or incompatible archive.",
          ),
        );
    }
  }

  function persist(next: ThemePackage[]) {
    savePackages(next);
    setItems(next);
    setMessage("");
    setCandidate(null);
  }

  function install() {
    if (!candidate) return;
    try {
      persist(installPackage(items, candidate.item));
      setQuery("");
      if (previous && matches(previous)) onApply(candidate.item.zones);
    } catch {
      setMessage(
        l(
          "Перевірте автора, версію та місце в бібліотеці.",
          "Проверьте автора, версию и свободное место в библиотеке.",
          "Check author, version and library space.",
        ),
      );
    }
  }

  function remove(item: ThemePackage) {
    try {
      persist(items.filter((entry) => entry.id !== item.id));
      if (matches(item)) activate(null);
    } catch {
      setMessage(
        l("Помилка запису.", "Ошибка записи.", "Could not save changes."),
      );
    }
  }

  async function publish(form: HTMLFormElement) {
    try {
      const data = new FormData(form);
      const item = createPackage(
        {
          id: editing?.id ?? crypto.randomUUID(),
          version: editing ? editing.version + 1 : 1,
          name: String(data.get("name")).trim(),
          author: editing?.author ?? String(data.get("author")).trim(),
          description: String(data.get("description")).trim(),
        },
        current,
      );
      const blob = await packTheme(item);
      const link = document.createElement("a");
      link.href = URL.createObjectURL(blob);
      link.download = item.id + "-v" + item.version + ".omega.gz";
      link.click();
      window.setTimeout(() => URL.revokeObjectURL(link.href), 1000);
      setMessage("");
    } catch {
      setMessage(
        l(
          "Не вдалося створити архів.",
          "Не удалось создать архив.",
          "Could not create archive.",
        ),
      );
    }
  }

  return (
    <section className="theme-workshop">
      <strong>
        {l("Локальна майстерня", "Локальная мастерская", "Local workshop")}
      </strong>
      <div className="theme-choices">
        <input
          type="file"
          hidden
          ref={input}
          accept=".gz,application/gzip"
          onChange={(event) => {
            const file = event.target.files?.[0];
            event.target.value = "";
            if (file) void inspect(file);
          }}
        />
        <button
          type="button"
          className="set-b"
          onClick={() => input.current?.click()}
        >
          {l("Відкрити .omega.gz", "Открыть .omega.gz", "Open .omega.gz")}
        </button>
        <input
          className="set-input"
          type="search"
          aria-label={l("Пошук тем", "Поиск тем", "Search themes")}
          placeholder={l(
            "Назва або автор",
            "Название или автор",
            "Title or author",
          )}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </div>
      {candidate && (
        <div className="theme-package">
          <b>
            {candidate.item.name} · {candidate.item.author} · v
            {candidate.item.version}
          </b>
          <small>{candidate.item.description}</small>
          <small>
            {l("Локальний файл", "Локальный файл", "Local file")} ·{" "}
            {candidate.source} · {candidate.item.id}
          </small>
          <small>
            Omega {candidate.item.launcher} ·{" "}
            {l(
              "Дозвіл лише на кольори меню. Автор не перевірений.",
              "Разрешены только цвета меню. Автор не проверен.",
              "Menu colors only. Unverified author.",
            )}
          </small>
          {previous && (
            <small>
              {previous.name} · {previous.author} · v{previous.version} → v
              {candidate.item.version}
            </small>
          )}
          <div className="theme-choices">
            {ZONES.map((zone) => (
              <span
                key={zone}
                style={{ backgroundColor: candidate.item.zones[zone].color }}
                title={candidate.item.zones[zone].color}
              />
            ))}
            <button className="set-b" type="button" onClick={install}>
              {previous
                ? l("Оновити", "Обновить", "Update")
                : l("Встановити", "Установить", "Install")}
            </button>
            <button
              className="set-b"
              type="button"
              onClick={() => {
                setCandidate(null);
                setMessage("");
              }}
            >
              {l("Закрити", "Закрыть", "Close")}
            </button>
          </div>
        </div>
      )}
      <small role="status">
        {message ||
          (!filtered.length &&
            (query
              ? l("Нічого не знайдено", "Ничего не найдено", "No results")
              : l(
                  "Відкрийте архів для перевірки перед встановленням.",
                  "Откройте архив для проверки перед установкой.",
                  "Open an archive to review it before installing.",
                )))}
      </small>
      {filtered.map((item) => (
        <details className="theme-package" key={item.id}>
          <summary>
            {item.name} · {item.author} · v{item.version}
          </summary>
          <p>{item.description}</p>
          <div className="theme-choices">
            <button
              className="set-b"
              type="button"
              onClick={() => onPreview(item.name, item.zones)}
            >
              {l("Перегляд", "Просмотр", "Preview")}
            </button>
            <button
              className="set-b"
              type="button"
              onClick={() => activate(matches(item) ? null : item)}
            >
              {matches(item)
                ? l("Вимкнути", "Выключить", "Disable")
                : l("Увімкнути", "Включить", "Enable")}
            </button>
            <button
              className="set-b"
              type="button"
              onClick={() => remove(item)}
            >
              {l("Видалити", "Удалить", "Remove")}
            </button>
          </div>
        </details>
      ))}
      <details>
        <summary>
          {l(
            "Зберегти поточні кольори в архів",
            "Сохранить текущие цвета в архив",
            "Package current colors",
          )}
        </summary>
        <select
          className="set-input"
          aria-label={l("Версія", "Версия", "Version")}
          value={editing?.id ?? ""}
          onChange={(e) => setEditingId(e.target.value)}
        >
          <option value="">{l("Нова тема", "Новая тема", "New theme")}</option>
          {items.map((item) => (
            <option key={item.id} value={item.id}>
              {item.name} · v{item.version + 1}
            </option>
          ))}
        </select>
        <form
          key={editing?.id ?? ""}
          onSubmit={(e) => {
            e.preventDefault();
            void publish(e.currentTarget);
          }}
        >
          <label>
            {l("Назва", "Название", "Title")}
            <input
              className="set-input"
              name="name"
              required
              maxLength={60}
              defaultValue={editing?.name}
            />
          </label>
          <label>
            {l("Автор", "Автор", "Author")}
            <input
              className="set-input"
              name="author"
              required
              maxLength={60}
              readOnly={!!editing}
              defaultValue={editing?.author}
            />
          </label>
          <label>
            {l("Опис", "Описание", "Description")}
            <input
              className="set-input"
              name="description"
              maxLength={240}
              defaultValue={editing?.description}
            />
          </label>
          <button type="submit" className="set-b">
            {l("Зберегти .omega.gz", "Сохранить .omega.gz", "Save .omega.gz")}
          </button>
        </form>
      </details>
    </section>
  );
}
