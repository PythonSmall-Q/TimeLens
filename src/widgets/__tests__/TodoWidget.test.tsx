import { describe, it, expect, beforeEach } from "vitest";
import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
// Import test-utils first so its vi.mock registrations apply before the widget
// imports the real Tauri API modules.
import {
  mockTauriApi,
  renderWithProviders,
  resetWidgetMocks,
  successResponse,
} from "./test-utils";
import TodoWidget from "../TodoWidget";

function mockTodoResponses(todos: unknown[] = [], goals: unknown[] = [], progress: unknown[] = []) {
  mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { scope?: string; request_type?: string; payload?: Record<string, unknown> }) => {
    if (request.scope === "todos") {
      return successResponse(todos);
    }
    if (request.scope === "goals") {
      return successResponse({ goals, progress });
    }
    if (request.request_type === "todo_write" && request.payload?.action === "add") {
      return successResponse({ id: 3, content: request.payload.content, done: false });
    }
    if (request.request_type === "todo_write") {
      return successResponse(null);
    }
    return successResponse(null);
  });
}

describe("TodoWidget", () => {
  beforeEach(() => {
    resetWidgetMocks();
  });

  it("renders title and empty state", async () => {
    mockTodoResponses([], [], []);
    renderWithProviders(<TodoWidget widgetId="todo-test" />);

    expect(screen.getByText("Todo")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByText("All done! 🎉")).toBeInTheDocument();
    });
  });

  it("loads and displays todos from gateway", async () => {
    mockTodoResponses(
      [
        { id: 1, content: "Buy milk", done: false },
        { id: 2, content: "Walk dog", done: true },
      ],
      [],
      []
    );
    renderWithProviders(<TodoWidget widgetId="todo-test" />);

    await waitFor(() => {
      expect(screen.getByText("Buy milk")).toBeInTheDocument();
    });
    expect(screen.getByText("Walk dog")).toBeInTheDocument();
    expect(screen.getByText("1 remaining")).toBeInTheDocument();
  });

  it("adds a new todo through the gateway", async () => {
    mockTodoResponses([], [], []);

    renderWithProviders(<TodoWidget widgetId="todo-test" />);
    await waitFor(() => {
      expect(screen.getByPlaceholderText("Add a task…")).toBeInTheDocument();
    });

    const input = screen.getByPlaceholderText("Add a task…");
    await userEvent.type(input, "New task");
    await userEvent.click(screen.getByRole("button", { name: "Add todo" }));

    await waitFor(() => {
      const request = mockTauriApi.widgetGatewayRequest.mock.calls.find(
        (call) => call[0].request_type === "todo_write" && call[0].payload?.action === "add"
      )?.[0];
      expect(request).toMatchObject({
        scope: "todo:write",
        payload: { action: "add", content: "New task" },
      });
    });
    await waitFor(() => {
      expect(screen.getByText("New task")).toBeInTheDocument();
    });
    expect(mockTauriApi.emit).toHaveBeenCalledWith("timelens-todos-changed", { source: "todo-test" });
  });

  it("toggles a todo when checkbox is clicked", async () => {
    mockTodoResponses([{ id: 1, content: "Task", done: false }], [], []);

    renderWithProviders(<TodoWidget widgetId="todo-test" />);
    await waitFor(() => {
      expect(screen.getByText("Task")).toBeInTheDocument();
    });

    const checkbox = screen.getByRole("checkbox");
    await userEvent.click(checkbox);

    await waitFor(() => {
      const request = mockTauriApi.widgetGatewayRequest.mock.calls.find(
        (call) => call[0].request_type === "todo_write" && call[0].payload?.action === "toggle"
      )?.[0];
      expect(request).toMatchObject({
        scope: "todo:write",
        payload: { action: "toggle", id: 1 },
      });
    });
    expect(mockTauriApi.emit).toHaveBeenCalledWith("timelens-todos-changed", { source: "todo-test" });
  });

  it("deletes a todo when trash button is clicked", async () => {
    mockTodoResponses([{ id: 1, content: "Task", done: false }], [], []);

    renderWithProviders(<TodoWidget widgetId="todo-test" />);
    await waitFor(() => {
      expect(screen.getByText("Task")).toBeInTheDocument();
    });

    const deleteButton = screen.getByRole("button", { name: "Delete todo" });
    await userEvent.click(deleteButton);

    await waitFor(() => {
      const request = mockTauriApi.widgetGatewayRequest.mock.calls.find(
        (call) => call[0].request_type === "todo_write" && call[0].payload?.action === "delete"
      )?.[0];
      expect(request).toMatchObject({
        scope: "todo:write",
        payload: { action: "delete", id: 1 },
      });
    });
    expect(mockTauriApi.emit).toHaveBeenCalledWith("timelens-todos-changed", { source: "todo-test" });
  });

  it("shows clear-completed button when a todo is done", async () => {
    mockTodoResponses([{ id: 1, content: "Task", done: true }], [], []);

    renderWithProviders(<TodoWidget widgetId="todo-test" />);
    await waitFor(() => {
      expect(screen.getByText("Clear completed")).toBeInTheDocument();
    });

    await userEvent.click(screen.getByText("Clear completed"));
    await waitFor(() => {
      const request = mockTauriApi.widgetGatewayRequest.mock.calls.find(
        (call) => call[0].request_type === "todo_write" && call[0].payload?.action === "delete"
      )?.[0];
      expect(request).toMatchObject({
        scope: "todo:write",
        payload: { action: "delete", id: 1 },
      });
    });
    expect(mockTauriApi.emit).toHaveBeenCalledWith("timelens-todos-changed", { source: "todo-test" });
  });

  it("refreshes on another widget's change without losing the current input", async () => {
    let todos = [{ id: 1, content: "First task", done: false }];
    mockTauriApi.widgetGatewayRequest.mockImplementation(async (request: { scope?: string }) => {
      if (request.scope === "todos") return successResponse(todos);
      if (request.scope === "goals") return successResponse({ goals: [], progress: [] });
      return successResponse(null);
    });
    renderWithProviders(<TodoWidget widgetId="todo-test" />);
    await screen.findByText("First task");
    const input = screen.getByPlaceholderText("Add a task…");
    await userEvent.type(input, "Draft");
    const listener = mockTauriApi.listenWidgetEvent.mock.calls.find(([name]) => name === "timelens-todos-changed")?.[1];
    expect(listener).toBeTypeOf("function");
    todos = [...todos, { id: 2, content: "Other window", done: false }];
    await act(async () => listener({ payload: { source: "other-widget" } }));
    expect(await screen.findByText("Other window")).toBeInTheDocument();
    expect(input).toHaveValue("Draft");
  });
});
