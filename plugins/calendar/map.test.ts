import { afterAll, describe, expect, it } from "vitest";
import type { CalendarOf, Event, Wall } from "./events";
import { fittedSlot, keptTop, shade, shown, shownPills, spanTop, type Shown } from "./map";

// The grid is drawn in the reader's own zone: the test takes Moscow and puts the zone back.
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

let n = 0;
const event = (from: string, to: string, over: Partial<Event> = {}): Event => ({
  account_id: "a",
  id: `item-${++n}`,
  change_key: null,
  uid: null,
  title: "Планёрка",
  start: wall(from),
  end: wall(to),
  all_day: false,
  location: null,
  organizer: null,
  mine: "accepted",
  cancelled: false,
  calendar: null,
  link: null,
  description: null,
  ...over,
});

const colors: Record<string, string> = { a: "#3f7cc4", b: "#c77d1a" };
const show = (events: Event[]) => shown(events, (id) => colors[id] ?? "", "ru");
const styled = (name: string) => (s: Shown) => s.styles.map((x) => new RegExp(`^--${name}: (\\d+)$`).exec(x)?.[1]).find(Boolean) ?? null;
const level = styled("level");
const order = styled("order");

describe("which meetings the grid shows, and how", () => {
  it("leaves declined meetings out", () => {
    const list = show([event("2026-12-10T07:00Z", "2026-12-10T08:00Z", { mine: "declined" }), event("2026-12-10T09:00Z", "2026-12-10T10:00Z")]);
    expect(list).toHaveLength(1);
    expect(list[0].start).toBe("2026-12-10T09:00:00.000Z");
  });

  it("draws an invitation without an answer as a frame, a cancelled meeting pale", () => {
    const [ask, cancelled, unansweredCancelled, accepted] = show([
      event("2026-12-07T07:00Z", "2026-12-07T08:00Z", { mine: "unanswered" }),
      event("2026-12-08T07:00Z", "2026-12-08T08:00Z", { cancelled: true }),
      event("2026-12-09T07:00Z", "2026-12-09T08:00Z", { mine: "unanswered", cancelled: true }),
      event("2026-12-10T07:00Z", "2026-12-10T08:00Z"),
    ]);
    expect(ask.classNames).toEqual(["ask"]);
    expect(cancelled.classNames).toEqual(["pale"]);
    expect(unansweredCancelled.classNames).toEqual(["pale"]);
    expect(accepted.classNames).toEqual([]);
  });

  it("paints each meeting in the colour of its mailbox, and nothing but a colour gets into the style", () => {
    const [a, b, c] = show([
      event("2026-12-10T07:00Z", "2026-12-10T08:00Z"),
      event("2026-12-11T07:00Z", "2026-12-11T08:00Z", { account_id: "b" }),
      event("2026-12-12T07:00Z", "2026-12-12T08:00Z", { account_id: "x" }),
    ]);
    expect(a.styles).toEqual(["--c: #3f7cc4"]);
    expect(b.styles).toEqual(["--c: #c77d1a"]);
    expect(shown([event("2026-12-10T07:00Z", "2026-12-10T08:00Z")], () => "red; background: url(x)", "ru")[0].styles).toEqual(["--c: var(--accent)"]);
    expect(c.styles).toEqual(["--c: var(--accent)"]);
  });

  it("keeps an id per mailbox and item, and says the time and the place under the title", () => {
    const [one] = show([event("2026-12-10T08:00Z", "2026-12-10T09:30Z", { id: "AAMk1", location: "Переговорная 2" })]);
    expect(one.id).toBe("a:AAMk1");
    expect(one).toMatchObject({ title: "Планёрка", allDay: false, start: "2026-12-10T08:00:00.000Z", end: "2026-12-10T09:30:00.000Z" });
    expect(one.extendedProps.sub).toBe("11:00–12:30 · Переговорная 2");
    expect(show([event("2026-12-10T08:00Z", "2026-12-10T09:30Z")])[0].extendedProps.sub).toBe("11:00–12:30");
  });

  it("says the time in English as a range that names the half of the day once, and without dates past midnight", () => {
    const sub = (from: string, to: string) => shown([event(from, to)], () => "", "en")[0].extendedProps.sub.replace(/[\u2009\u202f]/g, " ");
    expect(sub("2026-12-10T07:00Z", "2026-12-10T07:45Z")).toBe("10:00 – 10:45 AM");
    expect(sub("2026-12-10T07:00Z", "2026-12-10T09:30Z")).toBe("10:00 AM – 12:30 PM");
    expect(sub("2026-12-10T20:00Z", "2026-12-10T22:00Z")).toBe("11:00 PM – 1:00 AM");
  });
});

