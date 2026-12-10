import { instant, type Meeting, type MeetingCardAt, type Notice, type PluginContext, type Rendered, type Wall } from "@depesha/plugin-api";
import { SvelteMap, SvelteSet } from "svelte/reactivity";
import { eventsBetween, gridEvent, same, shownId, type Event } from "./events";
import RemoveShell from "./RemoveShell.svelte";
import { ready } from "./status.svelte";

// The meetings taken out of the calendar in this window, by `shownId`, from the press on: the grid
// leaves them out and their card says so. An undo or a refusal of the server gives them back.
export const gone = new SvelteSet<string>();

export const isGone = (e: Event) => gone.has(shownId(e));

// Exchange and Yandex remove a meeting with the access Depesha already has. Google needs a consent
// of its own first (decision 5.2).
export const removable = (accountId: string) => ready().some((s) => s.account_id === accountId && (s.kind === "exchange" || s.kind === "yandex"));

const seconds = (ms: number | null) => Math.floor((ms ?? 0) / 1000);

// The reader's midnight of the date a wall says, in s.
const dayOf = (w: Wall) => seconds(new Date(w.year, w.month - 1, w.day).getTime());

// The calendar's meeting of a card, by what the card's meeting is matched on; null when the calendar
// has none. A card opened again shows what was found last until its own answer comes.
const found = new SvelteMap<string, Event | null>();
// A card asks once in each round of its key. The server's answer to a removal starts a new round:
// what was found is stale, and every card of the meeting asks again.
const rounds = new SvelteMap<string, number>();
const asked = new WeakMap<Notice, number>();
// What a card showed last: the card a meeting was removed from keeps its line until it closes.
const shown = new WeakMap<Notice, Event>();

// The time as the core's card reads it (`meetingSpan`). A meeting without an end is looked for in
// its first minute: the backend refuses an empty range. Of the meetings `same()` matches, the one
// that starts with the card's, as a series has one at each time; a grid's card takes its own event.
// A whole-day meeting starts on the card's date as written: Exchange starts it at the mailbox's
// midnight and a letter's `VALUE=DATE` at the reader's, which differ across zones.
function look(ctx: PluginContext, key: string, round: number, accountId: string, meeting: Meeting, own: string | undefined) {
  const start = seconds(instant(meeting.start));
  const end = meeting.end ? seconds(instant(meeting.end)) : meeting.all_day ? start + 86400 : start;
  const day = dayOf(meeting.start);
  // map.ts, with the grid's day of a whole-day meeting, loads with the first card, not with the app.
  Promise.all([eventsBetween(ctx, start, Math.max(end, start + 60)), import("./map")]).then(
    ([span, { allDaySpan }]) => {
      if ((rounds.get(key) ?? 0) !== round) return;
      const mine = (e: Event) => {
        if (own) return shownId(e) === own;
        if (meeting.all_day && e.all_day) {
          const days = allDaySpan(e);
          const from = seconds(days.start);
          return from === day && same({ event: e, start: from, end: seconds(days.end) }, { meeting, start: day, end: meeting.end ? dayOf(meeting.end) : day + 86400 });
        }
        const from = seconds(instant(e.start));
        return from === start && same({ event: e, start: from, end: seconds(instant(e.end)) }, { meeting, start, end });
      };
      found.set(key, span.events.find((e) => e.account_id === accountId && e.cancelled && mine(e)) ?? null);
    },
    // A calendar that did not answer leaves the card without the button: the grid tells about it.
    () => {},
  );
}

// The server answered the removal of `e`: it took the meeting off, or refused as the meeting changed.
// A refused meeting stays found until the new lookup answers, so its button comes back in place of the
// line with the focus.
export function forget(e: Event, refused = false) {
  const id = shownId(e);
  for (const [key, event] of found) {
    if (!event || shownId(event) !== id) continue;
    if (!refused) found.delete(key);
    rounds.set(key, (rounds.get(key) ?? 0) + 1);
  }
}

// «Удалить из календаря» in the card of a cancelled meeting, in the grid and in the letter of the
// cancellation alike (decision 5.1 Б): only while the card's mailbox can remove it and its calendar
// holds the meeting, called off.
export function removeAction(ctx: PluginContext): (card: MeetingCardAt) => Rendered | null {
  return ({ notice, row }) => {
    const meeting = notice.events[0];
    if (!meeting || !(notice.cancelled || meeting.cancelled) || !removable(row.account_id)) return null;
    const own = gridEvent.get(meeting);
    const key = JSON.stringify([row.account_id, own ?? null, meeting.uid, meeting.title.trim(), instant(meeting.start), instant(meeting.end)]);
    const round = rounds.get(key) ?? 0;
    if (asked.get(notice) !== round) {
      asked.set(notice, round);
      look(ctx, key, round, row.account_id, meeting, own);
    }
    const kept = shown.get(notice);
    const event = found.get(key) ?? (kept && isGone(kept) ? kept : null);
    if (event) shown.set(notice, event);
    return event ? { component: RemoveShell, props: { ctx, event } } : null;
  };
}
