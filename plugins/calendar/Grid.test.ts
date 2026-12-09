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
import { i18n } from "../../src/lib/i18n.svelte";
import Grid from "./Grid.svelte";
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

// The backend answers with the meetings that start in the range asked, as Exchange does.
function fakeContext(span: Span, accounts: { id: string; ews: unknown }[]) {
  const inRange = (e: Event, from: number, to: number) => {
    const at = Date.UTC(e.start.year, e.start.month - 1, e.start.day, e.start.hour, e.start.minute) / 1000;
    return from <= at && at < to;
  };
  const backend = vi.fn(async (command: string, args?: { from: number; to: number }) =>
    command === "accounts" ? accounts : { ...span, events: span.events.filter((e) => args && inRange(e, args.from, args.to)) },
  );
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
const heard: string[] = [];
const hear = (e: KeyboardEvent) => heard.push(e.key);
window.addEventListener("keydown", hear);
afterEach(() => {
  if (shown) unmount(shown);
  shown = undefined;
  target?.remove();
  heard.length = 0;
  vi.useRealTimers();
});

async function open(span: Span, accounts: { id: string; ews: unknown }[] = [{ id: "a", ews: {} }], { focused = false } = {}) {
  vi.useFakeTimers({ now: new Date(2026, 11, 9, 12, 0), toFake: ["setTimeout", "clearTimeout", "Date", "requestAnimationFrame"] });
  i18n.lang = "ru";
  const { ctx, backend } = fakeContext(span, accounts);
  // The page area of the main window, which takes the focus when a page opens.
  target = document.createElement("section");
  target.tabIndex = -1;
  document.body.append(target);
  if (focused) target.focus();
  shown = mount(Grid, { target, props: { ctx, view: "timeGridWeek" } });
  await settle();
  return { backend };
}

async function settle() {
  flushSync();
  await vi.advanceTimersByTimeAsync(250);
  flushSync();
}

const meeting = (title: string) => [...target.querySelectorAll<HTMLElement>(".ec-event")].find((e) => e.querySelector("b")?.textContent === title);
const focusedTitle = () => (document.activeElement as HTMLElement | null)?.closest(".ec-event")?.querySelector("b")?.textContent;
const press = (el: Element, key: string) => el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));

const WEEK = [
  event("Планёрка", "2026-12-09T07:00Z", "2026-12-09T08:00Z"),
  event("Созвон", "2026-12-09T11:00Z", "2026-12-09T12:00Z", { mine: "organizer", location: "Переговорная 2" }),
  event("Ретро", "2026-12-10T07:00Z", "2026-12-10T08:00Z", { mine: "unanswered" }),
  event("Разбор", "2026-12-15T09:00Z", "2026-12-15T10:00Z"),
];

describe("the week grid", () => {
  it("asks for the meetings of the week it shows, from Monday, and names the week", async () => {
    const { backend } = await open({ events: [], failed: [] });
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: new Date(2026, 11, 7).getTime() / 1000, to: new Date(2026, 11, 14).getTime() / 1000 });
    expect(target.querySelector("h2")?.textContent).toBe("7 — 13 декабря");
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
    const ask = meeting("Ретро");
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

  it("names the keys of the bar's buttons in their titles", async () => {
    await open({ events: [], failed: [] });
    const titles = [...target.querySelectorAll(".bar button")].map((b) => b.getAttribute("title"));
    expect(titles).toEqual(["Сегодня (Home)", "Назад (PageUp)", "Вперёд (PageDown)"]);
  });
});

