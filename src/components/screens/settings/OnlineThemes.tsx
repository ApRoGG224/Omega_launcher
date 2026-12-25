import { CloudColors, ThemeModeration } from "./ThemeCloudTools";
import { useState } from "react";
import { useLanguage } from "../../../context/LanguageContext";
import { useOmegaAuth } from "../../../hooks/useOmegaAuth";
import * as api from "../../../services/themeWorkshop";
import { ZONES } from "../../../utils/themeFile";
import { createPackage, type ThemePackage } from "../../../utils/themePackage";
import type { MenusCustomizationState } from "../../../types/menuCustomization";

interface Props {
  current: MenusCustomizationState;
  preview: (item: ThemePackage) => void;
  restore: (colors: MenusCustomizationState) => void;
}

export default function OnlineThemes({ current, preview, restore }: Props) {
  const { lang } = useLanguage();
  const t = (uk: string, ru: string, en: string) =>
    lang === "uk" ? uk : lang === "ru" ? ru : en;
  const auth = useOmegaAuth();
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");
  const [results, setResults] = useState<api.ThemeListing[]>();
  const [page, setPage] = useState(0);
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState("recent");
  const [selected, select] = useState<api.ThemeListing>();
  const [comments, setComments] = useState<api.ThemeComment[]>([]);
  const [register, setRegister] = useState(false);
  const [editing, edit] = useState<api.ThemeListing>();
  const done = t("Готово", "Готово", "Done");
  const submit = t("Надіслати", "Отправить", "Send");
  const cancel = t("Скасувати", "Отмена", "Cancel");
  const publish = t("Опублікувати", "Опубликовать", "Publish");
  const login = t("Увійти", "Войти", "Sign in");
  const username = t("Ім’я профілю", "Имя профиля", "Profile name");
  const item = selected?.package;

  async function run(task: () => Promise<void>) {
    if (busy) return;
    setStatus("");
    setBusy(true);
    try {
      await task();
    } catch (error) {
      const message = error instanceof Error ? error.message : "";
      setStatus(
        message === "Stale revision"
          ? t(
              "Спочатку завантажте свіжу копію.",
              "Сначала загрузите свежую копию.",
              "Load the latest copy first.",
            )
          : message === "Theme conflict"
            ? t(
                "Перевірте автора та версію.",
                "Проверьте автора и версию.",
                "Check the owner and version.",
              )
            : t(
                "Не вдалося виконати дію. Перевірте з’єднання та права доступу.",
                "Не удалось выполнить действие. Проверьте соединение и права доступа.",
                "Request failed. Check your connection and permissions.",
              ),
      );
    } finally {
      setBusy(false);
    }
  }
  async function load(n: number) {
    const rows = await api.browse(query, sort, n);
    setResults(rows);
    setPage(n);
    select(undefined);
    setComments([]);
  }
  function clearSession() {
    select(undefined);
    setResults(undefined);
    edit(undefined);
    setComments([]);
  }
  if (!auth.configured)
    return (
      <p>
        {t(
          "Сервіс не налаштовано.",
          "Сервис не настроен.",
          "Service is not configured.",
        )}
      </p>
    );
  return (
    <fieldset
      className="online-themes"
      disabled={busy || auth.loading}
      aria-busy={busy}
    >
      <legend>
        {t("Теми спільноти", "Темы сообщества", "Community themes")}
      </legend>
      {auth.profile ? (
        <div className="theme-choices">
          <strong>{auth.profile.username}</strong>
          <button
            type="button"
            className="set-b"
            onClick={() =>
              void run(async () => {
                await auth.logout();
                clearSession();
              })
            }
          >
            {t("Вийти", "Выйти", "Sign out")}
          </button>
        </div>
      ) : (
        <details>
          <summary>
            {t(
              "Акаунт Omega для публікацій",
              "Аккаунт Omega для публикаций",
              "Omega account for publishing",
            )}
          </summary>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              const form = e.currentTarget;
              const data = new FormData(form);
              void run(async () => {
                const email = String(data.get("email")).trim(),
                  password = String(data.get("password"));
                if (register)
                  await auth.register(
                    email,
                    String(data.get("name")).trim(),
                    password,
                  );
                else await auth.login(email, password);
                form.reset();
                clearSession();
              });
            }}
          >
            <label>
              Email
              <input
                type="email"
                className="set-input"
                name="email"
                autoComplete="email"
                required
              />
            </label>
            {register && (
              <label>
                {username}
                <input
                  className="set-input"
                  name="name"
                  maxLength={60}
                  required
                />
              </label>
            )}
            <label>
              {t("Пароль", "Пароль", "Password")}
              <input
                className="set-input"
                name="password"
                autoComplete={register ? "new-password" : "current-password"}
                type="password"
                required
              />
            </label>
            <div className="theme-choices">
              <button className="set-b">
                {register
                  ? t("Зареєструватися", "Зарегистрироваться", "Register")
                  : login}
              </button>
              <button
                type="button"
                className="set-b"
                onClick={() => setRegister(!register)}
              >
                {register
                  ? login
                  : t("Створити акаунт", "Создать аккаунт", "Create account")}
              </button>
            </div>
          </form>
        </details>
      )}
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void run(() => load(0));
        }}
      >
        <div className="theme-choices">
          <input
            className="set-input"
            type="search"
            value={query}
            maxLength={100}
            onChange={(e) => {
              setQuery(e.target.value);
              setResults(undefined);
            }}
            aria-label={t(
              "Назва, автор або тег",
              "Название, автор или тег",
              "Title, author or tag",
            )}
            placeholder={t(
              "Назва, автор або тег",
              "Название, автор или тег",
              "Title, author or tag",
            )}
          />
          <select
            className="set-input"
            aria-label={t("Порядок", "Порядок", "Order")}
            value={sort}
            onChange={(e) => {
              setSort(e.target.value);
              setResults(undefined);
            }}
          >
            <option value="recent">{t("Нові", "Новые", "Recent")}</option>
            <option value="popular">
              {t("Популярні", "Популярные", "Popular")}
            </option>
          </select>
          <button className="set-b">
            {t("Знайти теми", "Найти темы", "Find themes")}
          </button>
        </div>
      </form>
      {results?.length === 0 && (
        <small>
          {t("Нічого не знайдено", "Ничего не найдено", "No results")}
        </small>
      )}
      {!selected &&
        results?.map((row) => (
          <article className="theme-package" key={row.package.id}>
            <div className="theme-choices">
              {ZONES.map((zone) => (
                <span
                  key={zone}
                  style={{ backgroundColor: row.package.zones[zone].color }}
                />
              ))}
              <button
                type="button"
                className="set-b"
                onClick={() =>
                  void run(async () => {
                    select(row);
                    setComments([]);
                    setComments(await api.comments(row.package.id));
                  })
                }
              >
                {row.package.name} · v{row.package.version}
              </button>
            </div>
            <small>
              {row.package.author} ·{" "}
              {new Date(row.updated_at).toLocaleDateString(lang)} · ↓{" "}
              {row.installs} · ★ {row.rating ?? "—"}
            </small>
            <small>{row.tags.map((tag) => "#" + tag).join(" ")}</small>
          </article>
        ))}
      {!selected && results && (page > 0 || results.length === 12) && (
        <div className="theme-choices">
          <button
            type="button"
            className="set-b"
            disabled={page === 0}
            onClick={() => void run(() => load(page - 1))}
          >
            {t("Назад", "Назад", "Back")}
          </button>
          {page + 1}
          <button
            type="button"
            className="set-b"
            disabled={results.length < 12}
            onClick={() => void run(() => load(page + 1))}
          >
            {t("Далі", "Далее", "Next")}
          </button>
        </div>
      )}
      {selected && item && (
        <article className="theme-package">
          <strong>
            {item.name} · v{item.version} · {item.author}
          </strong>
          <small>{item.description}</small>
          <div className="theme-choices">
            <button
              type="button"
              className="set-b"
              onClick={() => preview(item)}
            >
              {t(
                "Переглянути перед установкою",
                "Просмотреть перед установкой",
                "Preview before installing",
              )}
            </button>
            <button
              type="button"
              className="set-b"
              onClick={() => select(undefined)}
            >
              {t("До списку", "К списку", "Back to list")}
            </button>
          </div>
          {comments.map((c) => (
            <p key={c.author}>
              <b>{c.author}</b> · {c.comment}
            </p>
          ))}
          {auth.profile && (
            <>
              {selected.mine ? (
                <div className="theme-choices">
                  <button
                    className="set-b"
                    type="button"
                    onClick={() => edit(selected)}
                  >
                    {t("Нова версія", "Новая версия", "New version")}
                  </button>
                  <button
                    className="set-b"
                    type="button"
                    onClick={() =>
                      void run(async () => {
                        await api.feedback(item, "withdraw");
                        edit(undefined);
                        await load(0);
                      })
                    }
                  >
                    {t("Зняти з публікації", "Снять с публикации", "Unpublish")}
                  </button>
                </div>
              ) : (
                <div className="theme-choices">
                  {t("Оцінити", "Оценить", "Rate")}
                  {[1, 2, 3, 4, 5].map((stars) => (
                    <button
                      key={stars}
                      className="set-b"
                      type="button"
                      onClick={() =>
                        void run(async () => {
                          await api.feedback(item, "rate", String(stars));
                          setStatus(done);
                          setResults(undefined);
                        })
                      }
                    >
                      {stars} ★
                    </button>
                  ))}
                </div>
              )}
              {(["comment", "report"] as const).map((action) => (
                <details key={action}>
                  <summary>
                    {action === "comment"
                      ? t("Мій коментар", "Мой комментарий", "My comment")
                      : t("Поскаржитися", "Пожаловаться", "Report")}
                  </summary>
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      const form = e.currentTarget;
                      const value = String(
                        new FormData(form).get("body"),
                      ).trim();
                      void run(async () => {
                        await api.feedback(item, action, value);
                        form.reset();
                        setStatus(done);
                        if (action === "comment")
                          setComments(await api.comments(item.id));
                      });
                    }}
                  >
                    <label>
                      {action === "report"
                        ? t("Причина", "Причина", "Reason")
                        : t(
                            "Порожній текст видаляє коментар",
                            "Пустой текст удаляет комментарий",
                            "Leave blank to delete your comment",
                          )}
                      <input
                        name="body"
                        className="set-input"
                        maxLength={500}
                        minLength={action === "report" ? 3 : 0}
                        required={action === "report"}
                      />
                    </label>
                    <button className="set-b">{submit}</button>
                  </form>
                </details>
              ))}
            </>
          )}
        </article>
      )}
      {auth.profile && (
        <>
          <details key={editing?.package.id ?? "new"} open={!!editing}>
            <summary>
              {publish} ·{" "}
              {t("Поточні кольори", "Текущие цвета", "Current colors")}
            </summary>
            <form
              onSubmit={(e) => {
                e.preventDefault();
                const data = new FormData(e.currentTarget);
                const author = auth.profile!.username;
                void run(async () => {
                  const pkg = createPackage(
                    {
                      author,
                      id: editing?.package.id ?? crypto.randomUUID(),
                      name: String(data.get("name")).trim(),
                      description: String(data.get("description")).trim(),
                      version: (editing?.package.version ?? 0) + 1,
                    },
                    current,
                  );
                  const tags = String(data.get("tags"))
                    .trim()
                    .split(/\s+/)
                    .filter(Boolean);
                  await api.publish(pkg, tags);
                  edit(undefined);
                  setStatus(done);
                  await load(0);
                });
              }}
            >
              <label>
                {t("Назва", "Название", "Name")}
                <input
                  name="name"
                  className="set-input"
                  required
                  maxLength={60}
                  defaultValue={editing?.package.name}
                />
              </label>
              <label>
                {t("Опис", "Описание", "Description")}
                <input
                  name="description"
                  className="set-input"
                  maxLength={240}
                  defaultValue={editing?.package.description}
                />
              </label>
              <label>
                {t(
                  "До 5 тегів через пробіл",
                  "До 5 тегов через пробел",
                  "Up to 5 space-separated tags",
                )}
                <input
                  name="tags"
                  className="set-input"
                  maxLength={124}
                  defaultValue={editing?.tags.join(" ")}
                />
              </label>
              <button className="set-b">
                {publish} · v{(editing?.package.version ?? 0) + 1}
              </button>
              {editing && (
                <button
                  className="set-b"
                  type="button"
                  onClick={() => edit(undefined)}
                >
                  {cancel}
                </button>
              )}
            </form>
          </details>
          <CloudColors
            key={auth.profile.id}
            run={run}
            t={t}
            current={current}
            restore={restore}
            setStatus={setStatus}
          />
          <ThemeModeration run={run} t={t} />
        </>
      )}
      <small role="status">
        {busy ? t("Зачекайте…", "Подождите…", "Please wait…") : status}
      </small>
    </fieldset>
  );
}
