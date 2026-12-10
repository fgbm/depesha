// @vitest-environment jsdom
// The plugin follows the calendars in an effect: only the browser build of Svelte runs it.
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";

// The reader's own midnight places a day of a whole-day meeting: pinned, as on any machine the test runs on.
const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});
import { flushSync, mount, tick, unmount } from "svelte";
import { MeetingCard, type Meeting, type MeetingCardAt, type Notice, type PluginContext, type Wall } from "@depesha/plugin-api";
import { i18n } from "../../src/lib/i18n.svelte";
import { meetingAction } from "../../src/lib/testing";
import type { Event, Status } from "./events";
import { noticeOf } from "./card";
import { removeAction } from "./removable";
import RemoveShell from "./RemoveShell.svelte";
import { followStatus } from "./status.svelte";

// 11 December 2026, 12:00–13:00 UTC.
const wall = (hour: number, minute = 0): Wall => ({ year: 2026, month: 12, day: 11, hour, minute, all_day: false, zone: "UTC", offset: 0 });
const T12 = Date.UTC(2026, 11, 11, 12) / 1000;
const T13 = Date.UTC(2026, 11, 11, 13) / 1000;

const meeting = (over: Partial<Meeting> = {}): Meeting => ({
  uid: "w1@corp.example", sequence: 1, title: "Рабочая группа", cancelled: true, start: wall(12), end: wall(13), all_day: false,
  location: null, link: null, organizer: null, attendees: [], repeat: null, description: null, ...over,
});

// The letter of a cancellation, as the reader reads its calendar.
const notice = (over: Partial<Meeting> = {}, cancelled = true): Notice => ({
  method: cancelled ? "cancel" : "request", cancelled, sequence: 1, file: null, problem: null, events: [meeting({ cancelled, ...over })],
  previous: null, answer: null, previous_answer: null, answerable: false,
});

const letterCard = (n: Notice): MeetingCardAt => ({ notice: n, row: { account_id: "a", message_id: "<c1@corp.example>" } });

// The meeting in the mailbox's calendar, called off.
const item = (over: Partial<Event> = {}): Event => ({
  account_id: "a", id: "AAMkW", change_key: "ck1", uid: "w1@corp.example", title: "Рабочая группа", start: wall(12), end: wall(13), all_day: false,
  location: null, link: null, description: null, organizer: null, mine: "accepted", cancelled: true, calendar: null, ...over,
});

const box = (kind: Status["kind"], state: Status["state"] = "ready", account_id = "a"): Status => ({ account_id, kind, state });

interface Offer {
  text: string;
  run: () => Promise<void>;
  done?: () => void | Promise<void>;
}

let stops: (() => void)[] = [];
let shown: ReturnType<typeof mount> | undefined;
afterEach(() => {
  if (shown) unmount(shown);
  shown = undefined;
  stops.forEach((stop) => stop());
  stops = [];
  document.body.innerHTML = "";
});

async function settled() {
  for (let i = 0; i < 3; i++) {
    flushSync();
    await vi.dynamicImportSettled();
    await new Promise((done) => setTimeout(done, 0));
  }
  flushSync();
}

// The mailboxes' calendars as `statuses` tell them, and the meetings the calendar holds: `events`
// is read at each lookup, so a test can change the calendar. A removal is what `remove` answers.
async function given(statuses: Status[], events: Event[], remove: () => Promise<void> = async () => {}) {
  const offers: Offer[] = [];
  const backend = vi.fn(async (command: string, _args?: Record<string, unknown>) => {
    if (command === "calendar_status") return statuses;
    if (command === "calendar_events") return { events: [...events], failed: [], calendars: [] };
    if (command === "calendar_remove") return remove();
    return undefined;
  });
  const ctx = {
    lang: () => "ru",
    t: (text: { ru: string }) => text.ru,
    backend,
    onBackend: () => {},
    fail: vi.fn(),
    mail: { accounts: () => statuses.map((s) => ({ id: s.account_id })), offerUndo: (text: string, run: () => Promise<void>, done?: () => void | Promise<void>) => offers.push({ text, run, done }) },
  } as unknown as PluginContext;
  stops.push(followStatus(ctx));
  await settled();
  return { ctx, backend, offers };
}

const lookups = (backend: ReturnType<typeof vi.fn>) => backend.mock.calls.filter(([c]) => c === "calendar_events").map(([, a]) => a);
const removals = (backend: ReturnType<typeof vi.fn>) => backend.mock.calls.filter(([c]) => c === "calendar_remove").map(([, a]) => a);

