import { useState } from "react";
import { useTranslation } from "react-i18next";
import { emit } from "@tauri-apps/api/event";
import clsx from "clsx";
import {
  COLOR_TOKENS,
  DEFAULT_VISUAL_STYLE,
  type ColorToken,
  type RenderStyle,
  type VisualStyle,
  useVisualStyleStore,
} from "@/stores/visualStyleStore";

export default function VisualStudio() {
  const { t } = useTranslation("settings");
  const { visualStyle, setVisualStyle } = useVisualStyleStore();
  const [syncError, setSyncError] = useState(false);

  const update = (next: VisualStyle) => {
    setVisualStyle(next);
    setSyncError(false);
    void emit("timelens-visual-style-changed", next).catch((error) => {
      console.error("Failed to synchronize visual style", error);
      setSyncError(true);
    });
  };

  return (
    <div className="space-y-4 rounded-xl border border-surface-border bg-surface-light p-4">
      <div>
        <h3 className="text-sm font-semibold text-text-primary">{t("visualStudio.title")}</h3>
        <p className="mt-1 text-xs text-text-secondary">{t("visualStudio.description")}</p>
      </div>
      <div className="flex flex-wrap gap-2" role="group" aria-label={t("visualStudio.mode")}>
        {(["classic", "flow", "gradient", "custom"] as RenderStyle[]).map((mode) => (
          <button
            key={mode}
            type="button"
            aria-pressed={visualStyle.mode === mode}
            onClick={() => update({ ...visualStyle, mode })}
            className={clsx(
              "rounded-lg border px-3 py-1.5 text-xs",
              visualStyle.mode === mode
                ? "border-accent-blue bg-accent-blue/15 text-accent-blue"
                : "border-surface-border text-text-secondary hover:bg-surface-hover",
            )}
          >
            {t(`visualStudio.modes.${mode}`)}
          </button>
        ))}
      </div>
      {(visualStyle.mode === "flow" || visualStyle.mode === "gradient") && (
        <div className="flex flex-wrap gap-4">
          {(["startColor", "endColor"] as const).map((key) => (
            <label key={key} className="flex items-center gap-2 text-xs text-text-secondary">
              <input
                type="color"
                value={visualStyle[key]}
                onChange={(event) => update({ ...visualStyle, [key]: event.target.value })}
              />
              {t(`visualStudio.${key}`)}
            </label>
          ))}
        </div>
      )}
      {visualStyle.mode === "custom" && (
        <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
          {(Object.keys(COLOR_TOKENS) as ColorToken[]).map((token) => (
            <label key={token} className="flex items-center gap-2 text-xs text-text-secondary">
              <input
                type="color"
                value={visualStyle.colors[token]}
                onChange={(event) => update({
                  ...visualStyle,
                  colors: { ...visualStyle.colors, [token]: event.target.value },
                })}
              />
              {t(`visualStudio.colors.${token}`)}
            </label>
          ))}
        </div>
      )}
      <button type="button" onClick={() => update(DEFAULT_VISUAL_STYLE)} className="ui-btn-secondary !text-xs">
        {t("visualStudio.reset")}
      </button>
      {syncError && <p role="alert" className="text-xs text-accent-red">{t("visualStudio.syncFailed")}</p>}
    </div>
  );
}
