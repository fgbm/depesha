// @vitest-environment jsdom
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";

const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

import { readFileSync } from "node:fs";
import { flushSync, mount, unmount } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import type { PluginContext } from "@depesha/plugin-api";
import { i18n } from "../../src/lib/i18n.svelte";
import Grid from "./Grid.svelte";
import Page from "./Page.svelte";
import type { Event, Span, Wall } from "./events";

// The observers of sizes, kept so a test can tell the page its width changed.
const watched: [ResizeObserverCallback, Element][] = [];
vi.stubGlobal(
  "ResizeObserver",
  class {
    constructor(private readonly heard: ResizeObserverCallback) {}
    observe(el: Element) {
      watched.push([this.heard, el]);
    }
    unobserve() {}
    disconnect() {}
  },
);
vi.stubGlobal("IntersectionObserver", class { observe() {} unobserve() {} disconnect() {} });

const wall = (iso: string): Wall => {
  const d = new Date(iso);
  return { year: d.getUTCFullYear(), month: d.getUTCMonth() + 1, day: d.getUTCDate(), hour: d.getUTCHours(), minute: d.getUTCMinutes(), all_day: false, zone: "UTC", offset: 0 };
};

const event = (id: string, from: string, to: string, over: Partial<Event> = {}): Event => ({
  account_id: "a", id, change_key: null, uid: null, title: id, start: wall(from), end: wall(to), all_day: false,
  location: null, organizer: null, mine: "accepted", cancelled: false, ...over,
});

interface Box {
  id: string;
  email: string;
  display_name: string;
  label?: string;
  exchange: boolean;
}

// The backend answers with the meetings that start in the range asked, as Exchange does. The colours,
// the mailboxes and the language change under the grid as the core's do.
function fakeContext(span: Span) {
  const inRange = (e: Event, from: number, to: number) => {
    const at = Date.UTC(e.start.year, e.start.month - 1, e.start.day, e.start.hour, e.start.minute) / 1000;
    return from <= at && at < to;
  };
  const backend = vi.fn(async (_command: string, args?: { from: number; to: number }) => ({ ...span, events: span.events.filter((e) => args && inRange(e, args.from, args.to)) }));
  const colors = new SvelteMap([["a", "#3f7cc4"]]);
  const boxes = new SvelteMap<string, Box>([["a", { id: "a", email: "me@example.com", display_name: "", label: "Работа", exchange: true }]]);
  const ctx = {
    lang: () => i18n.lang,
    t: (text: { ru: string }, params: Record<string, string> = {}) => text.ru.replace(/\{(\w+)\}/g, (_, k) => params[k]),
    workTime: () => ({ day: { h: 9, m: 0 }, evening: { h: 18, m: 0 }, days: [1, 2, 3, 4, 5] }),
    backend,
    fail: vi.fn(),
    mail: { accountColor: (id: string) => colors.get(id) ?? "", accounts: () => [...boxes.values()] },
  } as unknown as PluginContext;
  return { ctx, backend, colors, boxes };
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
  watched.length = 0;
  vi.useRealTimers();
  vi.restoreAllMocks();
});

// `width` opens the whole page, which picks the view by the width it measures.
async function open(span: Span, { focused = false, width = 0 } = {}) {
  vi.useFakeTimers({ now: new Date(2026, 11, 9, 12, 0), toFake: ["setTimeout", "clearTimeout", "Date", "requestAnimationFrame"] });
  i18n.lang = "ru";
  const made = fakeContext(span);
  // The page area of the main window, which takes the focus when a page opens.
  target = document.createElement("section");
  target.tabIndex = -1;
  document.body.append(target);
  if (focused) target.focus();
  if (width) {
    vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(width);
    shown = mount(Page, { target, props: { ctx: made.ctx } });
  } else {
    shown = mount(Grid, { target, props: { ctx: made.ctx, view: "timeGridWeek" } });
  }
  await settle();
  return made;
}

async function settle() {
  flushSync();
  await vi.advanceTimersByTimeAsync(250);
  flushSync();
}

