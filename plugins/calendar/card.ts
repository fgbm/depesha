import { placeMenu, placeSide, type Answer, type Meeting, type Notice, type Wall } from "@depesha/plugin-api";
import { gridEvent, shownId, type Event, type Mine, type Wall as EventWall } from "./events";
import { allDaySpan } from "./map";

// A wall in UTC loses the zone's name: the card would show the organizer's time in UTC, and neither
// Exchange nor a CalDAV time written in UTC says the organizer's zone. Its offset of 0 keeps the
// instant. A real zone, an offset and a floating time stay as they are: the card and the grid read
// them by the same rule (map.ts).
const timed = (w: EventWall): Wall => (w.zone === "UTC" ? { ...w, all_day: false, zone: null, offset: 0 } : { ...w, all_day: false });

const localDay = (ms: number): Wall => {
  const d = new Date(ms);
  return { year: d.getFullYear(), month: d.getMonth() + 1, day: d.getDate(), hour: 0, minute: 0, all_day: true, zone: null, offset: null };
};

const answerOf = (mine: Mine): Answer | null => (mine === "accepted" || mine === "tentative" || mine === "declined" ? mine : null);

// The reader's card of an invitation, for a meeting of the grid. It offers no answers until the grid
// finds the meeting's invitation letter (Grid.svelte), and lists no one: the grid does not read who
// else is invited.
export function noticeOf(e: Event): Notice {
  const days = e.all_day ? allDaySpan(e) : null;
  const meeting: Meeting = {
    uid: e.uid,
    sequence: 0,
    title: e.title,
    cancelled: e.cancelled,
    start: days ? localDay(days.start) : timed(e.start),
    end: days ? localDay(days.end) : timed(e.end),
    all_day: e.all_day,
    location: e.location,
    link: e.link,
    organizer: e.organizer,
    attendees: [],
    repeat: null,
    description: e.description,
  };
  gridEvent.set(meeting, shownId(e));
  return {
    // `publish` is a meeting put in a calendar, not sent to be answered: one's own.
    method: e.mine === "organizer" || e.mine === "unknown" ? "publish" : "request",
    cancelled: e.cancelled,
    sequence: 0,
    file: null,
    problem: null,
    events: [meeting],
    previous: null,
    answer: answerOf(e.mine),
    previous_answer: null,
    answerable: false,
  };
}

interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

// `placeSide` keeps a menu inside the window; the card keeps inside the page, so it is placed in
// the page's own coordinates and moved back to the window's. Where neither side has room (one day
// in a narrow page), it hangs under the meeting or over it, as a menu does, and does not cover it.
export function beside(meeting: Box, page: Box, size: { w: number; h: number }): { left: number; top: number; maxHeight: number } {
  const m = { left: meeting.left - page.left, top: meeting.top - page.top, right: meeting.right - page.left, bottom: meeting.bottom - page.top };
  const win = { w: page.right - page.left, h: page.bottom - page.top };
  let p = placeSide(m, size, win);
  if (p.left < m.right && p.left + size.w > m.left) p = placeMenu({ x: m.left, y: m.top, h: m.bottom - m.top }, size, win);
  return { left: p.left + page.left, top: p.top + page.top, maxHeight: p.maxHeight };
}
