import { describe, it, expect, beforeEach } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {
  mockTauriApi,
  renderWithProviders,
  resetWidgetMocks,
  mockGatewayState,
  successResponse,
} from "./test-utils";
import NoteWidget from "../NoteWidget";
import {
  readCapturedNotes,
  readSeenCapturedNoteIds,
  reconcileCapturedNoteTargets,
  saveCapturedNote,
} from "../quickCaptureNotes";

describe("NoteWidget", () => {
  beforeEach(() => {
    resetWidgetMocks();
    localStorage.clear();
  });

  it("renders title and empty state", async () => {
    mockGatewayState({ notes: null, notes_backup: null });
    renderWithProviders(<NoteWidget widgetId="note-test" />);

    expect(screen.getByText("Note")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByText("No notes yet. Create your first one.")).toBeInTheDocument();
    });
  });

  it("loads notes from gateway state", async () => {
    const notes = JSON.stringify([
      { id: "n1", content: "First note", updatedAt: new Date().toISOString() },
    ]);
    mockGatewayState({ notes, notes_backup: notes });
    renderWithProviders(<NoteWidget widgetId="note-test" />);

    await waitFor(() => {
      expect(screen.getAllByText("First note").length).toBeGreaterThanOrEqual(1);
    });
  });

  it("adds a new note", async () => {
    mockGatewayState({ notes: null, notes_backup: null });
    renderWithProviders(<NoteWidget widgetId="note-test" />);

    await waitFor(() => {
      expect(screen.getByText("No notes yet. Create your first one.")).toBeInTheDocument();
    });

    await userEvent.click(screen.getByRole("button", { name: "Add note" }));

    await waitFor(() => {
      expect(mockTauriApi.widgetGatewayRequest).toHaveBeenCalled();
    });
    const writeCalls = mockTauriApi.widgetGatewayRequest.mock.calls.filter(
      (call) => call[0].request_type === "state_write"
    );
    expect(writeCalls.length).toBeGreaterThan(0);
  });

  it("enables auto blur for the current widget", async () => {
    const onAutoBlurChanged = vi.fn();
    window.addEventListener("timelens-widget-auto-blur-changed", onAutoBlurChanged);
    mockGatewayState({ notes: null, notes_backup: null });
    renderWithProviders(<NoteWidget widgetId="note-test" />);

    await screen.findByText("No notes yet. Create your first one.");
    await userEvent.click(screen.getByRole("button", { name: "Auto-blur when unfocused" }));

    expect(localStorage.getItem("note-test-auto-blur")).toBe("1");
    expect(onAutoBlurChanged).toHaveBeenCalledWith(expect.objectContaining({
      detail: { widgetId: "note-test", enabled: true },
    }));
    window.removeEventListener("timelens-widget-auto-blur-changed", onAutoBlurChanged);
  });

  it("saves edited note content when Save is clicked", async () => {
    const notes = JSON.stringify([
      { id: "n1", content: "First note", updatedAt: new Date().toISOString() },
    ]);
    mockGatewayState({ notes, notes_backup: notes });
    renderWithProviders(<NoteWidget widgetId="note-test" />);

    const editor = await screen.findByRole("textbox");
    await userEvent.type(editor, " updated");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      const writeCalls = mockTauriApi.widgetGatewayRequest.mock.calls.filter(
        (call) => call[0].request_type === "state_write"
      );
      expect(writeCalls).toHaveLength(2);
    });
    expect(screen.getByText(/^Saved at/)).toBeInTheDocument();
  });

  it("deletes the current note", async () => {
    const notes = JSON.stringify([
      { id: "n1", content: "First note", updatedAt: new Date().toISOString() },
    ]);
    mockGatewayState({ notes, notes_backup: notes });
    renderWithProviders(<NoteWidget widgetId="note-test" />);

    await waitFor(() => {
      expect(screen.getAllByText("First note").length).toBeGreaterThanOrEqual(1);
    });

    await userEvent.click(screen.getByRole("button", { name: "Delete current note" }));

    await waitFor(() => {
      expect(screen.getByText("No notes yet. Create your first one.")).toBeInTheDocument();
    });
  });

  it("saves the current draft before creating or selecting another note", async () => {
    const notes = JSON.stringify([
      { id: "n1", content: "First", updatedAt: new Date().toISOString() },
      { id: "n2", content: "Second", updatedAt: new Date().toISOString() },
    ]);
    mockGatewayState({ notes, notes_backup: notes });
    renderWithProviders(<NoteWidget widgetId="note-test" />);
    const editor = await screen.findByRole("textbox");
    fireEvent.change(editor, { target: { value: "First edited" } });
    fireEvent.click(screen.getByRole("button", { name: /Second/ }));
    await waitFor(() => expect(editor).toHaveValue("Second"));
    fireEvent.change(editor, { target: { value: "Second edited" } });
    fireEvent.click(screen.getByRole("button", { name: "Add note" }));
    await waitFor(() => expect(editor).toHaveValue(""));
    fireEvent.click(screen.getByRole("button", { name: /First edited/ }));
    await waitFor(() => expect(editor).toHaveValue("First edited"));
    fireEvent.click(screen.getByRole("button", { name: /Second edited/ }));
    await waitFor(() => expect(editor).toHaveValue("Second edited"));
    const writes = mockTauriApi.widgetGatewayRequest.mock.calls
      .filter(([request]) => request.request_type === "state_write" && request.payload.key === "notes");
    expect(JSON.parse(writes[writes.length - 1][0].payload.value)).toEqual(expect.arrayContaining([
      expect.objectContaining({ id: "n1", content: "First edited" }),
      expect.objectContaining({ id: "n2", content: "Second edited" }),
    ]));
  });

  it("keeps the latest requested note selected when saves resolve slowly", async () => {
    const notes = JSON.stringify([
      { id: "n1", content: "First", updatedAt: new Date().toISOString() },
      { id: "n2", content: "Second", updatedAt: new Date().toISOString() },
      { id: "n3", content: "Third", updatedAt: new Date().toISOString() },
    ]);
    let releaseFirstWrite!: () => void;
    let notifyFirstWrite!: () => void;
    const firstWriteStarted = new Promise<void>((resolve) => { notifyFirstWrite = resolve; });
    let holdFirstWrite = true;
    mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: {
      request_type?: string;
      payload?: { key?: string };
    }) => {
      if (request.request_type === "state_read") {
        return successResponse(notes);
      }
      if (request.request_type === "state_write" && request.payload?.key === "notes" && holdFirstWrite) {
        holdFirstWrite = false;
        notifyFirstWrite();
        await new Promise<void>((resolve) => { releaseFirstWrite = resolve; });
      }
      return successResponse(null);
    });
    renderWithProviders(<NoteWidget widgetId="note-test" />);
    const editor = await screen.findByRole("textbox");
    await userEvent.click(screen.getByRole("button", { name: /Second/ }));
    await firstWriteStarted;
    await userEvent.click(screen.getByRole("button", { name: /Third/ }));
    releaseFirstWrite();
    await waitFor(() => expect(editor).toHaveValue("Third"));
  });

  it("imports captures made while closed without restoring deleted captures", async () => {
    saveCapturedNote("Captured while closed");
    mockGatewayState({ notes: null, notes_backup: null });
    const first = renderWithProviders(<NoteWidget widgetId="note-test" />);
    expect(await screen.findByDisplayValue("Captured while closed")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Delete current note" }));
    await screen.findByText("No notes yet. Create your first one.");
    first.unmount();
    renderWithProviders(<NoteWidget widgetId="note-test" />);
    await screen.findByText("No notes yet. Create your first one.");
    expect(screen.queryByDisplayValue("Captured while closed")).not.toBeInTheDocument();
  });

  it("imports legacy quick notes and preserves a draft during live capture", async () => {
    localStorage.setItem("capture-test-quick-notes", JSON.stringify(["Earlier capture"]));
    const initial = JSON.stringify([{ id: "n1", content: "Existing", updatedAt: new Date().toISOString() }]);
    mockGatewayState({ notes: initial, notes_backup: initial });
    renderWithProviders(<NoteWidget widgetId="note-test" />);
    const editor = await screen.findByDisplayValue("Existing");
    await screen.findByRole("button", { name: /Earlier capture/ });
    fireEvent.change(editor, { target: { value: "Draft in progress" } });
    const note = saveCapturedNote("New capture");
    fireEvent(window, new CustomEvent("timelens-notes-changed", { detail: note }));
    await screen.findByRole("button", { name: /New capture/ });
    expect(editor).toHaveValue("Draft in progress");
  });

  it("retains a capture until all existing note widgets have imported it", async () => {
    saveCapturedNote("Shared capture", ["note-one", "note-two"]);
    mockGatewayState({ notes: null, notes_backup: null });
    const first = renderWithProviders(<NoteWidget widgetId="note-one" />);
    await screen.findByDisplayValue("Shared capture");
    await waitFor(() => expect(readCapturedNotes("note-two")).toHaveLength(1));
    first.unmount();
    mockGatewayState({ notes: null, notes_backup: null });
    renderWithProviders(<NoteWidget widgetId="note-two" />);
    await screen.findByDisplayValue("Shared capture");
    await waitFor(() => expect(readCapturedNotes()).toHaveLength(0));
  });

  it("keeps an unscoped recovery capture available to each note widget", async () => {
    saveCapturedNote("Recovery capture");
    mockGatewayState({ notes: null, notes_backup: null });
    const first = renderWithProviders(<NoteWidget widgetId="note-one" />);
    await screen.findByDisplayValue("Recovery capture");
    expect(readCapturedNotes("note-two")).toHaveLength(1);
    first.unmount();

    mockGatewayState({ notes: null, notes_backup: null });
    renderWithProviders(<NoteWidget widgetId="note-two" />);
    await screen.findByDisplayValue("Recovery capture");
    expect(readCapturedNotes("note-two")).toHaveLength(1);
  });

  it("bounds capture storage, seen history, and orphaned targets", () => {
    for (let index = 0; index < 105; index += 1) {
      saveCapturedNote(`Capture ${index}`, ["deleted-note-widget"]);
    }
    expect(readCapturedNotes()).toHaveLength(100);

    localStorage.setItem("note-test-captured-note-ids", JSON.stringify(
      Array.from({ length: 600 }, (_, index) => `capture-${index}`)
    ));
    expect(readSeenCapturedNoteIds("note-test").size).toBe(500);

    reconcileCapturedNoteTargets([]);
    expect(readCapturedNotes("new-note-widget")).toHaveLength(100);
    expect(readCapturedNotes()[0].targets).toEqual([]);
  });

  it("does not evict saved captures when rejecting an oversized capture", () => {
    saveCapturedNote("Keep this recovery copy");
    expect(() => saveCapturedNote("x".repeat(1.1 * 1024 * 1024))).toThrow(
      "Captured note exceeds the local recovery storage limit"
    );
    expect(readCapturedNotes()).toEqual([
      expect.objectContaining({ content: "Keep this recovery copy" }),
    ]);
  });

  it("keeps a capture available if saving the imported note fails", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    saveCapturedNote("Keep this note");
    mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { request_type?: string }) => {
      if (request.request_type === "state_write") throw new Error("storage unavailable");
      return { request_id: "r1", status: "success", payload: null };
    });
    renderWithProviders(<NoteWidget widgetId="note-test" />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not save changes");
    expect(readCapturedNotes()).toEqual([expect.objectContaining({ content: "Keep this note" })]);
    error.mockRestore();
  });
});
