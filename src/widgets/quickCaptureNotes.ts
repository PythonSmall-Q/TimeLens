export interface CapturedNote {
  id: string;
  content: string;
  updatedAt: string;
  targets: string[];
  legacy?: boolean;
  storageKey?: string;
}

const CAPTURE_PREFIX = "timelens-quick-capture-note:";

export function saveCapturedNote(content: string, targets: string[] = []): CapturedNote {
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
  localStorage.setItem(`${CAPTURE_PREFIX}${note.id}`, JSON.stringify(note));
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
  const raw = localStorage.getItem(`${widgetId}-captured-note-ids`);
  const parsed: unknown = raw ? JSON.parse(raw) : [];
  if (!Array.isArray(parsed) || !parsed.every((id) => typeof id === "string")) {
    throw new Error("Invalid captured note history");
  }
  return new Set<string>(parsed);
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
