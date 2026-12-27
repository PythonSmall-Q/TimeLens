import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  mockTauriApi,
  renderWithProviders,
  resetWidgetMocks,
  successResponse,
} from "./test-utils";
import StatusWidget from "../StatusWidget";
import { todayString } from "@/utils/format";

function mockStatusResponses(habitsState: string | null, focusActive = false) {
  const state: Record<string, string | null> = { habit_board: habitsState };
  mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { request_type?: string; scope?: string; payload?: { key?: string; value?: string } }) => {
    if (request.scope === "focus") {
      return successResponse({ active: focusActive });
    }
    if (request.scope === "state" && request.request_type === "state_read") {
      const key = request.payload?.key;
      return successResponse(key && key in state ? state[key] : null);
    }
    if (request.scope === "state" && request.request_type === "state_write") {
      const key = request.payload?.key;
      if (key) state[key] = request.payload?.value ?? null;
      return successResponse(null);
    }
    return successResponse(null);
  });
}

describe("StatusWidget", () => {
  beforeEach(() => {
    resetWidgetMocks();
  });

  afterEach(() => vi.useRealTimers());

  it("renders title and default habits", async () => {
    mockStatusResponses(null, false);
    renderWithProviders(<StatusWidget widgetId="status-test" />);

    expect(screen.getByText("Habit Tracker")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByText("Habit 1")).toBeInTheDocument();
    });
  });

  it("loads habits from gateway state", async () => {
    const state = JSON.stringify({
      date: todayString(),
      habits: [{ id: "h1", title: "Read", note: "", done: false }],
      streak: 5,
      lastCompletedDate: null,
    });
    mockStatusResponses(state, false);
    renderWithProviders(<StatusWidget widgetId="status-test" />);

    await waitFor(() => {
      expect(screen.getByText("Read")).toBeInTheDocument();
    });
    expect(screen.getByText("5")).toBeInTheDocument();
  });

  it("toggles a habit and saves state", async () => {
    mockStatusResponses(null, false);
    renderWithProviders(<StatusWidget widgetId="status-test" />);

    await waitFor(() => {
      expect(screen.getByText("Habit 1")).toBeInTheDocument();
    });

    const checkbox = screen.getAllByRole("checkbox")[0];
    await userEvent.click(checkbox);

    await waitFor(() => {
      const writeCalls = mockTauriApi.widgetGatewayRequest.mock.calls.filter(
        (call) => call[0].request_type === "state_write"
      );
      expect(writeCalls.length).toBeGreaterThan(0);
    });
  });

  it("shows focus badge when focus is active", async () => {
    mockStatusResponses(null, true);
    renderWithProviders(<StatusWidget widgetId="status-test" />);

    await waitFor(() => {
      expect(screen.getByText("Focus")).toBeInTheDocument();
    });
  });

  it("uses the local date and resets completed habits when the day changes", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2025, 0, 1, 23, 59, 55));
    mockStatusResponses(null, false);
    renderWithProviders(<StatusWidget widgetId="status-test" />);
    await act(async () => {});
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    await act(async () => {});
    expect(screen.getAllByRole("checkbox")[0]).toBeChecked();
    const writes = () => mockTauriApi.widgetGatewayRequest.mock.calls
      .filter(([request]) => request.request_type === "state_write");
    expect(JSON.parse(writes()[writes().length - 1][0].payload.value).date).toBe("2025-01-01");
    await act(async () => vi.advanceTimersByTime(10_000));
    expect(screen.getAllByRole("checkbox")[0]).not.toBeChecked();
    expect(JSON.parse(writes()[writes().length - 1][0].payload.value).date).toBe("2025-01-02");
  });

  it("preserves a legacy UTC habit state dated one day ahead of local time", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2025, 0, 1, 23, 30));
    const legacyUtcState = JSON.stringify({
      date: "2025-01-02",
      habits: [{ id: "h1", title: "Read", note: "", done: true }],
      streak: 3,
      lastCompletedDate: "2025-01-02",
    });
    mockStatusResponses(legacyUtcState);
    renderWithProviders(<StatusWidget widgetId="status-test" />);
    await act(async () => {});
    expect(screen.getByRole("checkbox", { name: "Read" })).toBeChecked();
    expect(screen.getByText("3")).toBeInTheDocument();
  });
});
