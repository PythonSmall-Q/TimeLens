import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";

const listeners = {};
const event = (name) => ({ addListener: (listener) => { listeners[name] = listener; } });
let state;
const activeTab = { id: 1, windowId: 1, url: "https://active.example/", title: "Active" };
let queriedTab;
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
    query: async () => [queriedTab],
  },
};

await import("../background.js");

async function waitForPendingToFlush() {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (state["timelens.pendingSessions"]?.length === 0) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error("Session queue did not flush");
}

beforeEach(() => {
  queriedTab = activeTab;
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
    await waitForPendingToFlush();
  } finally {
    globalThis.fetch = originalFetch;
  }
});

test("starts tracking the next tab without waiting for desktop synchronization", async () => {
  state["timelens.activeSession"].startedAt -= 3000;
  queriedTab = { id: 2, windowId: 1, url: "https://next.example/", title: "Next" };
  const originalFetch = globalThis.fetch;
  let releaseFetch;
  let notifyStarted;
  const started = new Promise((resolve) => { notifyStarted = resolve; });
  let first = true;
  globalThis.fetch = async () => {
    if (first) {
      first = false;
      notifyStarted();
      await new Promise((resolve) => { releaseFetch = resolve; });
    }
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  const switchTab = listeners.activated();
  try {
    await started;
    const finished = await Promise.race([
      switchTab.then(() => true),
      new Promise((resolve) => setTimeout(() => resolve(false), 200)),
    ]);
    assert.equal(finished, true);
    assert.equal(state["timelens.activeSession"].url, queriedTab.url);
  } finally {
    releaseFetch();
    await switchTab;
    await waitForPendingToFlush();
    globalThis.fetch = originalFetch;
  }
});

test("overlapping idle and focus changes record the active session once", async () => {
  state["timelens.activeSession"].startedAt -= 3000;
  const originalFetch = globalThis.fetch;
  let sends = 0;
  globalThis.fetch = async (url) => {
    if (url.endsWith("/api/browser/session")) sends += 1;
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  try {
    await Promise.all([listeners.idle("idle"), listeners.focus(-1)]);
    await waitForPendingToFlush();
    assert.equal(state["timelens.recentSessions"].length, 1);
    assert.equal(sends, 1);
  } finally {
    globalThis.fetch = originalFetch;
  }
});
