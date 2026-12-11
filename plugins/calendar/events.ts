import { instant as wallInstant, type Answer, type Meeting, type PluginContext } from "@depesha/plugin-api";

// The types mirror depesha_calendar::Event and src-tauri/src/calendar.rs, and Wall and Party
// mirror depesha_core::calendar: the plugin API does not carry them.

export interface Wall {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  all_day: boolean;
  /** IANA name; `UTC` for Exchange's instants and for a CalDAV time written in UTC. */
  zone: string | null;
  /** Seconds east of UTC. */
  offset: number | null;
}

export interface Party {
  /** Empty when no name is known: show the address. */
  name: string;
  email: string;
}

export type Mine = "organizer" | "unanswered" | "accepted" | "tentative" | "declined" | "unknown";

export interface Event {
  account_id: string;
  /** EWS `ItemId`; for a repeated meeting, of this occurrence. */
  id: string;
  /**
   * The version of the item `id` names: Exchange's `ChangeKey`, which an answer to the meeting must
   * refer to, or the ETag of a CalDAV object, which its removal must match.
   */
  change_key: string | null;
  uid: string | null;
  title: string;
  start: Wall;
  end: Wall;
  /**
   * On Exchange its `start` and `end` are the UTC instants of the mailbox's midnights, with their
   * own `all_day` false. The days run from the local midnight nearest to `start` to the one nearest
   * to `end`. That is a day off when the mailbox's and the reader's zones are 12 h or more apart.
   */
  all_day: boolean;
  location: string | null;
  /** The way into the meeting's call, which «Подключиться» opens. */
  link: string | null;
  /** Plain text: the card shows it as text and makes only its addresses links. */
  description: string | null;
  organizer: Party | null;
  mine: Mine;
  cancelled: boolean;
  /** The calendar it comes from: the CalDAV href, or the EWS folder id on Exchange. */
  calendar: string | null;
}

export interface Failed {
  account_id: string;
  /** The name of the calendar that did not answer; null when the whole mailbox did not. */
  calendar: string | null;
  href: string | null;
  error: { kind: string; message: string; cert?: unknown };
}

export interface CalendarOf {
  account_id: string;
  href: string;
  name: string;
}

export interface Span {
  events: Event[];
  /** Mailboxes and calendars that did not answer; the meetings of the others are in `events`. */
  failed: Failed[];
  /** Every calendar of the mailboxes asked, hidden ones too, in the server's order. */
  calendars: CalendarOf[];
}

// Mirrors MeetingLetter of src-tauri/src/commands.rs.
export interface MeetingLetter {
  message_id: string;
  answerable: boolean;
  answer: Answer | null;
}

export type Kind = "exchange" | "yandex" | "google";

/**
 * `needs_access`: a Google mailbox whose calendar the user has not allowed. `refused`: the server
 * refused the app password or the calendar's token the last time it was used.
 */
export type State = "ready" | "needs_password" | "needs_access" | "refused";

export interface Status {
  account_id: string;
  kind: Kind;
  state: State;
}

export const shownId = (e: Event) => `${e.account_id}:${e.id}`;

// The meeting of a grid's card names the event it was made of, by `shownId`: the card acts on that
// event, not on another copy `same()` would match.
export const gridEvent = new WeakMap<Meeting, string>();

// In ms, as the core's card places a wall: by its zone, else its offset, else the reader's clock. So
// the card and the grid agree on Exchange's walls in UTC, CalDAV's in a zone and floating ones. A
// wall that is there always gives an instant.
export const instant = (w: Wall) => wallInstant(w) ?? 0;

export const midnight = (ms: number, days = 0) => {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days).getTime();
};

const nearestMidnight = (ms: number) => (ms - midnight(ms) <= midnight(ms, 1) - ms ? midnight(ms) : midnight(ms, 1));

// The local midnights an all-day meeting runs between, `end` the first after it: the ones nearest
// to its ends, as Exchange gives the midnights of the mailbox's own zone.
export function allDaySpan(e: Event): { start: number; end: number } {
  const start = nearestMidnight(instant(e.start));
  return { start, end: Math.max(nearestMidnight(instant(e.end)), midnight(start, 1)) };
}