describe("the card of a meeting", () => {
  it("opens on a click beside the meeting, the reader's card, and rings the meeting", async () => {
    await open({ events: WEEK, failed: [] });
    meeting("Созвон")?.click();
    flushSync();
    const card = target.querySelector<HTMLElement>("[role=dialog]");
    expect(card?.getAttribute("aria-label")).toBe("Созвон");
    expect(card?.querySelector(".cal-h")?.textContent).toContain("Встреча");
    expect(card?.textContent).toContain("Переговорная 2");
    expect(meeting("Созвон")?.classList.contains("sel")).toBe(true);
    expect(meeting("Планёрка")?.classList.contains("sel")).toBe(false);
    await vi.advanceTimersByTimeAsync(20);
    expect(document.activeElement).toBe(card);
  });

  it("opens on Enter, and Esc closes it and gives the focus back to the meeting", async () => {
    await open({ events: WEEK, failed: [] });
    const ask = meeting("Ретро");
    ask?.focus();
    press(ask!, "Enter");
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    const card = target.querySelector<HTMLElement>("[role=dialog]");
    expect(card?.querySelector(".cal-h")?.textContent).toContain("Приглашение");
    expect(document.activeElement).toBe(card);
    press(card!, "Escape");
    flushSync();
    expect(target.querySelector("[role=dialog]")).toBeNull();
    expect(focusedTitle()).toBe("Ретро");
    expect(meeting("Ретро")?.classList.contains("sel")).toBe(false);
    expect(heard).toEqual([]);
  });

  it("leaves Esc to the window when no card is open", async () => {
    await open({ events: WEEK, failed: [] });
    meeting("Ретро")?.focus();
    press(meeting("Ретро")!, "Escape");
    expect(heard).toEqual(["Escape"]);
  });
});

describe("the keys of the grid", () => {
  it("move the focus between the meetings of a day and across days, and keep their keys from the window", async () => {
    await open({ events: WEEK, failed: [] });
    meeting("Планёрка")?.focus();
    press(document.activeElement!, "ArrowDown");
    expect(focusedTitle()).toBe("Созвон");
    press(document.activeElement!, "ArrowRight");
    expect(focusedTitle()).toBe("Ретро");
    press(document.activeElement!, "ArrowLeft");
    expect(focusedTitle()).toBe("Планёрка");
    expect(heard).toEqual([]);
  });

  it("go on from the meeting of an open card, and close it", async () => {
    await open({ events: WEEK, failed: [] });
    meeting("Планёрка")?.click();
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    press(document.activeElement!, "ArrowDown");
    flushSync();
    expect(target.querySelector("[role=dialog]")).toBeNull();
    expect(focusedTitle()).toBe("Созвон");
  });

  it("show the next week on PageDown and put the focus on its first meeting", async () => {
    const { backend } = await open({ events: WEEK, failed: [] });
    meeting("Планёрка")?.focus();
    press(document.activeElement!, "PageDown");
    await settle();
    expect(backend).toHaveBeenLastCalledWith("calendar_events", { from: new Date(2026, 11, 14).getTime() / 1000, to: new Date(2026, 11, 21).getTime() / 1000 });
    expect(target.querySelector("h2")?.textContent).toBe("14 — 20 декабря");
    expect(focusedTitle()).toBe("Разбор");
    press(document.activeElement!, "Home");
    await settle();
    expect(target.querySelector("h2")?.textContent).toBe("7 — 13 декабря");
    expect(focusedTitle()).toBe("Созвон");
    expect(heard).toEqual([]);
  });

  it("cross into the next week past the last day with meetings", async () => {
    await open({ events: WEEK, failed: [] });
    meeting("Ретро")?.focus();
    press(document.activeElement!, "ArrowRight");
    await settle();
    expect(target.querySelector("h2")?.textContent).toBe("14 — 20 декабря");
    expect(focusedTitle()).toBe("Разбор");
  });

  it("put the focus on the first meeting to come when the page opens with the focus on its area", async () => {
    await open({ events: WEEK, failed: [] }, undefined, { focused: true });
    expect(focusedTitle()).toBe("Созвон");
  });

  it("leave the focus where the user put it outside the page", async () => {
    const outside = document.createElement("button");
    document.body.append(outside);
    outside.focus();
    await open({ events: WEEK, failed: [] });
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });
});
