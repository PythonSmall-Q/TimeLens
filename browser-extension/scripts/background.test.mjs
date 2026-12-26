import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";

const listeners = {};
const event = (name) => ({ addListener: (listener) => { listeners[name] = listener; } });
let state;
const activeTab = { id: 1, windowId: 1, url: "https://active.example/", title: "Active" };
globalThis.chrome = {
  i18n: { getUILanguage: () => "en" },
  storage: {
    local: {
      async get(requested) {
        return Object.fromEntries((Array.isArray(requested) ? requested : [requested])
          .map((key) => [key, structuredClone(state[key])]));
      },
      async set(values) { Object.assign(state, structuredClone(values)); },
      async remove(key) { delete state[key]; },
    },
    onChanged: event("storage"),
  },
  runtime: {
    onInstalled: event("installed"),
    onStartup: event("startup"),
    onSuspend: event("suspend"),
  },
  alarms: { onAlarm: event("alarm") },
  idle: { onStateChanged: event("idle") },
  windows: { WINDOW_ID_NONE: -1, onFocusChanged: event("focus"), onRemoved: event("windowRemoved") },
  tabs: {
    onActivated: event("activated"),
    onUpdated: event("updated"),
    onRemoved: event("removed"),
    query: async () => [activeTab],
  },
};

await import("../background.js");

beforeEach(() => {
  state = {
    "timelens.windowFocused": true,
    "timelens.userActive": true,
    "timelens.activeSession": { ...activeTab, tabId: activeTab.id, startedAt: Date.now() },
  };
});

test("background tab updates do not replace the active tracked tab", async () => {
  await listeners.updated(2, { status: "complete" }, {
    id: 2, windowId: 1, url: "https://background.example/", title: "Background",
  });
  assert.equal(state["timelens.activeSession"].url, activeTab.url);
  assert.equal(state["timelens.activeSession"].tabId, activeTab.id);
});

test("closing another window does not stop tracking the active tab", async () => {
  await listeners.windowRemoved(2);
  assert.equal(state["timelens.activeSession"].url, activeTab.url);
});

test("records the active session before stopping when tracking is no longer allowed", async () => {
  state["timelens.userActive"] = false;
  state["timelens.activeSession"].startedAt -= 3000;
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async (url) => ({
    ok: true,
    json: async () => url.endsWith("/api/status") ? { version: "2.3.2" } : {},
  });
  try {
    await listeners.windowRemoved(2);
    assert.equal(state["timelens.activeSession"], null);
    assert.equal(state["timelens.recentSessions"][0].url, activeTab.url);
  } finally {
    globalThis.fetch = originalFetch;
  }
});
