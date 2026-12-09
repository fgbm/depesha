// @vitest-environment jsdom
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";

const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

import { flushSync, mount, unmount } from "svelte";
import type { PluginContext } from "@depesha/plugin-api";
import Grid from "./Grid.svelte";
import type { Range } from "./bar";
import type { Event, Span, Wall } from "./events";

vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
vi.stubGlobal("IntersectionObserver", class { observe() {} unobserve() {} disconnect() {} });

const wall = (iso: string): Wall => {
  const d = new Date(iso);
  return { year: d.getUTCFullYear(), month: d.getUTCMonth() + 1, day: d.getUTCDate(), hour: d.getUTCHours(), minute: d.getUTCMinutes(), all_day: false, zone: "UTC", offset: 0 };
};

const event = (id: string, from: string, to: string, over: Partial<Event> = {}): Event => ({
  account_id: "a", id, change_key: null, uid: null, title: id, start: wall(from), end: wall(to), all_day: false,
  location: null, organizer: null, mine: "accepted", cancelled: false, ...over,
});

function fakeContext(span: Span, accounts: { id: string; ews: unknown }[]) {
  const backend = vi.fn(async (command: string) => (command === "accounts" ? accounts : span));
  const ctx = {
    lang: () => "ru",
    t: (text: { ru: string }, params: Record<string, string> = {}) => text.ru.replace(/\{(\w+)\}/g, (_, k) => params[k]),
    workTime: () => ({ day: { h: 9, m: 0 }, evening: { h: 18, m: 0 }, days: [1, 2, 3, 4, 5] }),
    backend,
    fail: vi.fn(),
    mail: { accountColor: () => "#3f7cc4", accounts: () => [{ id: "a", email: "me@example.com", display_name: "", label: "Работа" }] },
  } as unknown as PluginContext;
  return { ctx, backend };
}

let target: HTMLElement;
let shown: ReturnType<typeof mount> | undefined;
afterEach(() => {
  if (shown) unmount(shown);
  shown = undefined;
  target?.remove();
  vi.useRealTimers();
});

async function open(span: Span, accounts: { id: string; ews: unknown }[] = [{ id: "a", ews: {} }]) {
  vi.useFakeTimers({ now: new Date(2026, 11, 9, 12, 0), toFake: ["setTimeout", "clearTimeout", "Date"] });
  const { ctx, backend } = fakeContext(span, accounts);
  const ranges: Range[] = [];
  target = document.createElement("div");
  document.body.append(target);
  shown = mount(Grid, { target, props: { ctx, view: "timeGridWeek", date: undefined, onrange: (r: Range) => ranges.push(r) } });
  flushSync();
  await vi.advanceTimersByTimeAsync(250);
  flushSync();
  return { backend, ranges };
}

describe("the week grid", () => {
  it("asks for the meetings of the week it shows, from Monday", async () => {
    const { backend, ranges } = await open({ events: [], failed: [] });
    expect(ranges.at(-1)).toEqual({ start: new Date(2026, 11, 7), end: new Date(2026, 11, 14) });
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: new Date(2026, 11, 7).getTime() / 1000, to: new Date(2026, 11, 14).getTime() / 1000 });
  });

  it("draws the meetings it got, with their kind, and leaves declined ones out", async () => {
    await open({
      events: [
        event("Планёрка", "2026-12-09T07:00Z", "2026-12-09T08:00Z"),
        event("Ретро", "2026-12-10T07:00Z", "2026-12-10T08:00Z", { mine: "unanswered" }),
        event("Отказ", "2026-12-11T07:00Z", "2026-12-11T08:00Z", { mine: "declined" }),
      ],
      failed: [],
    });
    const titles = [...target.querySelectorAll(".ec-event b")].map((b) => b.textContent);
    expect(titles.sort()).toEqual(["Планёрка", "Ретро"]);
    const ask = [...target.querySelectorAll(".ec-event")].find((e) => e.textContent?.includes("Ретро"));
    expect(ask?.classList.contains("ask")).toBe(true);
    expect(ask?.getAttribute("style")).toContain("--c: #3f7cc4");
    expect(target.querySelector(".ec-col-head.ec-sat")?.classList.contains("off")).toBe(true);
    expect(target.querySelector(".ec-col-head.ec-mon")?.classList.contains("off")).toBe(false);
  });

  it("says which mailbox did not answer, and asks again", async () => {
    const { backend } = await open({ events: [], failed: [{ account_id: "a", error: { kind: "network", message: "нет связи" } }] });
    expect(target.textContent).toContain("Ящик Работа не ответил: нет связи");
    const retry = [...target.querySelectorAll("button")].find((b) => b.textContent === "Повторить");
    retry?.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(backend.mock.calls.filter(([c]) => c === "calendar_events")).toHaveLength(2);
  });

  it("explains an empty grid when no mailbox is Exchange", async () => {
    await open({ events: [], failed: [] }, [{ id: "a", ews: null }]);
    expect(target.textContent).toContain("Встречи придут из ящиков Exchange");
  });
});
