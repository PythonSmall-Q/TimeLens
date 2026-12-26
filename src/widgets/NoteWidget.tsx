import { useMemo, useState, useEffect, useCallback, useRef } from "react";
import { useTranslation } from "react-i18next";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { listen } from "@tauri-apps/api/event";
import { Plus, Save, Trash2, X, Check, RotateCcw, Droplet } from "lucide-react";
import clsx from "clsx";
import { useWidgetErrorReporter } from "@/hooks/useWidgetErrorReporter";
import { useWidgetClient } from "@/hooks/useWidgetClient";

interface Props {
  widgetId: string;
}

interface NoteItem {
  id: string;
  content: string;
  updatedAt: string;
}

const STATE_KEY = "notes";
const BACKUP_KEY = "notes_backup";

function makeNote(content = ""): NoteItem {
  return {
    id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    content,
    updatedAt: new Date().toISOString(),
  };
}

function parseNotes(raw: string | null): NoteItem[] {
  if (!raw) return [];
  try {
    const parsed = JSON.parse(raw) as NoteItem[];
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((n) => typeof n?.id === "string").map((n) => ({
      id: n.id,
      content: typeof n.content === "string" ? n.content : "",
      updatedAt: typeof n.updatedAt === "string" ? n.updatedAt : new Date().toISOString(),
    }));
  } catch {
    return [];
  }
}

function serializeNotes(notes: NoteItem[]): string {
  return JSON.stringify(notes);
}

