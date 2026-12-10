import type { PluginContext } from "@depesha/plugin-api";
import { calendarRemove, shownId, type Event } from "./events";
import { forget, gone } from "./removable";

// The strings load with the first card of a cancelled meeting or with the page, not with the app.
export const REMOVE = {
  remove: { en: "Delete from calendar", ru: "Удалить из календаря" },
  done: { en: "Meeting deleted from calendar", ru: "Встреча удалена из календаря" },
  gone: { en: "Deleted from calendar", ru: "Удалена из календаря" },
};

// As a deleted letter (screen 5 of 04-week-of-use.html): the meeting leaves the grid at once, and the
// server is asked only when the offer to undo runs out or its window closes. A refusal brings the
// meeting back with the server's word. The backend tells every window's grid of a removal.
export function removeMeeting(ctx: PluginContext, e: Event) {
  const id = shownId(e);
  if (gone.has(id)) return;
  gone.add(id);
  const refused = (err: unknown) => {
    gone.delete(id);
    forget(e, true);
    ctx.fail(err);
  };
  const remove = () => calendarRemove(ctx, e).then(() => forget(e), refused);
  ctx.mail.offerUndo(ctx.t(REMOVE.done), async () => void gone.delete(id), remove);
}
