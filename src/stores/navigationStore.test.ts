import { beforeEach, describe, expect, it } from "vitest";
import { useNavigationStore } from "./navigationStore";

describe("navigation customization", () => {
  beforeEach(() => {
    useNavigationStore.getState().reset();
  });

  it("persists visibility and ordering while keeping Settings available", () => {
    const state = useNavigationStore.getState();
    state.move("/dashboard", 1);
    state.toggle("/dashboard");
    state.toggle("/settings");
    expect(useNavigationStore.getState().order[1]).toBe("/dashboard");
    expect(useNavigationStore.getState().hidden).toEqual(["/dashboard"]);
    expect(JSON.parse(localStorage.getItem("timelens-navigation")!).state.hidden).toEqual(["/dashboard"]);
  });

  it("normalizes persisted data and restores missing pages", async () => {
    localStorage.setItem("timelens-navigation", JSON.stringify({
      state: { order: ["/focus", "/focus", "/invalid"], hidden: ["/settings", "/focus"] },
      version: 0,
    }));
    await useNavigationStore.persist.rehydrate();
    const state = useNavigationStore.getState();
    expect(state.order[0]).toBe("/focus");
    expect(state.order.filter((item) => item === "/focus")).toHaveLength(1);
    expect(state.order).toContain("/dashboard");
    expect(state.order).not.toContain("/invalid");
    expect(state.hidden).toEqual(["/focus"]);
  });
});
