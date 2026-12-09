import { describe, expect, it } from "vitest";
import { NARROW, rangeTitle, showsToday, stepFrom, viewFor } from "./bar";

const range = (from: [number, number, number], to: [number, number, number]) => ({
  start: new Date(from[0], from[1] - 1, from[2]),
  end: new Date(to[0], to[1] - 1, to[2]),
});

const week = range([2026, 12, 7], [2026, 12, 14]);
const acrossMonths = range([2026, 11, 30], [2026, 12, 7]);
const acrossYears = range([2026, 12, 28], [2027, 1, 4]);
const oneDay = range([2026, 12, 10], [2026, 12, 11]);

describe("the title of the bar", () => {
  it("names a week of one month once, in Russian", () => {
    expect(rangeTitle(week, "ru")).toBe("7 — 13 декабря");
    expect(rangeTitle(acrossMonths, "ru")).toBe("30 ноября — 6 декабря");
    expect(rangeTitle(acrossYears, "ru")).toBe("28 декабря 2026 — 3 января 2027");
  });

  it("names the same ranges in English", () => {
    expect(rangeTitle(week, "en")).toBe("December 7 – 13");
    expect(rangeTitle(acrossMonths, "en")).toBe("November 30 – December 6");
    expect(rangeTitle(acrossYears, "en")).toBe("December 28, 2026 – January 3, 2027");
  });

  it("names one day of the narrow view with its weekday", () => {
    expect(rangeTitle(oneDay, "ru")).toBe("Чт, 10 декабря");
    expect(rangeTitle(oneDay, "en")).toBe("Thu, December 10");
  });
});

describe("the width of the page", () => {
  it("shows one day below the threshold and a week from it", () => {
    expect(NARROW).toBe(700);
    expect(viewFor(699)).toBe("timeGridDay");
    expect(viewFor(700)).toBe("timeGridWeek");
  });
});

describe("paging", () => {
  it("moves by the length of the range shown, also over a change of the clock", () => {
    expect(stepFrom(week, 1)).toEqual(new Date(2026, 11, 14));
    expect(stepFrom(week, -1)).toEqual(new Date(2026, 10, 30));
    expect(stepFrom(oneDay, -1)).toEqual(new Date(2026, 11, 9));
    expect(stepFrom(range([2026, 3, 23], [2026, 3, 30]), 1)).toEqual(new Date(2026, 2, 30));
  });

  it("knows whether today is in the range", () => {
    expect(showsToday(week, new Date(2026, 11, 13, 23, 59))).toBe(true);
    expect(showsToday(week, new Date(2026, 11, 14))).toBe(false);
    expect(showsToday(week, new Date(2026, 11, 6, 23, 59))).toBe(false);
  });
});
