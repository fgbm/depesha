import { stepFrom, type Range } from "./bar";
import type { Shown } from "./map";

// A meeting or the pill of a letter as the keys see it, times in ms. It belongs to the local day it
// starts on, or to the first day shown when it began before the range.
export interface Spot {
  id: string;
  day: number;
  start: number;
  end: number;
  allDay: boolean;
  letter: boolean;
}

export type Dir = -1 | 1;

const midnight = (ms: number) => {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
};

// The grid's own dates: an ISO instant, or the local day `YYYY-MM-DD` of an all-day meeting.
function time(s: string, allDay: boolean): number {
  if (!allDay) return Date.parse(s);
  const [y, m, d] = s.split("-").map(Number);
  return new Date(y, m - 1, d).getTime();
}

// The meetings the range shows, in the order the grid draws a day: all-day first, then by start,
// the longer first.
export function spots(list: Shown[], range: Range): Spot[] {
  const from = range.start.getTime();
  const to = range.end.getTime();
  return list
    .map((s) => {
      const start = time(s.start, s.allDay);
      return { id: s.id, day: midnight(Math.max(start, from)), start, end: time(s.end, s.allDay), allDay: s.allDay, letter: s.display === "background" };
    })
    .filter((s) => s.end > from && s.start < to)
    .sort((a, b) => a.day - b.day || Number(b.allDay) - Number(a.allDay) || a.start - b.start || b.end - a.end);
}

// An all-day meeting counts as one at midnight.
const timeOfDay = (s: Spot) => (s.allDay ? 0 : Math.max(0, s.start - s.day));

function nearest(list: Spot[], day: number, at: number): string | null {
  let best: Spot | null = null;
  for (const s of list) {
    if (s.day === day && (!best || Math.abs(timeOfDay(s) - at) < Math.abs(timeOfDay(best) - at))) best = s;
  }
  return best?.id ?? null;
}

// ↑ and ↓: the meeting before or after in the same day; none past the day's first or last.
export function vertical(list: Spot[], id: string, dir: Dir): string | null {
  const i = list.findIndex((s) => s.id === id);
  const next = i < 0 ? undefined : list[i + dir];
  return next && next.day === list[i].day ? next.id : null;
}

// ← and →: the meeting nearest in time of day on the next day that has any. Past the range's
// first or last such day, its edge, with the time of day to look for beyond it.
export function across(list: Spot[], id: string, dir: Dir): { id: string } | { edge: Dir; at: number } | null {
  const cur = list.find((s) => s.id === id);
  if (!cur) return null;
  const at = timeOfDay(cur);
  const days = list.map((s) => s.day).filter((d) => (dir > 0 ? d > cur.day : d < cur.day));
  if (!days.length) return { edge: dir, at };
  const next = nearest(list, dir > 0 ? days[0] : days[days.length - 1], at);
  return next ? { id: next } : null;
}

// Coming into a range across its edge: the first day with meetings going forward, the last going back.
export function entering(list: Spot[], dir: Dir, at: number): string | null {
  if (!list.length) return null;
  return nearest(list, dir > 0 ? list[0].day : list[list.length - 1].day, at);
}

// Where the cursor lands in a range: the first meeting not over yet, else the first one; a letter is
// not one. Today's all-day meeting began at midnight, so those still to come today go before it.
export function upcoming(spots: Spot[], now: number): string | null {
  const list = spots.filter((s) => !s.letter);
  const next = list.find((s) => (s.allDay ? s.start > now : s.end > now)) ?? list.find((s) => s.end > now) ?? list[0];
  return next?.id ?? null;
}

export const pageDate = (range: Range, key: "PageUp" | "PageDown" | "Home", now = new Date()): Date =>
  key === "Home" ? now : stepFrom(range, key === "PageUp" ? -1 : 1);
