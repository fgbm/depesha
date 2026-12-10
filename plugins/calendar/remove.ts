import type { PluginContext } from "@depesha/plugin-api";
import { calendarRemove, shownId, type Event } from "./events";
import { gone } from "./removable";

// The strings load with the first card of a cancelled meeting or with the page, not with the app.
export const REMOVE = {
  remove: { en: "Delete from calendar", ru: "Удалить из календаря" },
  done: { en: "The meeting was deleted from the calendar", ru: "Встреча удалена из календаря" },
  gone: { en: "Deleted from the calendar", ru: "Удалена из календаря" },
};

const after = new Set<() => void>();

// The grid asks its range again once the server has answered a removal.
export function onRemoved(run: () => void): () => void {
  after.add(run);
  return () => after.delete(run);
}

// As a deleted letter (screen 5 of 04-week-of-use.html): the meeting leaves the grid at once, and the
// server is asked only when the offer to undo runs out. A refusal brings the meeting back with the
// server's word.
export function removeMeeting(ctx: PluginContext, e: Event) {
  const id = shownId(e);
  if (gone.has(id)) return;
  gone.add(id);
  const refused = (err: unknown) => {
    gone.delete(id);
    ctx.fail(err);
  };
  const remove = () => calendarRemove(ctx, e).then(() => {}, refused).finally(() => after.forEach((run) => run()));
  ctx.mail.offerUndo(ctx.t(REMOVE.done), async () => void gone.delete(id), remove);
}
