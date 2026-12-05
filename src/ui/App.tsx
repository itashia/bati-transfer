import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { makeQrMatrix } from "../qr";
import { preferredLanguage, translate, type Language, type MessageKey } from "./i18n";

type ServerInfo = { url: string; local_ip: string; port: number; folder: string };
type ConnectedClient = { id: string; kind: string; browser: string; last_seen_ms: number };
type Transfer = {
  id: string; name: string; direction: "upload" | "download";
  status: "transferring" | "complete" | "failed"; completed_bytes: number;
  total_bytes: number | null; started_at_ms: number; error: string | null;
};
type SpeedSample = { bytes: number; at: number; speed: number };
type Theme = "light" | "dark";

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB", "PB"];
  let value = bytes;
  let unit = -1;
  do { value /= 1024; unit += 1; } while (value >= 1024 && unit < units.length - 1);
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`;
}

function formatDuration(seconds: number, language: Language): string {
  if (!Number.isFinite(seconds) || seconds < 0) return translate(language, "calculating");
  if (seconds < 60) return `${Math.ceil(seconds)} ${translate(language, "seconds")}`;
  const minutes = Math.ceil(seconds / 60);
  return minutes < 60
    ? `${minutes} ${translate(language, "minutes")}`
    : `${Math.floor(minutes / 60)} ${translate(language, "hours")} ${minutes % 60} ${translate(language, "minutes")}`;
}

function Icon({ name, size = 20 }: { name: string; size?: number }) {
  const paths: Record<string, React.ReactNode> = {
    folder: <path d="M3 7.5A1.5 1.5 0 0 1 4.5 6h5l2 2h8A1.5 1.5 0 0 1 21 9.5v8a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z" />,
    link: <><path d="M10 13.5a5 5 0 0 0 7.1 0l2-2a5 5 0 0 0-7.1-7.1l-1.1 1.1" /><path d="M14 10.5a5 5 0 0 0-7.1 0l-2 2a5 5 0 0 0 7.1 7.1l1.1-1.1" /></>,
    check: <path d="m5 12 4 4L19 6" />,
    arrowUp: <><path d="M12 16V4m0 0L7.5 8.5M12 4l4.5 4.5" /><path d="M5 14.5v3A2.5 2.5 0 0 0 7.5 20h9a2.5 2.5 0 0 0 2.5-2.5v-3" /></>,
    arrowDown: <><path d="M12 4v12m0 0 4.5-4.5M12 16l-4.5-4.5" /><path d="M5 17v2h14v-2" /></>,
    wifi: <><path d="M5 9.5a11 11 0 0 1 14 0" /><path d="M8 12.5a6.5 6.5 0 0 1 8 0" /><path d="M10.5 15.5a2.5 2.5 0 0 1 3 0" /><circle cx="12" cy="19" r=".8" fill="currentColor" stroke="none" /></>,
    copy: <><rect x="8" y="8" width="12" height="12" rx="2" /><path d="M16 8V5a1 1 0 0 0-1-1H5a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h3" /></>,
    stop: <><rect x="5" y="5" width="14" height="14" rx="3" /><path d="M9 9h6v6H9z" fill="currentColor" stroke="none" /></>,
    clock: <><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></>,
    smartphone: <><rect x="6" y="2.5" width="12" height="19" rx="2.5" /><path d="M10 18.5h4" /></>,
    monitor: <><rect x="3" y="4" width="18" height="13" rx="2" /><path d="M8 21h8m-4-4v4" /></>,
    shield: <><path d="M12 22s8-4 8-11V5l-8-3-8 3v6c0 7 8 11 8 11z" /><path d="m9 12 2 2 4-4" /></>,
    chevron: <path d="m7 10 5 5 5-5" />,
    sun: <><circle cx="12" cy="12" r="4" /><path d="M12 2v2m0 16v2M4.93 4.93l1.42 1.42m11.3 11.3 1.42 1.42M2 12h2m16 0h2M4.93 19.07l1.42-1.42m11.3-11.3 1.42-1.42" /></>,
    moon: <path d="M20.5 14.2A8.4 8.4 0 0 1 9.8 3.5 8.5 8.5 0 1 0 20.5 14.2Z" />,
  };
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[name] ?? paths.folder}</svg>;
}

const QrCode = memo(function QrCode({ value, label }: { value: string; label: string }) {
  const matrix = useMemo(() => makeQrMatrix(value), [value]);
  const cells = useMemo(() => matrix.flatMap((row, y) => row.map((dark, x) => dark ? <rect key={`${x}-${y}`} x={x} y={y} width="1" height="1" /> : null)), [matrix]);
  return <svg className="qr-svg" viewBox="-4 -4 45 45" shapeRendering="crispEdges" role="img" aria-label={label}><rect x="-4" y="-4" width="45" height="45" fill="white"/><g fill="#17211b">{cells}</g></svg>;
});

const TransferItem = memo(function TransferItem({ transfer, speed, language }: { transfer: Transfer; speed: number; language: Language }) {
  const total = transfer.total_bytes ?? 0;
  const progress = total > 0 ? Math.min(100, transfer.completed_bytes / total * 100) : transfer.status === "complete" ? 100 : 0;
  const eta = speed > 0 && total > transfer.completed_bytes ? formatDuration((total - transfer.completed_bytes) / speed, language) : translate(language, "calculating");
  const label = translate(language, transfer.status === "complete" ? "complete" : transfer.status === "failed" ? "interrupted" : "transferring");
  return <div className="transfer-row">
    <div className={`transfer-icon ${transfer.direction}`}><Icon name={transfer.direction === "upload" ? "arrowUp" : "arrowDown"} size={17} /></div>
    <div className="transfer-main">
      <div className="transfer-title-row"><strong title={transfer.name}>{transfer.name}</strong><span className={`status-pill ${transfer.status}`}>{label}</span></div>
      <div className="progress-track"><i className={transfer.status} style={{ width: `${progress}%` }} /></div>
      <div className="transfer-meta"><span>{formatBytes(transfer.completed_bytes)}{total ? ` / ${formatBytes(total)}` : ""}</span><span>{transfer.status === "complete" ? translate(language, "finished") : transfer.status === "failed" ? transfer.error ?? translate(language, "connectionLost") : `${formatBytes(speed)}/s · ${eta}`}</span></div>
    </div>
  </div>;
});

export function App() {
  const isAndroid = /Android/i.test(navigator.userAgent);
  const [language, setLanguage] = useState<Language>(() => {
    return preferredLanguage(localStorage.getItem("bati-language"));
  });
  const t = (key: MessageKey) => translate(language, key);
  const [folder, setFolder] = useState("");
  const [server, setServer] = useState<ServerInfo | null>(null);
  const [transfers, setTransfers] = useState<Transfer[]>([]);
  const [connectedClients, setConnectedClients] = useState<ConnectedClient[]>([]);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState<"folder" | "server" | null>(null);
  const [disconnectingClient, setDisconnectingClient] = useState<string | null>(null);
  const [theme, setTheme] = useState<Theme>(() => {
    const saved = localStorage.getItem("bati-theme");
    return saved === "dark" || saved === "light" ? saved : matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  });
  const samples = useRef(new Map<string, SpeedSample>());
  const [speeds, setSpeeds] = useState<Record<string, number>>({});

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem("bati-theme", theme);
  }, [theme]);

  useEffect(() => {
    document.documentElement.lang = language;
    document.documentElement.dir = language === "en" ? "ltr" : "rtl";
    document.title = `Bati · ${translate(language, "appCaption")}`;
    localStorage.setItem("bati-language", language);
  }, [language]);

  const refreshTransfers = useCallback(async () => {
    const records = await invoke<Transfer[]>("get_transfers").catch(() => null);
    if (!records) return;
    const now = performance.now();
    const nextSpeeds: Record<string, number> = {};
    for (const transfer of records) {
      const previous = samples.current.get(transfer.id);
      const speed = previous ? Math.max(0, (transfer.completed_bytes - previous.bytes) / Math.max(0.2, (now - previous.at) / 1000)) : 0;
      samples.current.set(transfer.id, { bytes: transfer.completed_bytes, at: now, speed });
      nextSpeeds[transfer.id] = transfer.status === "transferring" ? speed : 0;
    }
    const keep = new Set(records.map(item => item.id));
    for (const id of samples.current.keys()) if (!keep.has(id)) samples.current.delete(id);
    setSpeeds(nextSpeeds);
    setTransfers(records);
  }, []);

  const refreshConnectedClients = useCallback(async () => {
    const records = await invoke<ConnectedClient[]>("get_connected_clients").catch(() => null);
    if (records) setConnectedClients(records);
  }, []);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    let requestInFlight = false;
    let refreshQueued = false;
    const refresh = async () => {
      if (requestInFlight) { refreshQueued = true; return; }
      requestInFlight = true;
      try { await refreshTransfers(); } finally {
        requestInFlight = false;
        if (active && refreshQueued) { refreshQueued = false; void refresh(); }
      }
    };
    void (async () => {
      unlisten = await listen("transfers-updated", () => { void refresh(); });
      if (!active) { unlisten(); return; }
      const current = await invoke<ServerInfo | null>("get_server").catch(() => null);
      if (active && current) { setServer(current); setFolder(current.folder); }
      await refresh();
    })();
    return () => { active = false; unlisten?.(); };
  }, [refreshTransfers]);

  useEffect(() => {
    if (!server) {
      setConnectedClients([]);
      return;
    }
    void refreshConnectedClients();
    const interval = window.setInterval(() => { void refreshConnectedClients(); }, 2500);
    return () => window.clearInterval(interval);
  }, [server?.url, refreshConnectedClients]);

  async function pickFolder() {
    if (busy) return;
    setError(""); setBusy("folder");
    try {
      const chosen = await invoke<{ path: string } | null>("choose_folder");
      if (chosen) setFolder(chosen.path);
    } catch (reason) { setError(String(reason)); }
    finally { setBusy(null); }
  }

  async function toggleServer() {
    if (busy) return;
    setError(""); setBusy("server");
    try {
      if (server) { await invoke("stop_server"); setServer(null); }
      else if (!folder) setError(t("chooseFolderFirst"));
      else { const started = await invoke<ServerInfo>("start_server", { folder }); setServer(started); }
    } catch (reason) { setError(String(reason)); }
    finally { setBusy(null); }
  }

  async function disconnectClient(client: ConnectedClient) {
    if (disconnectingClient) return;
    setDisconnectingClient(client.id);
    setError("");
    try {
      await invoke("disconnect_client", { clientId: client.id });
      await refreshConnectedClients();
    } catch (reason) { setError(String(reason)); }
    finally { setDisconnectingClient(null); }
  }

  async function copyAddress() {
    if (!server) return;
    try {
      await navigator.clipboard.writeText(`${server.url}?lang=${language}`);
          setCopied(true); window.setTimeout(() => setCopied(false), 1800);
    } catch { setError(t("copyUnavailable")); }
  }

  const activeCount = transfers.filter(item => item.status === "transferring").length;
  const completedCount = transfers.filter(item => item.status === "complete").length;
  const totalTransferred = transfers.reduce((sum, item) => sum + item.completed_bytes, 0);
  const activeSpeed = transfers.reduce((sum, item) => sum + (speeds[item.id] ?? 0), 0);
  const knownTotal = transfers.reduce((sum, item) => sum + (item.total_bytes ?? 0), 0);
  const knownCompleted = transfers.reduce((sum, item) => sum + Math.min(item.completed_bytes, item.total_bytes ?? 0), 0);
  const overallEta = activeSpeed > 0 && knownTotal > knownCompleted ? formatDuration((knownTotal - knownCompleted) / activeSpeed, language) : t("calculating");
  const connectUrl = server ? `${server.url}?lang=${language}` : "";

  return <div className="app-shell">
    <header className="app-header">
      <div className="brand"><div className="brand-mark" aria-hidden="true"><svg viewBox="0 0 32 32" fill="none"><path d="M8 16c0-4.2 2.4-7 6.1-7 3.2 0 5.2 2.1 5.2 5.1 0 3.4-2.7 4.7-5.3 5.8-2.3 1-4.2 2-4.2 4.2 0 2 1.5 3.3 3.8 3.3 3.7 0 6.4-3.1 6.4-7.5 0-5.7-3.8-9.4-9.1-9.4-1.6 0-3 .3-4.1.9" stroke="currentColor" stroke-width="2.6" stroke-linecap="round"/><path d="M20.2 8.8c1.4-1.6 3.1-2.4 4.9-2.4 2.2 0 3.5 1.4 3.5 3.3 0 2.3-1.7 3.5-3.7 4.6-2 1.1-3.8 2.2-3.8 4.5 0 2.2 1.6 3.7 4 3.7 1.1 0 2.1-.3 3-.8" stroke="currentColor" stroke-width="2.6" stroke-linecap="round"/></svg></div><div><div className="brand-name">Bati</div><div className="brand-caption">LOCAL FILE TRANSFER</div></div></div>
      <div className="header-actions"><div className={`header-status ${server ? "online" : "offline"}`} role="status"><i />{server ? t("sharingOn") : t("sharingOff")}</div><label className="language-control"><span className="sr-only">{t("language")}</span><select className="language-select" value={language} onChange={event => setLanguage(event.target.value as Language)} aria-label={t("language")}><option value="fa">🇮🇷 فارسی</option><option value="ar">🇸🇦 العربية</option><option value="en">🇬🇧 English</option></select><Icon name="chevron" size={13}/></label><button className="theme-toggle" type="button" onClick={() => setTheme(theme === "light" ? "dark" : "light")} aria-label={t(theme === "light" ? "switchThemeDark" : "switchThemeLight")} title={t(theme === "light" ? "switchThemeDark" : "switchThemeLight")}><Icon name={theme === "light" ? "moon" : "sun"} size={17}/></button></div>
    </header>

    <main>
      <section className="welcome-row"><div><div className="eyebrow">{t("eyebrow")}</div><h1>{t("headline")}</h1><p>{t("intro")}</p></div><div className="welcome-note"><Icon name="shield" size={17}/><span>{t("directConnection")}<br/><strong>{t("neverLeavesNetwork")}</strong></span></div></section>

      <div className="main-grid">
        <section className="card folder-card">
          <div className="section-label"><span className="section-number">01</span><span>{t("sectionFolder")}</span></div>
          <div className="card-heading"><div><h2>{t("chooseWhatToShare")}</h2><p>{t("onlyFolderVisible")}</p></div></div>
          <button className="folder-picker" type="button" onClick={pickFolder} disabled={Boolean(server) || Boolean(busy)}><span className="folder-badge"><Icon name="folder" size={18}/></span><span className="folder-path">{folder || (isAndroid ? t("usePrivateStorage") : t("selectComputerFolder"))}</span><span className="change-label">{busy === "folder" ? t("opening") : folder ? (isAndroid ? t("privateStorage") : t("change")) : (isAndroid ? t("privateStorage") : t("browse"))}</span></button>
          <div className="folder-foot"><Icon name="shield" size={14}/><span>{isAndroid ? t("privateFiles") : t("selectedFiles")}</span></div>
          <button className={`server-button ${server ? "stop" : "start"} ${busy === "server" ? "is-loading" : ""}`} type="button" onClick={toggleServer} disabled={busy !== null || (!server && !folder)} aria-busy={busy === "server"}>
            {busy === "server" ? <><span className="button-spinner" aria-hidden="true"/>{server ? t("stopping") : t("starting")}</> : server ? <><Icon name="stop" size={17}/>{t("stopSharing")}</> : <><Icon name="wifi" size={18}/>{t("startSharing")}</>}
          </button>
          {error && <div className="error-box" role="alert"><span className="error-mark">!</span><span>{error}</span></div>}
          <div className="network-note"><Icon name="wifi" size={15}/><span>{t("sameWifi")}</span></div>
        </section>

        <section className={`card connect-card ${server ? "is-running" : ""}`}>
          <div className="section-label"><span className="section-number">02</span><span>{t("sectionConnect")}</span>{server && <span className="live-badge"><i/> LIVE</span>}</div>
          {server ? <div className="connect-content"><div className="qr-frame"><QrCode value={connectUrl} label={t("qrLabel")}/></div><div className="connect-details"><p className="connect-instruction">{t("scanPhone")}</p><div className="address-box"><div className="address-label">{t("privateLink")}</div><div className="address-line"><span className="address-value" title={connectUrl}>{connectUrl}</span><button type="button" className="copy-button" onClick={copyAddress}><Icon name={copied ? "check" : "copy"} size={15}/>{copied ? t("copied") : t("copy")}</button></div></div><div className="session-info"><span><Icon name="shield" size={14}/> {t("protectedSession")}</span><span><Icon name="clock" size={14}/> {t("stopsWithSharing")}</span></div></div></div> : <div className="connect-empty"><div className="empty-qr"><div className="empty-grid">{Array.from({ length: 49 }, (_, index) => <i key={index} className={[0,1,2,7,9,14,21,28,35,42,43,44,4,5,6,12,13,18,19,20,26,27,32,33,34,40,41,46,47,48].includes(index) ? "filled" : ""}/>)}</div></div><div className="empty-copy"><strong>{t("connectionAppears")}</strong><span>{t("chooseAndStart")}</span></div></div>}
          {server && <div className="connected-devices" aria-live="polite"><div className="devices-heading"><strong>{t("connectedDevices")}</strong><span className="device-count">{connectedClients.length}</span></div>{connectedClients.length ? <div className="device-list">{connectedClients.map(client => <div className="device-row" key={client.id}><div className="device-icon"><Icon name={["iphone", "ipad", "android_phone", "android_tablet"].includes(client.kind) ? "smartphone" : "monitor"} size={17}/></div><div className="device-copy"><strong>{t(client.kind as MessageKey)}</strong><span>{client.browser} · {t("connectedNow")}</span></div><button className="device-disconnect" type="button" onClick={() => void disconnectClient(client)} disabled={disconnectingClient !== null} aria-label={`${t("disconnectDevice")} ${t(client.kind as MessageKey)}`}>{disconnectingClient === client.id ? t("disconnectingDevice") : t("disconnectDevice")}</button></div>)}</div> : <p className="devices-empty">{t("waitingForDevices")}</p>}</div>}
        </section>
      </div>

      <section className="card transfers-card">
        <div className="transfers-head"><div><div className="section-label"><span className="section-number">03</span><span>{t("sectionActivity")}</span></div><h2>{t("recentTransfers")}</h2></div><div className="transfer-metrics"><div><strong>{activeCount}</strong><span>{t("inProgress")}</span></div><div><strong>{completedCount}</strong><span>{t("completed")}</span></div><div><strong>{formatBytes(totalTransferred)}</strong><span>{t("moved")}</span></div></div></div>
        {activeSpeed > 0 && <div className="aggregate-speed"><span className="speed-dot"/>{formatBytes(activeSpeed)}/s {t("totalSpeed")}</div>}
        {knownTotal > 0 && <div className="overall-progress"><div className="overall-label"><strong>{t("overallProgress")}</strong><span>{Math.floor(knownCompleted / knownTotal * 100)}%</span></div><div className="progress-track"><i style={{ width: `${Math.min(100, knownCompleted / knownTotal * 100)}%` }}/></div><div className="overall-meta"><span>{formatBytes(knownCompleted)} / {formatBytes(knownTotal)}</span><span>{activeSpeed > 0 ? `${formatBytes(activeSpeed)}/s · ${overallEta} ${t("left")}` : knownCompleted === knownTotal ? t("allComplete") : t("waiting")}</span></div></div>}
        {transfers.length ? <div className="transfer-list">{transfers.slice(-20).reverse().map(transfer => <TransferItem key={transfer.id} transfer={transfer} speed={speeds[transfer.id] ?? 0} language={language}/>)}</div> : <div className="transfer-empty"><div className="empty-symbol"><Icon name="arrowUp" size={18}/><Icon name="arrowDown" size={18}/></div><div><strong>{t("noTransfers")}</strong><span>{t("phoneActivity")}</span></div></div>}
      </section>
    </main>
    <footer><span>{t("footer")}</span><span className="dedication" dir="ltr">Dedicated to Bati, the most special person in my life. ♡</span></footer>
  </div>;
}
