const STORAGE_KEYS = {
  apiPort: "timelens.apiPort",
  apiCacheMode: "timelens.apiCacheMode",
  apiCacheSeconds: "timelens.apiCacheSeconds",
};

const DEFAULT_API_PORT = 49152;
const API_PORT_FALLBACK_COUNT = 1000;
const DEFAULT_CACHE_SECONDS = 60;
const FALLBACK_CACHE_MS = 5_000;
const MANUAL_PORT_RETRY_MS = 60_000;
const MANUAL_PORT_FAILURE_THRESHOLD = 5;

let discoveredApiBaseCache = null;
let cacheGeneration = 0;
let manualPortFailureCount = 0;
let manualPortDisabledUntil = 0;

function log(...args) {
  console.log("[TimeLens API]", ...args);
}

function logWarn(...args) {
  console.warn("[TimeLens API]", ...args);
}

async function getConnectionSettings() {
  const {
    [STORAGE_KEYS.apiPort]: port,
    [STORAGE_KEYS.apiCacheMode]: cacheMode,
    [STORAGE_KEYS.apiCacheSeconds]: cacheSeconds,
  } = await chrome.storage.local.get([
    STORAGE_KEYS.apiPort,
    STORAGE_KEYS.apiCacheMode,
    STORAGE_KEYS.apiCacheSeconds,
  ]);

  const manualPort = parseInt(port, 10) || 0;
  const settings = {
    manualPort,
    cacheMode: cacheMode === "startup" ? "startup" : "duration",
    cacheSeconds: parseInt(cacheSeconds, 10) || DEFAULT_CACHE_SECONDS,
  };
  log("Loaded connection settings:", settings);
  return settings;
}

/**
 * Discover the actual local API port. The desktop backend may bind to a
 * fallback port when 49152 is unavailable (e.g. blocked by Windows / AV).
 * If the user has set a manual port, that port is tried first.
 *
 * If the manual port fails repeatedly, it is temporarily ignored and the
 * fallback range is scanned automatically. This handles the case where the
 * user entered a wrong port or the desktop moved to a different port.
 */
export async function discoverApiBaseUrl() {
  const now = Date.now();
  const generation = cacheGeneration;
  if (discoveredApiBaseCache && discoveredApiBaseCache.expiresAt > now) {
    log("Using cached API base URL:", discoveredApiBaseCache.value, "expires in", discoveredApiBaseCache.expiresAt - now, "ms");
    return discoveredApiBaseCache.value;
  }

  log("Discovering API base URL...");
  const { manualPort, cacheMode, cacheSeconds } = await getConnectionSettings();
  if (generation !== cacheGeneration) return discoverApiBaseUrl();
  const cacheMs = cacheMode === "startup" ? Number.MAX_SAFE_INTEGER : Math.max(0, cacheSeconds) * 1000;
  log("Cache mode:", cacheMode, "cacheMs:", cacheMs);

  const portsToTry = [];
  if (manualPortDisabledUntil > 0 && now >= manualPortDisabledUntil) {
    manualPortFailureCount = 0;
    manualPortDisabledUntil = 0;
  }
  const manualPortAllowed =
    manualPort > 0 &&
    manualPort <= 65535 &&
    now >= manualPortDisabledUntil &&
    manualPortFailureCount < MANUAL_PORT_FAILURE_THRESHOLD;

  log("Manual port:", manualPort, "allowed:", manualPortAllowed, "failureCount:", manualPortFailureCount, "disabledUntil:", manualPortDisabledUntil);

  if (manualPortAllowed) {
    portsToTry.push(manualPort);
  }
  for (let offset = 0; offset <= API_PORT_FALLBACK_COUNT; offset += 1) {
    const port = DEFAULT_API_PORT + offset;
    if (port === manualPort && !manualPortAllowed && manualPortDisabledUntil > now) continue;
    if (!portsToTry.includes(port)) {
      portsToTry.push(port);
    }
  }
  log("Will scan", portsToTry.length, "ports, first few:", portsToTry.slice(0, 5));

  for (const port of portsToTry) {
    const baseUrl = `http://127.0.0.1:${port}`;
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 800);
    try {
      const response = await fetch(`${baseUrl}/api/status`, {
        signal: controller.signal,
      });
      if (generation !== cacheGeneration) return discoverApiBaseUrl();
      if (response.ok) {
        const data = await response.json();
        if (generation !== cacheGeneration) return discoverApiBaseUrl();
        if (data && typeof data.version === "string") {
          log("API found on port", port, "version:", data.version);
          if (port === manualPort) {
            manualPortFailureCount = 0;
            manualPortDisabledUntil = 0;
          }
          const retryAt = manualPortFailureCount > 0 && port !== manualPort
            ? (manualPortDisabledUntil > now ? manualPortDisabledUntil : now + MANUAL_PORT_RETRY_MS)
            : Number.MAX_SAFE_INTEGER;
          const expiresAt = Math.min(now + cacheMs, retryAt);
          discoveredApiBaseCache = { value: baseUrl, expiresAt };
          log("Cached API base URL:", baseUrl, "until:", expiresAt);
          return baseUrl;
        }
        logWarn("Port", port, "responded but missing version field");
      }
    } catch (error) {
      // port not reachable — try next
      log("Port", port, "unreachable:", error?.name || error?.message || error);
    } finally {
      clearTimeout(timeout);
    }
    if (generation !== cacheGeneration) return discoverApiBaseUrl();
    if (port === manualPort && manualPortAllowed) {
      manualPortFailureCount += 1;
      logWarn("Manual port", manualPort, "failed; count:", manualPortFailureCount, "/", MANUAL_PORT_FAILURE_THRESHOLD);
      if (manualPortFailureCount >= MANUAL_PORT_FAILURE_THRESHOLD) {
        manualPortDisabledUntil = now + 5 * 60 * 1000;
        logWarn("Manual port temporarily disabled until", new Date(manualPortDisabledUntil).toISOString());
      }
    }
  }

  logWarn("No TimeLens API found after scanning", portsToTry.length, "ports");
  discoveredApiBaseCache = { value: "", expiresAt: now + FALLBACK_CACHE_MS };
  return null;
}

export function getApiBaseUrl() {
  const url = discoveredApiBaseCache?.value || `http://127.0.0.1:${DEFAULT_API_PORT}`;
  log("getApiBaseUrl returning:", url);
  return url;
}

export function clearApiBaseUrlCache() {
  log("Clearing API base URL cache");
  cacheGeneration += 1;
  discoveredApiBaseCache = null;
}

export function resetManualPortFailureTracking() {
  log("Resetting manual port failure tracking");
  manualPortFailureCount = 0;
  manualPortDisabledUntil = 0;
}

chrome.storage.onChanged.addListener((changes, area) => {
  if (area !== "local" || !Object.values(STORAGE_KEYS).some((key) => key in changes)) return;
  clearApiBaseUrlCache();
  resetManualPortFailureTracking();
});

export const API_STORAGE_KEYS = STORAGE_KEYS;
export const DEFAULT_CACHE_SECONDS_VALUE = DEFAULT_CACHE_SECONDS;
export const MANUAL_PORT_FAILURE_THRESHOLD_VALUE = MANUAL_PORT_FAILURE_THRESHOLD;
