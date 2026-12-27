import { describe, it, expect, beforeEach, vi } from "vitest";
import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { mockTauriApi, renderWithProviders, resetWidgetMocks } from "./test-utils";
import QuickCaptureWidget from "../QuickCaptureWidget";
import { readCapturedNotes } from "../quickCaptureNotes";

describe("QuickCaptureWidget", () => {
  beforeEach(() => {
    resetWidgetMocks();
    localStorage.clear();
  });

  it("renders in todo mode", async () => {
    renderWithProviders(<QuickCaptureWidget widgetId="capture-test" />);

    expect(screen.getByText("Quick Capture")).toBeInTheDocument();
    expect(screen.getByPlaceholderText("Add a quick task…")).toBeInTheDocument();
  });

  it("switches to note mode", async () => {
    renderWithProviders(<QuickCaptureWidget widgetId="capture-test" />);

    await userEvent.click(screen.getByRole("button", { name: "Note" }));

    await waitFor(() => {
      expect(screen.getByPlaceholderText("Jot a quick note…")).toBeInTheDocument();
    });
  });

  it("adds a quick todo through gateway", async () => {
    mockTauriApi.widgetGatewayRequest.mockResolvedValue({
      request_id: "r1",
      status: "success",
      payload: { id: 1, content: "Quick task", done: false },
    });
    renderWithProviders(<QuickCaptureWidget widgetId="capture-test" />);

    const textarea = screen.getByPlaceholderText("Add a quick task…");
    await userEvent.type(textarea, "Quick task");
    await userEvent.click(screen.getByRole("button", { name: "Add todo" }));

    await waitFor(() => {
      expect(mockTauriApi.widgetGatewayRequest).toHaveBeenCalled();
    });
    const request = mockTauriApi.widgetGatewayRequest.mock.calls.find(
      (call) => call[0].request_type === "todo_write"
    )?.[0];
    expect(request).toMatchObject({
      scope: "todo:write",
      payload: { action: "add", content: "Quick task" },
    });
  });

  it("persists captured notes for note widgets opened later", async () => {
    mockTauriApi.getAllWidgets.mockResolvedValue([
      { id: "note-one", widget_type: "note" },
      { id: "clock-one", widget_type: "clock" },
    ]);
    renderWithProviders(<QuickCaptureWidget widgetId="capture-test" />);
    await userEvent.click(screen.getByRole("button", { name: "Note" }));
    await userEvent.type(screen.getByPlaceholderText("Jot a quick note…"), "Offline capture");
    await userEvent.click(screen.getByRole("button", { name: "Save note" }));
    expect(readCapturedNotes()).toEqual([expect.objectContaining({ content: "Offline capture", targets: ["note-one"] })]);
    expect(mockTauriApi.emit).toHaveBeenCalledWith(
      "timelens-notes-changed",
      expect.objectContaining({ source: "capture-test", content: "Offline capture" }),
    );
  });

  it("saves a recovery copy when note-widget enumeration fails", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    mockTauriApi.getAllWidgets
      .mockRejectedValueOnce(new Error("widget list unavailable"))
      .mockRejectedValueOnce(new Error("widget list unavailable"));
    renderWithProviders(<QuickCaptureWidget widgetId="capture-test" />);
    await userEvent.click(screen.getByRole("button", { name: "Note" }));
    const input = screen.getByPlaceholderText("Jot a quick note…");
    await userEvent.type(input, "Keep this capture");
    await userEvent.click(screen.getByRole("button", { name: "Save note" }));
    expect(readCapturedNotes()).toEqual([
      expect.objectContaining({ content: "Keep this capture", targets: [] }),
    ]);
    error.mockRestore();
  });

  it("does not let stale mount enumeration overwrite capture targets", async () => {
    let releaseMountEnumeration!: (widgets: Array<{ id: string; widget_type: string }>) => void;
    const pendingMountEnumeration = new Promise<Array<{ id: string; widget_type: string }>>((resolve) => {
      releaseMountEnumeration = resolve;
    });
    mockTauriApi.getAllWidgets
      .mockReturnValueOnce(pendingMountEnumeration)
      .mockResolvedValueOnce([{ id: "live-note", widget_type: "note" }]);
    renderWithProviders(<QuickCaptureWidget widgetId="capture-test" />);
    await waitFor(() => expect(mockTauriApi.getAllWidgets).toHaveBeenCalledTimes(1));

    await userEvent.click(screen.getByRole("button", { name: "Note" }));
    await userEvent.type(screen.getByPlaceholderText("Jot a quick note…"), "Targeted capture");
    await userEvent.click(screen.getByRole("button", { name: "Save note" }));
    await waitFor(() => expect(readCapturedNotes()).toEqual([
      expect.objectContaining({ content: "Targeted capture", targets: ["live-note"] }),
    ]));

    releaseMountEnumeration([]);
    await pendingMountEnumeration;
    await waitFor(() => expect(readCapturedNotes()).toEqual([
      expect.objectContaining({ content: "Targeted capture", targets: ["live-note"] }),
    ]));
  });

  it("does not leave a saved todo available for duplicate submission when notification fails", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    mockTauriApi.widgetGatewayRequest.mockResolvedValue({
      request_id: "r1", status: "success", payload: { id: 1, content: "Task", done: false },
    });
    mockTauriApi.emit.mockRejectedValueOnce(new Error("notification failed"));
    renderWithProviders(<QuickCaptureWidget widgetId="capture-test" />);
    const input = screen.getByPlaceholderText("Add a quick task…");
    await userEvent.type(input, "Task");
    await userEvent.click(screen.getByRole("button", { name: "Add todo" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Saved, but other windows could not be notified.");
    expect(input).toHaveValue("");
    expect(screen.getByRole("button", { name: "Add todo" })).toBeDisabled();
    error.mockRestore();
  });
});
