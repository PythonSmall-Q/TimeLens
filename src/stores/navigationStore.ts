import { create } from "zustand";
import { persist } from "zustand/middleware";
import { NAV_ITEMS } from "@/components/layout/navItems";

const paths = NAV_ITEMS.map((item) => item.to);
type NavPath = (typeof paths)[number];
const fixedPath: NavPath = "/settings";

interface NavigationState {
  order: NavPath[];
  hidden: NavPath[];
  move: (path: NavPath, direction: -1 | 1) => void;
  toggle: (path: NavPath) => void;
  reset: () => void;
}

export const useNavigationStore = create<NavigationState>()(
  persist(
    (set) => ({
      order: [...paths],
      hidden: [],
      move: (path, direction) => set((state) => {
        const order = [...state.order];
        const index = order.indexOf(path);
        const target = index + direction;
        if (index < 0 || target < 0 || target >= order.length) return state;
        [order[index], order[target]] = [order[target], order[index]];
        return { order };
      }),
      toggle: (path) => set((state) => {
        if (path === fixedPath || !paths.includes(path)) return state;
        return { hidden: state.hidden.includes(path)
          ? state.hidden.filter((item) => item !== path)
          : [...state.hidden, path] };
      }),
      reset: () => set({ order: [...paths], hidden: [] }),
    }),
    {
      name: "timelens-navigation",
      merge: (persisted, current) => {
        const saved = persisted as Partial<NavigationState> | undefined;
        const order = Array.isArray(saved?.order) ? saved.order.filter((path) => paths.includes(path)) : [];
        const hidden = Array.isArray(saved?.hidden) ? saved.hidden.filter((path) => paths.includes(path) && path !== fixedPath) : [];
        return { ...current, order: [...new Set([...order, ...paths])], hidden: [...new Set(hidden)] };
      },
    },
  ),
);
