import type { PluginContext } from "@depesha/plugin-api";

// The types mirror depesha_calendar::Event and src-tauri/src/calendar.rs, and Wall and Party
// mirror depesha_core::calendar: the plugin API does not carry them.

export interface Wall {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  all_day: boolean;
  /** IANA name; `UTC` for Exchange's instants. */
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
  /** The version of the item `id` names, which an answer to the meeting must refer to. */
  change_key: string | null;
  uid: string | null;
  title: string;
  start: Wall;
  end: Wall;
  /**
   * Its `start` and `end` are the UTC instants of the mailbox's midnights, with their own
   * `all_day` false. The days run from the local midnight nearest to `start` to the one nearest
   * to `end`. That is a day off when the mailbox's and the reader's zones are 12 h or more apart.
   */
  all_day: boolean;
  location: string | null;
  organizer: Party | null;
  mine: Mine;
  cancelled: boolean;
}

export interface Failed {
  account_id: string;
  error: { kind: string; message: string; cert?: unknown };
}

export interface Span {
  events: Event[];
  /** Mailboxes that did not answer; the meetings of the others are in `events`. */
  failed: Failed[];
}

/** The meetings of every Exchange mailbox between `from` and `to`, unix seconds. */
export function eventsBetween(ctx: PluginContext, from: number, to: number): Promise<Span> {
  return ctx.backend<Span>("calendar_events", { from, to });
}