// The calendar holds the meeting of a card too. A meeting without a UID on either side is known by
// its time and name. Times in unix seconds.
export function same(t: { event: Event; start: number; end: number }, at: { meeting: Meeting; start: number; end: number }): boolean {
  if (t.event.uid && at.meeting.uid) return t.event.uid === at.meeting.uid;
  return t.start === at.start && t.end === at.end && t.event.title.trim() === at.meeting.title.trim();
}

/**
 * The meetings between `from` and `to`, unix seconds, of every mailbox whose calendar is connected.
 * With `keep` the backend saves the answer and gives a mailbox that failed its saved meetings: the grid's ask only.
 */
export function eventsBetween(ctx: PluginContext, from: number, to: number, keep = false): Promise<Span> {
  return ctx.backend<Span>("calendar_events", keep ? { from, to, keep } : { from, to });
}

/** The meetings between `from` and `to` saved on disk from an earlier answer, at once; null when none are saved. */
export function savedBetween(ctx: PluginContext, from: number, to: number): Promise<Span | null> {
  return ctx.backend<Span | null>("calendar_saved", { from, to });
}

/** The mailboxes that have a calendar; allowed in a window of one letter too. */
export function calendarStatus(ctx: PluginContext): Promise<Status[]> {
  return ctx.backend<Status[]>("calendar_status");
}

/** A Yandex mailbox's calendars, read with the app password given; the password is kept only when it works. */
export function calendarConnect(ctx: PluginContext, accountId: string, password: string): Promise<CalendarOf[]> {
  return ctx.backend<CalendarOf[]>("calendar_connect", { accountId, password });
}

/** Exchange's calendar folders, the default one first, or a CalDAV mailbox's calendars; a Yandex mailbox without its password is a `bad-request`. */
export function calendarList(ctx: PluginContext, accountId: string): Promise<CalendarOf[]> {
  return ctx.backend<CalendarOf[]>("calendar_list", { accountId });
}

// Google's consent page in the browser for a Google mailbox's calendar, then its calendars. It
// waits up to ten minutes, and is allowed in the main window only.
export function calendarAllow(ctx: PluginContext, accountId: string): Promise<CalendarOf[]> {
  return ctx.backend<CalendarOf[]>("calendar_allow", { accountId });
}

// Ends every wait for the browser, the wizard's sign-in too.
export function oauthCancel(ctx: PluginContext): Promise<void> {
  return ctx.backend<void>("oauth_cancel");
}

// The newest invitation letter of the meeting `uid` in the mailbox's cache; the grid's card answers
// the meeting through it. Null when the cache holds none.
export function meetingLetter(ctx: PluginContext, accountId: string, uid: string): Promise<MeetingLetter | null> {
  return ctx.backend<MeetingLetter | null>("meeting_letter", { accountId, uid });
}

// Takes a meeting off its calendar on the server. A CalDAV server refuses one changed since the
// plugin read it; allowed in a window of one letter too.
export function calendarRemove(ctx: PluginContext, e: Event): Promise<void> {
  return ctx.backend<void>("calendar_remove", { accountId: e.account_id, id: e.id, changeKey: e.change_key });
}

const hearing = new WeakMap<PluginContext, Map<string, Set<() => void>>>();

// The subscription of `ctx.onBackend` lasts as long as the plugin, a grid only while its page is
// shown: one subscription for the plugin to each event, and each grid hears it until it goes.
export function hear(ctx: PluginContext, event: string, run: () => void): () => void {
  let events = hearing.get(ctx);
  if (!events) hearing.set(ctx, (events = new Map()));
  let runs = events.get(event);
  if (!runs) {
    const all = new Set<() => void>();
    ctx.onBackend(event, () => all.forEach((f) => f()));
    events.set(event, (runs = all));
  }
  runs.add(run);
  const own = runs;
  return () => own.delete(run);
}

// `meeting-answered` comes when an answer to an invitation is queued, taken back, sent or not sent.
export const onAnswered = (ctx: PluginContext, run: () => void) => hear(ctx, "meeting-answered", run);
