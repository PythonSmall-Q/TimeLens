import { describe, it, expect, beforeEach } from "vitest";
import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { mockTauriApi, renderWithProviders, resetWidgetMocks, successResponse } from "./test-utils";
import FocusCoachWidget from "../FocusCoachWidget";

describe("FocusCoachWidget", () => {
  beforeEach(() => {
    resetWidgetMocks();
  });

  it("renders inactive state", async () => {
    mockTauriApi.widgetGatewayRequest.mockResolvedValue(successResponse([]));
    renderWithProviders(<FocusCoachWidget widgetId="focus-test" />);

    expect(screen.getByText("Focus Coach")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByText("Ready to focus")).toBeInTheDocument();
    });
    expect(screen.getByRole("button", { name: "Start focus" })).toBeInTheDocument();
  });

  it("starts a focus session when clicking start", async () => {
    const today = new Date().toISOString().slice(0, 10);
    let started = false;
    mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { request_type?: string }) => {
      if (request.request_type === "focus_session_write") {
        started = true;
        return successResponse(null);
      }
      if (started) {
        return successResponse([
          {
            id: 42,
            started_at: `${today}T09:00:00`,
            ended_at: null,
            trigger_type: "manual",
            reason: "focus",
          },
        ]);
      }
      return successResponse([]);
    });
    renderWithProviders(<FocusCoachWidget widgetId="focus-test" />);

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Start focus" })).toBeInTheDocument();
    });

    await userEvent.click(screen.getByRole("button", { name: "Start focus" }));

    await waitFor(() => {
      expect(mockTauriApi.widgetGatewayRequest).toHaveBeenCalledWith(
        expect.objectContaining({
          request_type: "focus_session_write",
          payload: expect.objectContaining({ action: "start", trigger_type: "manual" }),
        })
      );
    });
    await waitFor(() => {
      expect(screen.getByText("Stop focus")).toBeInTheDocument();
    });
  });

  it("stops the active focus session", async () => {
    const today = new Date().toISOString().slice(0, 10);
    let stopped = false;
    mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { request_type?: string }) => {
      if (request.request_type === "focus_session_write") {
        stopped = true;
        return successResponse(null);
      }
      return successResponse([
        {
          id: 7,
          started_at: `${today}T09:00:00`,
          ended_at: stopped ? `${today}T10:00:00` : null,
          trigger_type: "manual",
          reason: "focus",
        },
      ]);
    });
    renderWithProviders(<FocusCoachWidget widgetId="focus-test" />);

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Stop focus" })).toBeInTheDocument();
    });

    await userEvent.click(screen.getByRole("button", { name: "Stop focus" }));

    await waitFor(() => {
      const writes = mockTauriApi.widgetGatewayRequest.mock.calls
        .map(([request]) => request as { request_type?: string; payload?: unknown })
        .filter((request) => request.request_type === "focus_session_write");
      expect(writes.length).toBeGreaterThan(0);
      expect(writes[0].payload).toMatchObject({ action: "stop", id: 7 });
    });
    expect(await screen.findByRole("button", { name: "Start focus" })).toBeInTheDocument();
    expect(mockTauriApi.widgetGatewayRequest.mock.calls.filter(([request]) => request.request_type === "query").length).toBeGreaterThan(1);
  });

  it("ignores a stale active-session refresh that resolves after stopping", async () => {
    const today = new Date().toISOString().slice(0, 10);
    let queryCount = 0;
    let notifyStaleStarted!: () => void;
    let releaseStale!: (sessions: Array<Record<string, unknown>>) => void;
    const staleStarted = new Promise<void>((resolve) => { notifyStaleStarted = resolve; });
    mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { request_type?: string }) => {
      if (request.request_type === "focus_session_write") return successResponse(null);
      queryCount += 1;
      if (queryCount === 1) {
        return successResponse([{
          id: 7,
          started_at: `${today}T09:00:00`,
          ended_at: null,
          trigger_type: "manual",
          reason: "focus",
        }]);
      }
      if (queryCount === 2) {
        notifyStaleStarted();
        return new Promise((resolve) => { releaseStale = (sessions) => resolve(successResponse(sessions)); });
      }
      return successResponse([{
        id: 7,
        started_at: `${today}T09:00:00`,
        ended_at: `${today}T10:00:00`,
        trigger_type: "manual",
        reason: "focus",
      }]);
    });
    renderWithProviders(<FocusCoachWidget widgetId="focus-test" />);
    await screen.findByRole("button", { name: "Stop focus" });
    await waitFor(() => expect(mockTauriApi.listenWidgetEvent).toHaveBeenCalled());
    const listener = mockTauriApi.listenWidgetEvent.mock.calls
      .find(([event]) => event === "focus-session-changed")?.[1] as (() => void) | undefined;
    listener?.();
    await staleStarted;
    await userEvent.click(screen.getByRole("button", { name: "Stop focus" }));
    await screen.findByRole("button", { name: "Start focus" });
    releaseStale([{
      id: 7,
      started_at: `${today}T09:00:00`,
      ended_at: null,
      trigger_type: "manual",
      reason: "focus",
    }]);
    await waitFor(() => expect(screen.getByRole("button", { name: "Start focus" })).toBeInTheDocument());
  });

  it("shows a failed focus operation even when resynchronization succeeds", async () => {
    mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { request_type?: string }) => {
      if (request.request_type === "focus_session_write") throw new Error("Cannot start focus");
      return successResponse([]);
    });
    renderWithProviders(<FocusCoachWidget widgetId="focus-test" />);
    await userEvent.click(screen.getByRole("button", { name: "Start focus" }));
    expect(await screen.findByText("Cannot start focus")).toBeInTheDocument();
  });
});
