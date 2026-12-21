// @vitest-environment jsdom
import { afterAll, afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

// The core's card answers through the core's IPC, not through the plugin's `ctx.backend`.
const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", async (orig) => ({ ...(await orig<object>()), invoke }));

import { readFileSync } from "node:fs";
import { flushSync, mount, unmount } from "svelte";
import { SvelteMap, SvelteSet } from "svelte/reactivity";
import type { FollowupInfo, ListQuery, MessageRow, PluginContext, WorkTime } from "@depesha/plugin-api";
import { i18n } from "../../src/lib/i18n.svelte";
import { answered, answerMenu, meetingAction, row } from "../../src/lib/testing";
import { beside } from "./card";
import Grid from "./Grid.svelte";
import { workHoursKey } from "./hours";
import Page from "./Page.svelte";
import type { CalendarOf, Event, Failed, MeetingLetter, Span, Status, Wall } from "./events";
import { shade } from "./map";
import { calendarsKey } from "./page";
import { removeAction } from "./removable";
import { followStatus } from "./status.svelte";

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
  location: null, organizer: null, mine: "accepted", cancelled: false, calendar: null, link: null, description: null, ...over,
});

interface Box {
  id: string;
  email: string;
  display_name: string;
  label?: string;
}

// What the tests give of an answer: the calendars of the mailboxes only where they matter.
type Given = Omit<Span, "calendars"> & Partial<Pick<Span, "calendars">>;

const down = (account_id: string, message = "нет связи", calendar: string | null = null): Failed => ({
  account_id,
  calendar,
  href: calendar && `/${account_id}/${calendar}/`,
  error: { kind: "network", message },
});

// The letters of the two lists: snoozed ones, and the waits still waiting.
function listed(rows: MessageRow[], query: ListQuery) {
  return rows.filter((r) => (query.snoozed_only ? r.snoozed_until !== null : r.followup?.status === "waiting"));
}

// The invitation letter of a meeting, as the backend finds it by the meeting's UID.
type LetterOf = (uid: string) => Promise<MeetingLetter | null>;

// The server's answer to the removal of a meeting from its calendar.
type RemoveOf = (args: { accountId: string; id: string; changeKey: string | null }) => Promise<void>;

// An offer to undo, as `ctx.mail.offerUndo` was given it.
interface Offer {
  text: string;
  run: () => Promise<void>;
  done?: () => void | Promise<void>;
}

// The backend answers with the meetings that start in the range asked, as Exchange does, with the
// letters of a list, with the calendars of the mailboxes and with the invitation letter of a meeting.
// A meeting removed is gone from the calendar, and every window hears `calendar-removed`, unless
// `remove` says otherwise.
// The colours, the mailboxes, the settings, the working time, the language and the plugins switched on change under the
// grid as the core's do. The mailboxes' calendars are told as `first` holds them, else as one Exchange connected.
function fakeContext(given: Given, rows: MessageRow[] = [], letter: LetterOf = async () => null, first?: Status[], remove?: RemoveOf) {
  const span: Span = { calendars: [], ...given };
  let statuses: Status[] = first ?? [{ account_id: "a", kind: "exchange", state: "ready" }];
  const inRange = (e: Event, from: number, to: number) => {
    const at = Date.UTC(e.start.year, e.start.month - 1, e.start.day, e.start.hour, e.start.minute) / 1000;
    return from <= at && at < to;
  };
  const removed = async ({ id }: { id: string }) => {
    span.events = span.events.filter((e) => e.id !== id);
    tell("calendar-removed");
  };
  const backend = vi.fn(async (command: string, args?: { from: number; to: number; query?: ListQuery; uid?: string }) => {
    if (command === "messages") return listed(rows, args!.query!);
    if (command === "calendar_status") return statuses;
    if (command === "meeting_letter") return letter(args!.uid!);
    if (command === "calendar_remove") return (remove ?? removed)(args as unknown as Parameters<RemoveOf>[0]);
    if (command === "calendar_saved") return null;
    return { ...span, events: span.events.filter((e) => args && inRange(e, args.from, args.to)) };
  });
  const colors = new SvelteMap([["a", "#3f7cc4"]]);
  const work = new SvelteMap<string, WorkTime>([["now", { day: { h: 9, m: 0 }, evening: { h: 18, m: 0 }, days: [1, 2, 3, 4, 5] }]]);
  const boxes = new SvelteMap<string, Box>([["a", { id: "a", email: "me@example.com", display_name: "", label: "Работа" }]]);
  const plugins = new SvelteSet(["snooze", "followups"]);
  const kept = new SvelteMap<string, unknown>();
  const heard = new Map<string, ((payload: unknown) => void)[]>();
  const tell = (event: string, payload: unknown = null) => heard.get(event)?.forEach((run) => run(payload));
  const opened = vi.fn(async (_id: number, _view?: string) => {});
  const offers: Offer[] = [];
  const ctx = {
    lang: () => i18n.lang,
    t: (text: { ru: string }, params: Record<string, string> = {}) => text.ru.replace(/\{(\w+)\}/g, (m, k) => params[k] ?? m),
    plural: (n: number, forms: { ru: Record<string, string> }) => (forms.ru[new Intl.PluralRules("ru").select(n)] ?? forms.ru.other).replace("{n}", String(n)),
    workTime: () => work.get("now")!,
    keyTitle: (text: string, id: string) => `${text}${{ "calendar.work-hours": " (Ctrl+0)", "calendar.calendars": " (v)" }[id] ?? ""}`,
    // As the core reads keys: a modifier makes another key.
    isKey: (e: KeyboardEvent, command: string) => !e.ctrlKey && !e.metaKey && !e.altKey && ((command === "core.meeting-answer" && e.key === "y" && !e.shiftKey) || (command === "core.delete" && (e.key === "Delete" || e.key === "#"))),
    backend,
    onBackend: (event: string, run: (payload: unknown) => void) => heard.set(event, [...(heard.get(event) ?? []), run]),
    fail: vi.fn(),
    plugins: { enabled: (id: string) => plugins.has(id) },
    mail: { accountColor: (id: string) => colors.get(id) ?? "", accounts: () => [...boxes.values()], open: opened, offerUndo: (text: string, run: () => Promise<void>, done?: () => void | Promise<void>) => offers.push({ text, run, done }) },
    settings: { get: <T>(key: string, fallback: T) => (kept.has(key) ? (kept.get(key) as T) : fallback), set: (key: string, value: unknown) => kept.set(key, value) },
    ui: { openSettings: vi.fn() },
  } as unknown as PluginContext;
  const calendars = (next: Status[]) => {
    statuses = next;
    tell("calendar-changed");
  };
  return { ctx, backend, colors, work, boxes, plugins, opened, kept, offers, calendars, tell, changed: () => tell("counters-changed") };
}

let target: HTMLElement;
let shown: ReturnType<typeof mount> | undefined;
let stopStatus: (() => void) | undefined;
const heard: string[] = [];
const hear = (e: KeyboardEvent) => heard.push(e.key);
window.addEventListener("keydown", hear);
afterEach(() => {
  if (shown) unmount(shown);
  shown = undefined;
  stopStatus?.();
  stopStatus = undefined;
  target?.remove();
  heard.length = 0;
  watched.length = 0;
  vi.useRealTimers();
  vi.restoreAllMocks();
});

