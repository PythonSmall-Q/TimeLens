import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
// Import test-utils first so its vi.mock registrations apply before the widget
// imports the real Tauri API modules.
import { mockTauriApi, renderWithProviders } from "./test-utils";
import ClockWidget from "../ClockWidget";

function successResponse(payload: unknown) {
  return {
    request_id: "r1",
    status: "success" as const,
    payload,
  };
}

describe("ClockWidget", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockTauriApi.widgetGatewayRequest.mockReset();
    localStorage.clear();
  });

  it("renders title and current time", async () => {
    mockTauriApi.widgetGatewayRequest.mockResolvedValue(
      successResponse({ active: false, active_session: null })
    );
    renderWithProviders(<ClockWidget widgetId="clock-test" />);

    expect(screen.getByText("Clock")).toBeInTheDocument();
    await waitFor(() => {
      expect(mockTauriApi.widgetGatewayRequest).toHaveBeenCalled();
    });
  });

  it("displays focus badge when active session exists", async () => {
    mockTauriApi.widgetGatewayRequest.mockResolvedValue(
      successResponse({
        active: true,
        active_session: {
          id: 1,
          started_at: new Date().toISOString(),
          ended_at: null,
          trigger_type: "manual",
          reason: "focus",
        },
      })
    );
    renderWithProviders(<ClockWidget widgetId="clock-test" />);

    await waitFor(() => {
      expect(screen.getByText("Focus")).toBeInTheDocument();
    });
  });

  it("persists clock controls and hides the analog second hand", async () => {
    mockTauriApi.widgetGatewayRequest.mockResolvedValue(
      successResponse({ active: false, active_session: null })
    );
    const first = renderWithProviders(<ClockWidget widgetId="clock-controls" />);
    await waitFor(() => expect(mockTauriApi.widgetGatewayRequest).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole("button", { name: "12-hour" }));
    fireEvent.click(screen.getByRole("button", { name: "Analog" }));
    expect(first.container.querySelectorAll("svg.clock-widget__analog line")).toHaveLength(15);
    fireEvent.click(screen.getByRole("button", { name: "Hide seconds" }));
    expect(first.container.querySelectorAll("svg.clock-widget__analog line")).toHaveLength(14);
    first.unmount();
    const second = renderWithProviders(<ClockWidget widgetId="clock-controls" />);
    await waitFor(() => expect(mockTauriApi.widgetGatewayRequest).toHaveBeenCalledTimes(2));
    expect(second.container.querySelectorAll("svg.clock-widget__analog line")).toHaveLength(14);
    expect(screen.getByRole("button", { name: "24-hour" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Digital" }));
    expect(screen.getByRole("button", { name: "Show seconds" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show seconds" }));
    expect(screen.getByRole("button", { name: "Hide seconds" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(mockTauriApi.getCurrentWebviewWindow().close).toHaveBeenCalled();
  });
});
