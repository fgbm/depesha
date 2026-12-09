import type { MeetingAt, PluginContext } from "@depesha/plugin-api";
import type { Event } from "./events";
import { hours, instant } from "./map";

// The note's strings load with the note, not with the app or the page.
export const NOTE = {
  at: { en: "At that time:", ru: "В это время:" },
  more: { en: { other: "and {n} more" }, ru: { other: "и ещё {n}" } },
};

export interface Clash {
  title: string;
  time: string;
  /** «и ещё 2», or empty for a single one. */
  more: string;
}

interface Timed {
  event: Event;
  start: number;
  end: number;
}

// The calendar holds the card's own meeting too. A meeting without a UID on either side is known by
// its time and name.
function same(t: Timed, at: MeetingAt): boolean {
  if (t.event.uid && at.meeting.uid) return t.event.uid === at.meeting.uid;
  return t.start === at.start && t.end === at.end && t.event.title.trim() === at.meeting.title.trim();
}

// A meeting that only touches the card's start or end does not clash with it. A declined or cancelled
// meeting does not take the time, and a whole-day one clashes with no hour of it.
export function clash(events: Event[], at: MeetingAt, ctx: Pick<PluginContext, "lang" | "plural">): Clash | null {
  const others = events
    .filter((e) => !e.all_day && !e.cancelled && e.mine !== "declined")
    .map((event): Timed => ({ event, start: Math.floor(instant(event.start) / 1000), end: Math.floor(instant(event.end) / 1000) }))
    .filter((t) => t.start < at.end && t.end > at.start && !same(t, at))
    .sort((a, b) => a.start - b.start);
  const first = others[0];
  if (!first) return null;
  const lang = ctx.lang();
  const clock = new Intl.DateTimeFormat(lang, { hour: "numeric", minute: "2-digit" });
  return {
    title: first.event.title,
    time: hours(clock, lang, first.start * 1000, first.end * 1000),
    more: others.length > 1 ? ctx.plural(others.length - 1, NOTE.more) : "",
  };
}