export default function NoteWidget({ widgetId }: Props) {
  const { t } = useTranslation(["widgets", "common"]);
  useWidgetErrorReporter(widgetId);
  const client = useWidgetClient({ widgetId, widgetType: "note" });

  const [notes, setNotes] = useState<NoteItem[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [selectedId, setSelectedId] = useState<string>("");
  const [draft, setDraft] = useState<string>("");
  const [lastSavedAt, setLastSavedAt] = useState<Date | null>(null);
  const [saveState, setSaveState] = useState<"idle" | "saving" | "error">("idle");
  const [showRecovered, setShowRecovered] = useState(false);
  const [autoBlur, setAutoBlur] = useState(() => {
    try {
      return localStorage.getItem(`${widgetId}-auto-blur`) === "1";
    } catch {
      return false;
    }
  });
  const autosaveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  // Load notes from gateway state on mount, migrating legacy localStorage if needed.
  useEffect(() => {
    let disposed = false;
    const load = async () => {
      try {
        const [raw, backupRaw] = await Promise.all([
          client.getState(STATE_KEY),
          client.getState(BACKUP_KEY),
        ]);
        let parsed = parseNotes(raw);
        if (parsed.length === 0) {
          parsed = parseNotes(backupRaw);
        }
        // Migrate legacy localStorage data once.
        if (parsed.length === 0) {
          const legacyKey = `${widgetId}-notes`;
          const legacyBackupKey = `${widgetId}-notes-backup`;
          const legacy = parseNotes(localStorage.getItem(legacyKey));
          const legacyBackup = parseNotes(localStorage.getItem(legacyBackupKey));
          const legacySingle = localStorage.getItem(`${widgetId}-note`) ?? "";
          parsed = legacy.length > 0
            ? legacy
            : legacyBackup.length > 0
              ? legacyBackup
              : legacySingle.trim()
                ? [makeNote(legacySingle)]
                : [];
          if (parsed.length > 0) {
            await client.setState(STATE_KEY, serializeNotes(parsed));
            await client.setState(BACKUP_KEY, serializeNotes(parsed));
          }
        }
        if (!disposed) {
          setNotes(parsed);
          setSelectedId(parsed[0]?.id ?? "");
          setDraft(parsed[0]?.content ?? "");
          setLoaded(true);
        }
      } catch {
        if (!disposed) setLoaded(true);
      }
    };
    void load();
    return () => {
      disposed = true;
    };
  }, [client, widgetId]);

  const toggleAutoBlur = () => {
    const next = !autoBlur;
    setAutoBlur(next);
    try {
      localStorage.setItem(`${widgetId}-auto-blur`, next ? "1" : "0");
    } catch {
      // ignore
    }
    window.dispatchEvent(new CustomEvent("timelens-widget-auto-blur-changed", {
      detail: { widgetId, enabled: next },
    }));
  };

  const selectedNote = useMemo(
    () => notes.find((n) => n.id === selectedId) ?? null,
    [notes, selectedId]
  );

  const persist = useCallback(async (nextNotes: NoteItem[]) => {
    setNotes(nextNotes);
    try {
      await Promise.all([
        client.setState(STATE_KEY, serializeNotes(nextNotes)),
        client.setState(BACKUP_KEY, serializeNotes(nextNotes)),
      ]);
      setLastSavedAt(new Date());
      return true;
    } catch {
      return false;
    }
  }, [client]);

  const notesWithDraft = useCallback(() => notes.map((note) =>
    note.id === selectedId && note.content !== draft
      ? { ...note, content: draft, updatedAt: new Date().toISOString() }
      : note
  ), [notes, selectedId, draft]);

  useEffect(() => {
    const onNoteCaptured = async (e: Event | { content?: string }) => {
      const content = "detail" in e
        ? (e as CustomEvent<{ content?: string }>).detail?.content
        : (e as { content?: string }).content;
      if (!content) return;
      const next = [makeNote(content), ...notesWithDraft()];
      if (!await persist(next)) {
        setSaveState("error");
        return;
      }
      setSelectedId(next[0].id);
      setDraft(content);
    };
    window.addEventListener("timelens-notes-changed", onNoteCaptured as EventListener);

    let disposed = false;
    let unlisten: (() => void) | undefined;
    const setup = async () => {
      try {
        const cleanup = await listen<{ content?: string }>("timelens-notes-changed", (event) => {
          void onNoteCaptured(event.payload);
        });
        if (disposed) cleanup();
        else unlisten = cleanup;
      } catch {
        // ignore
      }
    };
    void setup();

    return () => {
      window.removeEventListener("timelens-notes-changed", onNoteCaptured as EventListener);
      disposed = true;
      unlisten?.();
    };
  }, [notesWithDraft, persist]);

  // Auto-save draft after debounce.
  useEffect(() => {
    if (!selectedNote || draft === selectedNote.content) return;
    if (autosaveTimer.current) clearTimeout(autosaveTimer.current);
    autosaveTimer.current = setTimeout(() => {
      const next = notes.map((n) =>
        n.id === selectedNote.id
          ? { ...n, content: draft, updatedAt: new Date().toISOString() }
          : n
      );
      void persist(next);
    }, 800);
    return () => {
      if (autosaveTimer.current) clearTimeout(autosaveTimer.current);
    };
  }, [draft, selectedNote, notes, persist]);

  useEffect(() => {
    if (!loaded) return;
    const recover = async () => {
      try {
        const backupRaw = await client.getState(BACKUP_KEY);
        const backup = parseNotes(backupRaw);
        if (backup.length > 0 && notes.length === 0) {
          setShowRecovered(true);
          await persist(backup);
          setSelectedId(backup[0]?.id ?? "");
          setDraft(backup[0]?.content ?? "");
          const hideTimer = setTimeout(() => setShowRecovered(false), 4000);
          return () => clearTimeout(hideTimer);
        }
      } catch {
        // ignore
      }
    };
    void recover();
  }, [loaded, notes.length, client, persist]);

  const addNote = async () => {
    const next = [makeNote(""), ...notesWithDraft()];
    if (!await persist(next)) {
      setSaveState("error");
      return;
    }
    setSelectedId(next[0].id);
    setDraft("");
  };

  const openNote = async (id: string) => {
    if (id === selectedId) return;
    const note = notes.find((n) => n.id === id);
    if (!note) return;
    if (selectedNote && selectedNote.content !== draft && !await persist(notesWithDraft())) {
      setSaveState("error");
      return;
    }
    setSelectedId(id);
    setDraft(note.content);
  };

  const saveCurrent = async () => {
    if (!selectedNote) return;
    setSaveState("saving");
    const next = notes.map((n) =>
      n.id === selectedNote.id
        ? { ...n, content: draft, updatedAt: new Date().toISOString() }
        : n
    );
    const saved = await persist(next);
    setSaveState(saved ? "idle" : "error");
  };

  const deleteCurrent = async () => {
    if (!selectedNote) return;
    const next = notes.filter((n) => n.id !== selectedNote.id);
    await persist(next);
    const fallback = next[0] ?? null;
    setSelectedId(fallback?.id ?? "");
    setDraft(fallback?.content ?? "");
  };

  const restoreFromBackup = async () => {
    try {
      const backupRaw = await client.getState(BACKUP_KEY);
      const backup = parseNotes(backupRaw);
      if (backup.length > 0) {
        await persist(backup);
        setSelectedId(backup[0]?.id ?? "");
        setDraft(backup[0]?.content ?? "");
        setShowRecovered(true);
        setTimeout(() => setShowRecovered(false), 3000);
      }
    } catch {
      // ignore
    }
  };

  const summarize = (content: string) => {
    const line = content.split("\n").find((l) => l.trim()) ?? "";
    return line.slice(0, 28) || t("note.untitled");
  };

  return (
    <div className="w-full h-full glass-card flex flex-col p-4 select-none overflow-hidden transition-all duration-200">
      <div data-tauri-drag-region className="flex items-center justify-between mb-3">
        <span className="text-text-muted text-xs">{t("note.title")}</span>
        <div className="flex items-center gap-2">
          {notes.length === 0 && loaded && (
            <button
              onClick={() => void restoreFromBackup()}
              className="text-text-muted hover:text-accent-blue transition-colors"
              title={t("note.restore")}
              aria-label={t("note.restore")}
            >
              <RotateCcw size={13} />
            </button>
          )}
          <button
            onClick={() => void addNote()}
            className="text-text-muted hover:text-accent-blue transition-colors"
            title={t("note.add")}
            aria-label={t("note.add")}
          >
            <Plus size={13} />
          </button>
          <button
            onClick={toggleAutoBlur}
            className={clsx(
              "text-text-muted hover:text-text-secondary transition-colors",
              autoBlur && "text-accent-blue"
            )}
            title={t("autoBlur")}
            aria-label={t("autoBlur")}
          >
            <Droplet size={13} />
          </button>
          <button
            onClick={() => void deleteCurrent()}
            className="text-text-muted hover:text-accent-red transition-colors"
            title={t("note.delete")}
            aria-label={t("note.delete")}
            disabled={!selectedNote}
          >
            <Trash2 size={13} />
          </button>
          <button
            onClick={() => getCurrentWebviewWindow().close()}
            className="text-text-muted hover:text-accent-red transition-colors"
            title={t("common:close")}
            aria-label={t("common:close")}
          >
            <X size={13} />
          </button>
        </div>
      </div>

      {showRecovered && (
        <div className="mb-2 text-xs text-accent-green bg-accent-green/10 px-2 py-1 rounded-lg flex items-center gap-1.5">
          <Check size={12} />
          {t("note.recovered")}
        </div>
      )}

      <div className="flex-1 min-h-0 grid grid-cols-[0.95fr_1.35fr] gap-3">
        <div className="min-h-0 rounded-xl border border-surface-border bg-surface-hover/40 p-2.5 flex flex-col">
          <div className="text-xs text-text-muted px-1 pb-2">{t("note.titleList")}</div>
          <div className="flex-1 min-h-0 overflow-y-auto overscroll-contain space-y-1.5 pr-1">
            {!loaded ? (
              <div className="text-xs text-text-muted text-center py-4">{t("loading")}</div>
            ) : notes.length === 0 ? (
              <div className="text-xs text-text-muted text-center py-4">{t("note.empty")}</div>
            ) : (
              notes.map((note) => (
                <button
                  key={note.id}
                  onClick={() => void openNote(note.id)}
                  className={`w-full text-left px-2.5 py-2 rounded-lg border transition-colors ${
                    note.id === selectedId
                      ? "border-accent-blue/60 bg-accent-blue/10"
                      : "border-surface-border hover:border-accent-blue/30"
                  }`}
                >
                  <div className="text-sm text-text-primary truncate">{summarize(note.content)}</div>
                  <div className="text-[11px] text-text-muted mt-0.5">
                    {t("note.lastEdited")}: {new Date(note.updatedAt).toLocaleTimeString()}
                  </div>
                </button>
              ))
            )}
          </div>
        </div>

        <div className="min-h-0 rounded-xl border border-surface-border bg-surface-hover/40 p-3 flex flex-col gap-2">
          <div className="text-xs text-text-muted">{t("note.detailTitle")}</div>
          {selectedNote ? (
            <>
              <textarea
                value={draft}
                onChange={(e) => {
                  setDraft(e.target.value);
                  setLastSavedAt(null);
                  setSaveState("idle");
                }}
                placeholder={t("note.placeholder")}
                className="ui-field flex-1 min-h-0 resize-none leading-relaxed"
              />
              <div className="flex justify-between items-center">
                <span className={clsx(
                  "text-[11px] transition-colors",
                  saveState === "error" ? "text-accent-red" : lastSavedAt ? "text-accent-green" : "text-text-muted"
                )}>
                  {saveState === "error"
                    ? t("note.saveFailed")
                    : lastSavedAt
                    ? `${t("note.savedAt")} ${lastSavedAt.toLocaleTimeString()}`
                    : t("note.unsaved")}
                </span>
                <button
                  onClick={() => void saveCurrent()}
                  disabled={saveState === "saving"}
                  className="inline-flex items-center gap-1.5 text-xs px-2.5 py-1 rounded-lg border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
                >
                  <Save size={12} />
                  {saveState === "saving" ? t("note.saving") : t("note.save")}
                </button>
              </div>
            </>
          ) : (
            <div className="flex-1 min-h-0 rounded-lg border border-surface-border flex items-center justify-center text-xs text-text-muted">
              {t("note.selectHint")}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
