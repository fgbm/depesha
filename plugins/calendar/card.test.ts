import { afterAll, describe, expect, it } from "vitest";
import type { Event, Wall } from "./events";
import { beside, noticeOf } from "./card";

// The days of an all-day meeting are the reader's own: the test takes Moscow and puts the zone back.
const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

const wall = (iso: string): Wall => {
  const d = new Date(iso);
  return { year: d.getUTCFullYear(), month: d.getUTCMonth() + 1, day: d.getUTCDate(), hour: d.getUTCHours(), minute: d.getUTCMinutes(), all_day: false, zone: "UTC", offset: 0 };
};

const event = (over: Partial<Event> = {}): Event => ({
  account_id: "a",
  id: "item-1",
  change_key: "ck",
  uid: "u1@example.org",
  title: "Планёрка",
  start: wall("2026-12-10T07:00Z"),
  end: wall("2026-12-10T08:00Z"),
  all_day: false,
  location: "Переговорная 2",
  organizer: { name: "Анна Соколова", email: "anna@example.org" },
  mine: "accepted",
  cancelled: false,
  calendar: null,
  link: null,
  description: null,
  ...over,
});

describe("the card of a meeting in the grid", () => {
  it("is a meeting of one's own for the organizer, and when the mailbox does not say", () => {
    expect(noticeOf(event({ mine: "organizer" })).method).toBe("publish");
    expect(noticeOf(event({ mine: "unknown" })).method).toBe("publish");
  });

  it("is an invitation for a meeting one was invited to, answered or not", () => {
    for (const mine of ["unanswered", "accepted", "tentative", "declined"] as const) expect(noticeOf(event({ mine })).method).toBe("request");
  });

  it("carries the answer the mailbox gave, and none for the rest", () => {
    expect(noticeOf(event({ mine: "accepted" })).answer).toBe("accepted");
    expect(noticeOf(event({ mine: "tentative" })).answer).toBe("tentative");
    expect(noticeOf(event({ mine: "declined" })).answer).toBe("declined");
    expect(noticeOf(event({ mine: "unanswered" })).answer).toBeNull();
    expect(noticeOf(event({ mine: "organizer" })).answer).toBeNull();
  });

  it("offers nothing to answer and no file", () => {
    const n = noticeOf(event({ mine: "unanswered" }));
    expect(n).toMatchObject({ answerable: false, file: null, problem: null, sequence: 0, previous: null, previous_answer: null });
  });

  it("holds the one meeting with its name, place and organizer, and nothing the grid does not know", () => {
    const n = noticeOf(event({ cancelled: true }));
    expect(n.cancelled).toBe(true);
    expect(n.events).toHaveLength(1);
    expect(n.events[0]).toMatchObject({
      uid: "u1@example.org",
      title: "Планёрка",
      cancelled: true,
      all_day: false,
      location: "Переговорная 2",
      organizer: { name: "Анна Соколова", email: "anna@example.org" },
      attendees: [],
      description: null,
      link: null,
      repeat: null,
    });
  });

  it("keeps an Exchange meeting in UTC, without a zone name of the organizer's", () => {
    const [m] = noticeOf(event()).events;
    expect(m.start).toEqual({ year: 2026, month: 12, day: 10, hour: 7, minute: 0, all_day: false, zone: null, offset: 0 });
    expect(m.end).toEqual({ year: 2026, month: 12, day: 10, hour: 8, minute: 0, all_day: false, zone: null, offset: 0 });
  });

  it("keeps the zone and the offset of a CalDAV meeting, and a floating time floating", () => {
    const moscow: Wall = { year: 2026, month: 12, day: 10, hour: 10, minute: 0, all_day: false, zone: "Europe/Moscow", offset: null };
    const [m] = noticeOf(event({ calendar: "/a/main/", start: moscow, end: { ...moscow, hour: 11, offset: 3 * 3600 } })).events;
    expect(m.start).toEqual(moscow);
    expect(m.end).toEqual({ ...moscow, hour: 11, offset: 3 * 3600 });
    const floating: Wall = { ...moscow, zone: null };
    expect(noticeOf(event({ calendar: "/a/main/", start: floating, end: floating })).events[0].start).toEqual(floating);
  });

  it("gives an all-day meeting the reader's own dates, the end being the day after", () => {
    // Exchange's midnights of a mailbox in Moscow: 21:00 UTC the day before.
    const [m] = noticeOf(event({ all_day: true, start: wall("2026-12-09T21:00Z"), end: wall("2026-12-11T21:00Z") })).events;
    expect(m.all_day).toBe(true);
    expect(m.start).toEqual({ year: 2026, month: 12, day: 10, hour: 0, minute: 0, all_day: true, zone: null, offset: null });
    expect(m.end).toEqual({ year: 2026, month: 12, day: 12, hour: 0, minute: 0, all_day: true, zone: null, offset: null });
  });
});

describe("the call and the description of a meeting in the grid", () => {
  it("reach the card as the calendar gives them", () => {
    const link = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0";
    const description = `Повестка встречи.\nПрисоединиться: ${link}`;
    expect(noticeOf(event({ link, description })).events[0]).toMatchObject({ link, description });
  });
});

describe("where the card stands", () => {
  const page = { left: 100, top: 50, right: 1100, bottom: 750 };
  const size = { w: 300, h: 200 };

  it("stands to the right of the meeting when there is room", () => {
    expect(beside({ left: 300, top: 200, right: 420, bottom: 260 }, page, size)).toMatchObject({ left: 424, top: 196 });
  });

  it("goes to the left near the page's right edge, and keeps inside the page", () => {
    const p = beside({ left: 900, top: 700, right: 1020, bottom: 740 }, page, size);
    expect(p.left).toBe(900 - 4 - 300);
    expect(p.top + size.h).toBeLessThanOrEqual(page.bottom - 8);
    expect(p.maxHeight).toBe(700 - 16);
  });

  it("hangs under the meeting when neither side has room, so as not to cover it", () => {
    const narrow = { left: 100, top: 50, right: 700, bottom: 750 };
    const p = beside({ left: 180, top: 200, right: 690, bottom: 260 }, narrow, size);
    expect(p).toMatchObject({ left: 180, top: 264 });
  });
});