// `width` opens the whole page, which picks the view by the width it measures.
async function open(
  span: Given,
  { focused = false, width = 0, rows = [] as MessageRow[], letter = undefined as LetterOf | undefined, statuses = undefined as Status[] | undefined, remove = undefined as RemoveOf | undefined } = {},
) {
  vi.useFakeTimers({ now: new Date(2026, 11, 9, 12, 0), toFake: ["setTimeout", "clearTimeout", "Date", "requestAnimationFrame"] });
  i18n.lang = "ru";
  const made = fakeContext(span, rows, letter, statuses, remove);
  // The plugin follows the calendars of the mailboxes from its start, before the page opens.
  stopStatus = followStatus(made.ctx);
  flushSync();
  await vi.advanceTimersByTimeAsync(0);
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
const askedLast = (backend: ReturnType<typeof fakeContext>["backend"]) => backend.mock.calls.filter(([c]) => c === "calendar_events").at(-1)?.[1];
// The library places a meeting in the grid column of its day, beside the day's cell, not inside it.
const dayOf = (el: HTMLElement) => [...target.querySelectorAll(".ec-body .ec-day")][Number(el.style.getPropertyValue("grid-column")) - 1]?.className;
const button = (name: string) => [...target.querySelectorAll<HTMLButtonElement>(".bar button")].find((b) => (b.getAttribute("aria-label") ?? b.textContent) === name)!;
const failuresButton = () => target.querySelector<HTMLButtonElement>(".bar .fails");
const failuresList = () => target.querySelector<HTMLElement>(".bar .fails ~ [role=menu]");
const retryButton = () => failuresList()!.querySelector<HTMLButtonElement>("button")!;

const WEEK = [
  event("Планёрка", "2026-12-09T07:00Z", "2026-12-09T08:00Z"),
  event("Созвон", "2026-12-09T11:00Z", "2026-12-09T12:00Z", { mine: "organizer", location: "Переговорная 2" }),
  event("Ретро", "2026-12-10T07:00Z", "2026-12-10T08:00Z", { mine: "unanswered" }),
  event("Разбор", "2026-12-15T09:00Z", "2026-12-15T10:00Z"),
];

describe("the week grid", () => {
  it("asks for the meetings of the week it shows, from Monday, and names the week", async () => {
    const { backend } = await open({ events: [], failed: [] });
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: new Date(2026, 11, 7).getTime() / 1000, to: new Date(2026, 11, 14).getTime() / 1000, keep: true });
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

  it("counts the mailboxes that did not answer on a button of the bar before «Календари», and in a region read out", async () => {
    await open({ events: WEEK, failed: [down("a")] });
    expect(target.querySelector(".lines")?.getAttribute("role")).toBe("status");
    expect(target.querySelector(".lines")?.textContent?.trim()).toBe("Ошибки календарей: 1");
    expect([failuresButton()?.textContent?.trim(), failuresButton()?.getAttribute("aria-label"), failuresButton()?.title]).toEqual(["1", "Ошибки календарей: 1", "Ошибки календарей: 1"]);
    expect(failuresButton()?.parentElement?.nextElementSibling?.querySelector("button")?.textContent).toBe("Календари");
  });

  it("keeps the region of its lines when there is nothing to say, and has no button of failures", async () => {
    await open({ events: [], failed: [] });
    expect(target.querySelector(".lines")?.getAttribute("role")).toBe("status");
    expect(failuresButton()).toBeNull();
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

// The rules of the grid's style, as a browser reads them: jsdom draws no styles of a component.
function gridRules(): CSSStyleRule[] {
  const style = document.createElement("style");
  style.textContent = /<style>([\s\S]*)<\/style>/.exec(readFileSync("plugins/calendar/Grid.svelte", "utf8"))![1].replace(/:global\(([^)]*)\)/g, "$1");
  document.head.append(style);
  const rules = [...style.sheet!.cssRules] as CSSStyleRule[];
  style.remove();
  return rules;
}

// The z-index a browser gives a meeting. jsdom puts an inline style over an `!important` rule, so
// the last `!important` rule of the grid that matches is read here, with the meeting's custom
// properties put in; without one, the library's inline value stays.
function zIndex(el: HTMLElement) {
  const set = gridRules().filter((r) => r.style?.getPropertyPriority("z-index") === "important" && el.matches(r.selectorText)).at(-1)?.style.getPropertyValue("z-index") ?? el.style.zIndex;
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

  it("leaves the focus where the arrows took it before the mailbox asked again answers", async () => {
    await open({ events: WEEK, failed: [down("a")] });
    failuresButton()!.click();
    await settle();
    retryButton().click();
    press(document.activeElement!, "ArrowDown");
    press(document.activeElement!, "ArrowRight");
    expect(focusedTitle()).toBe("Ретро");
    await settle();
    expect(focusedTitle()).toBe("Ретро");
  });
});

// The disk holds `saved` for any range asked from now on; the servers answer once `done()` is called.
function holdServers(backend: ReturnType<typeof fakeContext>["backend"], saved: Event[]) {
  const was = backend.getMockImplementation()!;
  const servers = deferred<void>();
  backend.mockImplementation(async (command, args) => {
    if (command === "calendar_saved") return { events: saved, failed: [], calendars: [] };
    if (command === "calendar_events") await servers.promise;
    return was(command, args);
  });
  return servers;
}

const SAVED = event("Сохранённая", "2026-12-16T09:00Z", "2026-12-16T10:00Z");

describe("the meetings saved on disk", () => {
  it("are on the page of a week while its servers are asked, and the servers' answer takes their place", async () => {
    const { backend } = await open({ events: WEEK, failed: [] });
    const servers = holdServers(backend, [SAVED]);
    button("Вперёд").click();
    await settle();
    expect([meeting("Сохранённая")?.isConnected, meeting("Разбор")]).toEqual([true, undefined]);
    servers.done();
    await settle();
    expect([meeting("Сохранённая"), meeting("Разбор")?.isConnected]).toEqual([undefined, true]);
  });

  it("leave the failures shown as they are until the servers answer: the button of the failures does not blink", async () => {
    const { backend } = await open({ events: WEEK, failed: [down("a")] });
    const fails = failuresButton();
    const servers = holdServers(backend, [SAVED]);
    button("Вперёд").click();
    await settle();
    expect([meeting("Сохранённая")?.isConnected, failuresButton(), target.querySelector(".lines")?.textContent?.trim()]).toEqual([true, fails, "Ошибки календарей: 1"]);
    servers.done();
    await settle();
    expect([meeting("Разбор")?.isConnected, failuresButton()]).toEqual([true, fails]);
  });

  it("leave the landing of the focus to the servers' answer when nothing of the week is saved", async () => {
    const { backend } = await open({ events: WEEK, failed: [] });
    const servers = holdServers(backend, []);
    meeting("Планёрка")?.focus();
    press(document.activeElement!, "PageDown");
    await settle();
    servers.done();
    await settle();
    expect(focusedTitle()).toBe("Разбор");
  });
});

// 48 px an hour (map.ts). jsdom keeps the `scrollTop` the library gives, as it draws nothing. The
// grid opens 8 px over the hour before the working day: half of an hour's label of 15 px, which the
// library centres on its line. The library takes a time, so the px it gives are rounded here.
describe("the working time in the grid", () => {
  const main = () => target.querySelector<HTMLElement>(".ec-main")!;
  const top = () => Math.round(main().scrollTop);
  const workStyle = () => ["--work-from", "--work-to", "--hour"].map((p) => target.querySelector<HTMLElement>(".grid")!.style.getPropertyValue(p));
  const daysOff = (part: string) => [...target.querySelectorAll(`${part} .ec-day.off`)].map((d) => [...d.classList].find((c) => /^ec-(mon|tue|wed|thu|fri|sat|sun)$/.test(c)));

  it("opens with the hour before the working day at the top, its label whole, and again on the next week", async () => {
    await open({ events: [], failed: [] });
    expect(top()).toBe(8 * 48 - 8);
    main().scrollTop = 0;
    button("Вперёд").click();
    await settle();
    expect(top()).toBe(8 * 48 - 8);
  });

  it("opens at midnight for a working day that starts in its first hour, and follows a change of the hours", async () => {
    const { work } = await open({ events: [], failed: [] });
    work.set("now", { day: { h: 0, m: 30 }, evening: { h: 17, m: 45 }, days: [1, 2, 3, 4, 5] });
    await settle();
    expect(top()).toBe(0);
    expect(workStyle()).toEqual(["0.5", "17.75", "48px"]);
  });

  it("gives its style the working hours and the height of an hour, and marks the days off in the body and the all-day row", async () => {
    await open({ events: [], failed: [] });
    expect(workStyle()).toEqual(["9", "18", "48px"]);
    const label = gridRules().find((r) => r.selectorText === ".grid .ec-body .ec-sidebar")?.style.getPropertyValue("line-height");
    expect([label, target.querySelector<HTMLElement>(".grid")!.style.getPropertyValue("--label")]).toEqual(["var(--label)", "15px"]);
    expect(daysOff(".ec-body")).toEqual(["ec-sat", "ec-sun"]);
    expect(daysOff(".ec-all-day")).toEqual(["ec-sat", "ec-sun"]);
  });
});

// The grid's area `height` px high, with the library's header of `head` and a scroller of no border:
// the body in sight is told to the grid by its observer of sizes. 816 px under 52 fit the hours from
// 8:00 to 19:00 at 34 px a slot, with 8 px past each end for half a label.
function sized(height: number, head = 52) {
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("grid") ? height : 0;
  });
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.classList.contains("ec-header") ? head : 0;
  });
  const grid = target.querySelector(".grid");
  for (const [heard, el] of watched) if (el === grid) heard([{ target: el } as ResizeObserverEntry], {} as ResizeObserver);
}

const scroller = () => target.querySelector<HTMLElement>(".ec-main")!;
const scrolled = () => Math.round(scroller().scrollTop);
const slotPx = () => scroller().style.getPropertyValue("--ec-slot-height");
const hourPx = () => target.querySelector<HTMLElement>(".grid")!.style.getPropertyValue("--hour");
const workHours = () => button("Рабочие часы");

describe("the toggle «Рабочие часы»", () => {
  it("stands in the bar before «Сегодня», not pressed, at 24 px a slot", async () => {
    await open({ events: [], failed: [] });
    sized(816);
    await settle();
    expect([...target.querySelectorAll(".bar button")].map((b) => b.textContent)).toEqual(["Календари", "Рабочие часы", "Сегодня", "‹", "›"]);
    expect(workHours().getAttribute("aria-pressed")).toBe("false");
    expect([slotPx(), hourPx()]).toEqual(["24px", "48px"]);
  });

  it("fits the hours from the one before the working day to the one after it into the body in sight, saved, and goes back to 24 px", async () => {
    const { kept } = await open({ events: [], failed: [] });
    sized(816);
    scroller().scrollTop = 0;
    workHours().click();
    await settle();
    expect(kept.get("workHours")).toBe(true);
    expect(workHours().getAttribute("aria-pressed")).toBe("true");
    expect([slotPx(), hourPx(), scrolled()]).toEqual(["34px", "68px", 16 * 34 - 8]);
    scroller().scrollTop = 0;
    workHours().click();
    await settle();
    expect(kept.get("workHours")).toBe(false);
    expect([slotPx(), hourPx(), scrolled()]).toEqual(["24px", "48px", 16 * 24 - 8]);
  });

  it("follows the saved setting, and never goes below 24 px a slot in a low window", async () => {
    const { kept } = await open({ events: [], failed: [] });
    sized(300);
    kept.set("workHours", true);
    await settle();
    expect(workHours().getAttribute("aria-pressed")).toBe("true");
    expect(slotPx()).toBe("24px");
  });

  it("is pressed in the mockup's look, and a pill's ground is neither the paper nor the shading of the hours", async () => {
    await open({ events: [], failed: [] }, { rows: [row(1, { subject: "Отчёт", snoozed_until: sec(9, 9, 0) })] });
    workHours().click();
    await settle();
    const rules = gridRules();
    const last = (el: Element, prop: string) => rules.filter((r) => r.style?.getPropertyValue(prop) && el.matches(r.selectorText)).at(-1)?.style.getPropertyValue(prop);
    expect(last(workHours(), "background")).toBe("var(--selected)");
    expect(last(workHours(), "border-color")).toBe("color-mix(in srgb, var(--link) 45%, var(--line))");
    expect(last(target.querySelector(".mailp")!, "background")).toBe("var(--line)");
  });
});

describe("the toggle «Рабочие часы»: the window, the working time and the key", () => {
  it("fits anew when the window is resized and when the working time changes, with the hour before the working day at the top", async () => {
    const { work } = await open({ events: [], failed: [] });
    sized(816);
    workHours().click();
    await settle();
    sized(1000);
    await settle();
    expect([slotPx(), scrolled()]).toEqual(["42px", 16 * 42 - 8]);
    work.set("now", { day: { h: 10, m: 0 }, evening: { h: 16, m: 0 }, days: [1, 2, 3, 4, 5] });
    await settle();
    expect([slotPx(), scrolled()]).toEqual(["58px", 18 * 58 - 8]);
  });

  it("draws half an hour on two lines in a slot high enough, and parts the letters its pill no longer joins", async () => {
    const letters = [row(1, { subject: "А", snoozed_until: sec(10, 9, 0) }), row(2, { subject: "Б", snoozed_until: sec(10, 9, 20) })];
    await open({ events: [event("Стендап", "2026-12-09T07:00Z", "2026-12-09T07:30Z")], failed: [] }, { rows: letters });
    expect(meeting("Стендап")?.classList.contains("short")).toBe(true);
    expect(pills()).toEqual(["2 письма"]);
    sized(816);
    workHours().click();
    await settle();
    expect(meeting("Стендап")?.classList.contains("short")).toBe(false);
    expect(pills()).toEqual(["Вернётся: А", "Вернётся: Б"]);
  });

  it("has the key Ctrl+0, which acts only while the grid is shown and goes past the grid's own keys", async () => {
    expect(workHoursKey({} as PluginContext).when?.()).toBe(false);
    const { ctx, kept } = await open({ events: WEEK, failed: [] });
    const key = workHoursKey(ctx);
    expect(key).toMatchObject({ id: "calendar.work-hours", key: "Mod+0" });
    expect(key.when?.()).toBe(true);
    meeting("Созвон")?.focus();
    const pressed = new KeyboardEvent("keydown", { key: "0", ctrlKey: true, bubbles: true, cancelable: true });
    document.activeElement!.dispatchEvent(pressed);
    expect([heard, pressed.defaultPrevented]).toEqual([["0"], false]);
    key.run();
    await settle();
    expect([kept.get("workHours"), workHours().getAttribute("aria-pressed")]).toEqual([true, "true"]);
    unmount(shown!);
    shown = undefined;
    expect(key.when?.()).toBe(false);
  });
});

