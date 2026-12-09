import type { MeetingAt, PluginContext } from "@depesha/plugin-api";
import type { Event } from "./events";
import { instant } from "./map";

// The note's strings load with the note, not with the app or the page.
export const NOTE = {
  at: { en: "At that time:", ru: "В это время:" },
  more: {
    en: { one: "and {n} more meeting", other: "and {n} more meetings" },
    ru: { one: "и ещё {n} встреча", few: "и ещё {n} встречи", many: "и ещё {n} встреч", other: "и ещё {n} встречи" },
  },
};

export interface Clash {
  title: string;
  time: string;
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
  // The card says its own time so (src/lib/meeting.ts), and the two stand one under the other.
  const clock = new Intl.DateTimeFormat(ctx.lang() === "ru" ? "ru-RU" : "en-GB", { hour: "2-digit", minute: "2-digit" });
  return {
    title: first.event.title,
    time: `${clock.format(first.start * 1000)}–${clock.format(first.end * 1000)}`,
    more: others.length > 1 ? ctx.plural(others.length - 1, NOTE.more) : "",
  };
}
