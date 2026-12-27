import { create } from "zustand";
import { persist } from "zustand/middleware";

export const COLOR_TOKENS = {
  appBg: "--app-bg",
  surface: "--surface",
  surfaceLight: "--surface-light",
  surfaceCard: "--surface-card",
  surfaceHover: "--surface-hover",
  surfaceBorder: "--surface-border",
  textPrimary: "--text-primary",
  textSecondary: "--text-secondary",
  textMuted: "--text-muted",
  accentBlue: "--accent-blue",
  accentPurple: "--accent-purple",
  accentTeal: "--accent-teal",
  accentGreen: "--accent-green",
  accentRed: "--accent-red",
  accentOrange: "--accent-orange",
} as const;

export type ColorToken = keyof typeof COLOR_TOKENS;
export type RenderStyle = "classic" | "flow" | "gradient" | "custom";
export type VisualColors = Record<ColorToken, string>;

export const DEFAULT_COLORS: VisualColors = {
  appBg: "#141824", surface: "#1e2433", surfaceLight: "#262d3d",
  surfaceCard: "#283043", surfaceHover: "#323b52", surfaceBorder: "#3a445c",
  textPrimary: "#e8edf7", textSecondary: "#aeb8ca", textMuted: "#7e8aa1",
  accentBlue: "#6c8ebf", accentPurple: "#8b6cbf", accentTeal: "#4ea5a0",
  accentGreen: "#4caf7d", accentRed: "#e05555", accentOrange: "#e09050",
};

export interface VisualStyle {
  mode: RenderStyle;
  startColor: string;
  endColor: string;
  colors: VisualColors;
}

export const DEFAULT_VISUAL_STYLE: VisualStyle = {
  mode: "classic",
  startColor: "#6c8ebf",
  endColor: "#8b6cbf",
  colors: DEFAULT_COLORS,
};

export function normalizeVisualStyle(value: Partial<VisualStyle> | undefined): VisualStyle {
  const color = (value: unknown, fallback: string) =>
    typeof value === "string" && /^#[\da-f]{6}$/i.test(value) ? value : fallback;
  const colors = { ...DEFAULT_COLORS };
  for (const token of Object.keys(COLOR_TOKENS) as ColorToken[]) {
    colors[token] = color(value?.colors?.[token], DEFAULT_COLORS[token]);
  }
  return {
    mode: value?.mode && ["classic", "flow", "gradient", "custom"].includes(value.mode)
      ? value.mode : "classic",
    startColor: color(value?.startColor, DEFAULT_VISUAL_STYLE.startColor),
    endColor: color(value?.endColor, DEFAULT_VISUAL_STYLE.endColor),
    colors,
  };
}

interface VisualStyleState {
  visualStyle: VisualStyle;
  setVisualStyle: (value: VisualStyle) => void;
}

export const useVisualStyleStore = create<VisualStyleState>()(
  persist(
    (set) => ({
      visualStyle: DEFAULT_VISUAL_STYLE,
      setVisualStyle: (value) => set({ visualStyle: normalizeVisualStyle(value) }),
    }),
    {
      name: "timelens-visual-style",
      merge: (persisted, current) => ({
        ...current,
        visualStyle: normalizeVisualStyle((persisted as Partial<VisualStyleState> | undefined)?.visualStyle),
      }),
    },
  ),
);
