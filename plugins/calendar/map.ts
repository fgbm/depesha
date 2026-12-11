import { instant as wallInstant, type Clock, type Lang, type WorkTime } from "@depesha/plugin-api";
import { shownId, type CalendarOf, type Event, type Wall } from "./events";

// An event as EventCalendar takes it (`EventInput`). `sub` is the muted second line: the time and the
// place, or only the start after the title of a meeting too short for two lines. `level` is the step a
// meeting shifted over another stands at (Grid.svelte). A letter's pill is a background event, with
// `aria` for its label.
export interface Shown {
  id: string;
  title: string;
  start: string;
  end: string;
  allDay: boolean;
  display?: "background";
  classNames: string[];
  styles: string[];
  extendedProps: { sub: string; level?: number; aria?: string };
}

interface Timed {
  event: Event;
  start: number;
  end: number;
}

// In ms, as the core's card places a wall: by its zone, else its offset, else the reader's clock. So
// the card and the grid agree on Exchange's walls in UTC, CalDAV's in a zone and floating ones. A
// wall that is there always gives an instant.
export const instant = (w: Wall) => wallInstant(w) ?? 0;

const midnight = (ms: number, days = 0) => {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days).getTime();
};

const nearestMidnight = (ms: number) => (ms - midnight(ms) <= midnight(ms, 1) - ms ? midnight(ms) : midnight(ms, 1));

// The grid's scale, given to the library as `slotHeight` px per `slotDuration` s. `px` is the
// height with «Working hours» off; on, a slot is as high as `fittedSlot` gives.
export const SLOT = { px: 24, seconds: 1800 };

const secondOf = (c: Clock) => c.h * 3600 + c.m * 60;

// In s from midnight: the hour before the working day to the hour after it, within the day. The
// grid opens on `from` (`spanTop`), and «Working hours» fits the span into the window.
export const workSpan = (w: WorkTime) => ({ from: Math.max(0, secondOf(w.day) - 3600), to: Math.min(86400, secondOf(w.evening) + 3600) });

// In px: the line of an hour's label, which Grid.svelte gives the labels. It is what system-ui
// takes at 11 px with a normal line (Noto Sans, Segoe UI), pinned so that another font keeps it.
export const LABEL_PX = 15;

// In px: the room past `workSpan` that keeps the label of its first and last hour whole, as the
// library centres a label on its hour's line. Midnight has no label at either end of the day.
const LABEL_ROOM = Math.ceil(LABEL_PX / 2);
const roomAt = (s: number) => (s > 0 && s < 86400 ? LABEL_ROOM : 0);

// The px of a slot that fit `workSpan` and the room for its labels into `bodyPx`, the grid's body
// in sight: whole px, and never below the scale with the toggle off. An evening at or before the
// day's start keeps that scale.
export function fittedSlot(bodyPx: number, w: WorkTime): number {
  const { from, to } = workSpan(w);
  const slots = (to - from) / SLOT.seconds;
  return slots > 0 ? Math.max(SLOT.px, Math.floor((bodyPx - roomAt(from) - roomAt(to)) / slots)) : SLOT.px;
}

// In px from midnight at `slot` px a slot: the top edge the grid opens at, the room for a label
// above `workSpan`.
export function spanTop(w: WorkTime, slot: number): number {
  const { from } = workSpan(w);
  return (from / SLOT.seconds) * slot - roomAt(from);
}

// In px from midnight: the top edge `top` at `was` px a slot, moved to `slot` px a slot. The time
// under the room for a label keeps its place, so a label whole at the edge stays whole.
export const keptTop = (top: number, was: number, slot: number) => Math.max(0, ((top + LABEL_ROOM) * slot) / was - LABEL_ROOM);

// The title and the line under it, 12 px and 11 px at a line height of 1.3, with the padding.
const TWO_LINES_PX = 34;

// Grid.svelte starts level n at 34 % + (n - 1) × 14 % of the column. A fourth step would leave the
// level under 30 % of the column for its title, so the levels past the third share its step.
const LAST_LEVEL = 3;

const isoDay = (ms: number) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
};