const meeting = (title: string) => [...target.querySelectorAll<HTMLElement>(".ec-event")].find((e) => e.querySelector("b")?.textContent === title);
const focusedTitle = () => (document.activeElement as HTMLElement | null)?.closest(".ec-event")?.querySelector("b")?.textContent;
const press = (el: Element, key: string) => el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
const title = () => target.querySelector("h2")?.textContent;
const asked = (backend: ReturnType<typeof fakeContext>["backend"]) => backend.mock.calls.filter(([c]) => c === "calendar_events").length;
// The library places a meeting in the grid column of its day, beside the day's cell, not inside it.
const dayOf = (el: HTMLElement) => [...target.querySelectorAll(".ec-body .ec-day")][Number(el.style.getPropertyValue("grid-column")) - 1]?.className;
const button = (name: string) => [...target.querySelectorAll<HTMLButtonElement>(".bar button")].find((b) => (b.getAttribute("aria-label") ?? b.textContent) === name)!;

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

  it("says which mailbox did not answer in a region read out, and asks again with the focus on the title", async () => {
    const { backend } = await open({ events: WEEK, failed: [{ account_id: "a", error: { kind: "network", message: "нет связи" } }] });
    const lines = target.querySelector(".lines");
    expect(lines?.getAttribute("role")).toBe("status");
    expect(lines?.textContent).toContain("Ящик Работа не ответил: нет связи");
    const retry = [...target.querySelectorAll("button")].find((b) => b.textContent === "Повторить")!;
    retry.focus();
    retry.click();
    expect(document.activeElement).toBe(target.querySelector("h2"));
    await settle();
    expect(asked(backend)).toBe(2);
    expect(focusedTitle()).toBe("Созвон");
  });

  it("keeps the region of its lines when there is nothing to say", async () => {
    await open({ events: [], failed: [] });
    expect(target.querySelector(".lines")?.getAttribute("role")).toBe("status");
  });

  it("puts a meeting at 22:30 UTC on Wednesday into Thursday's column when read in Moscow", async () => {
    await open({ events: [event("Ночью", "2026-12-09T22:30Z", "2026-12-09T23:00Z")], failed: [] });
    expect(dayOf(meeting("Ночью")!)).toContain("ec-thu");
  });

  it("draws the first meeting of an overlap under the next one, which is shifted over it", async () => {
    await open({
      events: [event("Долгая", "2026-12-09T07:00Z", "2026-12-09T09:00Z"), event("Вторая", "2026-12-09T08:00Z", "2026-12-09T08:30Z", { mine: "unanswered" }), event("Одна", "2026-12-10T07:00Z", "2026-12-10T08:00Z")],
      failed: [],
    });
    expect(meeting("Долгая")?.classList.contains("under")).toBe(true);
    expect(meeting("Вторая")?.classList.contains("over")).toBe(true);
    expect([...meeting("Одна")!.classList].filter((c) => c === "under" || c === "over")).toEqual([]);
  });
});

// The z-index a browser gives a meeting. jsdom draws no styles and puts an inline style over an
// `!important` rule, so the last `!important` rule of the grid that matches is read here, with the
// meeting's custom properties put in; without one, the library's inline value stays.
function zIndex(el: HTMLElement) {
  const style = document.createElement("style");
  style.textContent = /<style>([\s\S]*)<\/style>/.exec(readFileSync("plugins/calendar/Grid.svelte", "utf8"))![1].replace(/:global\(([^)]*)\)/g, "$1");
  document.head.append(style);
  const rules = [...style.sheet!.cssRules] as CSSStyleRule[];
  style.remove();
  const set = rules.filter((r) => r.style?.getPropertyPriority("z-index") === "important" && el.matches(r.selectorText)).at(-1)?.style.getPropertyValue("z-index") ?? el.style.zIndex;
  const sum = set.replace(/var\((--\w+)\)/g, (_, name: string) => el.style.getPropertyValue(name)).replace(/^calc\((.*)\)$/, "$1");
  return sum.split("+").reduce((total, n) => total + Number(n), 0);
}

