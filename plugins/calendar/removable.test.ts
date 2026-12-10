// @vitest-environment jsdom
// The plugin follows the calendars in an effect: only the browser build of Svelte runs it.
import { afterEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { MeetingCard, type Meeting, type MeetingCardAt, type Notice, type PluginContext, type Wall } from "@depesha/plugin-api";
import { i18n } from "../../src/lib/i18n.svelte";
import { meetingAction } from "../../src/lib/testing";
import type { Event, Status } from "./events";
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
  done?: () => void;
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

// The mailboxes' calendars as `statuses` tell them, and the meetings the calendar holds.
async function given(statuses: Status[], events: Event[]) {
  const offers: Offer[] = [];
  const backend = vi.fn(async (command: string, _args?: Record<string, unknown>) => {
    if (command === "calendar_status") return statuses;
    if (command === "calendar_events") return { events, failed: [], calendars: [] };
    return undefined;
  });
  const ctx = {
    lang: () => "ru",
    t: (text: { ru: string }) => text.ru,
    backend,
    onBackend: () => {},
    fail: vi.fn(),
    mail: { accounts: () => statuses.map((s) => ({ id: s.account_id })), offerUndo: (text: string, run: () => Promise<void>, done?: () => void) => offers.push({ text, run, done }) },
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
