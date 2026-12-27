import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { renderWithProviders, resetWidgetMocks } from "./test-utils";
import TimerWidget from "../TimerWidget";

describe("TimerWidget", () => {
  beforeEach(() => {
    resetWidgetMocks();
    localStorage.clear();
  });

  afterEach(() => vi.useRealTimers());

  it("renders pomodoro mode by default", async () => {
    renderWithProviders(<TimerWidget widgetId="timer-test" />);

    expect(screen.getByText("Timer")).toBeInTheDocument();
    expect(screen.getByText("Pomodoro")).toBeInTheDocument();
    expect(screen.getByText("25:00")).toBeInTheDocument();
  });

  it("switches to countdown mode", async () => {
    renderWithProviders(<TimerWidget widgetId="timer-test" />);

    await userEvent.click(screen.getByRole("button", { name: "Countdown" }));

    await waitFor(() => {
      expect(screen.getByText("Countdown")).toHaveClass("text-accent-blue");
    });
  });

  it("toggles timer running state", async () => {
    renderWithProviders(<TimerWidget widgetId="timer-test" />);

    const startButton = screen.getByRole("button", { name: "Start" });
    await userEvent.click(startButton);

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Pause" })).toBeInTheDocument();
    });
  });

  it("rejects invalid countdown durations and restores a valid preset", () => {
    renderWithProviders(<TimerWidget widgetId="timer-test" />);
    fireEvent.click(screen.getByRole("button", { name: "Countdown" }));
    const input = screen.getByRole("spinbutton", { name: "min" });
    for (const value of ["", "0", "1000", "1.5"]) {
      fireEvent.change(input, { target: { value } });
      expect(screen.getByRole("button", { name: "Start" })).toBeDisabled();
      expect(input).toHaveAttribute("aria-invalid", "true");
    }
    fireEvent.click(screen.getByRole("button", { name: "15m" }));
    expect(screen.getByRole("button", { name: "Start" })).toBeEnabled();
    expect(screen.getByText("15:00")).toBeInTheDocument();
  });

  it("keeps presets separate for each widget", () => {
    const first = renderWithProviders(<TimerWidget widgetId="first" />);
    fireEvent.click(screen.getByRole("button", { name: "Countdown" }));
    fireEvent.click(screen.getByRole("button", { name: "45m" }));
    first.unmount();
    const second = renderWithProviders(<TimerWidget widgetId="second" />);
    fireEvent.click(screen.getByRole("button", { name: "Countdown" }));
    expect(screen.getByRole("spinbutton", { name: "min" })).toHaveValue(25);
    second.unmount();
    renderWithProviders(<TimerWidget widgetId="first" />);
    fireEvent.click(screen.getByRole("button", { name: "Countdown" }));
    expect(screen.getByRole("spinbutton", { name: "min" })).toHaveValue(45);
  });

  it("cancels the pending pomodoro phase change on reset", () => {
    vi.useFakeTimers();
    renderWithProviders(<TimerWidget widgetId="timer-test" />);
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    act(() => vi.advanceTimersByTime(25 * 60 * 1000));
    expect(screen.getByText("Pomodoro complete! Take a break.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Reset" }));
    act(() => vi.advanceTimersByTime(4000));
    expect(screen.getByText("25:00")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Work" })).toHaveClass("text-accent-blue");
  });

  it("restarts a completed countdown from its selected duration", () => {
    vi.useFakeTimers();
    renderWithProviders(<TimerWidget widgetId="timer-test" />);
    fireEvent.click(screen.getByRole("button", { name: "Countdown" }));
    fireEvent.change(screen.getByRole("spinbutton", { name: "min" }), { target: { value: "1" } });
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    act(() => vi.advanceTimersByTime(60_000));
    expect(screen.getByText("Time is up!")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    expect(screen.getByText("01:00")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pause" })).toBeInTheDocument();
  });

  it("clears the completion message when a new duration is selected", () => {
    vi.useFakeTimers();
    renderWithProviders(<TimerWidget widgetId="timer-test" />);
    fireEvent.click(screen.getByRole("button", { name: "Countdown" }));
    fireEvent.change(screen.getByRole("spinbutton", { name: "min" }), { target: { value: "1" } });
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    act(() => vi.advanceTimersByTime(60_000));
    expect(screen.getByText("Time is up!")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "15m" }));
    expect(screen.queryByText("Time is up!")).not.toBeInTheDocument();
    expect(screen.getByText("15:00")).toBeInTheDocument();
  });
});
