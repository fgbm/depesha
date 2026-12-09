import type { Lang } from "@depesha/plugin-api";

// Pixels of the page's own width, not the window's: the sidebar takes its part.
export const NARROW = 700;

export type GridView = "timeGridWeek" | "timeGridDay";

// Local midnights; `end` is the first day after the range.
export interface Range {
  start: Date;
  end: Date;
}

export const viewFor = (width: number): GridView => (width < NARROW ? "timeGridDay" : "timeGridWeek");

const addDays = (d: Date, n: number) => new Date(d.getFullYear(), d.getMonth(), d.getDate() + n);

// Rounded: a day with a change of the clock is 23 or 25 hours long.
const daysIn = ({ start, end }: Range) => Math.round((end.getTime() - start.getTime()) / 86_400_000);

export const stepFrom = (range: Range, dir: -1 | 1): Date => addDays(range.start, dir * daysIn(range));

export const showsToday = ({ start, end }: Range, now = new Date()): boolean => start <= now && now < end;

function parts(d: Date, lang: Lang, year: boolean): Record<string, string> {
  const fmt = new Intl.DateTimeFormat(lang, { day: "numeric", month: "long", year: year ? "numeric" : undefined });
  return Object.fromEntries(fmt.formatToParts(d).map((p) => [p.type, p.value]));
}

// «7 — 13 декабря», «December 7 – 13»; the month and the year are said on both sides only when they differ.
export function rangeTitle(range: Range, lang: Lang): string {
  const first = range.start;
  if (daysIn(range) <= 1) {
    const day = new Intl.DateTimeFormat(lang, { weekday: "short", day: "numeric", month: "long" }).format(first);
    return day.charAt(0).toUpperCase() + day.slice(1);
  }
  const last = addDays(range.end, -1);
  const years = first.getFullYear() !== last.getFullYear();
  const months = years || first.getMonth() !== last.getMonth();
  const a = parts(first, lang, years);
  const b = parts(last, lang, years);
  if (lang === "ru") {
    const from = years ? `${a.day} ${a.month} ${a.year}` : months ? `${a.day} ${a.month}` : a.day;
    return `${from} — ${b.day} ${b.month}${years ? ` ${b.year}` : ""}`;
  }
  const from = years ? `${a.month} ${a.day}, ${a.year}` : `${a.month} ${a.day}`;
  const to = years ? `${b.month} ${b.day}, ${b.year}` : months ? `${b.month} ${b.day}` : b.day;
  return `${from} – ${to}`;
}