describe("the button of a cancelled meeting's card", () => {
  it("is there once the calendar of an Exchange or a Yandex mailbox holds the meeting called off, found by its UID in its time", async () => {
    for (const kind of ["exchange", "yandex"] as const) {
      const uid = `${kind}@corp.example`;
      const found = item({ uid, id: `AAMk-${kind}`, title: "Отменено: Рабочая группа" });
      const { ctx, backend } = await given([box(kind)], [item({ uid: "other@corp.example" }), found]);
      const provide = removeAction(ctx);
      const card = letterCard(notice({ uid }));
      expect(provide(card)).toBeNull();
      await settled();
      expect(provide(card)).toEqual({ component: RemoveShell, props: { ctx, event: found } });
      expect(lookups(backend)).toEqual([{ from: T12, to: T13 }]);
    }
  });

  it("is not there for a Google mailbox, a mailbox waiting for its password or a meeting still on, which ask nothing", async () => {
    const cards = [
      { statuses: [box("google")], card: letterCard(notice({ uid: "g@corp.example" })) },
      { statuses: [box("yandex", "needs_password")], card: letterCard(notice({ uid: "y@corp.example" })) },
      { statuses: [box("exchange")], card: letterCard(notice({ uid: "on@corp.example" }, false)) },
    ];
    for (const { statuses, card } of cards) {
      const { ctx, backend } = await given(statuses, [item({ uid: card.notice.events[0].uid, cancelled: card.notice.cancelled })]);
      const provide = removeAction(ctx);
      expect(provide(card)).toBeNull();
      await settled();
      expect(provide(card)).toBeNull();
      expect(lookups(backend)).toEqual([]);
    }
  });

  it("is not there when the calendar holds no such meeting: another UID, another mailbox's, or one not called off", async () => {
    const uid = "none@corp.example";
    const { ctx, backend } = await given([box("exchange"), box("exchange", "ready", "b")], [item({ uid: "else@corp.example" }), item({ uid, account_id: "b" }), item({ uid, cancelled: false })]);
    const provide = removeAction(ctx);
    const card = letterCard(notice({ uid }));
    provide(card);
    await settled();
    expect(lookups(backend)).toHaveLength(1);
    expect(provide(card)).toBeNull();
  });
});

describe("the button of a cancelled meeting's card: how its meeting is found", () => {
  it("knows a meeting without a UID by its time and name", async () => {
    const found = item({ id: "AAMkNoUid", uid: "cal-side@corp.example", title: "Без UID" });
    const { ctx } = await given([box("exchange")], [item({ id: "AAMkOther", uid: "x@corp.example", title: "Без UID", start: wall(12, 30) }), found]);
    const provide = removeAction(ctx);
    const card = letterCard(notice({ uid: null, title: " Без UID " }));
    provide(card);
    await settled();
    expect(provide(card)?.props).toEqual({ ctx, event: found });
  });

  it("looks for a meeting without an end in its first minute: the backend refuses an empty range", async () => {
    const uid = "noend@corp.example";
    const { ctx, backend } = await given([box("exchange")], [item({ uid, id: "AAMkNoEnd" })]);
    const provide = removeAction(ctx);
    provide(letterCard(notice({ uid, end: null })));
    await settled();
    expect(lookups(backend)).toEqual([{ from: T12, to: T12 + 60 }]);
  });

  it("asks once for the card it is given, and again for a card opened anew", async () => {
    const uid = "once@corp.example";
    const { ctx, backend } = await given([box("exchange")], [item({ uid, id: "AAMkOnce" })]);
    const provide = removeAction(ctx);
    const card = letterCard(notice({ uid }));
    provide(card);
    provide(card);
    await settled();
    provide(card);
    expect(lookups(backend)).toHaveLength(1);
    expect(provide(letterCard(notice({ uid })))).not.toBeNull();
    expect(lookups(backend)).toHaveLength(2);
  });
});