describe("the clock a meeting's wall is read by", () => {
  it("takes a wall with an offset as that much east of UTC", () => {
    const moscow = { ...wall("2026-12-10T10:00Z"), zone: "Europe/Moscow", offset: 3 * 3600 };
    const [one] = show([{ ...event("2026-12-10T10:00Z", "2026-12-10T11:00Z"), start: moscow, end: { ...moscow, hour: 11 } }]);
    expect(one).toMatchObject({ start: "2026-12-10T07:00:00.000Z", end: "2026-12-10T08:00:00.000Z" });
    expect(one.extendedProps.sub).toBe("10:00–11:00");
  });

  it("takes a CalDAV wall with a zone name and no offset as the clock of that zone, not the reader's", () => {
    const yekaterinburg = { ...wall("2026-12-10T10:00Z"), zone: "Asia/Yekaterinburg", offset: null };
    const [one] = show([{ ...event("2026-12-10T10:00Z", "2026-12-10T11:00Z"), start: yekaterinburg, end: { ...yekaterinburg, hour: 11 } }]);
    expect(one).toMatchObject({ start: "2026-12-10T05:00:00.000Z", end: "2026-12-10T06:00:00.000Z" });
    expect(one.extendedProps.sub).toBe("8:00–9:00");
  });

  it("takes a floating wall, with neither a zone nor an offset, by the reader's clock", () => {
    const floating = { ...wall("2026-12-10T10:00Z"), zone: null, offset: null };
    const [one] = show([{ ...event("2026-12-10T10:00Z", "2026-12-10T11:00Z"), start: floating, end: { ...floating, hour: 11 } }]);
    expect(one).toMatchObject({ start: "2026-12-10T07:00:00.000Z", end: "2026-12-10T08:00:00.000Z" });
    expect(one.extendedProps.sub).toBe("10:00–11:00");
  });
});

describe("a meeting for the whole day", () => {
  it("takes the local midnights nearest to its ends: a Moscow day read in Moscow", () => {
    const [day] = show([event("2026-12-08T21:00Z", "2026-12-09T21:00Z", { all_day: true, location: "Офис" })]);
    expect(day).toMatchObject({ allDay: true, start: "2026-12-09", end: "2026-12-10" });
    expect(day.extendedProps.sub).toBe("Офис");
  });

  it("is the same day for a Vladivostok mailbox read in Moscow", () => {
    const [day] = show([event("2026-12-08T14:00Z", "2026-12-09T14:00Z", { all_day: true })]);
    expect(day).toMatchObject({ allDay: true, start: "2026-12-09", end: "2026-12-10" });
  });

  it("lasts a day at least", () => {
    const [day] = show([event("2026-12-08T21:00Z", "2026-12-09T02:00Z", { all_day: true })]);
    expect(day).toMatchObject({ start: "2026-12-09", end: "2026-12-10" });
  });
});

