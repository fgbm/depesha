import { afterAll, describe, expect, it } from "vitest";
import type { Range } from "./bar";
import type { Shown } from "./map";
import { across, entering, pageDate, spots, upcoming, vertical } from "./nav";

// Days are the reader's own: the test takes Moscow and puts the zone back.
const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

// Monday 7 to Sunday 13 December 2026.
const week: Range = { start: new Date(2026, 11, 7), end: new Date(2026, 11, 14) };

const at = (day: number, hour: number, minute = 0) => new Date(2026, 11, day, hour, minute).toISOString();
const timed = (id: string, day: number, from: number, to: number): Shown => ({
  id, title: id, start: at(day, from), end: at(day, to), allDay: false, classNames: [], styles: [], extendedProps: { sub: "" },
});
const allDay = (id: string, from: string, to: string): Shown => ({
  id, title: id, start: from, end: to, allDay: true, classNames: [], styles: [], extendedProps: { sub: "" },
});

// Mon: 9:00, 11:00, 15:00; Wed: all day, 10:00, 16:00; Fri: 12:00. Tue and Thu are empty.
const list = spots(
  [
    timed("mon15", 7, 15, 16),
    timed("mon9", 7, 9, 10),
    timed("mon11", 7, 11, 12),
    timed("wed16", 9, 16, 17),
    allDay("wedAll", "2026-12-09", "2026-12-10"),
    timed("wed10", 9, 10, 11),
    timed("fri12", 11, 12, 13),
  ],
  week,
);

describe("↑ and ↓", () => {
  it("go to the meeting before or after in the same day, by its start", () => {
    expect(vertical(list, "mon9", 1)).toBe("mon11");
    expect(vertical(list, "mon11", 1)).toBe("mon15");
    expect(vertical(list, "mon15", -1)).toBe("mon11");
  });

  it("stop at the day's first and last meeting", () => {
    expect(vertical(list, "mon9", -1)).toBeNull();
    expect(vertical(list, "mon15", 1)).toBeNull();
  });

  it("put the all-day meeting first in its day, as the grid draws it", () => {
    expect(vertical(list, "wed10", -1)).toBe("wedAll");
    expect(vertical(list, "wedAll", 1)).toBe("wed10");
  });
});

describe("← and →", () => {
  it("go to the next day with meetings, skipping empty days", () => {
    expect(across(list, "mon11", 1)).toEqual({ id: "wed10" });
    expect(across(list, "fri12", -1)).toEqual({ id: "wed10" });
  });

  it("pick the meeting nearest in time of day", () => {
    expect(across(list, "mon15", 1)).toEqual({ id: "wed16" });
    expect(across(list, "mon9", 1)).toEqual({ id: "wed10" });
    expect(across(list, "wed16", 1)).toEqual({ id: "fri12" });
    expect(across(list, "wed16", -1)).toEqual({ id: "mon15" });
  });

  it("take an all-day meeting as one at midnight", () => {
    expect(across(list, "wedAll", -1)).toEqual({ id: "mon9" });
  });

  it("say the edge of the range past its first or last day with meetings, with the time of day to look for", () => {
    expect(across(list, "fri12", 1)).toEqual({ edge: 1, at: 12 * 3_600_000 });
    expect(across(list, "mon11", -1)).toEqual({ edge: -1, at: 11 * 3_600_000 });
  });

  it("land on the first day with meetings going forward and the last one going back", () => {
    expect(entering(list, 1, 12 * 3_600_000)).toBe("mon11");
    expect(entering(list, -1, 9 * 3_600_000)).toBe("fri12");
    expect(entering([], 1, 0)).toBeNull();
  });
});

describe("the meeting the cursor lands on in a range", () => {
  it("is the first one not over yet", () => {
    expect(upcoming(list, new Date(2026, 11, 7, 10, 30).getTime())).toBe("mon11");
    expect(upcoming(list, new Date(2026, 11, 9, 12, 0).getTime())).toBe("wed16");
  });

  it("goes past an all-day meeting of today to those still to come", () => {
    expect(upcoming(list, new Date(2026, 11, 9, 8, 0).getTime())).toBe("wed10");
  });

  it("is today's all-day meeting when nothing else is to come", () => {
    const day = spots([allDay("today", "2026-12-09", "2026-12-10"), timed("early", 9, 8, 9)], week);
    expect(upcoming(day, new Date(2026, 11, 9, 12, 0).getTime())).toBe("today");
  });

  it("is a meeting, not the pill of a letter before it", () => {
    const pill: Shown = { ...timed("pill", 9, 12, 13), display: "background" };
    const day = spots([pill, timed("wed14", 9, 14, 15)], week);
    expect(upcoming(day, new Date(2026, 11, 9, 12, 0).getTime())).toBe("wed14");
    expect(upcoming(spots([pill], week), new Date(2026, 11, 9, 12, 0).getTime())).toBeNull();
  });

  it("is the first of the range when all are over, and none in an empty range", () => {
    expect(upcoming(list, new Date(2026, 11, 20).getTime())).toBe("mon9");
    expect(upcoming(list, new Date(2026, 11, 1).getTime())).toBe("mon9");
    expect(upcoming([], Date.now())).toBeNull();
  });
});

describe("the meetings of a range", () => {
  it("leave out what the range does not show and give one begun before it to its first day", () => {
    const next = spots([timed("before", 6, 9, 10), allDay("trip", "2026-12-05", "2026-12-09"), timed("after", 14, 9, 10)], week);
    expect(next.map((s) => s.id)).toEqual(["trip"]);
    expect(next[0].day).toBe(week.start.getTime());
  });
});

describe("PageUp, PageDown and Home", () => {
  it("go to the range before, the range after and today", () => {
    const now = new Date(2026, 11, 24, 13, 0);
    expect(pageDate(week, "PageUp", now)).toEqual(new Date(2026, 10, 30));
    expect(pageDate(week, "PageDown", now)).toEqual(new Date(2026, 11, 14));
    expect(pageDate(week, "Home", now)).toBe(now);
    expect(pageDate({ start: new Date(2026, 11, 9), end: new Date(2026, 11, 10) }, "PageDown", now)).toEqual(new Date(2026, 11, 10));
  });
});