describe("the toggle «Рабочие часы»: a slot resized under the user", () => {
  it("keeps the time at the top edge, the label there whole, when the body in sight changes, as for an all-day row", async () => {
    await open({ events: [], failed: [] });
    sized(816);
    workHours().click();
    await settle();
    expect(scrolled()).toBe(16 * 34 - 8);
    scroller().scrollTop = 20 * 34 - 8;
    sized(816, 92);
    await settle();
    expect([slotPx(), scrolled()]).toEqual(["32px", 20 * 32 - 8]);
  });

  it("opens the next week with the hour before the working day at the top, at the slot resized since", async () => {
    await open({ events: [], failed: [] });
    sized(816);
    workHours().click();
    await settle();
    sized(1000);
    await settle();
    scroller().scrollTop = 0;
    button("Вперёд").click();
    await settle();
    expect([slotPx(), scrolled()]).toEqual(["42px", 16 * 42 - 8]);
  });
});

describe("the toggle «Рабочие часы»: the page opened again", () => {
  // The grid scrolls at 24 px a slot before its first measurement. A day that short fits a window
  // this high, so a browser keeps that scroll at 0; jsdom keeps any `scrollTop`, and the test sets 0.
  it("opens with the hour before the working day at the top once the body in sight is measured", async () => {
    const { ctx, kept } = await open({ events: [], failed: [] });
    kept.set("workHours", true);
    unmount(shown!);
    shown = mount(Grid, { target, props: { ctx, view: "timeGridWeek" } });
    await settle();
    expect(slotPx()).toBe("24px");
    scroller().scrollTop = 0;
    sized(1200);
    await settle();
    expect([slotPx(), scrolled()]).toEqual(["51px", 16 * 51 - 8]);
  });
});

describe("the keys Ctrl+0 and v, only for the page in front", () => {
  it("act while the focus is in the page, or on the body or the page's area with nothing over the page", async () => {
    const { ctx } = await open({ events: WEEK, failed: [], calendars: CALENDARS });
    const keys = [workHoursKey(ctx), calendarsKey(ctx)];
    const when = () => keys.map((k) => k.when?.());
    meeting("Созвон")!.focus();
    expect(when()).toEqual([true, true]);
    (document.activeElement as HTMLElement).blur();
    expect(when()).toEqual([true, true]);
    target.focus();
    expect(when()).toEqual([true, true]);
    // Settings over the page, with the focus in them or dropped to the body under them.
    const settings = document.body.appendChild(document.createElement("div"));
    settings.className = "modal-backdrop";
    const field = settings.appendChild(document.createElement("input"));
    field.focus();
    expect(when()).toEqual([false, false]);
    field.blur();
    expect(when()).toEqual([false, false]);
    settings.remove();
    // A question of the core stands over the page as Settings do.
    const question = document.body.appendChild(document.createElement("div"));
    question.setAttribute("aria-modal", "true");
    expect(when()).toEqual([false, false]);
    question.remove();
    expect(when()).toEqual([true, true]);
  });
});

describe("the keys Ctrl+0 and v with the focus outside the page", () => {
  it("act with the focus on a button of the sidebar, as a click leaves it there, and not under an open menu", async () => {
    const { ctx } = await open({ events: WEEK, failed: [], calendars: CALENDARS });
    const keys = [workHoursKey(ctx), calendarsKey(ctx)];
    const when = () => keys.map((k) => k.when?.());
    const sidebar = document.body.appendChild(document.createElement("nav"));
    onTestFinished(() => sidebar.remove());
    const entry = sidebar.appendChild(document.createElement("button"));
    entry.focus();
    expect(when()).toEqual([true, true]);
    // A menu of the core, as the sidebar's flyout: the keys are its own.
    const menu = sidebar.appendChild(document.createElement("div"));
    menu.className = "pop";
    expect(when()).toEqual([false, false]);
    menu.remove();
    calendarsButton().click();
    flushSync();
    expect(calendarsList()).not.toBeNull();
    expect(when()).toEqual([false, false]);
  });
});

// Two folders of the Exchange mailbox «Работа» and a calendar of a Yandex mailbox, in the server's order.
const CALENDARS: CalendarOf[] = [
  { account_id: "a", href: "/a/work/", name: "Календарь" },
  { account_id: "a", href: "/a/projects/", name: "Проекты" },
  { account_id: "y", href: "/y/home/", name: "Мои события" },
];
const BOTH: Status[] = [
  { account_id: "a", kind: "exchange", state: "ready" },
  { account_id: "y", kind: "yandex", state: "ready" },
];

const calendarsButton = () => target.querySelector<HTMLButtonElement>(".bar .cals")!;
const calendarsList = () => target.querySelector<HTMLElement>("[role=menu]");
const items = () => [...target.querySelectorAll<HTMLElement>("[role=menuitemcheckbox]")];
const item = (name: string) => items().find((i) => i.textContent?.trim() === name)!;
const ticked = (within: Element) => [...within.querySelectorAll("[role=menuitemcheckbox]")].map((i) => `${i.textContent?.trim()} ${i.getAttribute("aria-checked")}`);
const groupLabel = (g: Element) => document.getElementById(g.getAttribute("aria-labelledby") ?? "")?.textContent?.trim();
const dots = (within: Element) => [...within.querySelectorAll<HTMLElement>(".dot")].map((d) => d.style.getPropertyValue("--c"));

describe("the button «Календари»", () => {
  it("stands first in the bar as a menu button, and says how many calendars of the page are hidden, a stale one not counted", async () => {
    const { kept } = await open({ events: WEEK, failed: [], calendars: CALENDARS }, { statuses: BOTH });
    expect(calendarsButton().textContent).toBe("Календари");
    expect([calendarsButton().getAttribute("aria-expanded"), calendarsButton().getAttribute("aria-disabled")]).toEqual(["false", "false"]);
    kept.set("hidden", { a: ["/a/projects/", "/a/gone/"] });
    await settle();
    expect(calendarsButton().textContent).toBe("Календари · скрыт 1");
    kept.set("hidden", { a: ["/a/projects/", "/a/gone/"], y: ["/y/home/"] });
    await settle();
    expect(calendarsButton().textContent).toBe("Календари · скрыто 2");
  });

  it("lists the connected mailboxes in a menu, each with its kind and its calendars ticked as shown, in their shades", async () => {
    const { boxes, colors, kept } = await open({ events: WEEK, failed: [], calendars: CALENDARS }, { statuses: [...BOTH, { account_id: "w", kind: "yandex", state: "needs_password" }] });
    boxes.set("y", { id: "y", email: "ivan@yandex.ru", display_name: "", label: "Дом" });
    boxes.set("w", { id: "w", email: "petr@yandex.ru", display_name: "", label: "" });
    colors.set("y", "#c77d1a");
    kept.set("hidden", { a: ["/a/projects/"] });
    await settle();
    calendarsButton().click();
    await settle();
    expect(calendarsButton().getAttribute("aria-expanded")).toBe("true");
    const groups = [...calendarsList()!.querySelectorAll("[role=group]")];
    expect(groups.map(groupLabel)).toEqual(["Работа Exchange", "Дом Яндекс"]);
    expect(groups.map(ticked)).toEqual([["Календарь true", "Проекты false"], ["Мои события true"]]);
    expect(groups.map(dots)).toEqual([["#3f7cc4", "#3f7cc4", shade("#3f7cc4", 1)], ["#c77d1a", "#c77d1a"]]);
    expect(groups.map((g) => g.querySelectorAll("[tabindex], button:not([role=menuitemcheckbox])").length)).toEqual([0, 0]);
  });

  it("hides a calendar on a click on its row, saved, keeps the menu open, and shows it again", async () => {
    const { backend, kept } = await open({ events: WEEK, failed: [], calendars: CALENDARS });
    calendarsButton().click();
    await settle();
    item("Проекты").click();
    await settle();
    expect(kept.get("hidden")).toEqual({ a: ["/a/projects/"] });
    expect(asked(backend)).toBe(2);
    expect(calendarsList()).not.toBeNull();
    expect([item("Проекты").getAttribute("aria-checked"), calendarsButton().textContent]).toEqual(["false", "Календари · скрыт 1"]);
    item("Проекты").click();
    await settle();
    expect(kept.get("hidden")).toEqual({ a: [] });
    expect([item("Проекты").getAttribute("aria-checked"), calendarsButton().textContent]).toEqual(["true", "Календари"]);
  });

  it("says the count in a page of one day too, in its name, and the title keeps its room as the buttons go to a second row", async () => {
    const { kept } = await open({ events: [], failed: [], calendars: CALENDARS }, { width: 600 });
    kept.set("hidden", { a: ["/a/projects/"] });
    await settle();
    expect([calendarsButton().textContent, calendarsButton().getAttribute("aria-label")]).toEqual(["Календари · скрыт 1", null]);
    const rule = (selector: string, prop: string) => gridRules().find((r) => r.selectorText === selector)?.style.getPropertyValue(prop);
    expect([rule(".bar", "flex-wrap"), rule("h2", "flex"), rule("h2", "min-width")]).toEqual(["wrap", "1 1 auto", "min(10em, 100%)"]);
  });

  it("is not available while the page has no calendar, and its key opens nothing", async () => {
    const { ctx } = await open({ events: [], failed: [] });
    expect(calendarsButton().getAttribute("aria-disabled")).toBe("true");
    calendarsButton().click();
    calendarsKey(ctx).run();
    await settle();
    expect([calendarsList(), calendarsButton().getAttribute("aria-expanded")]).toEqual([null, "false"]);
  });
});

describe("the button «Календари» from the keyboard", () => {
  afterEach(() => {
    delete document.documentElement.dataset.input;
  });

  it("opens on its key «v» at the button, with the focus on the first calendar, only while the grid is shown", async () => {
    expect(calendarsKey({} as PluginContext).when?.()).toBe(false);
    const { ctx } = await open({ events: WEEK, failed: [], calendars: CALENDARS });
    const key = calendarsKey(ctx);
    expect(key).toMatchObject({ id: "calendar.calendars", key: "v" });
    expect([key.title(), key.when?.()]).toEqual(["Показать календари", true]);
    document.documentElement.dataset.input = "keyboard";
    meeting("Созвон")!.focus();
    key.run();
    await settle();
    expect(calendarsList()?.parentElement?.contains(calendarsButton())).toBe(true);
    expect(document.activeElement).toBe(item("Календарь"));
    unmount(shown!);
    shown = undefined;
    expect(key.when?.()).toBe(false);
  });

  it("toggles from the keys, which stay in the menu; Esc closes it and gives the focus back to the meeting drawn anew", async () => {
    const { ctx, kept, colors } = await open({ events: WEEK, failed: [], calendars: CALENDARS });
    document.documentElement.dataset.input = "keyboard";
    const was = meeting("Созвон")!;
    was.focus();
    calendarsKey(ctx).run();
    await settle();
    press(document.activeElement!, "ArrowDown");
    press(document.activeElement!, "ArrowRight");
    press(document.activeElement!, "PageDown");
    await settle();
    expect([document.activeElement, title()]).toEqual([item("Проекты"), "7 — 13 декабря"]);
    item("Проекты").click();
    colors.set("a", "#c77d1a");
    await settle();
    expect([kept.get("hidden"), document.activeElement]).toEqual([{ a: ["/a/projects/"] }, item("Проекты")]);
    expect(was.isConnected).toBe(false);
    press(document.activeElement!, "Escape");
    await settle();
    expect(calendarsList()).toBeNull();
    expect(focusedTitle()).toBe("Созвон");
  });
});