describe("meetings at the same time", () => {
  it("leaves the first of each overlap under the others, and shifts every later one over it", () => {
    const list = show([
      event("2026-12-10T08:00Z", "2026-12-10T09:00Z", { id: "short" }),
      event("2026-12-10T07:00Z", "2026-12-10T10:00Z", { id: "long" }),
      event("2026-12-10T07:00Z", "2026-12-10T07:30Z", { id: "same-start" }),
      event("2026-12-10T11:00Z", "2026-12-10T12:00Z", { id: "alone" }),
      event("2026-12-11T08:30Z", "2026-12-11T09:00Z", { id: "next-day" }),
    ]);
    const place = Object.fromEntries(list.map((e) => [e.id.slice(2), e.classNames.filter((c) => c === "under" || c === "over").join()]));
    expect(place).toEqual({ long: "under", "same-start": "over", short: "over", alone: "", "next-day": "" });
    expect(list.map((e) => e.id.slice(2))).toEqual(["long", "same-start", "short", "alone", "next-day"]);
  });

  it("shifts a later one of the overlap even where the grid would give it the first column", () => {
    const list = show([
      event("2026-12-10T07:00Z", "2026-12-10T08:00Z", { id: "first" }),
      event("2026-12-10T07:30Z", "2026-12-10T09:00Z", { id: "second" }),
      event("2026-12-10T08:15Z", "2026-12-10T09:30Z", { id: "third", mine: "unanswered" }),
    ]);
    expect(list.map((e) => e.classNames.join(" "))).toEqual(["under", "over", "ask over"]);
  });

  it("steps each meeting shifted at the same time to a level of its own; a later one takes the first level free and lies above", () => {
    const list = show([
      event("2026-12-10T07:00Z", "2026-12-10T09:00Z", { id: "long" }),
      event("2026-12-10T07:00Z", "2026-12-10T08:00Z", { id: "hour" }),
      event("2026-12-10T07:00Z", "2026-12-10T07:45Z", { id: "less" }),
      event("2026-12-10T08:00Z", "2026-12-10T08:45Z", { id: "after-hour" }),
    ]);
    expect(Object.fromEntries(list.map((e) => [e.id.slice(2), level(e)]))).toEqual({ long: null, hour: "1", less: "2", "after-hour": "1" });
    expect(list.map(order)).toEqual([null, "1", "2", "3"]);
  });

  it("puts the levels past the third on the third, so the last keeps room for its name", () => {
    const list = show(["09:00", "08:30", "08:15", "08:00", "07:45"].map((end, i) => event("2026-12-10T07:00Z", `2026-12-10T${end}Z`, { id: `m${i}` })));
    expect(list.map(level)).toEqual([null, "1", "2", "3", "3"]);
  });
});

describe("a meeting too short for two lines", () => {
  it("is marked short and says only its start after the title, without the place", () => {
    const [half, longer] = show([
      event("2026-12-10T07:00Z", "2026-12-10T07:30Z", { location: "Переговорная 3" }),
      event("2026-12-10T09:00Z", "2026-12-10T09:45Z", { location: "Переговорная 3" }),
    ]);
    expect(half.classNames).toEqual(["short"]);
    expect(half.extendedProps.sub).toBe("10:00");
    expect(longer.classNames).toEqual([]);
    expect(longer.extendedProps.sub).toBe("12:00–12:45 · Переговорная 3");
  });

  it("keeps its other marks", () => {
    const [ask] = show([event("2026-12-10T07:00Z", "2026-12-10T07:30Z", { mine: "unanswered" })]);
    expect(ask.classNames).toEqual(["ask", "short"]);
  });

  it("is measured at the height of a slot given: half an hour of 34 px has room for two lines", () => {
    const half = () => event("2026-12-10T07:00Z", "2026-12-10T07:30Z", { location: "Переговорная 3" });
    expect(shown([half()], () => "", "ru", [], 33)[0].classNames).toEqual(["short"]);
    const [tall] = shown([half()], () => "", "ru", [], 34);
    expect(tall.classNames).toEqual([]);
    expect(tall.extendedProps.sub).toBe("10:00–10:30 · Переговорная 3");
  });
});

