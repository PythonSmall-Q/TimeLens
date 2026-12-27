const { test, afterEach } = require("node:test");
const assert = require("node:assert/strict");
const Module = require("node:module");

const vscode = {
  workspace: {
    getConfiguration: () => ({
      get: (name, fallback) => name === "bridgeKey"
        ? "test-key-placeholder"
        : name === "enabled"
          ? trackingEnabled
          : fallback,
    }),
  },
  window: {},
};
const originalLoad = Module._load;
Module._load = function (request, ...args) {
  return request === "vscode" ? vscode : originalLoad.call(this, request, ...args);
};
const api = require("../dist/api/timelensApi.js");
const { SessionTracker } = require("../dist/sessionTracker.js");
Module._load = originalLoad;

const originalPost = api.postVsCodeSession;
let trackingEnabled = true;
afterEach(() => {
  api.postVsCodeSession = originalPost;
  trackingEnabled = true;
});

const payload = (duration) => ({
  session_id: "session-1",
  started_at: "2026-01-01T00:00:00.000Z",
  ended_at: "2026-01-01T00:00:10.000Z",
  duration_seconds: duration,
});

test("overlapping flushes preserve an updated in-flight snapshot", async () => {
  let release;
  let notifyStarted;
  const started = new Promise((resolve) => { notifyStarted = resolve; });
  const calls = [];
  api.postVsCodeSession = async (_url, session) => {
    calls.push(session.duration_seconds);
    if (calls.length === 1) {
      notifyStarted();
      await new Promise((resolve) => { release = resolve; });
    }
  };
  const logs = [];
  const tracker = new SessionTracker({}, { appendLine: (line) => logs.push(line) });
  tracker.enqueueOrReplacePayload(payload(10));
  const first = tracker.flushPending();
  await started;
  tracker.enqueueOrReplacePayload(payload(20));
  const second = tracker.flushPending();
  assert.deepEqual(calls, [10]);
  release();
  await Promise.all([first, second]);
  assert.deepEqual(calls, [10, 20]);
  assert.equal(tracker.getQueueSize(), 0);
  assert.equal(logs.some((line) => line.includes("test")), false);
});

test("sends a newer snapshot after the in-flight snapshot completes", async () => {
  let release;
  let notifyStarted;
  const started = new Promise((resolve) => { notifyStarted = resolve; });
  const calls = [];
  api.postVsCodeSession = async (_url, session) => {
    calls.push(session.duration_seconds);
    if (calls.length === 1) {
      notifyStarted();
      await new Promise((resolve) => { release = resolve; });
    }
  };
  const tracker = new SessionTracker({});
  tracker.enqueueOrReplacePayload(payload(10));
  const flush = tracker.flushPending();
  await started;
  tracker.enqueueOrReplacePayload(payload(20));
  release();
  await flush;
  assert.deepEqual(calls, [10, 20]);
  assert.equal(tracker.getQueueSize(), 0);
});

test("failed posts remain queued for a later retry", async () => {
  api.postVsCodeSession = async () => { throw new Error("offline"); };
  const tracker = new SessionTracker({});
  tracker.enqueueOrReplacePayload(payload(10));
  await tracker.flushPending();
  assert.equal(tracker.getQueueSize(), 1);
});

test("disabling tracking clears queued work while waiting for an in-flight post", async () => {
  let release;
  let notifyStarted;
  const started = new Promise((resolve) => { notifyStarted = resolve; });
  const calls = [];
  api.postVsCodeSession = async (_url, session) => {
    calls.push(session.session_id);
    notifyStarted();
    await new Promise((resolve) => { release = resolve; });
  };
  const tracker = new SessionTracker({});
  tracker.enqueueOrReplacePayload(payload(10));
  const inFlight = tracker.flushPending();
  await started;
  tracker.enqueueOrReplacePayload({ ...payload(20), session_id: "session-2" });
  trackingEnabled = false;
  const stopped = tracker.flushPending();
  assert.equal(tracker.getQueueSize(), 0);
  release();
  await Promise.all([inFlight, stopped]);
  assert.deepEqual(calls, ["session-1"]);
  assert.equal(tracker.getQueueSize(), 0);
});
