import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { useLanguage } from "../../context/LanguageContext";
import "./game-lobby.css";

export function invitationAddress(raw: string) {
  const match = /^(?:MC1-)?([a-z0-9.-]{1,200}):(\d{1,5})$/i.exec(raw.trim());
  if (!match) return "";
  const [, host, digits] = match;
  const port = Number(digits);
  const octets = host.split(".");
  const ipv4 =
    octets.length === 4 &&
    octets.every(
      (part) => /^(0|[1-9]\d{0,2})$/.test(part) && Number(part) < 256,
    ) &&
    !["0", "127"].includes(octets[0]) &&
    Number(octets[0]) < 224;
  const relay = /^([a-z0-9-]+\.)+ngrok\.io$/i.test(host);
  return (ipv4 || relay) && port >= 1024 && port <= 65535
    ? host + ":" + port
    : "";
}

type Props = { onJoin: (name: string, address: string) => void };

export function GameLobby({ onJoin }: Props) {
  const { lang } = useLanguage();
  const t = (uk: string, ru: string, en: string) =>
    lang === "uk" ? uk : lang === "ru" ? ru : en;
  const [mode, setMode] = useState("lan");
  const [port, setPort] = useState("");
  const [confirmed, setConfirmed] = useState(false);
  const [address, setAddress] = useState<string | null>(null);
  const [invite, setInvite] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const target = invitationAddress(invite);
  const code = "MC1-" + address;
  useEffect(() => {
    if (busy) return;
    let active = true;
    let timer: number;
    async function refresh() {
      try {
        const value = await invoke<string | null>("game_lobby");
        if (active) setAddress(value);
      } catch (e) {
        if (active) setError(String(e));
      } finally {
        if (active) timer = window.setTimeout(refresh, 10000);
      }
    }
    void refresh();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [busy]);
  async function changeLobby() {
    if (busy) return;
    setBusy(true);
    setCopied(false);
    setError("");
    try {
      if (address) {
        await invoke("close_game_lobby");
        setAddress(null);
      } else {
        setAddress(
          await invoke<string>("open_game_lobby", {
            mode,
            port: Number(port),
            confirmed,
          }),
        );
      }
      setConfirmed(false);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="game-lobby">
      <section className="card">
        <h2>{t("Мій світ", "Мой мир", "My world")}</h2>
        {address ? (
          <>
            <p>
              {t(
                "Передайте код другу. Він містить адресу сервера.",
                "Передайте код другу. В нём указан адрес сервера.",
                "Share the code with a friend. It includes the server address.",
              )}
            </p>
            <div className="lobby-row">
              <input
                readOnly
                aria-label={t("Код лобі", "Код лобби", "Lobby code")}
                value={code}
                onFocus={(e) => e.target.select()}
              />
              <button
                type="button"
                className="b"
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(code);
                    setCopied(true);
                  } catch {
                    setError(
                      t(
                        "Скопіюйте код вручну.",
                        "Скопируйте код вручную.",
                        "Copy the code manually.",
                      ),
                    );
                  }
                }}
              >
                {copied
                  ? t("Скопійовано", "Скопировано", "Copied")
                  : t("Копіювати", "Копировать", "Copy")}
              </button>
            </div>
          </>
        ) : (
          <>
            <p>
              {t(
                "Відкрийте світ для мережі в меню паузи Minecraft. Введіть порт із чату гри.",
                "В меню паузы Minecraft выберите «Открыть для сети». Введите порт из чата игры.",
                "Choose Open to LAN in Minecraft’s pause menu. Enter the port shown in chat.",
              )}
            </p>
            <div className="lobby-row">
              <label>
                {t("Доступ", "Доступ", "Access")}
                <select
                  value={mode}
                  disabled={busy}
                  onChange={(e) => {
                    setMode(e.target.value);
                    setConfirmed(false);
                    setError("");
                  }}
                >
                  <option value="lan">
                    {t("Локальна мережа", "Локальная сеть", "Local network")}
                  </option>
                  <option value="upnp">UPnP · MiniUPnP</option>
                  <option value="ngrok">ngrok · TCP</option>
                </select>
              </label>
              <label>
                {t("Порт гри", "Порт игры", "Game port")}
                <input
                  disabled={busy}
                  type="text"
                  value={port}
                  inputMode="numeric"
                  placeholder="25565"
                  maxLength={5}
                  onChange={(e) => {
                    setPort(e.target.value);
                    setConfirmed(false);
                  }}
                />
              </label>
            </div>
            {mode !== "lan" && (
              <label className="lobby-confirm">
                <input
                  type="checkbox"
                  disabled={busy}
                  checked={confirmed}
                  onChange={(e) => setConfirmed(e.target.checked)}
                />
                <span>
                  {mode === "ngrok"
                    ? t(
                        "Дозволяю передавати трафік гри через налаштований ngrok.",
                        "Разрешаю передавать трафик игры через настроенный ngrok.",
                        "Allow game traffic through my configured ngrok agent.",
                      )
                    : t(
                        "Дозволяю відкрити порт на роутері через upnpc.",
                        "Разрешаю открыть порт на роутере через upnpc.",
                        "Allow upnpc to open a port on my router.",
                      )}{" "}
                  {t(
                    "Світ буде доступний з інтернету до години. Код не є паролем.",
                    "Мир станет доступен из интернета на срок до часа. Код не служит паролем.",
                    "The world will be public for up to an hour. The code is not a password.",
                  )}
                </span>
              </label>
            )}
          </>
        )}
        <button
          className="b go"
          type="button"
          disabled={
            busy ||
            (!address &&
              (!/^\d{4,5}$/.test(port) ||
                Number(port) < 1024 ||
                Number(port) > 65535 ||
                (mode !== "lan" && !confirmed)))
          }
          onClick={changeLobby}
        >
          {busy
            ? t("Зачекайте…", "Подождите…", "Please wait…")
            : address
              ? t("Закрити лобі", "Закрыть лобби", "Close lobby")
              : t("Створити лобі", "Создать лобби", "Create lobby")}
        </button>
        {error && <p role="alert">{error}</p>}
        {address && (
          <p>
            {t(
              "Закриття лобі не вимикає LAN у самій грі.",
              "Закрытие лобби не отключает локальную сеть в самой игре.",
              "Closing the lobby leaves Minecraft LAN enabled.",
            )}
          </p>
        )}
      </section>
      <section className="card">
        <h2>{t("Світ друга", "Мир друга", "Friend’s world")}</h2>
        <div className="lobby-row">
          <input
            aria-label={t("Код друга", "Код друга", "Friend’s code")}
            placeholder="MC1-192.168.1.5:25565"
            value={invite}
            maxLength={220}
            onChange={(e) => setInvite(e.target.value)}
          />
          <button
            className="b"
            type="button"
            disabled={!target || busy}
            onClick={() => onJoin("Omega LAN", target)}
          >
            {t("Приєднатися", "Подключиться", "Join")}
          </button>
        </div>
        {invite && !target && (
          <p role="alert">
            {t(
              "Перевірте адресу та порт.",
              "Проверьте адрес и порт.",
              "Check the address and port.",
            )}
          </p>
        )}
      </section>
    </div>
  );
}
