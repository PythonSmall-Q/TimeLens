import { describe, expect, it } from "vitest";
import { DEFAULT_VISUAL_STYLE, normalizeVisualStyle, useVisualStyleStore } from "./visualStyleStore";

describe("visual style", () => {
  it("preserves valid custom choices and rejects invalid colors", () => {
    const style = normalizeVisualStyle({
      ...DEFAULT_VISUAL_STYLE,
      mode: "custom",
      startColor: "url(unsafe)",
      colors: { ...DEFAULT_VISUAL_STYLE.colors, textPrimary: "#123456", appBg: "red" },
    });
    expect(style.startColor).toBe(DEFAULT_VISUAL_STYLE.startColor);
    expect(style.colors.textPrimary).toBe("#123456");
    expect(style.colors.appBg).toBe(DEFAULT_VISUAL_STYLE.colors.appBg);
  });

  it("persists normalized selections", () => {
    useVisualStyleStore.getState().setVisualStyle({ ...DEFAULT_VISUAL_STYLE, mode: "flow" });
    expect(useVisualStyleStore.getState().visualStyle.mode).toBe("flow");
    expect(JSON.parse(localStorage.getItem("timelens-visual-style")!).state.visualStyle.mode).toBe("flow");
  });
});
