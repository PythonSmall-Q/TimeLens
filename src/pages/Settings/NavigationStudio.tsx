import { useTranslation } from "react-i18next";
import { ArrowDown, ArrowUp } from "lucide-react";
import { NAV_ITEMS } from "@/components/layout/navItems";
import { useNavigationStore } from "@/stores/navigationStore";

export default function NavigationStudio() {
  const { t } = useTranslation(["settings", "common", "dashboard", "widgets", "limits", "browserUsage", "categories", "goals", "focus", "llm"]);
  const { order, hidden, move, toggle, reset } = useNavigationStore();

  return (
    <div className="space-y-3 rounded-xl border border-surface-border bg-surface-light p-4">
      <div>
        <h3 className="text-sm font-semibold text-text-primary">{t("settings:visualStudio.navigation")}</h3>
        <p className="mt-1 text-xs text-text-secondary">{t("settings:visualStudio.navigationHint")}</p>
      </div>
      <div className="space-y-1">
        {order.map((path, index) => {
          const item = NAV_ITEMS.find((entry) => entry.to === path);
          if (!item) return null;
          const label = t(item.labelKey);
          return (
            <div key={path} className="flex items-center gap-2 rounded-lg border border-surface-border px-2 py-1.5">
              <label className="flex flex-1 items-center gap-2 text-xs text-text-primary">
                <input type="checkbox" className="ui-checkbox" checked={!hidden.includes(path)}
                  disabled={path === "/settings"} onChange={() => toggle(path)} />
                {label}
              </label>
              <button type="button" disabled={index === 0} onClick={() => move(path, -1)}
                aria-label={t("settings:visualStudio.moveUp", { name: label })} className="p-1 disabled:opacity-30"><ArrowUp size={14} /></button>
              <button type="button" disabled={index === order.length - 1} onClick={() => move(path, 1)}
                aria-label={t("settings:visualStudio.moveDown", { name: label })} className="p-1 disabled:opacity-30"><ArrowDown size={14} /></button>
            </div>
          );
        })}
      </div>
      <button type="button" onClick={reset} className="ui-btn-secondary !text-xs">{t("settings:visualStudio.resetNavigation")}</button>
    </div>
  );
}
