import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { useLanguage } from "../../context/LanguageContext";
import { ipc } from "../../services/ipc";
import type { InstanceData } from "../../types";

export function InstanceMaintenance({ instance }: { instance: InstanceData }) {
  const { lang } = useLanguage();
  const tr = (uk: string, ru: string, en: string) =>
    lang === "uk" ? uk : lang === "ru" ? ru : en;
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");

  async function perform(action: "export" | "update") {
    if (busy) return;
    setBusy(true);
    setStatus("");
    try {
      if (action === "export") {
        const exportPath = await open({
          directory: true,
          multiple: false,
          title: tr(
            "Експорт .omega із збереженнями та налаштуваннями",
            "Экспорт .omega с сохранениями и настройками",
            "Export .omega including saves and settings",
          ),
        });
        if (!exportPath) return;
        setStatus(
          tr("Створюємо архів…", "Создаём архив…", "Creating archive…"),
        );
        const path = await ipc.exportOmega({
          instanceId: instance.id,
          instanceName: instance.name,
          mcVersion: instance.mcVersion,
          loader: instance.loader,
          exportPath,
        });
        setStatus(
          tr("Архів збережено", "Архив сохранён", "Archive saved") +
            " · " +
            path,
        );
      } else {
        setStatus(
          tr(
            "Перевіряємо Modrinth…",
            "Проверяем Modrinth…",
            "Checking Modrinth…",
          ),
        );
        const count = await ipc.updateAllMods(instance.id);
        setStatus(
          tr("Оновлено модів", "Обновлено модов", "Mods updated") +
            " · " +
            count,
        );
      }
    } catch (error) {
      setStatus(tr("Помилка", "Ошибка", "Error") + " · " + String(error));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div onClick={(event) => event.stopPropagation()}>
      <div className="sb-cb" style={{ flexWrap: "wrap" }}>
        <button
          type="button"
          className="sb-btn"
          disabled={busy}
          onClick={() => void perform("export")}
        >
          {tr("Експорт", "Экспорт", "Export")} .omega
        </button>
        {instance.loader !== "Vanilla" && (
          <button
            type="button"
            className="sb-btn"
            disabled={busy}
            onClick={() => void perform("update")}
          >
            {tr("Оновити моди", "Обновить моды", "Update mods")}
          </button>
        )}
      </div>
      <div role="status" style={{ overflowWrap: "anywhere", fontSize: 13 }}>
        {status}
      </div>
    </div>
  );
}
