import { test } from "node:test";
import assert from "node:assert/strict";
import { createSessionQueue } from "../sessionQueue.js";

const keys = {
  activeSession: "active",
  recentSessions: "recent",
  pendingSessions: "pending",
  windowFocused: "focused",
  userActive: "userActive",
};

function makeQueue(pending = []) {
  const state = { pending, recent: [], active: {} };
  const storage = {
    async get(requested) {
      return Object.fromEntries(
        (Array.isArray(requested) ? requested : [requested])
          .map((key) => [key, structuredClone(state[key])]),
      );
    },
    async set(values) { Object.assign(state, structuredClone(values)); },
  };
  return { state, queue: createSessionQueue(storage, keys, { recent: 100, pending: 200 }) };
}

test("keeps a newly queued session when another session is being sent", async () => {
  const first = { url: "first" };
  const second = { url: "second" };
  const { state, queue } = makeQueue([first]);
  state.active = second;
  let release;
  let started;
  const startedPromise = new Promise((resolve) => { started = resolve; });
  const calls = [];
  const send = async (session) => {
    calls.push(session.url);
    if (session.url === "first") {
      started();
      await new Promise((resolve) => { release = resolve; });
    }
    return true;
  };
  const initialFlush = queue.flush(send);
  await startedPromise;
  await queue.enqueue(second);
  const concurrentFlush = queue.flush(send);
  release();
  await Promise.all([initialFlush, concurrentFlush]);
  assert.deepEqual(calls, ["first", "second"]);
  assert.deepEqual(state.pending, []);
  assert.deepEqual(state.recent, [second]);
});

test("concurrent flushes do not send a pending session twice", async () => {
  const { state, queue } = makeQueue([{ url: "first" }]);
  let release;
  let started;
  const startedPromise = new Promise((resolve) => { started = resolve; });
  let calls = 0;
  const send = async () => {
    calls += 1;
    started();
    await new Promise((resolve) => { release = resolve; });
    return true;
  };
  const first = queue.flush(send);
  await startedPromise;
  const second = queue.flush(send);
  release();
  await Promise.all([first, second]);
  assert.equal(calls, 1);
  assert.deepEqual(state.pending, []);
});

test("retains failed sessions and removes only successfully sent sessions", async () => {
  const failed = { url: "failed" };
  const sent = { url: "sent" };
  const { state, queue } = makeQueue([failed, sent]);
  const attemptedIds = [];
  await queue.flush(async (session) => {
    if (session.url === "failed") attemptedIds.push(session.sessionId);
    return session.url === "sent";
  });
  assert.equal(state.pending.length, 1);
  assert.equal(state.pending[0].url, failed.url);
  const failedWithId = state.pending[0];
  assert.ok(failedWithId.sessionId);
  assert.deepEqual(attemptedIds, [failedWithId.sessionId]);
  await queue.flush(async (session) => {
    attemptedIds.push(session.sessionId);
    return true;
  });
  assert.deepEqual(attemptedIds, [failedWithId.sessionId, failedWithId.sessionId]);
  assert.deepEqual(state.pending, []);
});

test("records an active session only once when close events overlap", async () => {
  const { state, queue } = makeQueue();
  const session = { url: "first", tabId: 1, windowId: 1, startedAt: 123 };
  state.active = session;
  const results = await Promise.all([queue.enqueue(session), queue.enqueue(session)]);
  assert.deepEqual(results, [true, false]);
  assert.deepEqual(state.pending, [session]);
  assert.deepEqual(state.recent, [session]);
});

test("does not clear a newer active session when an older close arrives", async () => {
  const { state, queue } = makeQueue();
  const old = { url: "old", tabId: 1, windowId: 1, startedAt: 123 };
  const current = { url: "current", tabId: 2, windowId: 1, startedAt: 456 };
  state.active = current;
  assert.equal(await queue.enqueue(old), false);
  await queue.discard(old);
  assert.deepEqual(state.active, current);
  assert.deepEqual(state.pending, []);
});

test("checkpoints only a focused, active session", async () => {
  const { state, queue } = makeQueue();
  state.active = { url: "current", startedAt: 123 };
  state.focused = false;
  await queue.checkpoint(456);
  assert.equal(state.active.lastObservedAt, undefined);
  state.focused = true;
  await queue.checkpoint(456);
  assert.equal(state.active.lastObservedAt, 456);
  state.userActive = false;
  await queue.checkpoint(789);
  assert.equal(state.active.lastObservedAt, 456);
});
