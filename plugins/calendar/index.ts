import CalendarDays from "@lucide/svelte/icons/calendar-days";
import type { Plugin } from "@depesha/plugin-api";
import CalendarPage from "./CalendarPage.svelte";
import CalendarsShell from "./CalendarsShell.svelte";
import OverlapShell from "./OverlapShell.svelte";
import { workHoursKey } from "./hours";
import { calendarsKey } from "./page";
import { removeAction } from "./removable";
import { followReminders } from "./remind";
import RemindShell from "./RemindShell.svelte";
import { SHELL } from "./shell";
import { connected, followStatus, possible } from "./status.svelte";

// On from the start: nothing else in the app shows the meetings one is due at, of Exchange and of a
// connected Yandex, and a missed meeting is harm, not taste. The page has an entry while a mailbox
// can have a calendar, connected or not: the page offers to connect it. With no such mailbox it has none.
export default {
  manifest: { id: "calendar", name: SHELL.name, description: SHELL.about },
  activate(ctx) {
    ctx.ui.page({
      id: "calendar",
      title: () => ctx.t(SHELL.name),
      icon: CalendarDays,
      component: CalendarPage,
      props: { ctx },
      shown: possible,
    });
    // The note of a card's meeting (decision 5.1 А). A whole day clashes with no hour of it, and a meeting
    // that is over needs no warning.
    const coming = (end: number) => end > Date.now() / 1000;
    ctx.ui.meetingNote((at) => (connected() && !at.meeting.all_day && at.end > at.start && coming(at.end) ? { component: OverlapShell, props: { ctx, at } } : null));
    ctx.ui.meetingAction(removeAction(ctx));
    // The group of the mailboxes stands first: ctx.ui.openSettings(), which the quiet line's «Connect» calls, lights the plugin's first group.
    ctx.ui.settingsSection({ title: () => ctx.t(SHELL.calendars), component: CalendarsShell, props: { ctx } });
    // The backend reminds of a meeting (decision 6.1 А); the toast is for the main window in front.
    ctx.ui.settingsSection({ title: () => ctx.t(SHELL.reminders), component: RemindShell, props: { ctx } });
    ctx.ui.keybinding(workHoursKey(ctx));
    ctx.ui.keybinding(calendarsKey(ctx));
    followReminders(ctx);
    return followStatus(ctx);
  },
} satisfies Plugin;
