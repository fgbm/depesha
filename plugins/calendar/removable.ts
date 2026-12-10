import { instant, type Meeting, type MeetingCardAt, type Notice, type PluginContext, type Rendered } from "@depesha/plugin-api";
import { SvelteMap, SvelteSet } from "svelte/reactivity";
import { eventsBetween, same, shownId, type Event } from "./events";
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

// The calendar's meeting of a card, by what the card's meeting is matched on; null when the calendar
// has none. A card opened again shows what was found last until its own answer comes.
const found = new SvelteMap<string, Event | null>();
const asked = new WeakSet<Notice>();

// The time as the core's card reads it (`meetingSpan`). A meeting without an end is looked for in
// its first minute: the backend refuses an empty range.
function look(ctx: PluginContext, key: string, accountId: string, meeting: Meeting) {
  const start = seconds(instant(meeting.start));
  const end = meeting.end ? seconds(instant(meeting.end)) : meeting.all_day ? start + 86400 : start;
  const at = { meeting, start, end };
  eventsBetween(ctx, start, Math.max(end, start + 60)).then(
    (span) => {
      const event = span.events.find((e) => e.account_id === accountId && e.cancelled && same({ event: e, start: seconds(instant(e.start)), end: seconds(instant(e.end)) }, at));
      found.set(key, event ?? null);
    },
    // A calendar that did not answer leaves the card without the button: the grid tells about it.
    () => {},
  );
}

// «Удалить из календаря» in the card of a cancelled meeting, in the grid and in the letter of the
// cancellation alike (decision 5.1 Б): only while the card's mailbox can remove it and its calendar
// holds the meeting, called off.
export function removeAction(ctx: PluginContext): (card: MeetingCardAt) => Rendered | null {
  return ({ notice, row }) => {
    const meeting = notice.events[0];
    if (!meeting || !(notice.cancelled || meeting.cancelled) || !removable(row.account_id)) return null;
    const key = JSON.stringify([row.account_id, meeting.uid, meeting.title.trim(), instant(meeting.start), instant(meeting.end)]);
    if (!asked.has(notice)) {
      asked.add(notice);
      look(ctx, key, row.account_id, meeting);
    }
    const event = found.get(key);
    return event ? { component: RemoveShell, props: { ctx, event } } : null;
  };
}
