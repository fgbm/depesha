import type { Lang } from "@depesha/plugin-api";
import type { Event, Wall } from "./events";

// An event as EventCalendar takes it (`EventInput`). `sub` is the muted second line: the time and the place.
export interface Shown {
  id: string;
  title: string;
  start: string;
  end: string;
  allDay: boolean;
  classNames: string[];
  styles: string[];
  extendedProps: { sub: string };
}

interface Timed {
  event: Event;
  start: number;
  end: number;
}

// Exchange gives its instants as walls in UTC; `offset` is in seconds east of UTC.
const instant = (w: Wall) => Date.UTC(w.year, w.month - 1, w.day, w.hour, w.minute) - (w.offset ?? 0) * 1000;

const midnight = (ms: number, days = 0) => {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days).getTime();
};

const nearestMidnight = (ms: number) => (ms - midnight(ms) <= midnight(ms, 1) - ms ? midnight(ms) : midnight(ms, 1));

const isoDay = (ms: number) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
};

// The library joins the styles of an event into its `style` attribute, so anything but a hex
// colour could add declarations of its own.
const safeColor = (c: string) => (/^#[0-9a-f]{3,8}$/i.test(c) ? c : "var(--accent)");

// The local midnights an all-day meeting runs between, `end` the first after it: the ones nearest
// to its ends, as Exchange gives the midnights of the mailbox's own zone.
export function allDaySpan(e: Event): { start: number; end: number } {
  const start = nearestMidnight(instant(e.start));
  return { start, end: Math.max(nearestMidnight(instant(e.end)), midnight(start, 1)) };
}

export const shownId = (e: Event) => `${e.account_id}:${e.id}`;

// The overlaps within a day, grouped as the grid groups them (`groupChunks` of
// @event-calendar/core 5.23). The first of a group stays under with the whole column, and each later
// one is shifted over it, as the mockup draws them: the grid's own columns are not used.
function overlaps(timed: Timed[]): Map<Timed, "under" | "over"> {
  const groups = new Map<number, { end: number; first: Timed }>();
  const place = new Map<Timed, "under" | "over">();
  for (const t of timed) {
    // A meeting that runs past midnight is grouped by its start day.
    const day = midnight(t.start);
    const end = Math.min(t.end, midnight(t.start, 1));
    const group = groups.get(day);
    if (group && t.start < group.end) {
      group.end = Math.max(group.end, end);
      place.set(group.first, "under").set(t, "over");
    } else {
      groups.set(day, { end, first: t });
    }
  }
  return place;
}

// «11:00–12:30»; in English the half of the day is said once, «10:00 – 10:45 AM». A range across
// midnight would gain dates, so it is said in two parts.
function hours(clock: Intl.DateTimeFormat, lang: Lang, start: number, end: number): string {
  if (lang !== "ru" && midnight(start) === midnight(end)) return clock.formatRange(start, end);
  return `${clock.format(start)}${lang === "ru" ? "–" : "\u2009–\u2009"}${clock.format(end)}`;
}

// Declined meetings are left out (decision 3.1 А). The order is the grid's: by start, the longer
// first, so it takes the first column.
export function shown(events: Event[], colorOf: (accountId: string) => string, lang: Lang): Shown[] {
  const clock = new Intl.DateTimeFormat(lang, { hour: "numeric", minute: "2-digit" });
  const list = events
    .filter((e) => e.mine !== "declined")
    .map((event): Timed => (event.all_day ? { event, ...allDaySpan(event) } : { event, start: instant(event.start), end: instant(event.end) }))
    .sort((a, b) => a.start - b.start || b.end - a.end);
  const layer = overlaps(list.filter((t) => !t.event.all_day));
  return list.map((t) => {
    const { event: e } = t;
    const place = e.location?.trim() ?? "";
    const time = e.all_day ? "" : hours(clock, lang, t.start, t.end);
    const classNames = e.cancelled ? ["pale"] : e.mine === "unanswered" ? ["ask"] : [];
    const on = layer.get(t);
    return {
      id: shownId(e),
      title: e.title,
      start: e.all_day ? isoDay(t.start) : new Date(t.start).toISOString(),
      end: e.all_day ? isoDay(t.end) : new Date(t.end).toISOString(),
      allDay: e.all_day,
      classNames: on ? [...classNames, on] : classNames,
      styles: [`--c: ${safeColor(colorOf(e.account_id))}`],
      extendedProps: { sub: [time, place].filter(Boolean).join(" · ") },
    };
  });
}
