import { NavLink } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { Clock, Activity, Search } from "lucide-react";
import { useStatsStore } from "@/stores/statsStore";
import { formatDuration } from "@/utils/format";
import { todayString } from "@/utils/format";
import clsx from "clsx";
import { NAV_ITEMS } from "./navItems";
import { useNavigationStore } from "@/stores/navigationStore";

interface Props {
  onOpenSearch: () => void;
}

export default function Sidebar({ onOpenSearch }: Props) {
  const { t } = useTranslation(["common", "dashboard", "widgets", "settings", "limits", "browserUsage", "categories", "goals", "focus"]);
  const { sidebarTodaySeconds, currentApp, monitorStatus, selectedDate, periodMode } = useStatsStore();
  const showCurrentApp = periodMode === "day" && selectedDate === todayString();
  const { order, hidden } = useNavigationStore();
  const items = order.flatMap((path) => NAV_ITEMS.filter((item) => item.to === path && !hidden.includes(path)));

  return (
    <aside className="app-sidebar flex flex-col h-full w-56 border-r border-surface-border select-none">
      {/* Logo */}
      <div className="flex items-center gap-3 px-5 py-5 border-b border-surface-border">
        <div className="w-8 h-8 rounded-xl bg-gradient-to-br from-accent-blue to-accent-purple flex items-center justify-center shadow-glow">
          <Clock size={16} className="text-white" />
        </div>
        <span className="font-bold text-text-primary text-lg tracking-tight">TimeLens</span>
      </div>

      {/* Today quick stat */}
      <div className="px-5 py-4 border-b border-surface-border">
        <div className="text-text-muted text-xs uppercase tracking-wide mb-1">
          {t("dashboard:todayTotal")}
        </div>
        <div className="text-2xl font-bold text-gradient">
          {formatDuration(sidebarTodaySeconds)}
        </div>
        <div className="flex items-center gap-1.5 mt-1.5">
          <span
            className={clsx(
              "w-2 h-2 rounded-full",
              monitorStatus.active ? "bg-accent-green animate-pulse" : "bg-text-muted"
            )}
          />
          <span className="text-xs text-text-secondary">
            {monitorStatus.active ? t("common:tracking") : t("common:paused")}
          </span>
        </div>
        {showCurrentApp && currentApp && (
          <div className="mt-1 flex items-center gap-1.5 text-xs text-text-secondary">
            <Activity size={11} />
            <span className="truncate max-w-[130px]">{currentApp}</span>
          </div>
        )}
      </div>

      {/* Search button */}
      <div className="px-3 pt-3">
        <button
          onClick={onOpenSearch}
          className="w-full flex items-center gap-2 px-3 py-2 rounded-xl text-xs text-text-muted
                     border border-surface-border hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
          title={t("common:openGlobalSearch")}
          aria-label={t("common:openGlobalSearch")}
        >
          <Search size={13} />
          <span className="flex-1 text-left">{t("common:search")}</span>
          <kbd className="text-[10px] px-1.5 py-0.5 rounded bg-surface-card border border-surface-border text-text-secondary">Ctrl K</kbd>
        </button>
      </div>

      {/* Navigation */}
      <nav aria-label={t("common:mainNavigation")} className="flex-1 px-3 py-3 space-y-1 overflow-y-auto">
        {items.map(({ to, icon: Icon, labelKey }) => (
          <NavLink
            key={to}
            to={to}
            className={({ isActive }) =>
              clsx(
                "flex items-center gap-3 px-3 py-2.5 rounded-xl text-sm transition-colors",
                isActive
                  ? "bg-accent-blue/20 text-accent-blue font-medium"
                  : "text-text-secondary hover:text-accent-blue hover:bg-accent-blue/10"
              )
            }
          >
            <Icon size={17} />
            <span>{t(labelKey)}</span>
          </NavLink>
        ))}
      </nav>
    </aside>
  );
}
