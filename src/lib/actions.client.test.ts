// @vitest-environment jsdom
// The undo as the browser runs it: there `$state` wraps what it is given, which the tests in Node do not see.
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("./testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("./testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("./testing").then((m) => m.appModule));
vi.mock("./api", async (orig) => ({ ...(await orig<object>()), api: (await import("./testing")).api }));
vi.mock("./theme", async (orig) => ({ ...(await orig<object>()), applyTheme: () => {} }));

import { AppStore } from "./store.svelte";
import { flush, resetFakes } from "./testing";

beforeEach(() => resetFakes());

describe("an offer to take something back", () => {
  it("is nothing to «z» once its time ran out", async () => {
    vi.useFakeTimers();
    try {
      const s = new AppStore();
      const run = vi.fn(async () => {});
      s.actions.offer("Ответ", run, 10_000);
      vi.advanceTimersByTime(10_001);
      await s.actions.undo();
      expect(run).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("is taken back once, by the toast's button and «z» in either order", async () => {
    const s = new AppStore();
    const run = vi.fn(async () => {});
    s.actions.offer("Ответ", run);
    s.ui.toasts.at(-1)!.action!.run();
    await flush();
    await s.actions.undo();
    expect(run).toHaveBeenCalledTimes(1);

    s.actions.offer("Ответ", run);
    const button = s.ui.toasts.at(-1)!.action!;
    await s.actions.undo();
    button.run();
    await flush();
    expect(run).toHaveBeenCalledTimes(2);
  });
});