describe("the button «Календари» from the keyboard over a card", () => {
  afterEach(() => {
    delete document.documentElement.dataset.input;
  });

  it("gives the focus back on Esc to the meeting whose card had it when «v» opened the menu", async () => {
    const { ctx } = await open({ events: WEEK, failed: [], calendars: CALENDARS });
    document.documentElement.dataset.input = "keyboard";
    await openMeeting("Созвон");
    expect(document.activeElement).toBe(dialog());
    calendarsKey(ctx).run();
    await settle();
    expect(document.activeElement).toBe(item("Календарь"));
    press(document.activeElement!, "Escape");
    await settle();
    expect(calendarsList()).toBeNull();
    expect(focusedTitle()).toBe("Созвон");
  });
});

describe("the button of the failures", () => {
  afterEach(() => {
    delete document.documentElement.dataset.input;
  });

  it("lists the mailboxes and calendars that did not answer with the server's words; «Повторить» asks again with the focus on the title", async () => {
    const { backend, tell } = await open({ events: WEEK, failed: [down("a", "нет связи", "Семья"), down("a", "сервер календаря отказал (HTTP 403)", "Праздники"), down("b", "нет связи.")] });
    failuresButton()!.click();
    await settle();
    expect(failuresButton()?.getAttribute("aria-expanded")).toBe("true");
    const rows = [...failuresList()!.querySelectorAll(".row")];
    expect(rows.map((r) => r.textContent?.replace(/\s+/g, " ").trim())).toEqual(["Работа, Календарь «Семья»: Нет связи.", "Работа, Календарь «Праздники»: Сервер календаря отказал (HTTP 403).", "b: Нет связи."]);
    expect(dots(failuresList()!).slice(0, 2)).toEqual(["#3f7cc4", "#3f7cc4"]);
    expect(failuresList()!.querySelectorAll("button, [tabindex]").length).toBe(1);
    const retry = retryButton();
    expect([retry.textContent, retry.getAttribute("role"), document.getElementById(retry.getAttribute("aria-describedby")!)?.contains(rows[2])]).toEqual(["Повторить", "menuitem", true]);
    retry.focus();
    retry.click();
    expect(document.activeElement).toBe(target.querySelector("h2"));
    await settle();
    expect([failuresList(), asked(backend)]).toEqual([null, 2]);
    expect(focusedTitle()).toBe("Созвон");
    const said = () => backend.mock.calls.filter(([c]) => c === "calendar_events").map(([, a]) => (a as { retry?: boolean }).retry);
    expect(said()).toEqual([undefined, true]);
    tell("calendar-removed");
    await settle();
    expect(said()).toEqual([undefined, true, undefined]);
  });

  it("opens from the keys with the focus on «Повторить»; Esc closes it and gives the focus back to the button", async () => {
    await open({ events: WEEK, failed: [down("a")] });
    document.documentElement.dataset.input = "keyboard";
    failuresButton()!.focus();
    failuresButton()!.click();
    await settle();
    expect(document.activeElement).toBe(retryButton());
    press(document.activeElement!, "Escape");
    await settle();
    expect([failuresList(), document.activeElement]).toEqual([null, failuresButton()]);
  });

  it("goes with the failures, its open list too, and the focus in it goes to the title", async () => {
    const { backend, tell } = await open({ events: WEEK, failed: [down("a")] });
    document.documentElement.dataset.input = "keyboard";
    failuresButton()!.click();
    await settle();
    expect(document.activeElement).toBe(retryButton());
    const was = backend.getMockImplementation()!;
    backend.mockImplementation(async (command, args) => {
      const answer = await was(command, args);
      return command === "calendar_events" ? { ...(answer as Span), failed: [] } : answer;
    });
    tell("calendar-removed");
    await settle();
    expect([failuresButton(), target.querySelector(".pop"), target.querySelector(".lines")?.textContent?.trim()]).toEqual([null, null, ""]);
    expect(document.activeElement).toBe(target.querySelector("h2"));
  });
});

describe("the grid and the calendars of the mailboxes", () => {
  it("asks the range again when a mailbox's calendar is connected, and not while it waits", async () => {
    const { backend, boxes, calendars } = await open({ events: WEEK, failed: [] });
    const exchange: Status = { account_id: "a", kind: "exchange", state: "ready" };
    boxes.set("y", { id: "y", email: "ivan@yandex.ru", display_name: "", label: "Яндекс" });
    calendars([exchange, { account_id: "y", kind: "yandex", state: "needs_password" }]);
    await settle();
    expect(asked(backend)).toBe(1);
    calendars([exchange, { account_id: "y", kind: "yandex", state: "ready" }]);
    await settle();
    expect(asked(backend)).toBe(2);
  });

  it("asks the range again when a calendar is hidden or shown again", async () => {
    const { backend, ctx } = await open({ events: WEEK, failed: [] });
    ctx.settings.set("hidden", { a: ["/a/holidays/"] });
    await settle();
    expect(asked(backend)).toBe(2);
    ctx.settings.set("hidden", { a: [] });
    await settle();
    expect(asked(backend)).toBe(3);
  });

  it("opens with no mailbox's calendar connected: the week, and the line that offers to connect one", async () => {
    const { ctx, backend } = await open({ events: [], failed: [] }, { width: 1000, statuses: [{ account_id: "a", kind: "yandex", state: "needs_password" }] });
    expect(title()).not.toBe("");
    expect(target.querySelectorAll(".ec-day").length).toBeGreaterThan(0);
    expect(target.querySelector(".lines .quiet")?.textContent).toContain("Не подключён календарь ящика Работа.");
    expect([...target.querySelectorAll(".quiet button")].map((b) => b.textContent)).toContain("Подключить");
    expect(asked(backend)).toBe(1);
    expect(ctx.fail).not.toHaveBeenCalled();
  });

  it("puts the line of the mailboxes not connected above the failures, in the region read out", async () => {
    const { boxes, calendars } = await open({ events: WEEK, failed: [down("a")] });
    boxes.set("y", { id: "y", email: "ivan@yandex.ru", display_name: "", label: "Яндекс" });
    calendars([{ account_id: "a", kind: "exchange", state: "ready" }, { account_id: "y", kind: "yandex", state: "needs_password" }]);
    await settle();
    const region = target.querySelector(".lines")!;
    expect(region.firstElementChild?.classList.contains("quiet")).toBe(true);
    expect(region.firstElementChild?.textContent).toContain("Не подключён календарь ящика Яндекс.");
    expect(region.lastElementChild?.textContent).toBe("Ошибки календарей: 1");
  });
});

describe("the grid and the calendars of the mailboxes: the focus and the shades", () => {
  it("leaves the focus on the title before «Подключить» opens Settings, which give it back there", async () => {
    const { ctx, boxes, calendars } = await open({ events: WEEK, failed: [] });
    boxes.set("y", { id: "y", email: "ivan@yandex.ru", display_name: "", label: "Яндекс" });
    calendars([{ account_id: "a", kind: "exchange", state: "ready" }, { account_id: "y", kind: "yandex", state: "needs_password" }]);
    await settle();
    let remembered: Element | null = null;
    vi.mocked(ctx.ui.openSettings).mockImplementation(() => void (remembered = document.activeElement));
    const connect = [...target.querySelectorAll<HTMLButtonElement>(".quiet button")].find((b) => b.textContent === "Подключить")!;
    connect.focus();
    connect.click();
    expect(ctx.ui.openSettings).toHaveBeenCalledTimes(1);
    expect(remembered).toBe(target.querySelector("h2"));
  });

  it("paints a meeting of a mailbox's second calendar in the first shade of the mailbox's colour", async () => {
    await open({
      events: [event("Семья", "2026-12-09T07:00Z", "2026-12-09T08:00Z", { calendar: "/a/family/" }), event("Работа", "2026-12-10T07:00Z", "2026-12-10T08:00Z", { calendar: "/a/work/" })],
      failed: [],
      calendars: [
        { account_id: "a", href: "/a/work/", name: "Работа" },
        { account_id: "a", href: "/a/family/", name: "Семья" },
      ],
    });
    expect(meeting("Семья")?.getAttribute("style")).toContain(`--c: ${shade("#3f7cc4", 1)}`);
    expect(meeting("Работа")?.getAttribute("style")).toContain("--c: #3f7cc4");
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
    await vi.advanceTimersByTimeAsync(20);
    flushSync();
    expect(target.querySelector("[role=dialog]")).not.toBeNull();
    // A click on no control drops the focus to the body.
    away.mockReturnValue(true);
    card.blur();
    await vi.advanceTimersByTimeAsync(20);
    flushSync();
    expect(target.querySelector("[role=dialog]")).toBeNull();
  });
});

// A meeting the mailbox was invited to, and the letter that brought the invitation.
const INVITED = (over: Partial<Event> = {}) => event("Ретро", "2026-12-10T07:00Z", "2026-12-10T08:00Z", { mine: "unanswered", uid: "r1@example.org", ...over });
const LETTER: MeetingLetter = { message_id: "<m1@example.org>", answerable: true, answer: null };

