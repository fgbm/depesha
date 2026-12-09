import CalendarDays from "@lucide/svelte/icons/calendar-days";
import type { Plugin } from "@depesha/plugin-api";
import CalendarPage from "./CalendarPage.svelte";
import OverlapShell from "./OverlapShell.svelte";
import { followReminders } from "./remind";
import RemindShell from "./RemindShell.svelte";
import { SHELL } from "./shell";

// On from the start: nothing else in the app shows an Exchange user the meetings they are due at,
// and a missed meeting is harm, not taste. Without an Exchange mailbox the page has no entry.
export default {
  manifest: { id: "calendar", name: SHELL.name, description: SHELL.about },
  activate(ctx) {
    const exchange = () => ctx.mail.accounts().some((a) => a.exchange);
    ctx.ui.page({
      id: "calendar",
      title: () => ctx.t(SHELL.name),
      icon: CalendarDays,
      component: CalendarPage,
      props: { ctx },
      shown: exchange,
    });
    // The note of a card's meeting (decision 5.1 А). A whole day clashes with no hour of it, and a meeting
    // that is over needs no warning.
    const coming = (end: number) => end > Date.now() / 1000;
    ctx.ui.meetingNote((at) => (exchange() && !at.meeting.all_day && at.end > at.start && coming(at.end) ? { component: OverlapShell, props: { ctx, at } } : null));
    // The backend reminds of a meeting (decision 6.1 А); the toast is for the main window in front.
    ctx.ui.settingsSection({ title: () => ctx.t(SHELL.reminders), component: RemindShell, props: { ctx } });
    followReminders(ctx);
  },
} satisfies Plugin;