describe("the button in the card of the cancellation letter", () => {
  it("offers undo when pressed and gives way to the line «Удалена из календаря»; the server is asked only once the offer runs out", async () => {
    i18n.lang = "ru";
    const uid = "letter@corp.example";
    const { ctx, backend, offers } = await given([box("exchange")], [item({ uid, id: "AAMkLetter", change_key: "ck-letter" })]);
    stops.push(await meetingAction(removeAction(ctx)));
    const target = document.createElement("div");
    document.body.append(target);
    shown = mount(MeetingCard, { target, props: letterCard(notice({ uid })) });
    await settled();
    const button = () => [...target.querySelectorAll<HTMLButtonElement>(".cal-a button")].find((b) => b.textContent?.trim() === "Удалить из календаря");
    const row = () => target.querySelector(".cal-a")?.textContent?.replace(/\s+/g, " ").trim();
    expect(button()?.querySelector("svg")).not.toBeNull();
    button()!.click();
    flushSync();
    expect(offers.map((o) => o.text)).toEqual(["Встреча удалена из календаря"]);
    expect(button()).toBeUndefined();
    expect(row()).toBe("Удалена из календаря");
    await offers[0].run();
    flushSync();
    expect(button()).toBeDefined();
    expect(removals(backend)).toEqual([]);
    button()!.click();
    flushSync();
    offers[1].done?.();
    await settled();
    expect(removals(backend)).toEqual([{ accountId: "a", id: "AAMkLetter", changeKey: "ck-letter" }]);
    expect(row()).toBe("Удалена из календаря");
  });
});

describe("the button of a cancelled meeting's card: which copy it removes", () => {
  it("takes, of the meetings with the card's UID, the one that starts when the card's meeting does", async () => {
    const uid = "series@corp.example";
    const first = item({ uid, id: "AAMkFirst" });
    const { ctx } = await given([box("exchange")], [item({ uid, id: "AAMkLater", start: wall(12, 30), end: wall(13, 30) }), first]);
    const provide = removeAction(ctx);
    const card = letterCard(notice({ uid }));
    provide(card);
    await settled();
    expect(provide(card)?.props).toEqual({ ctx, event: first });
  });

  it("offers nothing when the meeting with the card's UID starts at another time", async () => {
    const uid = "moved@corp.example";
    const { ctx, backend } = await given([box("exchange")], [item({ uid, id: "AAMkMoved", start: wall(12, 30), end: wall(13, 30) })]);
    const provide = removeAction(ctx);
    const card = letterCard(notice({ uid }));
    provide(card);
    await settled();
    expect(lookups(backend)).toHaveLength(1);
    expect(provide(card)).toBeNull();
  });

  it("removes from the grid's card the meeting the card shows, not another copy with its UID and time", async () => {
    const uid = "twice@corp.example";
    const shownHere = item({ uid, id: "AAMkSecond", calendar: "second" });
    const { ctx } = await given([box("exchange")], [item({ uid, id: "AAMkFirstCopy", calendar: "first" }), shownHere]);
    const provide = removeAction(ctx);
    const card: MeetingCardAt = { notice: noticeOf(shownHere), row: { account_id: "a", message_id: "" } };
    provide(card);
    await settled();
    expect(provide(card)?.props).toEqual({ ctx, event: shownHere });
  });
});

// The letter of the cancellation, its card drawn as the reader draws it, with the calendar's button.
async function letterCardShown(ctx: PluginContext, uid: string) {
  stops.push(await meetingAction(removeAction(ctx)));
  const target = document.createElement("div");
  document.body.append(target);
  shown = mount(MeetingCard, { target, props: letterCard(notice({ uid })) });
  await settled();
  return {
    button: () => [...target.querySelectorAll<HTMLButtonElement>(".cal-a button")].find((b) => b.textContent?.trim() === "Удалить из календаря"),
    line: () => target.querySelector<HTMLElement>(".cal-a .gone"),
  };
}

// Exchange starts a whole-day meeting at the mailbox's midnight, here in Yekaterinburg (UTC+5); the
// letter's `VALUE=DATE` at the reader's, in Moscow (UTC+3).
describe("the button of a cancelled whole-day meeting's card", () => {
  const date = (day: number): Wall => ({ year: 2026, month: 12, day, hour: 0, minute: 0, all_day: true, zone: null, offset: null });
  const utc = (day: number, hour: number): Wall => ({ year: 2026, month: 12, day, hour, minute: 0, all_day: false, zone: "UTC", offset: 0 });
  const wholeDay = (uid: string) => notice({ uid, start: date(11), end: date(12), all_day: true });

  it("is there for the meeting of the same day, though its midnight is another zone's", async () => {
    const uid = "allday@corp.example";
    const found = item({ uid, id: "AAMkAllDay", start: utc(10, 19), end: utc(11, 19), all_day: true });
    const { ctx } = await given([box("exchange")], [found]);
    const provide = removeAction(ctx);
    const card = letterCard(wholeDay(uid));
    provide(card);
    await settled();
    expect(provide(card)?.props).toEqual({ ctx, event: found });
  });

  it("is not there for the meeting of the next day", async () => {
    const uid = "nextday@corp.example";
    const { ctx, backend } = await given([box("exchange")], [item({ uid, id: "AAMkNextDay", start: utc(11, 19), end: utc(12, 19), all_day: true })]);
    const provide = removeAction(ctx);
    const card = letterCard(wholeDay(uid));
    provide(card);
    await settled();
    expect(lookups(backend)).toHaveLength(1);
    expect(provide(card)).toBeNull();
  });
});