describe("the pill of a letter", () => {
  const pill = (at: number, meetings: Shown[] = []) => shownPills([{ id: "mail:1", at, label: "Вернётся: Отчёт" }], meetings, "ru")[0];
  const msk = (h: number, m: number) => new Date(2026, 11, 10, h, m).getTime();

  it("is a background event 20 px tall at its time, read out with its time", () => {
    const p = pill(msk(9, 12));
    expect(p).toMatchObject({ display: "background", start: new Date(msk(9, 12)).toISOString(), end: new Date(msk(9, 37)).toISOString(), classNames: ["mailp"], styles: [] });
    expect(p.extendedProps.aria).toBe("Вернётся: Отчёт, 9:12");
  });

  it("rises late in the evening to stay whole in its day, and still says its own time", () => {
    const p = pill(msk(23, 59));
    expect(p.start).toBe(new Date(msk(23, 35)).toISOString());
    expect(p.end).toBe(new Date(2026, 11, 11).toISOString());
    expect(p.extendedProps.aria).toBe("Вернётся: Отчёт, 23:59");
  });

  it("does not stand aside for an all-day meeting", () => {
    expect(pill(msk(9, 12), show([event("2026-12-10T00:00Z", "2026-12-11T00:00Z", { all_day: true })])).classNames).toEqual(["mailp"]);
  });

  it("stands aside past the highest level of the meetings under it", () => {
    const meetings = show([event("2026-12-10T07:00Z", "2026-12-10T08:00Z"), event("2026-12-10T07:00Z", "2026-12-10T07:30Z")]);
    const over = pill(msk(10, 0), meetings);
    expect(over.classNames).toEqual(["mailp", "aside"]);
    expect(level(over)).toBe("2");
    const alone = pill(msk(10, 40), meetings);
    expect(level(alone)).toBe("1");
    expect(pill(msk(12, 0), meetings).classNames).toEqual(["mailp"]);
  });

  it("stands at most one step past the last level a meeting takes", () => {
    const meetings = show(["09:00", "08:30", "08:15", "08:00", "07:45"].map((end) => event("2026-12-10T07:00Z", `2026-12-10T${end}Z`)));
    expect(level(pill(msk(10, 0), meetings))).toBe("4");
  });

  it("stays 20 px tall in slots of 40 px, and stands aside only for the meetings under those 20 px", () => {
    const meetings = show([event("2026-12-10T07:00Z", "2026-12-10T07:20Z")]);
    const [p] = shownPills([{ id: "mail:1", at: msk(9, 50), label: "Вернётся: Отчёт" }], meetings, "ru", 40);
    expect([p.start, p.end]).toEqual([new Date(msk(9, 50)).toISOString(), new Date(msk(10, 5)).toISOString()]);
    expect(p.classNames).toEqual(["mailp", "aside"]);
    expect(shownPills([{ id: "mail:1", at: msk(9, 40), label: "" }], meetings, "ru", 40)[0].classNames).toEqual(["mailp"]);
    expect(shownPills([{ id: "mail:1", at: msk(23, 59), label: "" }], [], "ru", 40)[0].start).toBe(new Date(msk(23, 45)).toISOString());
  });
});

// 9:00 to 18:00 is fitted from 8:00 to 19:00: 22 slots of half an hour, and 8 px past each end for
// half an hour's label of 15 px (Grid.svelte), which the library centres on its line.
describe("the height of a slot that fits the working day into the grid", () => {
  const work = (day: [number, number], evening: [number, number]) => ({ day: { h: day[0], m: day[1] }, evening: { h: evening[0], m: evening[1] }, days: [1, 2, 3, 4, 5] });

  it("fits the hour before the working day to the hour after it and half a label past each, in whole px, never below 24", () => {
    expect(fittedSlot(764, work([9, 0], [18, 0]))).toBe(34);
    expect(fittedSlot(785, work([9, 0], [18, 0]))).toBe(34);
    expect(fittedSlot(763, work([9, 0], [18, 0]))).toBe(33);
    expect(fittedSlot(400, work([9, 0], [18, 0]))).toBe(24);
    expect(fittedSlot(0, work([9, 0], [18, 0]))).toBe(24);
  });

  it("opens the body with the label of the first hour whole, and fits the label of the last one in sight", () => {
    const w = work([9, 0], [18, 0]);
    for (let body = 22 * 24 + 16; body <= 1200; body++) {
      const slot = fittedSlot(body, w);
      expect(spanTop(w, slot)).toBe(16 * slot - 8);
      expect(spanTop(w, slot) + body).toBeGreaterThanOrEqual(38 * slot + 8);
    }
    expect(spanTop(w, 24)).toBe(16 * 24 - 8);
  });

  it("keeps within the day: a working day from 0:30 to 23:30 fits 0:00 to 24:00, which have no labels", () => {
    expect(fittedSlot(1440, work([0, 30], [23, 30]))).toBe(30);
    expect(spanTop(work([0, 30], [23, 30]), 30)).toBe(0);
    expect(fittedSlot(36 * 30 + 8, work([0, 30], [17, 0]))).toBe(30);
    expect(fittedSlot(36 * 30 + 7, work([0, 30], [17, 0]))).toBe(29);
  });

  it("keeps the scale for an evening at or before the start of the day", () => {
    expect(fittedSlot(900, work([9, 0], [7, 0]))).toBe(24);
  });
});

describe("the time at the top of the grid as a slot is resized", () => {
  it("stays under the room for half a label at the top edge, so the label there stays whole", () => {
    expect(keptTop(20 * 34 - 8, 34, 32)).toBe(20 * 32 - 8);
    expect(keptTop(16 * 24 - 8, 24, 34)).toBe(16 * 34 - 8);
  });

  it("never goes above midnight", () => {
    expect(keptTop(0, 34, 24)).toBe(0);
  });
});

