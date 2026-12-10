import { afterAll, describe, expect, it } from "vitest";

const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

import type { Lang, Meeting, MeetingAt, PluginContext, PluralForms } from "@depesha/plugin-api";
import { clash } from "./overlap";
import type { Event, Wall } from "./events";

const wall = (hhmm: string): Wall => {
  const [hour, minute] = hhmm.split(":").map(Number);
  return { year: 2026, month: 12, day: 9, hour, minute, all_day: false, zone: "UTC", offset: 0 };
};

const event = (title: string, from: string, to: string, over: Partial<Event> = {}): Event => ({
  account_id: "a", id: title, change_key: null, uid: null, title, start: wall(from), end: wall(to), all_day: false,
  location: null, organizer: null, mine: "accepted", cancelled: false, calendar: null, link: null, description: null, ...over,
});

const seconds = (hhmm: string) => {
  const w = wall(hhmm);
  return Date.UTC(w.year, w.month - 1, w.day, w.hour, w.minute) / 1000;
};

// The card's meeting: 12:00–13:00 UTC, 15:00–16:00 in Moscow.
const card = (over: Partial<Meeting> = {}): MeetingAt => ({
  meeting: {
    uid: "u1@example.org", sequence: 0, title: "Планёрка", cancelled: false,
    start: { year: 2026, month: 12, day: 9, hour: 15, minute: 0, all_day: false, zone: "Europe/Moscow", offset: 3 * 3600 },
    end: { year: 2026, month: 12, day: 9, hour: 16, minute: 0, all_day: false, zone: "Europe/Moscow", offset: 3 * 3600 },
    all_day: false, location: null, link: null, organizer: null, attendees: [], repeat: null, description: null, ...over,
  },
  start: seconds("12:00"),
  end: seconds("13:00"),
  account_id: "a",
});

// The forms as the host picks them.
const ctx = (lang: Lang) =>
  ({
    lang: () => lang,
    plural: (n: number, forms: { en: PluralForms; ru: PluralForms }) => {
      const set = forms[lang];
      return (set[new Intl.PluralRules(lang).select(n) as keyof PluralForms] ?? set.other).replace("{n}", String(n));
    },
  }) as unknown as PluginContext;

const titles = (events: Event[], at = card()) => clash(events, at, ctx("ru"))?.title ?? null;

describe("what else is on during the card's meeting", () => {
  it("is a meeting that overlaps it, not one that only touches its start or end", () => {
    const touching = [event("До", "11:00", "12:00"), event("После", "13:00", "14:00")];
    expect(titles(touching)).toBeNull();
    expect(titles([...touching, event("Склад", "12:59", "14:00")])).toBe("Склад");
    expect(titles([event("Весь час", "11:00", "14:00")])).toBe("Весь час");
  });

  it("leaves out the card's own meeting: by its UID, or by its time and name without one", () => {
    expect(titles([event("Другое имя", "12:00", "13:00", { uid: "u1@example.org" })])).toBeNull();
    expect(titles([event("Планёрка", "12:00", "13:00")])).toBeNull();
    expect(titles([event("Планёрка", "12:00", "13:00")], card({ uid: null }))).toBeNull();
    expect(titles([event("Склад", "12:00", "13:00")])).toBe("Склад");
    expect(titles([event("Планёрка", "12:00", "13:00", { uid: "u2@example.org" })])).toBe("Планёрка");
    expect(titles([event("Планёрка", "12:30", "13:00")])).toBe("Планёрка");
  });

  it("leaves out a declined, a cancelled and a whole-day meeting", () => {
    const left = [
      event("Отклонена", "12:00", "12:30", { mine: "declined" }),
      event("Отменена", "12:00", "12:30", { cancelled: true }),
      event("Весь день", "00:00", "23:59", { all_day: true }),
    ];
    expect(titles(left)).toBeNull();
    expect(titles([...left, event("Под вопросом", "12:15", "12:45", { mine: "tentative" })])).toBe("Под вопросом");
  });

  it("names the first by its start, with its time as the card says it, and counts the rest", () => {
    const events = [event("Поздняя", "12:30", "13:30"), event("Склад", "06:30", "12:30"), event("Короткая", "12:00", "12:15")];
    expect(clash(events, card(), ctx("ru"))).toEqual({ title: "Склад", time: "09:30–15:30", more: "и ещё 2 встречи" });
    expect(clash(events, card(), ctx("en"))).toEqual({ title: "Склад", time: "09:30–15:30", more: "and 2 more meetings" });
  });

  it("counts the rest in the forms of the language", () => {
    const more = (n: number, lang: Lang) => clash(Array.from({ length: n + 1 }, (_, i) => event(`Встреча ${i}`, "12:00", "12:30")), card(), ctx(lang))?.more;
    expect([1, 2, 5, 21].map((n) => more(n, "ru"))).toEqual(["и ещё 1 встреча", "и ещё 2 встречи", "и ещё 5 встреч", "и ещё 21 встреча"]);
    expect([1, 2].map((n) => more(n, "en"))).toEqual(["and 1 more meeting", "and 2 more meetings"]);
  });

  it("counts nothing more when there is one", () => {
    expect(clash([event("Склад", "11:30", "12:30")], card(), ctx("ru"))?.more).toBe("");
  });
});
