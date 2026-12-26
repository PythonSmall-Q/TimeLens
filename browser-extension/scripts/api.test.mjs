import { afterEach, beforeEach, test, mock } from "node:test";
import assert from "node:assert/strict";

let settings = {};
let storageChange;
globalThis.chrome = {
  storage: {
    local: { get: async () => settings },
    onChanged: { addListener: (listener) => { storageChange = listener; } },
  },
};

const api = await import("../api.js");

beforeEach(() => {
  settings = { "timelens.apiPort": 50151 };
  api.clearApiBaseUrlCache();
  api.resetManualPortFailureTracking();
  mock.method(console, "log", () => {});
  mock.method(console, "warn", () => {});
});

afterEach(() => {
  mock.restoreAll();
  delete globalThis.fetch;
});

test("retries a failing manual port after its cooldown even when fallback succeeds", async () => {
  let now = 1_000_000;
  mock.method(Date, "now", () => now);
  let manualHealthy = false;
  const calls = [];
  globalThis.fetch = async (url) => {
    calls.push(url);
    if (url.includes(":50151/") && !manualHealthy) throw new Error("offline");
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };

  for (let attempt = 0; attempt < 5; attempt += 1) {
    api.clearApiBaseUrlCache();
    assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:49152");
  }
  assert.equal(calls.filter((url) => url.includes(":50151/")).length, 5);
  api.clearApiBaseUrlCache();
  await api.discoverApiBaseUrl();
  assert.equal(calls.filter((url) => url.includes(":50151/")).length, 5);

  now += 5 * 60 * 1000;
  manualHealthy = true;
  api.clearApiBaseUrlCache();
  assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:50151");
});

test("invalidates discovery cache and failure state when connection settings change", async () => {
  mock.method(Date, "now", () => 1_000_000);
  globalThis.fetch = async (url) => {
    if (url.includes(":50151/")) throw new Error("offline");
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  for (let attempt = 0; attempt < 5; attempt += 1) {
    api.clearApiBaseUrlCache();
    await api.discoverApiBaseUrl();
  }

  settings = { "timelens.apiPort": 50152 };
  storageChange({ "timelens.apiPort": { oldValue: 50151, newValue: 50152 } }, "local");
  assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:50152");
});

test("does not bypass manual port cooldown through the fallback range", async () => {
  let now = 1_000_000;
  mock.method(Date, "now", () => now);
  settings = { "timelens.apiPort": 49152 };
  let healthy = false;
  const calls = [];
  globalThis.fetch = async (url) => {
    calls.push(url);
    if (url.includes(":49152/") && !healthy) throw new Error("offline");
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  for (let attempt = 0; attempt < 5; attempt += 1) {
    api.clearApiBaseUrlCache();
    assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:49153");
  }
  api.clearApiBaseUrlCache();
  await api.discoverApiBaseUrl();
  assert.equal(calls.filter((url) => url.includes(":49152/")).length, 5);
  now += 5 * 60 * 1000;
  healthy = true;
  api.clearApiBaseUrlCache();
  assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:49152");
});

test("retries the manual port when a fallback is cached until startup", async () => {
  let now = 1_000_000;
  mock.method(Date, "now", () => now);
  settings = { "timelens.apiPort": 50151, "timelens.apiCacheMode": "startup" };
  let manualHealthy = false;
  globalThis.fetch = async (url) => {
    if (url.includes(":50151/") && !manualHealthy) throw new Error("offline");
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:49152");
  manualHealthy = true;
  now += 60_000;
  assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:50151");
});

test("does not restore an outdated connection after settings change during discovery", async () => {
  let releaseOldRequest;
  let oldRequestStarted;
  const started = new Promise((resolve) => { oldRequestStarted = resolve; });
  globalThis.fetch = async (url) => {
    if (url.includes(":50151/")) {
      oldRequestStarted();
      await new Promise((resolve) => { releaseOldRequest = resolve; });
    }
    return { ok: true, json: async () => ({ version: "2.3.2" }) };
  };
  const pending = api.discoverApiBaseUrl();
  await started;
  settings = { "timelens.apiPort": 50152 };
  storageChange({ "timelens.apiPort": { oldValue: 50151, newValue: 50152 } }, "local");
  releaseOldRequest();
  assert.equal(await pending, "http://127.0.0.1:50152");
  assert.equal(await api.discoverApiBaseUrl(), "http://127.0.0.1:50152");
});