// The two shades of `shade("#4a9a6a", index)`, for the light paper and for the dark one.
const pair = (index: number) => /^light-dark\((#[0-9a-f]{6}), (#[0-9a-f]{6})\)$/.exec(shade("#4a9a6a", index))?.slice(1) ?? [];
const light = (index: number) => pair(index)[0];
const dark = (index: number) => pair(index)[1];
const brightness = (hex: string) => [1, 3, 5].reduce((sum, i) => sum + parseInt(hex.slice(i, i + 2), 16), 0);

describe("the shades of a mailbox's calendars on dark paper", () => {
  it("only lighten, by 30, 50, 65 and 80 %: a colour mixed towards black merges with the dark paper", () => {
    expect([1, 2, 3, 4].map(dark)).toEqual(["#80b897", "#a5cdb5", "#c0dccb", "#dbebe1"]);
    for (const i of [1, 2, 3, 4]) expect(brightness(dark(i))).toBeGreaterThan(brightness("#4a9a6a"));
  });

  it("start the cycle again past the fourth", () => {
    expect(dark(5)).toBe("#80b897");
    expect(dark(8)).toBe(dark(4));
  });

  it("paint a meeting of a mailbox whose colour is not a hex in the accent, whatever its calendar", () => {
    const calendars: CalendarOf[] = [
      { account_id: "a", href: "/a/main/", name: "Основной" },
      { account_id: "a", href: "/a/family/", name: "Семья" },
    ];
    const [family] = shown([event("2026-12-11T07:00Z", "2026-12-11T08:00Z", { calendar: "/a/family/" })], () => "red; background: url(x)", "ru", calendars);
    expect(family.styles).toEqual(["--c: var(--accent)"]);
  });
});

describe("the shades of a mailbox's calendars (decision 4.1 А)", () => {
  it("keeps the mailbox's colour for the first calendar", () => {
    expect(shade("#4a9a6a", 0)).toBe("#4a9a6a");
  });

  it("goes darker by 35 % for the second, lighter by 35 % for the third, on light paper", () => {
    expect(light(1)).toBe("#306445");
    expect(light(2)).toBe("#89bd9e");
  });

  it("goes darker and lighter by 55 % next, then starts the cycle again", () => {
    expect(light(3)).toBe("#214530");
    expect(light(4)).toBe("#aed2bc");
    expect(shade("#4a9a6a", 5)).toBe(shade("#4a9a6a", 1));
    expect(shade("#4a9a6a", 8)).toBe(shade("#4a9a6a", 4));
  });

  it("reads a colour of three digits and answers with six", () => {
    expect(shade("#fff", 1)).toBe("light-dark(#a6a6a6, #ffffff)");
    expect(shade("#fff", 0)).toBe("#fff");
  });

  it("leaves what is not a colour as it is", () => {
    expect(shade("red; background: url(x)", 1)).toBe("red; background: url(x)");
    expect(shade("var(--accent)", 2)).toBe("var(--accent)");
  });

  it("paints a meeting of a mailbox's second calendar in the first shade, by the server's order of the mailbox's own calendars", () => {
    const calendars: CalendarOf[] = [
      { account_id: "b", href: "/b/main/", name: "Основной" },
      { account_id: "a", href: "/a/main/", name: "Основной" },
      { account_id: "a", href: "/a/family/", name: "Семья" },
    ];
    const [main, family, exchange, gone] = shown(
      [
        event("2026-12-10T07:00Z", "2026-12-10T08:00Z", { calendar: "/a/main/" }),
        event("2026-12-11T07:00Z", "2026-12-11T08:00Z", { calendar: "/a/family/" }),
        event("2026-12-12T07:00Z", "2026-12-12T08:00Z"),
        event("2026-12-13T07:00Z", "2026-12-13T08:00Z", { calendar: "/a/gone/" }),
      ],
      (id) => colors[id] ?? "",
      "ru",
      calendars,
    );
    expect(main.styles).toEqual(["--c: #3f7cc4"]);
    expect(family.styles).toEqual([`--c: ${shade("#3f7cc4", 1)}`]);
    expect(exchange.styles).toEqual(["--c: #3f7cc4"]);
    expect(gone.styles).toEqual(["--c: #3f7cc4"]);
  });
});
