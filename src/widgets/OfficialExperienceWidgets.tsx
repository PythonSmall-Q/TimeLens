import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { listen } from "@tauri-apps/api/event";
import { getCurrentProfileId, readWidgetPresets, type WidgetLayoutPreset } from "@/pages/WidgetCenter/widgetExperience";
import type { FocusSession, WidgetRuntimeHealth } from "@/types";
import { useWidgetClient } from "@/hooks/useWidgetClient";
import { useSettingsStore } from "@/stores/settingsStore";
import { useVisualStyleStore } from "@/stores/visualStyleStore";
import { getSkinPalette, type SkinPaletteId } from "@/utils/skinPalettes";

export function SkinPreviewWidget() {
  const { t } = useTranslation(["widgets", "settings"]);
  const savedPalette = useSettingsStore((state) => state.skinPalette);
  const customColors = useVisualStyleStore((state) => state.visualStyle.mode === "custom");
  const [palette, setPalette] = useState(savedPalette);
  useEffect(() => setPalette(savedPalette), [savedPalette]);
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<{ skinPalette?: SkinPaletteId }>("timelens-skin-changed", ({ payload }) => {
      if (payload?.skinPalette) setPalette(getSkinPalette(payload.skinPalette).id);
    }).then((cleanup) => {
      if (disposed) cleanup();
      else unlisten = cleanup;
    }).catch((error: unknown) => console.error("Failed to listen for skin changes", error));
    return () => { disposed = true; unlisten?.(); };
  }, []);
  const paletteName = customColors ? t("settings:visualStudio.modes.custom") : t(`settings:skin.palettes.${getSkinPalette(palette).id}`);
  return <div className="h-full p-4 space-y-3"><h2 className="text-sm font-semibold">{t("skinPreview.title")}</h2><div className="rounded-lg border border-surface-border bg-surface-card p-4"><p className="text-xs text-text-muted">{t("skinPreview.palette")}</p><p className="text-lg font-semibold">{paletteName}</p></div></div>;
}

export function LayoutSwitcherWidget() {
  const { t } = useTranslation("widgets");
  const [presets, setPresets] = useState<WidgetLayoutPreset[]>([]);
  useEffect(() => setPresets(readWidgetPresets()), []);
  return <div className="h-full p-4 space-y-3"><h2 className="text-sm font-semibold">{t("layoutSwitcher.title")}</h2><p className="text-xs text-text-muted">{t("layoutSwitcher.profile", { profile: getCurrentProfileId() })}</p>{presets.length === 0 ? <p className="text-xs text-text-muted">{t("layoutSwitcher.empty")}</p> : <ul className="space-y-2">{presets.map((preset) => <li key={preset.id} className="rounded border border-surface-border px-3 py-2 text-sm">{preset.name}<span className="ml-2 text-xs text-text-muted">{preset.widgets.length}</span></li>)}</ul>}</div>;
}

export function WidgetHealthWidget({ widgetId }: { widgetId: string }) {
  const { t } = useTranslation("widgets");
  const client = useWidgetClient({ widgetId, widgetType: "widget-health" });
  const [health, setHealth] = useState<WidgetRuntimeHealth | null>(null);
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    let disposed = false;
    void client.query<WidgetRuntimeHealth | null>("health").then((result) => {
      if (!disposed) setHealth(result);
    }).catch(() => {
      if (!disposed) setHealth(null);
    }).finally(() => {
      if (!disposed) setLoading(false);
    });
    return () => { disposed = true; };
  }, [client, widgetId]);
  const status = health?.status ?? (loading ? t("loading") : t("widgetHealth.unavailable"));
  return <div className="h-full p-4 space-y-3"><h2 className="text-sm font-semibold">{t("widgetHealth.title")}</h2><p className="text-xs text-text-muted">{t("widgetHealth.status")}: {status}</p><p className="text-xs text-text-muted">{t("widgetHealth.memory")}: {health ? `${health.memory_used_mb} MB` : "-"}</p><p className="text-xs text-text-muted">{t("widgetHealth.cpu")}: {health ? `${health.cpu_used_ms} ms` : "-"}</p></div>;
}

export function FocusStreakWidget({ widgetId }: { widgetId: string }) {
  const { t } = useTranslation("widgets");
  const client = useWidgetClient({ widgetId, widgetType: "focus-streak" });
  const [sessions, setSessions] = useState<FocusSession[] | null>(null);
  useEffect(() => {
    let disposed = false;
    const load = () => {
      void client.query<FocusSession[]>("sessions", { start_at: "1970-01-01T00:00:00", end_at: "9999-12-31T23:59:59" }).then((result) => {
        if (!disposed) setSessions(result.filter((session) => session.ended_at !== null));
      }).catch((error: unknown) => {
        console.error("Failed to load focus sessions", error);
        if (!disposed) setSessions(null);
      });
    };
    load();
    const timer = setInterval(load, 30000);
    return () => { disposed = true; clearInterval(timer); };
  }, [client]);
  return <div className="h-full p-4 space-y-3"><h2 className="text-sm font-semibold">{t("focusStreak.title")}</h2><p className="text-3xl font-bold text-accent-blue">{sessions ? sessions.length : t("widgetHealth.unavailable")}</p><p className="text-xs text-text-muted">{t("focusStreak.sessions")}</p></div>;
}
