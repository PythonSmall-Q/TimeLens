import { afterEach, expect, test, vi } from "vitest";

const api = vi.hoisted(() => ({ discover: vi.fn() }));
vi.mock("../../browser-extension/api.js", () => ({
  discoverApiBaseUrl: api.discover,
  clearApiBaseUrlCache: vi.fn(),
  API_STORAGE_KEYS: {
    apiPort: "timelens.apiPort",
    apiCacheMode: "timelens.apiCacheMode",
    apiCacheSeconds: "timelens.apiCacheSeconds",
  },
  DEFAULT_CACHE_SECONDS_VALUE: 60,
}));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.resetModules();
});

test("shows offline state and safely renders data after refresh", async () => {
  document.body.innerHTML = `
    <span id="status-badge"></span><span id="status-text"></span>
    <ul id="today-list"></ul><ul id="recent-list"></ul>
    <span id="active-tab-pill"></span><button id="refresh-button"></button>
  `;
  const unsafeText = "<img src=x onerror=alert(1)>";
  vi.stubGlobal("chrome", {
    i18n: { getUILanguage: () => "en" },
    storage: {
      local: {
        get: vi.fn(async () => ({
          "timelens.apiStatus": { ok: true, data: { version: "2.3.2" } },
          "timelens.recentSessions": [{ title: unsafeText, host: "example.com", path: unsafeText }],
        })),
      },
    },
  });
  vi.spyOn(console, "error").mockImplementation(() => {});
  api.discover.mockResolvedValue(null);

  await import("../../browser-extension/popup.js");
  document.dispatchEvent(new Event("DOMContentLoaded"));
  await vi.waitFor(() => {
    expect(document.querySelector("#status-badge").textContent).toBe("Offline");
    expect(document.querySelector("#today-list").textContent).toContain("No app usage");
  });

  api.discover.mockResolvedValue("http://127.0.0.1:49152");
  vi.stubGlobal("fetch", vi.fn(async (url) => ({
    ok: true,
    json: async () => url.endsWith("/api/status")
      ? { version: "2.3.2" }
      : [[unsafeText, "", 60]],
  })));
  document.querySelector("#refresh-button").click();
  await vi.waitFor(() => {
    expect(document.querySelector("#status-badge").textContent).toBe("Connected");
    expect(document.querySelector(".metric-name").textContent).toBe(unsafeText);
    expect(document.querySelector(".session-title").textContent).toBe(unsafeText);
    expect(document.querySelectorAll("#today-list img, #recent-list img")).toHaveLength(0);
  });
});
