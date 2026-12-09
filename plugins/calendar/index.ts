import CalendarDays from "@lucide/svelte/icons/calendar-days";
import type { Plugin } from "@depesha/plugin-api";
import CalendarPage from "./CalendarPage.svelte";
import { SHELL } from "./shell";

// On from the start: its reminders and the overlap line are to keep the user from a missed or
// double-booked meeting, which is harm, not taste.
export default {
  manifest: { id: "calendar", name: SHELL.name, description: SHELL.about },
  activate(ctx) {
    ctx.ui.page({ id: "calendar", title: () => ctx.t(SHELL.name), icon: CalendarDays, component: CalendarPage, props: { ctx } });
  },
} satisfies Plugin;
