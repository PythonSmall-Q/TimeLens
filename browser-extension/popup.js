import { getLocale, t } from "./i18n.js";
import {
  discoverApiBaseUrl,
  clearApiBaseUrlCache,
  API_STORAGE_KEYS,
  DEFAULT_CACHE_SECONDS_VALUE,
} from "./api.js";

function log(...args) {
  console.log("[TimeLens Popup]", ...args);
}

function logError(...args) {
  console.error("[TimeLens Popup]", ...args);
}

const STORAGE_KEYS = {
  activeSession: "timelens.activeSession",
  recentSessions: "timelens.recentSessions",
  apiStatus: "timelens.apiStatus",
  pendingSessions: "timelens.pendingSessions",
  lastSyncError: "timelens.lastSyncError",
};

const statusBadge = document.querySelector("#status-badge");
const statusText = document.querySelector("#status-text");
const todayList = document.querySelector("#today-list");
const recentList = document.querySelector("#recent-list");
const activeTabPill = document.querySelector("#active-tab-pill");
const refreshButton = document.querySelector("#refresh-button");
const bridgeKeyInput = document.querySelector("#bridge-key-input");
const saveKeyButton = document.querySelector("#save-key-button");
const apiPortInput = document.querySelector("#api-port-input");
const cacheModeSelect = document.querySelector("#cache-mode-select");
const cacheDurationRow = document.querySelector("#cache-duration-row");
const cacheDurationInput = document.querySelector("#cache-duration-input");
const saveConnectionSettingsButton = document.querySelector("#save-connection-settings-button");
const locale = getLocale();

applyStaticTranslations();

if (bridgeKeyInput) {
  bridgeKeyInput.placeholder = t("bridgeKeyPlaceholder", {}, locale);
}

// Setup bridge key UI
if (saveKeyButton) {
  saveKeyButton.addEventListener("click", async () => {
    const key = bridgeKeyInput?.value.trim() || "";
    log("Saving bridge key, present:", Boolean(key));
    await chrome.storage.local.set({ "timelens.bridgeKey": key });
    if (key) {
      alert(t("bridgeKeySaved", {}, locale));
    } else {
      alert(t("bridgeKeyCleared", {}, locale));
    }
  });
}

// Load and save connection settings
async function loadConnectionSettings() {
  const {
    [API_STORAGE_KEYS.apiPort]: port,
    [API_STORAGE_KEYS.apiCacheMode]: cacheMode,
    [API_STORAGE_KEYS.apiCacheSeconds]: cacheSeconds,
  } = await chrome.storage.local.get([
    API_STORAGE_KEYS.apiPort,
    API_STORAGE_KEYS.apiCacheMode,
    API_STORAGE_KEYS.apiCacheSeconds,
  ]);
  log("Loaded connection settings:", { port, cacheMode, cacheSeconds });
  if (apiPortInput) {
    apiPortInput.value = port === 0 || port === "0" ? "0" : (port ? String(port) : "");
  }
  if (cacheModeSelect) {
    cacheModeSelect.value = cacheMode === "startup" ? "startup" : "duration";
  }
  if (cacheDurationInput) {
    cacheDurationInput.value = String(cacheSeconds ?? DEFAULT_CACHE_SECONDS_VALUE);
  }
  if (cacheDurationRow) {
    cacheDurationRow.style.display = cacheMode === "startup" ? "none" : "flex";
  }
}

if (cacheModeSelect) {
  cacheModeSelect.addEventListener("change", () => {
    log("Cache mode changed:", cacheModeSelect.value);
    if (cacheDurationRow) {
      cacheDurationRow.style.display = cacheModeSelect.value === "startup" ? "none" : "flex";
    }
  });
}