const dialog = () => target.querySelector<HTMLElement>("[role=dialog]");
const cardButtons = () => [...(dialog()?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
const answers = () => cardButtons().map((b) => b.textContent?.trim());
const cardButton = (name: string) => cardButtons().find((b) => b.textContent?.trim() === name)!;
const lookups = (backend: ReturnType<typeof fakeContext>["backend"]) => backend.mock.calls.filter(([c]) => c === "meeting_letter");

function deferred<T>() {
  let done!: (v: T) => void;
  const promise = new Promise<T>((r) => (done = r));
  return { promise, done };
}

// The card is placed, and then focused, a frame after it opens.
async function openMeeting(title: string) {
  meeting(title)!.click();
  flushSync();
  await vi.advanceTimersByTimeAsync(20);
  flushSync();
}

// A meeting in Teams, as Exchange gives it: the place names the service, the body holds the link.
const CALL_LINK = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0";
const CALL = (over: Partial<Event> = {}) =>
  event("Звонок", "2026-12-09T07:00Z", "2026-12-09T08:00Z", { location: "Microsoft Teams", link: CALL_LINK, description: `Повестка встречи.\nПрисоединиться: ${CALL_LINK}`, ...over });
const cardRows = () => [...(dialog()?.querySelectorAll(".cr") ?? [])].map((r) => r.textContent?.trim());

describe("the card of a meeting: the call and the description", () => {
  it("puts «Подключиться» on its own row under the place, and the description folded, its link a link, with no «Ещё» for two lines", async () => {
    await open({ events: [CALL()], failed: [] });
    await openMeeting("Звонок");
    const rows = cardRows();
    expect(rows[rows.indexOf("Microsoft Teams") + 1]).toBe("Подключиться");
    expect(dialog()?.querySelector<HTMLButtonElement>(".cr button")?.title).toBe(CALL_LINK);
    const text = dialog()?.querySelector(".cal-d p");
    expect(text?.classList.contains("fade")).toBe(true);
    expect(text?.textContent).toBe(`Повестка встречи.\nПрисоединиться: ${CALL_LINK}`);
    expect([...(text?.querySelectorAll("a") ?? [])].map((a) => a.getAttribute("href"))).toEqual([CALL_LINK]);
    expect(answers()).not.toContain("Ещё");
  });

  it("takes Tab through the links of the description too, unfolded by the first of them", async () => {
    await open({ events: [CALL()], failed: [] });
    // jsdom lays nothing out: the description is longer than its first three lines.
    vi.spyOn(Element.prototype, "scrollHeight", "get").mockImplementation(function (this: Element) {
      return this.matches(".cal-d p") ? 90 : 0;
    });
    vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
      return this.matches(".cal-d p") ? 54 : 0;
    });
    await openMeeting("Звонок");
    expect(answers()).toContain("Ещё");
    cardButton("Подключиться").focus();
    press(document.activeElement!, "Tab");
    expect(document.activeElement?.getAttribute("href")).toBe(CALL_LINK);
    flushSync();
    expect(dialog()?.querySelector(".cal-d p")?.classList.contains("fade")).toBe(false);
    press(document.activeElement!, "Tab");
    expect(document.activeElement).toBe(cardButton("Свернуть"));
  });

  it("adds no row of the call and no description to a meeting without them", async () => {
    await open({ events: [CALL({ link: null, description: null })], failed: [] });
    await openMeeting("Звонок");
    const rows = cardRows();
    expect(rows.slice(rows.indexOf("Microsoft Teams") + 1)).toEqual([]);
    expect(dialog()?.querySelector(".cal-d")).toBeNull();
    expect(answers()).not.toContain("Подключиться");
  });
});

// The core's question before a link opens, as Confirm.svelte draws it: a modal dialog takes the focus
// and gives it back where it was as it goes.
function askBeforeLink() {
  const was = document.activeElement as HTMLElement;
  const box = document.body.appendChild(document.createElement("div"));
  box.setAttribute("role", "alertdialog");
  box.setAttribute("aria-modal", "true");
  box.appendChild(document.createElement("button")).focus();
  flushSync();
  return () => {
    was.focus();
    box.remove();
    flushSync();
  };
}

describe("the card of a meeting under the core's question before a link opens", () => {
  it("stays open while the question has the focus, which comes back to «Подключиться» as it goes", async () => {
    await open({ events: [CALL()], failed: [] });
    await openMeeting("Звонок");
    cardButton("Подключиться").focus();
    const answer = askBeforeLink();
    await vi.advanceTimersByTimeAsync(20);
    flushSync();
    expect(dialog()).not.toBeNull();
    answer();
    await vi.advanceTimersByTimeAsync(20);
    flushSync();
    expect(dialog()).not.toBeNull();
    expect(document.activeElement).toBe(cardButton("Подключиться"));
  });
});

describe("the answers of the card of a meeting", () => {
  beforeEach(() => void invoke.mockReset().mockResolvedValue(10));

  it("offers the three answers for a letter the mailbox can answer, and answers through the letter", async () => {
    const { backend } = await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    expect(lookups(backend)).toEqual([["meeting_letter", { accountId: "a", uid: "r1@example.org" }]]);
    expect(answers()).toEqual(["Принять", "Под вопросом", "Отклонить"]);
    cardButton("Под вопросом").click();
    await vi.advanceTimersByTimeAsync(0);
    expect(invoke).toHaveBeenCalledWith("meeting_answer", { accountId: "a", messageId: "<m1@example.org>", answer: "tentative" });
  });

  it("shows the answer that stands, with «Изменить»", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => ({ ...LETTER, answer: "accepted" }) });
    await openMeeting("Ретро");
    expect(dialog()?.querySelector(".you")?.textContent).toBe("Вы приняли");
    expect(answers()).toEqual(["Изменить"]);
  });

  it("offers none without a letter, for a letter the mailbox cannot answer, or when the lookup fails", async () => {
    const found: (() => Promise<MeetingLetter | null>)[] = [async () => null, async () => ({ ...LETTER, answerable: false }), () => Promise.reject(new Error("нет базы"))];
    const { backend, ctx } = await open({ events: [INVITED()], failed: [] }, { letter: () => found.shift()!() });
    for (let i = 0; i < 3; i++) {
      await openMeeting("Ретро");
      expect(dialog()?.querySelector(".cal-h")?.textContent).toContain("Приглашение");
      expect(answers()).toEqual([]);
      press(dialog()!, "Escape");
      flushSync();
    }
    expect(lookups(backend)).toHaveLength(3);
    expect(ctx.fail).not.toHaveBeenCalled();
  });

  it("asks nothing for a meeting without a UID", async () => {
    const { backend } = await open({ events: [INVITED({ uid: null })], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    expect(dialog()).not.toBeNull();
    expect(lookups(backend)).toEqual([]);
    expect(answers()).toEqual([]);
  });
});

describe("the answers of the card of a meeting: what it asks and what it says", () => {
  it("asks nothing for one's own meeting or a cancelled one", async () => {
    const cancelled = event("Отмена", "2026-12-11T07:00Z", "2026-12-11T08:00Z", { mine: "unanswered", uid: "c1@example.org", cancelled: true });
    const { backend } = await open({ events: [INVITED({ mine: "organizer" }), cancelled], failed: [] }, { letter: async () => LETTER });
    for (const title of ["Ретро", "Отмена"]) {
      await openMeeting(title);
      expect(dialog()?.getAttribute("aria-label")).toBe(title);
      press(dialog()!, "Escape");
      flushSync();
    }
    expect(lookups(backend)).toEqual([]);
  });

  it("shows the calendar's answer with «Изменить» when the letter has none", async () => {
    await open({ events: [INVITED({ mine: "accepted" })], failed: [] }, { letter: async () => ({ ...LETTER, answer: null }) });
    await openMeeting("Ретро");
    expect(dialog()?.querySelector(".you")?.textContent).toBe("Вы приняли");
    expect(answers()).toEqual(["Изменить"]);
  });

  it("is an invitation once its letter can be answered, for a meeting the mailbox said nothing of", async () => {
    const lookup = deferred<MeetingLetter | null>();
    await open({ events: [INVITED({ mine: "unknown" })], failed: [] }, { letter: () => lookup.promise });
    await openMeeting("Ретро");
    expect(dialog()?.querySelector(".cal-h")?.textContent).toContain("Встреча");
    lookup.done(LETTER);
    await settle();
    expect(dialog()?.querySelector(".cal-h")?.textContent).toContain("Приглашение");
    expect(answers()).toEqual(["Принять", "Под вопросом", "Отклонить"]);
  });
});

describe("the answers of the card of a meeting: the lookup and the focus", () => {
  it("shows none while the letter is looked up, and none from the lookup of a card closed meanwhile", async () => {
    const [first, second] = [deferred<MeetingLetter | null>(), deferred<MeetingLetter | null>()];
    const pending = [first.promise, second.promise];
    await open({ events: [INVITED()], failed: [] }, { letter: () => pending.shift()! });
    await openMeeting("Ретро");
    expect(answers()).toEqual([]);
    press(dialog()!, "Escape");
    flushSync();
    await openMeeting("Ретро");
    first.done(LETTER);
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    expect(dialog()).not.toBeNull();
    expect(answers()).toEqual([]);
    second.done(LETTER);
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    expect(answers()).toEqual(["Принять", "Под вопросом", "Отклонить"]);
  });

  it("leaves the focus on the card when the answers come; Tab goes through them and back to the meeting", async () => {
    const lookup = deferred<MeetingLetter | null>();
    await open({ events: [INVITED()], failed: [] }, { letter: () => lookup.promise });
    await openMeeting("Ретро");
    const card = dialog()!;
    expect(document.activeElement).toBe(card);
    const focus = vi.spyOn(HTMLElement.prototype, "focus");
    lookup.done(LETTER);
    await settle();
    expect(focus).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(card);
    focus.mockRestore();
    const walked: (string | undefined)[] = [];
    for (let i = 0; i < 3; i++) {
      press(document.activeElement!, "Tab");
      walked.push(document.activeElement?.textContent?.trim());
    }
    expect(walked).toEqual(["Принять", "Под вопросом", "Отклонить"]);
    press(document.activeElement!, "Tab");
    flushSync();
    expect(dialog()).toBeNull();
    expect(focusedTitle()).toBe("Ретро");
    expect(heard).toEqual([]);
  });

  it("goes back to the meeting on Shift+Tab from the first answer", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    cardButton("Принять").focus();
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true }));
    flushSync();
    expect(dialog()).toBeNull();
    expect(focusedTitle()).toBe("Ретро");
  });
});

describe("the answers of the card of a meeting: its place", () => {
  it("places the card again for the answers, so it stays inside the page", async () => {
    const lookup = deferred<MeetingLetter | null>();
    await open({ events: [INVITED()], failed: [] }, { letter: () => lookup.promise });
    const page = DOMRect.fromRect({ x: 0, y: 0, width: 1000, height: 600 });
    const at = DOMRect.fromRect({ x: 100, y: 500, width: 100, height: 20 });
    vi.spyOn(target.querySelector(".week")!, "getBoundingClientRect").mockReturnValue(page);
    vi.spyOn(meeting("Ретро")!, "getBoundingClientRect").mockReturnValue(at);
    await openMeeting("Ретро");
    const card = dialog()!;
    expect(card.style.top).toBe(`${beside(at, page, { w: 0, h: 0 }).top}px`);
    vi.spyOn(card, "scrollHeight", "get").mockReturnValue(300);
    lookup.done(LETTER);
    await settle();
    expect(card.style.top).toBe(`${beside(at, page, { w: 0, h: 300 }).top}px`);
    expect(card.style.top).not.toBe(`${beside(at, page, { w: 0, h: 0 }).top}px`);
  });

  it("places the card by the meeting drawn anew before the answers come", async () => {
    const lookup = deferred<MeetingLetter | null>();
    const { colors } = await open({ events: [INVITED()], failed: [] }, { letter: () => lookup.promise });
    const page = DOMRect.fromRect({ x: 0, y: 0, width: 1000, height: 600 });
    vi.spyOn(target.querySelector(".week")!, "getBoundingClientRect").mockReturnValue(page);
    const drawn = meeting("Ретро")!;
    vi.spyOn(drawn, "getBoundingClientRect").mockReturnValue(DOMRect.fromRect({ x: 100, y: 500, width: 100, height: 20 }));
    await openMeeting("Ретро");
    colors.set("a", "#c77d1a");
    flushSync();
    expect(meeting("Ретро")).not.toBe(drawn);
    const now = DOMRect.fromRect({ x: 300, y: 100, width: 100, height: 20 });
    vi.spyOn(meeting("Ретро")!, "getBoundingClientRect").mockReturnValue(now);
    const card = dialog()!;
    vi.spyOn(card, "scrollHeight", "get").mockReturnValue(300);
    lookup.done(LETTER);
    await settle();
    expect(card.style.left).toBe(`${beside(now, page, { w: 0, h: 300 }).left}px`);
    expect(card.style.top).toBe(`${beside(now, page, { w: 0, h: 300 }).top}px`);
  });
});

