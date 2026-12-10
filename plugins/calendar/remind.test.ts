import { describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { followReminders } from "./remind";

type Toast = [string, { action: { label: string; run: () => void }; ms?: number }];

const CALL = "https://telemost.yandex.ru/j/123";

function follow() {
  const handlers: Record<string, (payload: unknown) => void> = {};
  const toast = vi.fn();
  const showPage = vi.fn();
  const openLink = vi.fn();
  const ctx = {
    t: (text: { ru: string }) => text.ru,
    onBackend: (event: string, run: (payload: unknown) => void) => (handlers[event] = run),
    toast,
    openLink,
    mail: { showPage },
  } as unknown as PluginContext;
  followReminders(ctx);
  return { handlers, toast, showPage, openLink };
}

describe("a meeting reminder while the main window is in front", () => {
  it("is a toast whose «Открыть» shows the calendar", () => {
    const { handlers, toast, showPage, openLink } = follow();
    handlers["calendar-reminder"]!({ title: "Через 10 минут: Созвон с подрядчиком", body: "16:00–17:00 · Переговорная 3", link: null });
    expect(toast).toHaveBeenCalledOnce();
    const [text, opts] = toast.mock.calls[0] as Toast;
    expect(text).toBe("Через 10 минут: Созвон с подрядчиком — 16:00–17:00 · Переговорная 3");
    expect(opts.action.label).toBe("Открыть");
    expect(showPage).not.toHaveBeenCalled();
    opts.action.run();
    expect(showPage).toHaveBeenCalledWith("calendar");
    expect(openLink).not.toHaveBeenCalled();
  });

  it("offers «Подключиться» instead for a meeting with a call, which asks about the link first", () => {
    const { handlers, toast, showPage, openLink } = follow();
    handlers["calendar-reminder"]!({ title: "Через 10 минут: Созвон", body: "16:00–17:00", link: CALL });
    expect(toast).toHaveBeenCalledOnce();
    const [, opts] = toast.mock.calls[0] as Toast;
    expect(opts.action.label).toBe("Подключиться");
    opts.action.run();
    expect(openLink).toHaveBeenCalledWith(CALL);
    expect(showPage).not.toHaveBeenCalled();
  });
});

describe("«Подключиться» of a system notification", () => {
  it("asks about the link of the call, as the card does", () => {
    const { handlers, openLink, toast } = follow();
    handlers["calendar-join"]!({ link: CALL });
    expect(openLink).toHaveBeenCalledWith(CALL);
    expect(toast).not.toHaveBeenCalled();
  });
});