// The library joins the styles of an event into its `style` attribute, so anything but a hex
// colour could add declarations of its own.
const safeColor = (c: string) => (/^#[0-9a-f]{3,8}$/i.test(c) ? c : "var(--accent)");

// Towards black and white in turn, then further (decision 4.1 А); the cycle starts again past the fifth.
const SHADES = [-0.35, 0.35, -0.55, 0.55];
// On a dark paper a colour mixed towards black merges with the paper and with the other shades.
const DARK_SHADES = [0.3, 0.5, 0.65, 0.8];

// `full` is six hex digits; `mix` below 0 goes towards black, above 0 towards white, in sRGB.
function mixed(full: string, mix: number): string {
  const to = mix < 0 ? 0 : 255;
  const channels = [0, 2, 4].map((i) => {
    const c = parseInt(full.slice(i, i + 2), 16);
    return Math.round(c + (to - c) * Math.abs(mix))
      .toString(16)
      .padStart(2, "0");
  });
  return `#${channels.join("")}`;
}

// The colour of a mailbox's calendar `index` in the server's order: the first keeps the mailbox's
// colour, the others are a `light-dark()` pair, which follows the theme's `color-scheme`
// (src/app.css). Anything but a hex of 3 or 6 digits is left as it is, so the output is built from a
// checked hex only.
export function shade(color: string, index: number): string {
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(color)?.[1];
  if (index < 1 || !hex) return color;
  const full = hex.length === 3 ? [...hex].map((d) => d + d).join("") : hex;
  const nth = (mixes: number[]) => mixes[(index - 1) % mixes.length];
  return `light-dark(${mixed(full, nth(SHADES))}, ${mixed(full, nth(DARK_SHADES))})`;
}

// The grid, the menu «Calendars» and the settings paint a calendar alike.
export const calendarColor = (accountColor: string, index: number) => shade(safeColor(accountColor), index);

// The local midnights an all-day meeting runs between, `end` the first after it: the ones nearest
// to its ends, as Exchange gives the midnights of the mailbox's own zone.
export function allDaySpan(e: Event): { start: number; end: number } {
  const start = nearestMidnight(instant(e.start));
  return { start, end: Math.max(nearestMidnight(instant(e.end)), midnight(start, 1)) };
}

// The part of a meeting in the day it starts on, where it is grouped and measured.
const dayEnd = (t: Timed) => Math.min(t.end, midnight(t.start, 1));

interface Layer {
  level: number;
  order: number;
}

// The overlaps within a day, grouped as the grid groups them (`groupChunks` of
// @event-calendar/core 5.23), as levels: the first of a group stays under with the whole column
// (level 0), and each later one is shifted over it to the first level whose last meeting has ended,
// as the library picks a column. The mockup draws them so: the grid's own columns are not used.
// A later meeting lies above an earlier one whatever its level: one back on a lower level starts
// below the titles it covers, and its own title stays in sight.
function overlaps(timed: Timed[]): Map<Timed, Layer> {
  const groups = new Map<number, { end: number; first: Timed; levels: number[]; count: number }>();
  const layer = new Map<Timed, Layer>();
  for (const t of timed) {
    const day = midnight(t.start);
    const end = dayEnd(t);
    const group = groups.get(day);
    if (group && t.start < group.end) {
      group.end = Math.max(group.end, end);
      // `levels[i]` is the end of the last meeting on level i + 1.
      let free = group.levels.findIndex((busy) => busy <= t.start);
      if (free < 0) free = group.levels.length;
      group.levels[free] = end;
      layer.set(group.first, { level: 0, order: 0 }).set(t, { level: free + 1, order: ++group.count });
    } else {
      groups.set(day, { end, first: t, levels: [], count: 0 });
    }
  }
  return layer;
}

const isShort = (t: Timed, slot: number) => ((dayEnd(t) - t.start) / 1000 / SLOT.seconds) * slot < TWO_LINES_PX;

// «11:00–12:30»; in English the half of the day is said once, «10:00 – 10:45 AM». A range across
// midnight would gain dates, so it is said in two parts.
function hours(clock: Intl.DateTimeFormat, lang: Lang, start: number, end: number): string {
  if (lang !== "ru" && midnight(start) === midnight(end)) return clock.formatRange(start, end);
  return `${clock.format(start)}${lang === "ru" ? "–" : "\u2009–\u2009"}${clock.format(end)}`;
}

// Declined meetings are left out (decision 3.1 А). The order is the grid's: by start, the longer
// first, so it takes the first column. A meeting takes the shade of its calendar's place among its
// mailbox's own `calendars`; one of no calendar known takes the mailbox's colour. `slot` is the px
// of a slot the grid draws.
export function shown(events: Event[], colorOf: (accountId: string) => string, lang: Lang, calendars: CalendarOf[] = [], slot = SLOT.px): Shown[] {
  const clock = new Intl.DateTimeFormat(lang, { hour: "numeric", minute: "2-digit" });
  const nth = (e: Event) => (e.calendar ? calendars.filter((c) => c.account_id === e.account_id).findIndex((c) => c.href === e.calendar) : 0);
  const list = events
    .filter((e) => e.mine !== "declined")
    .map((event): Timed => (event.all_day ? { event, ...allDaySpan(event) } : { event, start: instant(event.start), end: instant(event.end) }))
    .sort((a, b) => a.start - b.start || b.end - a.end);
  const layer = overlaps(list.filter((t) => !t.event.all_day));
  return list.map((t) => {
    const { event: e } = t;
    const short = !e.all_day && isShort(t, slot);
    const place = short ? "" : (e.location?.trim() ?? "");
    const time = e.all_day ? "" : short ? clock.format(t.start) : hours(clock, lang, t.start, t.end);
    const classNames = e.cancelled ? ["pale"] : e.mine === "unanswered" ? ["ask"] : [];
    if (short) classNames.push("short");
    const styles = [`--c: ${calendarColor(colorOf(e.account_id), nth(e))}`];
    const on = layer.get(t);
    const level = Math.min(on?.level ?? 0, LAST_LEVEL);
    if (on?.level === 0) classNames.push("under");
    else if (on) {
      classNames.push("over");
      styles.push(`--level: ${level}`, `--order: ${on.order}`);
    }
    return {
      id: shownId(e),
      title: e.title,
      start: e.all_day ? isoDay(t.start) : new Date(t.start).toISOString(),
      end: e.all_day ? isoDay(t.end) : new Date(t.end).toISOString(),
      allDay: e.all_day,
      classNames,
      styles,
      extendedProps: { sub: [time, place].filter(Boolean).join(" · "), level },
    };
  });
}

// The pill's 20 px (Grid.svelte) in ms, at `slot` px a slot.
export const pillMs = (slot = SLOT.px) => (20 / slot) * SLOT.seconds * 1000;

// A pill late in the evening rises to stay whole in its day.
export const pillStart = (at: number, slot = SLOT.px) => Math.min(at, midnight(at, 1) - pillMs(slot));

// `at` in ms.
export interface Moment {
  id: string;
  at: number;
  label: string;
}

// The letters' pills (decision 7.1 Б) as background events: the library lays them out apart from the
// meetings, so no meeting moves for a pill. Where meetings are drawn under it, the pill stands aside one
// step past the highest of them, by the rule of their levels, and their titles keep their starts in
// sight. The label of a pill that rose keeps its own time.
export function shownPills(pills: Moment[], meetings: Shown[], lang: Lang, slot = SLOT.px): Shown[] {
  const clock = new Intl.DateTimeFormat(lang, { hour: "numeric", minute: "2-digit" });
  const busy = meetings.filter((m) => !m.allDay).map((m) => ({ start: Date.parse(m.start), end: Date.parse(m.end), level: m.extendedProps.level ?? 0 }));
  return pills.map((p) => {
    const start = pillStart(p.at, slot);
    const end = start + pillMs(slot);
    const under = busy.filter((m) => m.start < end && start < m.end);
    const level = under.length ? Math.max(...under.map((m) => m.level)) + 1 : 0;
    return {
      id: p.id,
      title: p.label,
      start: new Date(start).toISOString(),
      end: new Date(end).toISOString(),
      allDay: false,
      display: "background",
      classNames: level ? ["mailp", "aside"] : ["mailp"],
      styles: level ? [`--level: ${level}`] : [],
      extendedProps: { sub: "", aria: `${p.label}, ${clock.format(p.at)}` },
    };
  });
}
