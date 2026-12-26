import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor } from "@testing-library/react";
import { mockGatewayResponse, mockTauriApi, renderWithProviders, resetWidgetMocks } from "./test-utils";
import { FocusStreakWidget, SkinPreviewWidget } from "../OfficialExperienceWidgets";
import { useSettingsStore } from "@/stores/settingsStore";
import { DEFAULT_VISUAL_STYLE, useVisualStyleStore } from "@/stores/visualStyleStore";

describe("official experience widgets", () => {
  beforeEach(() => {
    resetWidgetMocks();
    useSettingsStore.getState().setSkinPalette("default");
    useVisualStyleStore.getState().setVisualStyle(DEFAULT_VISUAL_STYLE);
  });

  afterEach(() => vi.useRealTimers());

  it("shows the selected skin and follows cross-window changes", async () => {
    useSettingsStore.getState().setSkinPalette("ocean");
    renderWithProviders(<SkinPreviewWidget />);
    expect(screen.getByText("Ocean")).toBeInTheDocument();
    const callback = mockTauriApi.listenWidgetEvent.mock.calls.find(([event]) => event === "timelens-skin-changed")?.[1];
    expect(callback).toBeTypeOf("function");
    act(() => callback({ payload: { skinPalette: "forest" } }));
    expect(screen.getByText("Forest")).toBeInTheDocument();
    act(() => useVisualStyleStore.getState().setVisualStyle({ ...DEFAULT_VISUAL_STYLE, mode: "custom" }));
    expect(screen.getByText("Custom colors")).toBeInTheDocument();
  });

  it("counts only completed sessions", async () => {
    mockGatewayResponse([{ ended_at: "2026-01-01T10:00:00" }, { ended_at: null }]);
    renderWithProviders(<FocusStreakWidget widgetId="focus-streak-test" />);
    expect(await screen.findByText("1")).toBeInTheDocument();
  });

  it("refreshes completed session counts while the widget remains open", async () => {
    vi.useFakeTimers();
    mockGatewayResponse([{ ended_at: null }]);
    renderWithProviders(<FocusStreakWidget widgetId="focus-streak-test" />);
    await act(async () => {});
    expect(screen.getByText("0")).toBeInTheDocument();
    mockGatewayResponse([{ ended_at: "2026-01-01T10:00:00" }]);
    await act(async () => vi.advanceTimersByTime(30_000));
    expect(screen.getByText("1")).toBeInTheDocument();
  });

  it("does not display failed queries as zero completed sessions", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    mockTauriApi.widgetGatewayRequest.mockRejectedValue(new Error("unavailable"));
    renderWithProviders(<FocusStreakWidget widgetId="focus-streak-test" />);
    await waitFor(() => expect(error).toHaveBeenCalled());
    expect(screen.getByText("Unavailable")).toBeInTheDocument();
    vi.restoreAllMocks();
  });
});
