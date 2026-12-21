import { describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { calendarConnect, calendarList, calendarStatus, eventsBetween, hear, meetingLetter, onAnswered, type Span } from "./events";

const span: Span = { events: [], failed: [{ account_id: "a", calendar: null, href: null, error: { kind: "network", message: "нет связи" } }], calendars: [] };
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => span);
const ctx = { backend } as unknown as PluginContext;

describe("the meetings of a span of time", () => {
  it("asks the backend for the window in unix seconds and hands back its answer", async () => {
    await expect(eventsBetween(ctx, 1_796_590_800, 1_797_195_600)).resolves.toBe(span);
    expect(backend).toHaveBeenCalledTimes(1);
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: 1_796_590_800, to: 1_797_195_600 });
    await eventsBetween(ctx, 1_796_590_800, 1_797_195_600, true, true);
    expect(backend).toHaveBeenLastCalledWith("calendar_events", { from: 1_796_590_800, to: 1_797_195_600, keep: true, retry: true });
  });
});

describe("the calendars of the mailboxes", () => {
  it("are asked by the names the backend's commands take", async () => {
    backend.mockClear();
    await calendarStatus(ctx);
    await calendarConnect(ctx, "y", "abcdefghijklmnop");
    await calendarList(ctx, "y");
    expect(backend.mock.calls).toEqual([
      ["calendar_status"],
      ["calendar_connect", { accountId: "y", password: "abcdefghijklmnop" }],
      ["calendar_list", { accountId: "y" }],
    ]);
  });
});

describe("the invitation letter of a meeting", () => {
  it("is asked by the mailbox and the meeting's UID", async () => {
    backend.mockClear();
    await meetingLetter(ctx, "a", "r1@example.org");
    expect(backend.mock.calls).toEqual([["meeting_letter", { accountId: "a", uid: "r1@example.org" }]]);
  });

  it("is told answered once to the plugin, and to each grid until it goes", () => {
    const heard: (() => void)[] = [];
    const plugin = { onBackend: vi.fn((_event: string, run: () => void) => heard.push(run)) } as unknown as PluginContext;
    const [first, second] = [vi.fn(), vi.fn()];
    const stop = onAnswered(plugin, first);
    onAnswered(plugin, second);
    expect(plugin.onBackend).toHaveBeenCalledOnce();
    expect(plugin.onBackend).toHaveBeenCalledWith("meeting-answered", expect.any(Function));
    stop();
    heard.forEach((run) => run());
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledOnce();
  });
});

describe("the events of the backend", () => {
  it("are subscribed once for the plugin to each, and each is heard by its own runs only", () => {
    const heard = new Map<string, () => void>();
    const plugin = { onBackend: vi.fn((event: string, run: () => void) => heard.set(event, run)) } as unknown as PluginContext;
    const [answered, changed, again] = [vi.fn(), vi.fn(), vi.fn()];
    hear(plugin, "meeting-answered", answered);
    hear(plugin, "counters-changed", changed);
    hear(plugin, "counters-changed", again);
    expect(plugin.onBackend).toHaveBeenCalledTimes(2);
    heard.get("counters-changed")?.();
    expect(changed).toHaveBeenCalledOnce();
    expect(again).toHaveBeenCalledOnce();
    expect(answered).not.toHaveBeenCalled();
  });
});
