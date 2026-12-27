import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import VisualStudio from "./VisualStudio";
import { DEFAULT_VISUAL_STYLE, useVisualStyleStore } from "@/stores/visualStyleStore";

const emit = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("@tauri-apps/api/event", () => ({ emit }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

describe("visual studio", () => {
  beforeEach(() => {
    useVisualStyleStore.getState().setVisualStyle(DEFAULT_VISUAL_STYLE);
    emit.mockClear();
  });

  it("switches mode and synchronizes edited colors", () => {
    render(<VisualStudio />);
    fireEvent.click(screen.getByRole("button", { name: "visualStudio.modes.gradient" }));
    fireEvent.change(screen.getByLabelText("visualStudio.startColor"), { target: { value: "#123456" } });
    expect(useVisualStyleStore.getState().visualStyle).toMatchObject({ mode: "gradient", startColor: "#123456" });
    expect(emit).toHaveBeenLastCalledWith("timelens-visual-style-changed", expect.objectContaining({ startColor: "#123456" }));
  });

  it("allows custom surface and text colors and resets them", () => {
    render(<VisualStudio />);
    fireEvent.click(screen.getByRole("button", { name: "visualStudio.modes.custom" }));
    fireEvent.change(screen.getByLabelText("visualStudio.colors.surface"), { target: { value: "#654321" } });
    fireEvent.change(screen.getByLabelText("visualStudio.colors.textPrimary"), { target: { value: "#123456" } });
    expect(useVisualStyleStore.getState().visualStyle.colors.surface).toBe("#654321");
    expect(useVisualStyleStore.getState().visualStyle.colors.textPrimary).toBe("#123456");
    fireEvent.click(screen.getByRole("button", { name: "visualStudio.reset" }));
    expect(useVisualStyleStore.getState().visualStyle).toEqual(DEFAULT_VISUAL_STYLE);
  });
});