describe("the button in the card of the cancellation letter: the server's answer", () => {
  it("looks the meeting up again after a refusal, and the next press sends the version the server has now", async () => {
    i18n.lang = "ru";
    const uid = "changed@corp.example";
    const events = [item({ uid, id: "AAMkChanged", change_key: "ck-old" })];
    const refusal = { kind: "conflict", message: "встреча изменилась на сервере" };
    const remove = vi.fn<() => Promise<void>>().mockRejectedValueOnce(refusal).mockResolvedValue(undefined);
    const { ctx, backend, offers } = await given([box("exchange")], events, remove);
    const { button } = await letterCardShown(ctx, uid);
    button()!.click();
    flushSync();
    events[0] = item({ uid, id: "AAMkChanged", change_key: "ck-new" });
    await offers[0].done?.();
    await settled();
    expect(ctx.fail).toHaveBeenCalledWith(refusal);
    expect(lookups(backend)).toHaveLength(2);
    button()!.click();
    flushSync();
    await offers[1].done?.();
    await settled();
    expect(removals(backend).map((r) => r?.changeKey)).toEqual(["ck-old", "ck-new"]);
  });

  it("keeps the line in the card it was removed from, and a card opened again asks anew and shows nothing meanwhile", async () => {
    i18n.lang = "ru";
    const uid = "removed@corp.example";
    const events = [item({ uid, id: "AAMkRemoved" })];
    const { ctx, backend, offers } = await given([box("exchange")], events);
    const { button, line } = await letterCardShown(ctx, uid);
    button()!.click();
    flushSync();
    events.length = 0;
    await offers[0].done?.();
    await settled();
    expect(removals(backend)).toHaveLength(1);
    expect(line()?.textContent).toBe("Удалена из календаря");
    const asked = lookups(backend).length;
    const provide = removeAction(ctx);
    const again = letterCard(notice({ uid }));
    expect(provide(again)).toBeNull();
    expect(lookups(backend)).toHaveLength(asked + 1);
    await settled();
    expect(provide(again)).toBeNull();
  });
});

describe("the button in the card of the cancellation letter: the focus", () => {
  it("passes to the line «Удалена из календаря» when the pressed button goes, and back to the button on undo", async () => {
    i18n.lang = "ru";
    const uid = "focus@corp.example";
    const { ctx, offers } = await given([box("exchange")], [item({ uid, id: "AAMkFocus" })]);
    const { button, line } = await letterCardShown(ctx, uid);
    button()!.focus();
    button()!.click();
    await settled();
    expect(document.activeElement).toBe(line());
    expect(line()?.tabIndex).toBe(-1);
    await offers[0].run();
    await settled();
    expect(document.activeElement).toBe(button());
  });

  it("leaves the focus where it is when the button did not have it", async () => {
    i18n.lang = "ru";
    const uid = "nofocus@corp.example";
    const { ctx, offers } = await given([box("exchange")], [item({ uid, id: "AAMkNoFocus" })]);
    const { button } = await letterCardShown(ctx, uid);
    const elsewhere = document.body.appendChild(document.createElement("button"));
    elsewhere.focus();
    button()!.click();
    await settled();
    expect(document.activeElement).toBe(elsewhere);
    await offers[0].run();
    await settled();
    expect(document.activeElement).toBe(elsewhere);
  });
});

describe("the button in the card of the cancellation letter: the focus after a refusal", () => {
  it("comes back in place of the line with its focus, and keeps it while the meeting is looked up again", async () => {
    i18n.lang = "ru";
    const uid = "refusedfocus@corp.example";
    const events = [item({ uid, id: "AAMkRefusedFocus", change_key: "ck-old" })];
    const refusal = { kind: "conflict", message: "встреча изменилась на сервере" };
    const { ctx, backend, offers } = await given([box("exchange")], events, () => Promise.reject(refusal));
    const { button, line } = await letterCardShown(ctx, uid);
    button()!.focus();
    button()!.click();
    await settled();
    expect(document.activeElement).toBe(line());
    events[0] = item({ uid, id: "AAMkRefusedFocus", change_key: "ck-new" });
    await offers[0].done?.();
    flushSync();
    await tick();
    expect(document.activeElement).toBe(button());
    await settled();
    expect(lookups(backend)).toHaveLength(2);
    expect(document.activeElement).toBe(button());
  });
});
