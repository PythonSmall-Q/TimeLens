export function createSessionQueue(storage, keys, limits, createSessionId = () => `${Date.now()}-${Math.random().toString(36).slice(2)}`) {
  let mutation = Promise.resolve();
  let flushing = null;
  let flushRequested = false;

  function mutate(operation) {
    const result = mutation.then(operation);
    mutation = result.catch((error) => {
      console.error("[TimeLens BG] Session queue update failed:", error);
    });
    return result;
  }

  function isCurrentSession(current, session) {
    return current != null
      && current.tabId === session.tabId
      && current.windowId === session.windowId
      && current.url === session.url
      && current.startedAt === session.startedAt;
  }

  async function enqueue(record) {
    return mutate(async () => {
      const {
        [keys.activeSession]: active,
        [keys.recentSessions]: recent = [],
        [keys.pendingSessions]: pending = [],
      } = await storage.get([keys.activeSession, keys.recentSessions, keys.pendingSessions]);
      if (!isCurrentSession(active, record)) return false;
      await storage.set({
        [keys.activeSession]: null,
        [keys.recentSessions]: [record, ...recent].slice(0, limits.recent),
        [keys.pendingSessions]: [record, ...pending].slice(0, limits.pending),
      });
      return true;
    });
  }

  async function discard(session) {
    return mutate(async () => {
      const { [keys.activeSession]: active } = await storage.get(keys.activeSession);
      if (isCurrentSession(active, session)) await storage.set({ [keys.activeSession]: null });
    });
  }

  async function checkpoint(observedAt) {
    return mutate(async () => {
      const {
        [keys.activeSession]: active,
        [keys.windowFocused]: focused,
        [keys.userActive]: userActive,
      } = await storage.get([keys.activeSession, keys.windowFocused, keys.userActive]);
      if (!active || focused === false || userActive === false) return;
      await storage.set({ [keys.activeSession]: { ...active, lastObservedAt: observedAt } });
    });
  }

  async function removeSent(record) {
    return mutate(async () => {
      const { [keys.pendingSessions]: pending = [] } = await storage.get(keys.pendingSessions);
      const index = pending.findIndex((entry) => JSON.stringify(entry) === JSON.stringify(record));
      if (index < 0) return;
      pending.splice(index, 1);
      await storage.set({ [keys.pendingSessions]: pending });
    });
  }

  async function ensureSessionId(record) {
    return mutate(async () => {
      const { [keys.pendingSessions]: pending = [] } = await storage.get(keys.pendingSessions);
      const index = pending.findIndex((entry) => JSON.stringify(entry) === JSON.stringify(record));
      if (index < 0 || pending[index].sessionId) return record;
      const identified = { ...pending[index], sessionId: createSessionId() };
      pending[index] = identified;
      await storage.set({ [keys.pendingSessions]: pending });
      return identified;
    });
  }

  function flush(send) {
    if (flushing) {
      flushRequested = true;
      return flushing;
    }
    flushing = (async () => {
      try {
        do {
          flushRequested = false;
          const { [keys.pendingSessions]: pending = [] } = await storage.get(keys.pendingSessions);
          for (const session of pending) {
            const identified = session.sessionId ? session : await ensureSessionId(session);
            if (await send(identified)) await removeSent(identified);
          }
        } while (flushRequested);
      } finally {
        flushing = null;
      }
    })();
    return flushing;
  }

  return { enqueue, discard, checkpoint, flush };
}
