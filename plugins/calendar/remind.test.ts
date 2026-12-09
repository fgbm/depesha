import { describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { followReminders } from "./remind";

type Toast = [string, { action: { label: string; run: () => void }; ms?: number }];

function follow() {
  const handlers: Record<string, (payload: unknown) => void> = {};
  const toast = vi.fn();
  const showPage = vi.fn();
  const ctx = {
    t: (text: { ru: string }) => text.ru,
    onBackend: (event: string, run: (payload: unknown) => void) => (handlers[event] = run),
    toast,
    mail: { showPage },
  } as unknown as PluginContext;
  followReminders(ctx);
  return { handlers, toast, showPage };
}

describe("a meeting reminder while the main window is in front", () => {
  it("is a toast whose «Открыть» shows the calendar", () => {
    const { handlers, toast, showPage } = follow();
    handlers["calendar-reminder"]!({ title: "Через 10 минут: Созвон с подрядчиком", body: "16:00–17:00 · Переговорная 3" });
    expect(toast).toHaveBeenCalledOnce();
    const [text, opts] = toast.mock.calls[0] as Toast;
    expect(text).toBe("Через 10 минут: Созвон с подрядчиком — 16:00–17:00 · Переговорная 3");
    expect(opts.action.label).toBe("Открыть");
    expect(showPage).not.toHaveBeenCalled();
    opts.action.run();
    expect(showPage).toHaveBeenCalledWith("calendar");
  });
});