// WebKit and Chromium tell a focused element taken out of the page that it lost the focus, while it
// is still in the page; jsdom only forgets the focus.
function blurOnRemoval() {
  const remove = Element.prototype.remove;
  vi.spyOn(Element.prototype, "remove").mockImplementation(function (this: Element) {
    const at = document.activeElement;
    if (at && this.contains(at)) at.dispatchEvent(new FocusEvent("focusout", { relatedTarget: null, bubbles: true }));
    remove.call(this);
  });
}

describe("the answers of the card of a meeting: the focus after an answer", () => {
  it("keeps the card when the answer is told before it is sent; «Изменить» takes the focus, and Tab goes back to the meeting", async () => {
    const sent = deferred<number>();
    invoke.mockReset().mockReturnValue(sent.promise);
    const letter = { ...LETTER, message_id: "<m2@example.org>" };
    await open({ events: [INVITED()], failed: [] }, { letter: async () => letter });
    await openMeeting("Ретро");
    blurOnRemoval();
    cardButton("Принять").focus();
    cardButton("Принять").click();
    await answered({ account_id: "a", message_id: letter.message_id, answer: "accepted" });
    await settle();
    sent.done(10);
    await settle();
    expect(dialog()).not.toBeNull();
    expect(document.activeElement?.textContent?.trim()).toBe("Изменить");
    press(document.activeElement!, "Tab");
    flushSync();
    expect(dialog()).toBeNull();
    expect(focusedTitle()).toBe("Ретро");
  });

  it("takes the focus back to the card from a button taken away with it, and stays open", async () => {
    const letter = { ...LETTER, message_id: "<m3@example.org>" };
    await open({ events: [INVITED()], failed: [] }, { letter: async () => letter });
    await openMeeting("Ретро");
    const accept = cardButton("Принять");
    accept.focus();
    // The engine tells the button it lost the focus as it takes it out, before it is gone.
    accept.dispatchEvent(new FocusEvent("focusout", { relatedTarget: null, bubbles: true }));
    await answered({ account_id: "a", message_id: letter.message_id, answer: "accepted" });
    flushSync();
    expect(accept.isConnected).toBe(false);
    await vi.advanceTimersByTimeAsync(20);
    flushSync();
    expect(dialog()).not.toBeNull();
    expect(document.activeElement).toBe(dialog());
  });
});

describe("the grid after an answer to an invitation", () => {
  beforeEach(() => void invoke.mockReset().mockResolvedValue(10));

  it("asks its range again once for a burst of answers told", async () => {
    const { backend, tell } = await open({ events: WEEK, failed: [] });
    for (let i = 0; i < 3; i++) {
      tell("meeting-answered", { account_id: "a", message_id: "<m1@example.org>", answer: "accepted" });
      await vi.advanceTimersByTimeAsync(100);
    }
    expect(asked(backend)).toBe(1);
    await settle();
    expect(asked(backend)).toBe(2);
  });

  it("keeps the card of a meeting answered and still in the range, with the focus in it", async () => {
    const events = [INVITED(), WEEK[0]];
    const { backend, tell } = await open({ events, failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    cardButton("Принять").focus();
    cardButton("Принять").click();
    await vi.advanceTimersByTimeAsync(0);
    events[0] = INVITED({ mine: "accepted" });
    tell("meeting-answered", { account_id: "a", message_id: "<m1@example.org>", answer: "accepted" });
    await settle();
    expect(asked(backend)).toBe(2);
    expect(meeting("Ретро")).toBeDefined();
    expect(dialog()).not.toBeNull();
    expect(dialog()!.contains(document.activeElement)).toBe(true);
  });

  it("closes the card of a meeting declined and sent, and leaves the focus on the grid", async () => {
    const events = [INVITED(), WEEK[0]];
    const { tell } = await open({ events, failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    cardButton("Отклонить").focus();
    cardButton("Отклонить").click();
    await vi.advanceTimersByTimeAsync(0);
    expect(invoke).toHaveBeenCalledWith("meeting_answer", { accountId: "a", messageId: "<m1@example.org>", answer: "declined" });
    events[0] = INVITED({ mine: "declined" });
    tell("meeting-answered", { account_id: "a", message_id: "<m1@example.org>", answer: "declined" });
    await settle();
    expect(meeting("Ретро")).toBeUndefined();
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(target.querySelector(".grid"));
  });
});

// The core's menu of answers, as the main window draws it over the page.
const menu = () => document.querySelector<HTMLElement>(".pop");
const menuItems = () => [...(menu()?.querySelectorAll<HTMLButtonElement>("button.mi") ?? [])].map((b) => b.textContent?.trim());
const ANSWERS = ["Принять1", "Под вопросом2", "Отклонить3"];

function withAnswerMenu() {
  let close: (() => void) | undefined;
  beforeEach(async () => {
    invoke.mockReset().mockResolvedValue(10);
    close = await answerMenu(document.body);
  });
  afterEach(() => close?.());
}

async function answerKey(title: string) {
  meeting(title)!.focus();
  press(meeting(title)!, "y");
  await settle();
}

describe("the key of the answer to an invitation in the grid", () => {
  withAnswerMenu();

  it("opens the core's menu under the meeting; «2» answers through its letter, and the focus is back on the meeting", async () => {
    const { backend } = await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    vi.spyOn(meeting("Ретро")!, "getBoundingClientRect").mockReturnValue(DOMRect.fromRect({ x: 100, y: 200, width: 120, height: 40 }));
    await answerKey("Ретро");
    expect(lookups(backend)).toEqual([["meeting_letter", { accountId: "a", uid: "r1@example.org" }]]);
    expect(menuItems()).toEqual(ANSWERS);
    expect([menu()!.style.left, menu()!.style.top]).toEqual(["116px", "244px"]);
    expect(dialog()).toBeNull();
    press(document.activeElement!, "2");
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    expect(invoke).toHaveBeenCalledWith("meeting_answer", { accountId: "a", messageId: "<m1@example.org>", answer: "tentative" });
    expect(menu()).toBeNull();
    expect(focusedTitle()).toBe("Ретро");
    expect(heard).toEqual([]);
  });

  it("opens nothing for a letter it cannot answer, without one or when the lookup fails, and keeps the key from the window", async () => {
    const found: (() => Promise<MeetingLetter | null>)[] = [async () => null, async () => ({ ...LETTER, answerable: false }), () => Promise.reject(new Error("нет базы"))];
    const { backend, ctx } = await open({ events: [INVITED()], failed: [] }, { letter: () => found.shift()!() });
    for (let i = 0; i < 3; i++) {
      await answerKey("Ретро");
      expect(menu()).toBeNull();
    }
    expect(lookups(backend)).toHaveLength(3);
    expect(focusedTitle()).toBe("Ретро");
    expect(heard).toEqual([]);
    expect(ctx.fail).not.toHaveBeenCalled();
  });

  it("asks nothing for one's own meeting, a cancelled one or one without a UID", async () => {
    const cancelled = event("Отмена", "2026-12-11T07:00Z", "2026-12-11T08:00Z", { mine: "unanswered", uid: "c1@example.org", cancelled: true });
    const { backend } = await open({ events: [INVITED({ mine: "organizer" }), cancelled, WEEK[0]], failed: [] }, { letter: async () => LETTER });
    for (const title of ["Ретро", "Отмена", "Планёрка"]) await answerKey(title);
    expect(lookups(backend)).toEqual([]);
    expect(menu()).toBeNull();
    expect(heard).toEqual([]);
  });
});

describe("the key of the answer to an invitation in the grid: the lookup, the card and Esc", () => {
  withAnswerMenu();

  it("opens nothing from a late lookup once the focus has gone to another meeting", async () => {
    const lookup = deferred<MeetingLetter | null>();
    const { backend } = await open({ events: [INVITED(), WEEK[0]], failed: [] }, { letter: () => lookup.promise });
    await answerKey("Ретро");
    expect(lookups(backend)).toHaveLength(1);
    meeting("Планёрка")!.focus();
    lookup.done(LETTER);
    await settle();
    expect(menu()).toBeNull();
    expect(focusedTitle()).toBe("Планёрка");
  });

  it("opens at once from the card whose letter is known, keeps the card open, and gives the focus back to it", async () => {
    const { backend } = await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    const card = dialog()!;
    expect(document.activeElement).toBe(card);
    press(card, "y");
    flushSync();
    expect(menuItems()).toEqual(ANSWERS);
    expect(lookups(backend)).toHaveLength(1);
    await settle();
    expect(menu()!.contains(document.activeElement)).toBe(true);
    expect(dialog()).toBe(card);
    press(document.activeElement!, "1");
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    expect(invoke).toHaveBeenCalledWith("meeting_answer", { accountId: "a", messageId: "<m1@example.org>", answer: "accepted" });
    expect(dialog()).toBe(card);
    expect(document.activeElement).toBe(card);
  });

  it("closes the menu on Esc with the focus back on the meeting, or in its card, which stays open", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await answerKey("Ретро");
    press(document.activeElement!, "Escape");
    flushSync();
    expect(menu()).toBeNull();
    expect(focusedTitle()).toBe("Ретро");
    expect(dialog()).toBeNull();
    await openMeeting("Ретро");
    press(dialog()!, "y");
    await settle();
    press(document.activeElement!, "Escape");
    await settle();
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(dialog());
    expect(invoke).not.toHaveBeenCalled();
    expect(heard).toEqual([]);
  });
});

// The focus goes to a control outside the page.
function leavePage() {
  const away = document.body.appendChild(document.createElement("button"));
  away.focus();
  flushSync();
  away.remove();
}

describe("the key of the answer to an invitation in the grid: the grid drawn anew under the menu", () => {
  withAnswerMenu();

  it("gives the focus to the meeting drawn anew after «1», when another meeting's answer asked the range again", async () => {
    const { tell } = await open({ events: [INVITED(), WEEK[0]], failed: [] }, { letter: async () => LETTER });
    await answerKey("Ретро");
    const drawn = meeting("Ретро");
    tell("meeting-answered", { account_id: "a", message_id: "<p1@example.org>", answer: "accepted" });
    await settle();
    expect(meeting("Ретро")).not.toBe(drawn);
    expect(menu()!.contains(document.activeElement)).toBe(true);
    press(document.activeElement!, "1");
    flushSync();
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(meeting("Ретро"));
    expect(heard).toEqual([]);
  });

  it("sends «1» picked after the page went with the menu still open", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await answerKey("Ретро");
    unmount(shown!);
    shown = undefined;
    press(menu()!.querySelector("button")!, "1");
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    expect(menu()).toBeNull();
    expect(invoke).toHaveBeenCalledWith("meeting_answer", { accountId: "a", messageId: "<m1@example.org>", answer: "accepted" });
  });

  it("gives the focus to the meeting drawn anew after Esc, when a colour changed", async () => {
    const { colors } = await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await answerKey("Ретро");
    const drawn = meeting("Ретро");
    colors.set("a", "#c77d1a");
    flushSync();
    expect(meeting("Ретро")).not.toBe(drawn);
    press(document.activeElement!, "Escape");
    flushSync();
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(meeting("Ретро"));
  });
});

describe("the key of the answer to an invitation in the grid: the card under the menu", () => {
  withAnswerMenu();

  it("keeps the card and its focus after «1» pressed before the menu is shown, and closes it once the focus leaves the page", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    const card = dialog()!;
    press(card, "y");
    press(card, "1");
    flushSync();
    expect(invoke).toHaveBeenCalledWith("meeting_answer", { accountId: "a", messageId: "<m1@example.org>", answer: "accepted" });
    expect(menu()).toBeNull();
    expect(dialog()).toBe(card);
    expect(document.activeElement).toBe(card);
    leavePage();
    expect(dialog()).toBeNull();
  });

  it("gives the focus back to the card after a lone Ctrl, and the card still closes once the focus leaves it", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    press(dialog()!, "y");
    await settle();
    expect(menu()!.contains(document.activeElement)).toBe(true);
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Control", ctrlKey: true, bubbles: true, cancelable: true }));
    flushSync();
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(dialog());
    leavePage();
    expect(dialog()).toBeNull();
  });

  it("leaves «y» typed in a field of the page to the field", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    const field = dialog()!.appendChild(document.createElement("input"));
    field.focus();
    const y = new KeyboardEvent("keydown", { key: "y", bubbles: true, cancelable: true });
    field.dispatchEvent(y);
    await settle();
    expect(y.defaultPrevented).toBe(false);
    expect(menu()).toBeNull();
    expect(heard).toEqual(["y"]);
  });
});