describe("an overlap of meetings", () => {
  it("keeps a focused or chosen first meeting under the shifted ones: its ring may hide under them", async () => {
    await open({
      events: [event("Долгая", "2026-12-09T07:00Z", "2026-12-09T09:00Z"), event("Синк", "2026-12-09T07:30Z", "2026-12-09T08:30Z"), event("Обзор", "2026-12-09T08:00Z", "2026-12-09T08:45Z")],
      failed: [],
    });
    const first = meeting("Долгая")!;
    const shifted = [meeting("Синк")!, meeting("Обзор")!];
    first.focus();
    expect(shifted.map((el) => zIndex(el) > zIndex(first))).toEqual([true, true]);
    press(first, "Enter");
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    expect(document.activeElement).toBe(target.querySelector("[role=dialog]"));
    expect(first.classList.contains("sel")).toBe(true);
    expect(shifted.map((el) => zIndex(el) > zIndex(first))).toEqual([true, true]);
  });
});

describe("the grid while it is shown", () => {
  it("paints a meeting anew in a colour or a language changed meanwhile, without asking again", async () => {
    const { backend, colors } = await open({ events: WEEK, failed: [] });
    colors.set("a", "#c77d1a");
    flushSync();
    expect(meeting("Ретро")?.getAttribute("style")).toContain("--c: #c77d1a");
    i18n.lang = "en";
    flushSync();
    expect(meeting("Созвон")?.querySelector("small")?.textContent?.replace(/[\u2009\u202f]/g, " ")).toBe("2:00 – 3:00 PM · Переговорная 2");
    expect(asked(backend)).toBe(1);
  });

  it("asks the range again when an Exchange mailbox is added, and not for another mailbox", async () => {
    const { backend, boxes } = await open({ events: WEEK, failed: [] });
    boxes.set("h", { id: "h", email: "home@example.com", display_name: "", exchange: false });
    await settle();
    expect(asked(backend)).toBe(1);
    boxes.set("b", { id: "b", email: "boss@example.com", display_name: "", exchange: true });
    await settle();
    expect(asked(backend)).toBe(2);
  });

  it("leaves the focus where the arrows took it before the mailbox asked again answers", async () => {
    await open({ events: WEEK, failed: [{ account_id: "a", error: { kind: "network", message: "нет связи" } }] });
    [...target.querySelectorAll("button")].find((b) => b.textContent === "Повторить")!.click();
    press(document.activeElement!, "ArrowDown");
    press(document.activeElement!, "ArrowRight");
    expect(focusedTitle()).toBe("Ретро");
    await settle();
    expect(focusedTitle()).toBe("Ретро");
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

describe("the card of a meeting: its time, its keys and the focus", () => {
  it("says the time the grid shows, for a wall Exchange gives with an offset", async () => {
    const moscow = { ...wall("2026-12-09T10:00Z"), zone: null, offset: 3 * 3600 };
    await open({ events: [{ ...event("Утро", "2026-12-09T07:00Z", "2026-12-09T08:00Z"), start: moscow, end: { ...moscow, hour: 11 } }], failed: [] });
    expect(meeting("Утро")?.querySelector("small")?.textContent).toBe("10:00–11:00");
    meeting("Утро")?.click();
    flushSync();
    expect(target.querySelector("[role=dialog] .cr.strong")?.textContent).toContain("10:00–11:00");
  });

  it("opens on Space", async () => {
    await open({ events: WEEK, failed: [] });
    meeting("Ретро")?.focus();
    press(meeting("Ретро")!, " ");
    flushSync();
    expect(target.querySelector("[role=dialog]")?.getAttribute("aria-label")).toBe("Ретро");
    expect(heard).toEqual([]);
  });

  it("closes on Tab and Shift+Tab and gives the focus back to the meeting", async () => {
    await open({ events: WEEK, failed: [] });
    for (const shiftKey of [false, true]) {
      meeting("Созвон")?.click();
      flushSync();
      await vi.advanceTimersByTimeAsync(20);
      const card = target.querySelector<HTMLElement>("[role=dialog]")!;
      expect(document.activeElement).toBe(card);
      const tab = new KeyboardEvent("keydown", { key: "Tab", shiftKey, bubbles: true, cancelable: true });
      card.dispatchEvent(tab);
      flushSync();
      expect(tab.defaultPrevented).toBe(true);
      expect(target.querySelector("[role=dialog]")).toBeNull();
      expect(focusedTitle()).toBe("Созвон");
    }
    expect(heard).toEqual([]);
  });

  it("stays open while the window is left for another, and closes when the focus goes elsewhere in it", async () => {
    await open({ events: WEEK, failed: [] });
    meeting("Созвон")?.click();
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    const card = target.querySelector<HTMLElement>("[role=dialog]")!;
    const away = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    card.dispatchEvent(new FocusEvent("focusout", { relatedTarget: null, bubbles: true }));
    flushSync();
    expect(target.querySelector("[role=dialog]")).not.toBeNull();
    away.mockReturnValue(true);
    card.dispatchEvent(new FocusEvent("focusout", { relatedTarget: null, bubbles: true }));
    flushSync();
    expect(target.querySelector("[role=dialog]")).toBeNull();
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
    await open({ events: WEEK, failed: [] }, { focused: true });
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

describe("the keys from the bar of the page", () => {
  it("go to the first meeting from the title of the bar, and to the next week on PageDown from its button", async () => {
    await open({ events: WEEK, failed: [] });
    target.querySelector<HTMLElement>("h2")?.focus();
    press(document.activeElement!, "ArrowDown");
    expect(focusedTitle()).toBe("Созвон");
    button("Вперёд").focus();
    press(document.activeElement!, "PageDown");
    await settle();
    expect(title()).toBe("14 — 20 декабря");
    expect(focusedTitle()).toBe("Разбор");
    expect(heard).toEqual([]);
  });

  it("leave the arrows to a text field of the page", async () => {
    await open({ events: WEEK, failed: [] });
    const field = document.createElement("input");
    target.querySelector(".bar")?.append(field);
    field.focus();
    press(field, "ArrowDown");
    expect(document.activeElement).toBe(field);
  });
});

describe("the bar of the page", () => {
  it("names the keys of the bar's buttons in their titles", async () => {
    await open({ events: [], failed: [] });
    const titles = [...target.querySelectorAll(".bar button")].map((b) => b.getAttribute("title"));
    expect(titles).toEqual(["Сегодня (Home)", "Назад (PageUp)", "Вперёд (PageDown)"]);
  });

  it("shows the next week on «›» and names it", async () => {
    const { backend } = await open({ events: WEEK, failed: [] }, { width: 1000 });
    button("Вперёд").click();
    await settle();
    expect(backend).toHaveBeenLastCalledWith("calendar_events", { from: new Date(2026, 11, 14).getTime() / 1000, to: new Date(2026, 11, 21).getTime() / 1000 });
    expect(title()).toBe("14 — 20 декабря");
  });

  it("says «Сегодня» is not available on the current week, and keeps the focus on it", async () => {
    const { backend } = await open({ events: [], failed: [] }, { width: 1000 });
    const today = button("Сегодня");
    expect(today.getAttribute("aria-disabled")).toBe("true");
    expect(today.disabled).toBe(false);
    button("Вперёд").click();
    await settle();
    expect(today.getAttribute("aria-disabled")).toBe("false");
    today.focus();
    today.click();
    await settle();
    expect(title()).toBe("7 — 13 декабря");
    expect(today.getAttribute("aria-disabled")).toBe("true");
    expect(document.activeElement).toBe(today);
    today.click();
    await settle();
    expect(asked(backend)).toBe(3);
  });

  it("keeps its grid when the page is hidden after it was measured", async () => {
    await open({ events: WEEK, failed: [] }, { width: 1000 });
    const page = target.querySelector(".calendar")!;
    vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(0);
    for (const [heard, el] of watched) if (el === page) heard([{ target: el } as ResizeObserverEntry], {} as ResizeObserver);
    flushSync();
    expect(meeting("Созвон")).toBeDefined();
    expect(title()).toBe("7 — 13 декабря");
  });

  it("shows one day in a page narrower than 700 px", async () => {
    const { backend } = await open({ events: [], failed: [] }, { width: 600 });
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: new Date(2026, 11, 9).getTime() / 1000, to: new Date(2026, 11, 10).getTime() / 1000 });
    expect(title()).toBe("Ср, 9 декабря");
  });
});