if (saveConnectionSettingsButton) {
  saveConnectionSettingsButton.addEventListener("click", async () => {
    const port = parseInt(apiPortInput?.value || "0", 10) || 0;
    const cacheMode = cacheModeSelect?.value === "startup" ? "startup" : "duration";
    const cacheSeconds = parseInt(cacheDurationInput?.value || String(DEFAULT_CACHE_SECONDS_VALUE), 10) || DEFAULT_CACHE_SECONDS_VALUE;
    log("Saving connection settings:", { port, cacheMode, cacheSeconds });
    await chrome.storage.local.set({
      [API_STORAGE_KEYS.apiPort]: port,
      [API_STORAGE_KEYS.apiCacheMode]: cacheMode,
      [API_STORAGE_KEYS.apiCacheSeconds]: cacheSeconds,
    });
    clearApiBaseUrlCache();
    alert(t("saveOrUpdate", {}, locale));
    await loadAll();
  });
}

void loadConnectionSettings();

// Load saved bridge key into input so users can modify it anytime.
async function loadBridgeKey() {
  const { "timelens.bridgeKey": savedKey } = await chrome.storage.local.get("timelens.bridgeKey");
  log("Loaded bridge key, present:", Boolean(savedKey));
  if (bridgeKeyInput) {
    bridgeKeyInput.value = savedKey || "";
  }
}

void loadBridgeKey();

refreshButton.addEventListener("click", () => {
  log("Refresh clicked");
  loadAll();
});

document.addEventListener("DOMContentLoaded", () => {
  log("Popup DOM loaded, locale:", locale);
  loadAll();
});

async function loadAll() {
  log("Loading popup data");
  await Promise.all([
    loadApiStatus(),
    loadTodayUsage(),
    loadSessions(),
  ]);
}

async function loadApiStatus() {
  const {
    [STORAGE_KEYS.apiStatus]: cachedStatus,
    [STORAGE_KEYS.pendingSessions]: pendingSessions = [],
    [STORAGE_KEYS.lastSyncError]: lastSyncError,
  } = await chrome.storage.local.get([
    STORAGE_KEYS.apiStatus,
    STORAGE_KEYS.pendingSessions,
    STORAGE_KEYS.lastSyncError,
  ]);
  log("loadApiStatus cached status ok:", cachedStatus?.ok, "pending:", pendingSessions.length);

  try {
    const baseUrl = await discoverApiBaseUrl();
    if (!baseUrl) throw new Error("desktop_unreachable");
    const response = await fetch(`${baseUrl}/api/status`);
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const data = await response.json();
    log("loadApiStatus success, version:", data?.version);
    renderStatus({ ok: true, data, checkedAt: Date.now(), pendingCount: pendingSessions.length, lastSyncError });
  } catch (error) {
    logError("loadApiStatus failed:", error);
    renderStatus({
      ...cachedStatus,
      ok: false,
      checkedAt: Date.now(),
      error: String(error),
      pendingCount: pendingSessions.length,
      lastSyncError,
    });
  }
}

async function loadTodayUsage() {
  try {
    const baseUrl = await discoverApiBaseUrl();
    if (!baseUrl) throw new Error("desktop_unreachable");
    const response = await fetch(`${baseUrl}/api/screen-time/today`);
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const rows = await response.json();
    log("loadTodayUsage rows:", rows.length);
    renderTodayUsage(Array.isArray(rows) ? rows.slice(0, 5) : []);
  } catch (error) {
    logError("loadTodayUsage failed:", error);
    renderTodayUsage([]);
  }
}

async function loadSessions() {
  const {
    [STORAGE_KEYS.activeSession]: activeSession,
    [STORAGE_KEYS.recentSessions]: recentSessions = [],
  } = await chrome.storage.local.get([
    STORAGE_KEYS.activeSession,
    STORAGE_KEYS.recentSessions,
  ]);
  log("loadSessions active:", activeSession?.url, "recent count:", recentSessions.length);

  renderActiveSession(activeSession);
  renderRecentSessions(recentSessions.slice(0, 6));
}