describe("the key of the answer to an invitation in the grid: the focus outside the card", () => {
  withAnswerMenu();

  async function askFromCard() {
    await open({ events: [INVITED(), WEEK[0]], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    press(dialog()!, "y");
    await settle();
    expect(menu()!.contains(document.activeElement)).toBe(true);
  }

  it("closes the card when a press outside it closes the menu and takes the focus", async () => {
    await askFromCard();
    const other = meeting("Планёрка")!;
    other.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
    other.focus();
    await settle();
    expect(menu()).toBeNull();
    expect(dialog()).toBeNull();
    expect(focusedTitle()).toBe("Планёрка");
  });

  it("closes the card when the focus is outside it as the menu goes", async () => {
    await askFromCard();
    meeting("Планёрка")!.focus();
    document.body.dispatchEvent(new WheelEvent("wheel", { bubbles: true }));
    await settle();
    expect(menu()).toBeNull();
    expect(dialog()).toBeNull();
    expect(focusedTitle()).toBe("Планёрка");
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
    expect(askedLast(backend)).toEqual({ from: new Date(2026, 11, 14).getTime() / 1000, to: new Date(2026, 11, 21).getTime() / 1000, keep: true });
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
    expect(titles).toEqual(["Календари (v)", "Рабочие часы (Ctrl+0)", "Сегодня (Home)", "Назад (PageUp)", "Вперёд (PageDown)"]);
  });

  it("shows the next week on «›» and names it", async () => {
    const { backend } = await open({ events: WEEK, failed: [] }, { width: 1000 });
    button("Вперёд").click();
    await settle();
    expect(askedLast(backend)).toEqual({ from: new Date(2026, 11, 14).getTime() / 1000, to: new Date(2026, 11, 21).getTime() / 1000, keep: true });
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
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: new Date(2026, 11, 9).getTime() / 1000, to: new Date(2026, 11, 10).getTime() / 1000, keep: true });
    expect(title()).toBe("Ср, 9 декабря");
  });
});

// Letters at their moments, read in Moscow: Wednesday 9:12, Thursday 13:00, and three close together
// on Friday from 9:12.
const sec = (day: number, h: number, m: number) => new Date(2026, 11, day, h, m).getTime() / 1000;
const waiting = (deadline: number) => ({ status: "waiting", deadline, due: deadline }) as FollowupInfo;
const LETTERS = [
  row(1, { subject: "Отчёт за ноябрь", snoozed_until: sec(9, 9, 12) }),
  row(2, { subject: "Закупка", followup: waiting(sec(10, 13, 0)) }),
  row(3, { subject: "Счёт", snoozed_until: sec(11, 9, 12) }),
  row(4, { subject: "Договор", snoozed_until: sec(11, 9, 20) }),
  row(5, { subject: "Смета", followup: waiting(sec(11, 9, 12)) }),
];

const pill = (text: string) => [...target.querySelectorAll<HTMLElement>(".mailp")].find((el) => el.textContent?.trim() === text);
const pills = () => [...target.querySelectorAll<HTMLElement>(".mailp")].map((el) => el.textContent?.trim()).sort();
const listsAsked = (backend: ReturnType<typeof fakeContext>["backend"]) => backend.mock.calls.filter(([c]) => c === "messages").length;

describe("the letters in the grid", () => {
  it("shows a snoozed letter at its return, a wait at its deadline, and several close together as one pill", async () => {
    await open({ events: [], failed: [] }, { rows: LETTERS });
    expect(pills()).toEqual(["3 письма", "Вернётся: Отчёт за ноябрь", "Ответ нужен: Закупка"]);
    const back = pill("Вернётся: Отчёт за ноябрь")!;
    expect(dayOf(back)).toContain("ec-wed");
    expect(dayOf(pill("3 письма")!)).toContain("ec-fri");
    expect(back.getAttribute("role")).toBe("button");
    expect(back.tabIndex).toBe(0);
    expect(back.getAttribute("aria-label")).toBe("Вернётся: Отчёт за ноябрь, 9:12");
    expect(pill("3 письма")?.getAttribute("aria-label")).toBe("3 письма, 9:12");
  });

  it("shows the letters of a plugin only while it is on", async () => {
    const { plugins } = await open({ events: [], failed: [] }, { rows: LETTERS });
    plugins.delete("snooze");
    flushSync();
    expect(pills()).toEqual(["Ответ нужен: Закупка", "Ответ нужен: Смета"]);
    plugins.delete("followups");
    flushSync();
    expect(pills()).toEqual([]);
    plugins.add("snooze");
    await settle();
    expect(pills()).toEqual(["2 письма", "Вернётся: Отчёт за ноябрь"]);
  });

  it("shows the letters in a page of one day too", async () => {
    await open({ events: [], failed: [] }, { width: 600, rows: LETTERS });
    expect(pills()).toEqual(["Вернётся: Отчёт за ноябрь"]);
  });

  it("asks for the letters again once after a burst of changes, and not the mailboxes for meetings", async () => {
    const { backend, changed } = await open({ events: WEEK, failed: [] }, { rows: LETTERS });
    const before = listsAsked(backend);
    for (let i = 0; i < 4; i++) {
      changed();
      await vi.advanceTimersByTimeAsync(100);
    }
    expect(listsAsked(backend)).toBe(before);
    await settle();
    // The snoozed letters and the waits: two lists, asked once each.
    expect(listsAsked(backend)).toBe(before + 2);
    expect(asked(backend)).toBe(1);
  });

  it("draws nothing anew when the letters asked again are the same", async () => {
    const { changed } = await open({ events: WEEK, failed: [] }, { rows: LETTERS });
    const [planning, back] = [meeting("Планёрка"), pill("Вернётся: Отчёт за ноябрь")];
    back?.focus();
    changed();
    await settle();
    expect(meeting("Планёрка")).toBe(planning);
    expect(pill("Вернётся: Отчёт за ноябрь")).toBe(back);
    expect(document.activeElement).toBe(back);
  });

  it("puts the focus on the first meeting to come, past a letter before it, when the page opens", async () => {
    await open({ events: WEEK, failed: [] }, { focused: true, rows: [row(1, { subject: "Скоро", snoozed_until: sec(9, 12, 30) })] });
    expect(focusedTitle()).toBe("Созвон");
  });
});

describe("a pill over the meetings", () => {
  it("shifts none of them and lies aside past the highest of them", async () => {
    await open(
      {
        events: [event("Долгая", "2026-12-09T07:00Z", "2026-12-09T09:00Z"), event("Вторая", "2026-12-09T08:00Z", "2026-12-09T08:30Z"), event("Одна", "2026-12-10T07:00Z", "2026-12-10T08:00Z")],
        failed: [],
      },
      { rows: [row(1, { subject: "А", snoozed_until: sec(9, 11, 10) }), row(2, { subject: "Б", snoozed_until: sec(10, 10, 15) }), row(3, { subject: "В", snoozed_until: sec(10, 16, 0) })] },
    );
    expect(meeting("Долгая")?.classList.contains("under")).toBe(true);
    expect(["--level", "--order"].map((p) => meeting("Вторая")?.style.getPropertyValue(p))).toEqual(["1", "1"]);
    const alone = meeting("Одна")!;
    expect([...alone.classList].filter((c) => c === "under" || c === "over")).toEqual([]);
    // The library gives a meeting alone the whole column, as one of one.
    expect(alone.style.getPropertyValue("inline-size")).toBe("calc((100% - var(--ec-event-col-gap)) / 1 * 1)");
    expect(pill("Вернётся: А")?.classList.contains("aside")).toBe(true);
    expect(pill("Вернётся: А")?.style.getPropertyValue("--level")).toBe("2");
    expect(pill("Вернётся: Б")?.style.getPropertyValue("--level")).toBe("1");
    expect(pill("Вернётся: В")?.classList.contains("aside")).toBe(false);
  });

  it("is walked by the arrows with the meetings, in time order", async () => {
    await open({ events: WEEK, failed: [] }, { rows: LETTERS });
    meeting("Планёрка")?.focus();
    press(document.activeElement!, "ArrowUp");
    expect(document.activeElement).toBe(pill("Вернётся: Отчёт за ноябрь"));
    press(document.activeElement!, "ArrowDown");
    expect(focusedTitle()).toBe("Планёрка");
    press(meeting("Ретро")!, "ArrowDown");
    expect(document.activeElement).toBe(pill("Ответ нужен: Закупка"));
    expect(heard).toEqual([]);
  });
});

