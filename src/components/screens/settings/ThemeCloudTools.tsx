import { useState } from "react";
import * as api from "../../../services/themeWorkshop";
import type { MenusCustomizationState } from "../../../types/menuCustomization";

interface Props {
  run: (task: () => Promise<void>) => Promise<void>;
  t: (uk: string, ru: string, en: string) => string;
}

export function CloudColors({
  run,
  t,
  current,
  restore,
  setStatus,
}: Props & {
  current: MenusCustomizationState;
  restore: (colors: MenusCustomizationState) => void;
  setStatus: (message: string) => void;
}) {
  const [revision, setRevision] = useState<number>();
  const done = t("Готово", "Готово", "Done");
  return (
    <details>
      <summary>
        {t("Мої кольори в хмарі", "Мои цвета в облаке", "My cloud colors")}
      </summary>
      <div className="theme-choices">
        <button
          type="button"
          className="set-b"
          onClick={() =>
            void run(async () => {
              const copy = await api.syncColors();
              setRevision(copy?.revision ?? 0);
              if (copy) restore(copy.zones);
              else
                setStatus(
                  t("Копії ще немає", "Копии ещё нет", "No saved colors yet"),
                );
            })
          }
        >
          {t("Переглянути копію", "Посмотреть копию", "Preview copy")}
        </button>
        <button
          type="button"
          className="set-b"
          disabled={revision === undefined}
          onClick={() =>
            void run(async () => {
              const copy = await api.syncColors(current, revision);
              setRevision(copy?.revision);
              setStatus(done);
            })
          }
        >
          {t(
            "Зберегти поточні кольори",
            "Сохранить текущие цвета",
            "Save current colors",
          )}
        </button>
      </div>
    </details>
  );
}

export function ThemeModeration({ run, t }: Props) {
  const [reports, setReports] = useState<api.ThemeReport[]>();
  return (
    <details>
      <summary>{t("Модерація", "Модерация", "Moderation")}</summary>
      <button
        type="button"
        className="set-b"
        onClick={() => void run(async () => setReports(await api.moderate()))}
      >
        {t("Скарги", "Жалобы", "Reports")}
      </button>
      {reports?.length === 0 && (
        <small>{t("Скарг немає", "Жалоб нет", "No reports")}</small>
      )}
      {reports?.map((report, i) => (
        <article className="theme-package" key={i}>
          <b>
            {report.theme_id} · v{report.version_number}
          </b>
          {report.reason}
          <div className="theme-choices">
            <button
              type="button"
              className="set-b"
              onClick={() =>
                void run(async () =>
                  setReports(
                    await api.moderate(
                      report,
                      report.blocked ? "restore" : "block",
                    ),
                  ),
                )
              }
            >
              {report.blocked
                ? t("Відновити", "Восстановить", "Restore")
                : t("Приховати", "Скрыть", "Hide")}
            </button>
            <button
              type="button"
              className="set-b"
              onClick={() =>
                void run(async () =>
                  setReports(await api.moderate(report, "dismiss")),
                )
              }
            >
              {t(
                "Закрити скарги цієї версії",
                "Закрыть жалобы этой версии",
                "Dismiss reports for this version",
              )}
            </button>
          </div>
        </article>
      ))}
    </details>
  );
}