function renderStatus(status) {
  log("renderStatus:", status.ok, status.error);
  statusBadge.textContent = status.ok ? t("connected", {}, locale) : t("offline", {}, locale);
  statusBadge.className = `badge ${status.ok ? "ok" : "error"}`;

  if (status.ok) {
    if (status.data?.browser_extension_enabled === false) {
      statusText.textContent = `${t("extensionDisabled", {}, locale)} · pending: ${status.pendingCount ?? 0}`;
      return;
    }
    const version = status.data?.version ? `v${status.data.version}` : t("unknownVersion", {}, locale);
    const focus = status.data?.focus_active ? t("focusOn", {}, locale) : t("focusOff", {}, locale);
    const pending = status.pendingCount ?? 0;
    const err = status.lastSyncError?.error ? ` · last: ${status.lastSyncError.error}` : "";
    statusText.textContent = `${t("reachable", { version, focus }, locale)} · pending: ${pending}${err}`;
    return;
  }

  const pending = status.pendingCount ?? 0;
  statusText.textContent = `${t("unreachable", {}, locale)} · pending: ${pending}`;
}

function renderTodayUsage(rows) {
  log("renderTodayUsage rows:", rows.length);
  if (!rows.length) {
    todayList.replaceChildren(makeTextElement("li", "empty", t("noUsage", {}, locale)));
    return;
  }

  // The desktop API returns tuples: [app_name, exe_path, total_seconds]
  todayList.replaceChildren(...rows.map((row) => {
    const appName = Array.isArray(row) ? row[0] : (row.app_name ?? "");
    const exePath = Array.isArray(row) ? row[1] : (row.exe_path ?? "");
    const seconds = Array.isArray(row) ? (row[2] ?? 0) : (row.total_seconds ?? 0);
    const item = document.createElement("li");
    item.className = "metric-item";
    item.append(
      makeTextElement("span", "metric-name", appName || exePath || t("noData", {}, locale)),
      makeTextElement("span", "metric-value", formatDuration(seconds)),
    );
    return item;
  }));
}

function renderActiveSession(session) {
  const label = session ? (session.host || session.title || t("activeTab", {}, locale)) : t("noActiveTab", {}, locale);
  log("renderActiveSession:", label);
  activeTabPill.textContent = label;
}

function renderRecentSessions(sessions) {
  log("renderRecentSessions count:", sessions.length);
  if (!sessions.length) {
    recentList.replaceChildren(makeTextElement("li", "empty", t("noSessions", {}, locale)));
    return;
  }

  recentList.replaceChildren(...sessions.map((session) => {
    const title = session.title || session.host || session.url || t("untitledTab", {}, locale);
    const host = session.host || t("unknownSite", {}, locale);
    const flags = [
      session.incognito ? "incognito" : "",
      session.pinned ? "pinned" : "",
      session.audible ? "audio" : "",
    ].filter(Boolean).join(" · ");
    const duration = formatDuration(Math.round((session.durationMs || 0) / 1000));
    const endedAt = session.endedAt ? new Date(session.endedAt).toLocaleTimeString() : "active";
    const item = document.createElement("li");
    item.className = "session-item";
    item.append(
      makeTextElement("span", "session-title", title),
      makeTextElement("span", "session-host", host),
      makeTextElement("span", "session-meta", `${duration} · ${endedAt}${flags ? ` · ${flags}` : ""}`),
    );
    if (session.path) item.append(makeTextElement("span", "session-meta", session.path));
    return item;
  }));
}

function applyStaticTranslations() {
  document.documentElement.lang = locale;
  document.querySelectorAll("[data-i18n]").forEach((element) => {
    const key = element.getAttribute("data-i18n");
    if (!key) return;
    element.textContent = t(key, {}, locale);
  });
}

function formatDuration(totalSeconds) {
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m`;
  return `${Math.max(0, totalSeconds)}s`;
}

function makeTextElement(tag, className, value) {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = String(value);
  return element;
}