describe("opening a pill", () => {
  it("opens its one letter in the list of its plugin, on Enter, Space or a click", async () => {
    const { opened } = await open({ events: [], failed: [] }, { rows: LETTERS });
    const back = pill("Вернётся: Отчёт за ноябрь")!;
    back.focus();
    press(back, "Enter");
    expect(opened).toHaveBeenLastCalledWith(1, "snooze");
    press(back, " ");
    expect(opened).toHaveBeenCalledTimes(2);
    pill("Ответ нужен: Закупка")?.click();
    expect(opened).toHaveBeenLastCalledWith(2, "followups");
    expect(heard).toEqual([]);
  });

  it("lists the letters of several with their times in a card, where the arrows and Enter open one", async () => {
    const { opened } = await open({ events: [], failed: [] }, { rows: LETTERS });
    const group = pill("3 письма")!;
    group.focus();
    press(group, "Enter");
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    const card = target.querySelector<HTMLElement>("[role=dialog]")!;
    expect(card.getAttribute("aria-label")).toBe("3 письма");
    const items = [...card.querySelectorAll<HTMLButtonElement>("button")];
    expect(items.map((b) => b.textContent?.replace(/\s+/g, " ").trim())).toEqual(["9:12 Вернётся: Счёт", "9:12 Ответ нужен: Смета", "9:20 Вернётся: Договор"]);
    expect(document.activeElement).toBe(items[0]);
    expect(group.classList.contains("sel")).toBe(true);
    press(items[0], "ArrowDown");
    expect(document.activeElement).toBe(items[1]);
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    items[1].dispatchEvent(enter);
    // The button's own Enter clicks it.
    expect(enter.defaultPrevented).toBe(false);
    items[1].click();
    flushSync();
    expect(opened).toHaveBeenCalledOnce();
    expect(opened).toHaveBeenCalledWith(5, "followups");
    expect(target.querySelector("[role=dialog]")).toBeNull();
  });

  it("closes the card of several on Esc and gives the focus back to the pill", async () => {
    await open({ events: [], failed: [] }, { rows: LETTERS });
    pill("3 письма")?.click();
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    press(document.activeElement!, "Escape");
    flushSync();
    expect(target.querySelector("[role=dialog]")).toBeNull();
    expect(document.activeElement).toBe(pill("3 письма"));
    expect(heard).toEqual([]);
  });
});

describe("the card of several when the letters are asked again", () => {
  it("closes when its pill is gone, and leaves the focus on the grid", async () => {
    const rows = [...LETTERS];
    const { changed } = await open({ events: [], failed: [] }, { rows });
    pill("3 письма")?.click();
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    rows.splice(2, 3);
    changed();
    await settle();
    expect(target.querySelector("[role=dialog]")).toBeNull();
    expect(document.activeElement).toBe(target.querySelector(".grid"));
  });
});

describe("the width of a card", () => {
  const ruleOf = (selector: string) => gridRules().find((r) => r.selectorText?.replace(/\s+/g, " ") === selector)!;

  it("is a meeting's as wide as its three answers in one row, within a bound and the window", async () => {
    await open({ events: [INVITED()], failed: [] }, { letter: async () => LETTER });
    await openMeeting("Ретро");
    expect(answers()).toEqual(["Принять", "Под вопросом", "Отклонить"]);
    const rule = ruleOf(".card:has(.cal)");
    expect(dialog()!.matches(rule.selectorText)).toBe(true);
    expect(rule.style.getPropertyValue("width")).toBe("max-content");
    expect(rule.style.getPropertyValue("min-width")).toBe("min(298px, calc(100vw - 16px))");
    expect(rule.style.getPropertyValue("max-width")).toBe("min(380px, calc(100vw - 16px))");
  });

  it("stays as it was for the letters of a pill, which are cut to it", async () => {
    await open({ events: [], failed: [] }, { rows: LETTERS });
    pill("3 письма")?.click();
    flushSync();
    await vi.advanceTimersByTimeAsync(20);
    const rule = ruleOf(".card:has(.cal)");
    expect(dialog()!.matches(rule.selectorText)).toBe(false);
    const card = ruleOf(".card");
    expect(card.style.getPropertyValue("width")).toBe("298px");
    expect(card.style.getPropertyValue("max-width")).toBe("calc(100vw - 16px)");
  });
});

// A meeting called off on Wednesday between two others (screen 5 of 04-week-of-use.html).
const OFF = event("Отмена", "2026-12-09T09:00Z", "2026-12-09T10:00Z", { cancelled: true, uid: "off@corp.example", change_key: "ck-off" });
const AROUND = [WEEK[0], OFF, WEEK[1]];
const removals = (backend: ReturnType<typeof fakeContext>["backend"]) => backend.mock.calls.filter(([c]) => c === "calendar_remove").map(([, a]) => a);
const weekAsks = (backend: ReturnType<typeof fakeContext>["backend"]) => backend.mock.calls.filter(([c, a]) => c === "calendar_events" && a!.to - a!.from === 7 * 86400).length;

// The grid with the calendar's button in a cancelled meeting's card, as the plugin adds it. The
// meetings removed are the plugin's for the window: the offers are taken back after each test.
function withRemoval() {
  let stop: (() => void) | undefined;
  let made: ReturnType<typeof fakeContext> | undefined;
  afterEach(async () => {
    stop?.();
    await Promise.all(made?.offers.map((o) => o.run()) ?? []);
  });
  return async (span: Given, o: Parameters<typeof open>[1] = {}) => {
    made = await open(span, o);
    stop = await meetingAction(removeAction(made.ctx));
    return made;
  };
}

async function removeByKey(key: "Delete" | "#") {
  const off = meeting("Отмена")!;
  off.focus();
  off.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey: key === "#", bubbles: true, cancelable: true }));
  await settle();
}

describe("removing a cancelled meeting from the calendar", () => {
  const openWith = withRemoval();

  it("offers «Удалить из календаря» in its card once the calendar holds it; pressed, the meeting leaves the grid with an offer to undo, and the focus goes on", async () => {
    const { backend, offers } = await openWith({ events: AROUND, failed: [] });
    await openMeeting("Отмена");
    await settle();
    await vi.dynamicImportSettled();
    flushSync();
    const lookup = backend.mock.calls.filter(([c]) => c === "calendar_events").at(-1)?.[1];
    expect(lookup).toEqual({ from: Date.UTC(2026, 11, 9, 9) / 1000, to: Date.UTC(2026, 11, 9, 10) / 1000 });
    const remove = cardButtons().find((b) => b.textContent?.trim() === "Удалить из календаря")!;
    remove.focus();
    remove.click();
    await settle();
    expect(meeting("Отмена")).toBeUndefined();
    expect(dialog()).toBeNull();
    expect(offers.map((o) => o.text)).toEqual(["Встреча удалена из календаря"]);
    expect(focusedTitle()).toBe("Созвон");
    expect(removals(backend)).toEqual([]);
  });

  it("removes it on the server with its id and version once the offer runs out, and asks the week again", async () => {
    const { backend, offers } = await openWith({ events: AROUND, failed: [] });
    await removeByKey("Delete");
    const before = weekAsks(backend);
    offers[0].done?.();
    await settle();
    expect(removals(backend)).toEqual([{ accountId: "a", id: "Отмена", changeKey: "ck-off" }]);
    expect(weekAsks(backend)).toBe(before + 1);
    expect(meeting("Отмена")).toBeUndefined();
    expect(meeting("Созвон")).toBeDefined();
  });
});

describe("removing a cancelled meeting: undo and a refusal", () => {
  const openWith = withRemoval();

  it("brings it back on undo, and the server is not asked", async () => {
    const { backend, offers } = await openWith({ events: AROUND, failed: [] });
    await removeByKey("Delete");
    expect(meeting("Отмена")).toBeUndefined();
    await offers[0].run();
    await settle();
    expect(meeting("Отмена")).toBeDefined();
    expect(removals(backend)).toEqual([]);
  });

  it("brings it back with the server's word when the server refuses, and asks the week again", async () => {
    const refusal = { kind: "conflict", message: "встреча изменилась на сервере, календарь обновится" };
    const { backend, offers, ctx } = await openWith({ events: AROUND, failed: [] }, { remove: () => Promise.reject(refusal) });
    await removeByKey("Delete");
    const before = weekAsks(backend);
    offers[0].done?.();
    await settle();
    expect(removals(backend)).toHaveLength(1);
    expect(meeting("Отмена")).toBeDefined();
    expect(ctx.fail).toHaveBeenCalledWith(refusal);
    expect(weekAsks(backend)).toBe(before + 1);
  });
});

describe("removing a cancelled meeting: the keys", () => {
  const openWith = withRemoval();

  it("take it out on Delete and # as the button does; on another meeting they do nothing and stay in the page", async () => {
    const { backend, offers } = await openWith({ events: AROUND, failed: [] });
    await removeByKey("Delete");
    expect(meeting("Отмена")).toBeUndefined();
    expect(focusedTitle()).toBe("Созвон");
    await offers[0].run();
    await settle();
    await removeByKey("#");
    expect(meeting("Отмена")).toBeUndefined();
    expect(offers).toHaveLength(2);
    await offers[1].run();
    await settle();
    for (const key of ["Delete", "#"]) {
      meeting("Созвон")!.focus();
      meeting("Созвон")!.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey: key === "#", bubbles: true, cancelable: true }));
      await settle();
    }
    expect(meeting("Созвон")).toBeDefined();
    expect(offers).toHaveLength(2);
    expect(removals(backend)).toEqual([]);
    expect(heard).toEqual([]);
  });
});

describe("removing a cancelled meeting: the grid hears the server", () => {
  const openWith = withRemoval();

  it("asks the week again when the backend says a meeting was removed, from this window or another", async () => {
    const { backend, offers, tell } = await openWith({ events: AROUND, failed: [] }, { remove: async () => {} });
    await removeByKey("Delete");
    const before = weekAsks(backend);
    await offers[0].done?.();
    await settle();
    expect(removals(backend)).toHaveLength(1);
    expect(weekAsks(backend)).toBe(before);
    tell("calendar-removed");
    await settle();
    expect(weekAsks(backend)).toBe(before + 1);
  });
});

describe("removing a cancelled meeting: the keys, the mailbox and the focus", () => {
  const openWith = withRemoval();

  it("does nothing on Delete for a cancelled meeting of a Google mailbox", async () => {
    const { offers, backend } = await openWith({ events: AROUND, failed: [] }, { statuses: [{ account_id: "a", kind: "google", state: "ready" }] });
    await removeByKey("Delete");
    expect(meeting("Отмена")).toBeDefined();
    expect(offers).toEqual([]);
    expect(removals(backend)).toEqual([]);
  });

  it("gives the focus to the meeting before the last one removed", async () => {
    await openWith({ events: [WEEK[0], OFF], failed: [] });
    await removeByKey("Delete");
    expect(meeting("Отмена")).toBeUndefined();
    expect(focusedTitle()).toBe("Планёрка");
  });

  it("removes on Delete the meeting whose open card has the focus", async () => {
    const { offers } = await openWith({ events: AROUND, failed: [] });
    await openMeeting("Отмена");
    await settle();
    expect(dialog()?.contains(document.activeElement)).toBe(true);
    press(document.activeElement!, "Delete");
    await settle();
    expect(meeting("Отмена")).toBeUndefined();
    expect(offers.map((o) => o.text)).toEqual(["Встреча удалена из календаря"]);
    expect(focusedTitle()).toBe("Созвон");
  });
});
