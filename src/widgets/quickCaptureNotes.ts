export interface CapturedNote {
  id: string;
  content: string;
  updatedAt: string;
  targets: string[];
  legacy?: boolean;
  storageKey?: string;
}

const CAPTURE_PREFIX = "timelens-quick-capture-note:";
const MAX_CAPTURE_COUNT = 100;
const MAX_CAPTURE_STORAGE_BYTES = 2 * 1024 * 1024;
const MAX_CAPTURE_AGE_MS = 30 * 24 * 60 * 60 * 1000;
const MAX_SEEN_CAPTURE_IDS = 500;

function capturedNoteKeys(): string[] {
  const keys: string[] = [];
  for (let index = 0; index < localStorage.length; index += 1) {
    const key = localStorage.key(index);
    if (key?.startsWith(CAPTURE_PREFIX)) keys.push(key);
  }
  return keys;
}

export function saveCapturedNote(content: string, targets: string[] = []): CapturedNote {
  const now = Date.now();
  const existing = capturedNoteKeys().map((key) => {
    const raw = localStorage.getItem(key) ?? "";
    let updatedAt = 0;
    try {
      updatedAt = Date.parse((JSON.parse(raw) as CapturedNote).updatedAt) || 0;
    } catch {
      // Keep malformed data rather than deleting a potentially recoverable capture.
    }
    return { key, raw, updatedAt };
  }).sort((a, b) => a.updatedAt - b.updatedAt);
  for (const entry of existing) {
    if (entry.updatedAt > 0 && now - entry.updatedAt > MAX_CAPTURE_AGE_MS) {
      localStorage.removeItem(entry.key);
    }
  }

  let id: string;
  do {
    id = `${Date.now()}-${Math.random().toString(36).slice(2, 12)}`;
  } while (localStorage.getItem(`${CAPTURE_PREFIX}${id}`) !== null);
  const note: CapturedNote = {
    id,
    content,
    updatedAt: new Date().toISOString(),
    targets: [...new Set(targets)],
  };
  const key = `${CAPTURE_PREFIX}${note.id}`;
  const serialized = JSON.stringify(note);
  const retained = existing.filter((entry) => localStorage.getItem(entry.key) !== null);
  let retainedBytes = retained.reduce((total, entry) => total + entry.raw.length * 2, 0);
  let retainedCount = retained.length;
  while (
    retained.length > 0
    && (retainedCount >= MAX_CAPTURE_COUNT || retainedBytes + serialized.length * 2 > MAX_CAPTURE_STORAGE_BYTES)
  ) {
    const oldest = retained.shift()!;
    localStorage.removeItem(oldest.key);
    retainedBytes -= oldest.raw.length * 2;
    retainedCount -= 1;
  }
  if (serialized.length * 2 > MAX_CAPTURE_STORAGE_BYTES) {
    throw new Error("Captured note exceeds the local recovery storage limit");
  }
  localStorage.setItem(key, serialized);
  return note;
}

export function readCapturedNotes(widgetId?: string): CapturedNote[] {
  const notes: CapturedNote[] = [];
  for (let index = 0; index < localStorage.length; index += 1) {
    const key = localStorage.key(index);
    if (!key) continue;
    if (key.endsWith("-quick-notes")) {
      const raw = localStorage.getItem(key);
      if (!raw) continue;
      const legacy: unknown = JSON.parse(raw);
      if (!Array.isArray(legacy) || !legacy.every((content) => typeof content === "string")) {
        throw new Error("Invalid legacy captured notes");
      }
      legacy.forEach((content, position) => notes.push({
        id: `legacy:${encodeURIComponent(key)}:${position}`,
        content,
        updatedAt: "1970-01-01T00:00:00.000Z",
        targets: [],
        legacy: true,
        storageKey: key,
      }));
      continue;
    }
    if (!key.startsWith(CAPTURE_PREFIX)) continue;
    const raw = localStorage.getItem(key);
    if (!raw) continue;
    const value: unknown = JSON.parse(raw);
    if (
      !value || typeof value !== "object"
      || !("id" in value) || typeof value.id !== "string"
      || !("content" in value) || typeof value.content !== "string"
      || !("updatedAt" in value) || typeof value.updatedAt !== "string"
      || !("targets" in value) || !Array.isArray(value.targets) || !value.targets.every((id) => typeof id === "string")
      || key !== `${CAPTURE_PREFIX}${value.id}`
    ) {
      throw new Error("Invalid captured note");
    }
    if (!widgetId || value.targets.length === 0 || value.targets.includes(widgetId)) {
      notes.push({ id: value.id, content: value.content, updatedAt: value.updatedAt, targets: value.targets, storageKey: key });
    }
  }

  return notes.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
}

export function readSeenCapturedNoteIds(widgetId: string): Set<string> {
  const key = `${widgetId}-captured-note-ids`;
  const raw = localStorage.getItem(key);
  const parsed: unknown = raw ? JSON.parse(raw) : [];
  if (!Array.isArray(parsed) || !parsed.every((id) => typeof id === "string")) {
    throw new Error("Invalid captured note history");
  }
  const bounded = parsed.slice(-MAX_SEEN_CAPTURE_IDS);
  if (bounded.length !== parsed.length) localStorage.setItem(key, JSON.stringify(bounded));
  return new Set<string>(bounded);
}

export function reconcileCapturedNoteTargets(liveWidgetIds: string[]): void {
  const live = new Set(liveWidgetIds);
  for (const key of capturedNoteKeys()) {
    const raw = localStorage.getItem(key);
    if (!raw) continue;
    try {
      const note = JSON.parse(raw) as CapturedNote;
      if (!Array.isArray(note.targets)) continue;
      const targets = note.targets.filter((id) => live.has(id));
      if (targets.length !== note.targets.length) {
        localStorage.setItem(key, JSON.stringify({ ...note, targets }));
      }
    } catch {
      // Leave malformed data for recovery or manual inspection.
    }
  }
}

export function cleanupCapturedNotes(notes: CapturedNote[]): void {
  const legacyKeys = new Set<string>();
  for (const note of notes) {
    if (!note.storageKey) continue;
    if (note.legacy) {
      legacyKeys.add(note.storageKey);
    } else if (note.targets.length === 0 || note.targets.every((id) => readSeenCapturedNoteIds(id).has(note.id))) {
      localStorage.removeItem(note.storageKey);
    }
  }
  legacyKeys.forEach((key) => localStorage.removeItem(key));
}
