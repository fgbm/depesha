import CalendarDays from "@lucide/svelte/icons/calendar-days";
import type { Plugin } from "@depesha/plugin-api";
import CalendarPage from "./CalendarPage.svelte";
import { SHELL } from "./shell";

// On from the start: nothing else in the app shows an Exchange user the meetings they are due at,
// and a missed meeting is harm, not taste. Without an Exchange mailbox the page has no entry.
export default {
  manifest: { id: "calendar", name: SHELL.name, description: SHELL.about },
  activate(ctx) {
    ctx.ui.page({
      id: "calendar",
      title: () => ctx.t(SHELL.name),
      icon: CalendarDays,
      component: CalendarPage,
      props: { ctx },
      shown: () => ctx.mail.accounts().some((a) => a.exchange),
    });
  },
} satisfies Plugin;
