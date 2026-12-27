import { ReactNode, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import Sidebar from "./Sidebar";
import GlobalSearch from "@/components/GlobalSearch";
import { useLocation } from "react-router-dom";
import { Search } from "lucide-react";
import { NAV_ITEMS } from "./navItems";

interface Props {
  children: ReactNode;
}

export default function MainLayout({ children }: Props) {
  const { t } = useTranslation(["common", "dashboard", "widgets", "settings", "limits", "browserUsage", "categories", "goals", "focus", "llm"]);
  const [searchOpen, setSearchOpen] = useState(false);
  const { pathname } = useLocation();
  const currentPage = NAV_ITEMS.find((item) => item.to === pathname);

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === "k") {
        e.preventDefault();
        setSearchOpen(true);
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, []);

  return (
    <div className="app-shell flex h-full w-full min-h-0 min-w-0 bg-surface text-text-primary overflow-hidden">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:absolute focus:top-2 focus:left-2 focus:z-[100] focus:px-4 focus:py-2 focus:rounded-xl focus:bg-accent-blue focus:text-white focus:font-medium text-sm"
      >
        {t("skipToMainContent")}
      </a>
      <GlobalSearch open={searchOpen} onClose={() => setSearchOpen(false)} />
      <Sidebar onOpenSearch={() => setSearchOpen(true)} />
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="app-topbar flex items-center justify-between gap-4 px-6 py-3">
          <div className="min-w-0">
            <p className="text-[10px] font-semibold uppercase tracking-widest text-text-muted">TimeLens</p>
            <p className="truncate text-sm font-semibold text-text-primary">{currentPage ? t(currentPage.labelKey) : "TimeLens"}</p>
          </div>
          <button type="button" onClick={() => setSearchOpen(true)}
            className="inline-flex items-center gap-2 rounded-xl border border-surface-border px-3 py-2 text-xs text-text-secondary hover:bg-surface-hover"
            aria-label={t("common:openGlobalSearch")}>
            <Search size={14} /> <span className="hidden sm:inline">{t("common:search")}</span>
          </button>
        </header>
        <main id="main-content" className="app-main flex-1 overflow-y-auto" tabIndex={-1}>
          {children}
        </main>
      </div>
    </div>
  );
}
