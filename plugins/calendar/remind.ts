import type { PluginContext } from "@depesha/plugin-api";
import { SHELL } from "./shell";

// The backend reads the same defaults (`src-tauri/src/calendar_remind.rs`).
export const LEAD = 10;
export const LEADS = [5, 10, 15, 30];

// What the backend sends when a meeting is near and the main window is in front.
interface Reminder {
  title: string;
  body: string;
  // The way into the meeting's call, a web link.
  link: string | null;
}

// As long as the toast of a letter without an answer: the two reminders look and last the same.
const SHOWN_MS = 15_000;

export function followReminders(ctx: PluginContext) {
  ctx.onBackend("calendar-reminder", (payload) => {
    const { title, body, link } = payload as Reminder;
    // One action, as the card has: a meeting with a call is joined, any other opens the calendar.
    const action = link ? { label: ctx.t(SHELL.join), run: () => ctx.openLink(link) } : { label: ctx.t(SHELL.open), run: () => ctx.mail.showPage("calendar") };
    ctx.toast(`${title} — ${body}`, { action, ms: SHOWN_MS });
  });
  // «Join» of a system notification: the backend has brought the window up, the link is asked about here.
  ctx.onBackend("calendar-join", (payload) => ctx.openLink((payload as { link: string }).link));
}
