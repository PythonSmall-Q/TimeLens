import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";

const listeners = {};
const event = (name) => ({ addListener: (listener) => { listeners[name] = listener; } });
let state;
const activeTab = { id: 1, windowId: 1, url: "https://active.example/", title: "Active" };
let queriedTab;
let focused;
let idleState;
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
  alarms: { onAlarm: event("alarm"), create: () => {} },
  idle: {
    onStateChanged: event("idle"),
    setDetectionInterval: () => {},
    queryState: async () => idleState,
  },
  windows: {
    WINDOW_ID_NONE: -1,
    onFocusChanged: event("focus"),
    onRemoved: event("windowRemoved"),
    getAll: async () => [{ focused }],
  },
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

async function waitForCondition(predicate) {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error("Expected background state was not reached");
}

beforeEach(() => {
  queriedTab = activeTab;
  focused = true;
  idleState = "active";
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

test("periodic heartbeat checkpoints an active session", async () => {
  const oldObservation = Date.now() - 3000;
  state["timelens.activeSession"].lastObservedAt = oldObservation;
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async () => ({ ok: true, json: async () => ({ version: "2.3.2" }) });
  try {
    listeners.alarm({ name: "timelens-api-heartbeat" });
    await waitForCondition(() => state["timelens.activeSession"]?.lastObservedAt > oldObservation);
    assert.equal(state["timelens.activeSession"].url, activeTab.url);
    assert.equal(state["timelens.recentSessions"], undefined);
  } finally {
    globalThis.fetch = originalFetch;
  }
});

test("browser startup ends a stale session at its last observed time", async () => {
  const now = Date.now();
  state["timelens.activeSession"].startedAt = now - 100_000;
  state["timelens.activeSession"].lastObservedAt = now - 97_000;
  const originalFetch = globalThis.fetch;
  const bodies = [];
  globalThis.fetch = async (url, options) => {
    if (url.endsWith("/api/browser/session")) bodies.push(JSON.parse(options.body));
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  try {
    listeners.startup();
    await waitForCondition(() => bodies.length === 1 && state["timelens.activeSession"]?.startedAt > now - 100_000);
    await waitForPendingToFlush();
    assert.equal(bodies[0].duration_seconds, 3);
    assert.equal(state["timelens.activeSession"].url, activeTab.url);
  } finally {
    globalThis.fetch = originalFetch;
  }
});

test("tab events wait for stale-session recovery during browser startup", async () => {
  const now = Date.now();
  state["timelens.activeSession"].startedAt = now - 100_000;
  state["timelens.activeSession"].lastObservedAt = now - 97_000;
  queriedTab = { id: 2, windowId: 1, url: "https://next.example/", title: "Next" };
  const originalGet = chrome.storage.local.get;
  const originalFetch = globalThis.fetch;
  let release;
  let blocked;
  const started = new Promise((resolve) => { blocked = resolve; });
  let first = true;
  chrome.storage.local.get = async (keys) => {
    if (first && keys === "timelens.activeSession") {
      first = false;
      blocked();
      await new Promise((resolve) => { release = resolve; });
    }
    return originalGet(keys);
  };
  const bodies = [];
  globalThis.fetch = async (url, options) => {
    if (url.endsWith("/api/browser/session")) bodies.push(JSON.parse(options.body));
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  try {
    listeners.startup();
    await started;
    const activated = listeners.activated();
    release();
    await activated;
    await waitForCondition(() => bodies.length === 1);
    await waitForPendingToFlush();
    assert.equal(bodies[0].duration_seconds, 3);
    assert.equal(state["timelens.activeSession"].url, queriedTab.url);
  } finally {
    chrome.storage.local.get = originalGet;
    globalThis.fetch = originalFetch;
  }
});

for (const [isFocused, userState] of [[false, "active"], [true, "idle"]]) {
  test(`startup does not track with focused=${isFocused} and idle state=${userState}`, async () => {
    state["timelens.activeSession"] = null;
    focused = isFocused;
    idleState = userState;
    listeners.startup();
    await listeners.activated();
    assert.equal(state["timelens.windowFocused"], isFocused);
    assert.equal(state["timelens.userActive"], userState === "active");
    assert.equal(state["timelens.activeSession"], null);
  });
}
