import { useState, useRef, useCallback, useEffect } from "react";
import { useTranslation } from "react-i18next";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { emit } from "@tauri-apps/api/event";
import { X, Check, StickyNote, ListTodo } from "lucide-react";
import { useWidgetErrorReporter } from "@/hooks/useWidgetErrorReporter";
import { useWidgetClient } from "@/hooks/useWidgetClient";
import * as api from "@/services/tauriApi";
import { reconcileCapturedNoteTargets, saveCapturedNote } from "./quickCaptureNotes";
import clsx from "clsx";

interface Props {
  widgetId: string;
}

type CaptureMode = "todo" | "note";

export default function QuickCaptureWidget({ widgetId }: Props) {
  const { t } = useTranslation(["widgets", "common"]);
  useWidgetErrorReporter(widgetId);
  const client = useWidgetClient({ widgetId, widgetType: "quick-capture" });
  const [mode, setMode] = useState<CaptureMode>("todo");
  const [text, setText] = useState("");
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  const resetSaved = useRef<ReturnType<typeof setTimeout> | null>(null);
  const submittingRef = useRef(false);
  const widgetEnumerationRequest = useRef(0);
  useEffect(() => () => {
    if (resetSaved.current) clearTimeout(resetSaved.current);
  }, []);

  const enumerateNoteWidgets = useCallback(async () => {
    const request = ++widgetEnumerationRequest.current;
    const widgets = await api.getAllWidgets();
    const noteWidgetIds = widgets
      .filter((widget) => widget.widget_type === "note")
      .map((widget) => widget.id);
    if (request === widgetEnumerationRequest.current) {
      reconcileCapturedNoteTargets(noteWidgetIds);
    }
    return noteWidgetIds;
  }, []);

  useEffect(() => {
    void enumerateNoteWidgets()
      .catch((err: unknown) => console.error("Failed to enumerate note widgets for quick capture", err));
  }, [enumerateNoteWidgets]);

  const flashSaved = useCallback(() => {
    setSaved(true);
    if (resetSaved.current) clearTimeout(resetSaved.current);
    resetSaved.current = setTimeout(() => setSaved(false), 1500);
  }, []);

  const submit = useCallback(async () => {
    const content = text.trim();
    if (!content || submittingRef.current) return;
    submittingRef.current = true;
    setSubmitting(true);
    setError("");
    try {
      let eventName: string;
      let detail: Record<string, unknown>;
      if (mode === "todo") {
        await client.addTodo(content);
        eventName = "timelens-todos-changed";
        detail = { source: widgetId };
      } else {
        let targets: string[] = [];
        try {
          targets = await enumerateNoteWidgets();
        } catch (err) {
          console.error("Failed to enumerate note widgets for quick capture", err);
        }
        const note = saveCapturedNote(content, targets);
        eventName = "timelens-notes-changed";
        detail = { source: widgetId, ...note };
      }
      setText("");
      flashSaved();
      textareaRef.current?.focus();
      window.dispatchEvent(new CustomEvent(eventName, { detail }));
      try {
        await emit(eventName, detail);
      } catch (err) {
        console.error("Failed to synchronize quick capture", err);
        setError(t("quickCapture.syncFailed"));
      }
    } catch (err) {
      console.error(err);
      setError(t("quickCapture.saveFailed"));
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  }, [mode, text, widgetId, flashSaved, client, t, enumerateNoteWidgets]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      void submit();
    }
  };

  return (
    <div className="w-full h-full glass-card flex flex-col p-4 select-none overflow-hidden">
      <div data-tauri-drag-region className="flex items-center justify-between mb-3">
        <span className="text-text-muted text-xs">{t("quickCapture.title")}</span>
        <button
          onClick={() => getCurrentWebviewWindow().close()}
          className="text-text-muted hover:text-accent-red transition-colors"
          title={t("common:close")}
          aria-label={t("common:close")}
        >
          <X size={13} />
        </button>
      </div>

      <div className="flex gap-1 mb-2 bg-surface-card border border-surface-border rounded-lg p-1 shadow-xs">
        <button
          onClick={() => setMode("todo")}
          className={clsx(
            "flex-1 flex items-center justify-center gap-1.5 text-xs py-1 rounded-md transition-all duration-150",
            mode === "todo"
              ? "bg-accent-blue/15 text-accent-blue border border-accent-blue/30 font-semibold shadow-xs"
              : "text-text-muted hover:text-accent-blue hover:bg-accent-blue/10"
          )}
        >
          <ListTodo size={12} />
          {t("quickCapture.todo")}
        </button>
        <button
          onClick={() => setMode("note")}
          className={clsx(
            "flex-1 flex items-center justify-center gap-1.5 text-xs py-1 rounded-md transition-all duration-150",
            mode === "note"
              ? "bg-accent-blue/15 text-accent-blue border border-accent-blue/30 font-semibold shadow-xs"
              : "text-text-muted hover:text-accent-blue hover:bg-accent-blue/10"
          )}
        >
          <StickyNote size={12} />
          {t("quickCapture.note")}
        </button>
      </div>

      <textarea
        ref={textareaRef}
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={handleKeyDown}
        placeholder={mode === "todo" ? t("quickCapture.todoPlaceholder") : t("quickCapture.notePlaceholder")}
        className="ui-field flex-1 min-h-0 resize-none leading-relaxed"
      />

      <div className="mt-3 flex items-center justify-between">
        <span className="text-[11px] text-text-muted">
          {error ? (
            <span role="alert" className="text-accent-red">{error}</span>
          ) : saved ? (
            <span className="text-accent-green flex items-center gap-1">
              <Check size={11} />
              {t("quickCapture.saved")}
            </span>
          ) : (
            t("quickCapture.hint")
          )}
        </span>
        <button
          onClick={() => void submit()}
          disabled={!text.trim() || submitting}
          className="inline-flex items-center gap-1.5 text-xs px-3 py-1.5 rounded-lg bg-accent-blue/15 text-accent-blue hover:bg-accent-blue/25 disabled:opacity-50 disabled:cursor-not-allowed transition-colors"
        >
          {mode === "todo" ? <ListTodo size={12} /> : <StickyNote size={12} />}
          {mode === "todo" ? t("quickCapture.addTodo") : t("quickCapture.addNote")}
        </button>
      </div>
    </div>
  );
}
