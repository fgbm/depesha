import type { PluginContext } from "@depesha/plugin-api";
import { SHELL } from "./shell";

// The backend reads the same defaults (`src-tauri/src/calendar_remind.rs`).
export const LEAD = 10;
export const LEADS = [5, 10, 15, 30];

/** What the backend sends when a meeting is near and the main window is in front. */
interface Reminder {
  title: string;
  body: string;
}

// As long as the toast of a letter without an answer: the two reminders look and last the same.
const SHOWN_MS = 15_000;

export function followReminders(ctx: PluginContext) {
  ctx.onBackend("calendar-reminder", (payload) => {
    const r = payload as Reminder;
    ctx.toast(`${r.title} — ${r.body}`, { action: { label: ctx.t(SHELL.open), run: () => ctx.mail.showPage("calendar") }, ms: SHOWN_MS });
  });
}
