import type { PluginContext } from "@depesha/plugin-api";
import type { CalendarOf } from "./events";

// The calendars hidden, by mailbox: the backend leaves them out of the grid, the reminders and the
// note of an overlap. Settings → «Mailbox calendars» and the page's menu «Calendars» change it alike.
type Hidden = Record<string, string[]>;

type Of = Pick<CalendarOf, "account_id" | "href">;

export const hiddenOf = (ctx: PluginContext) => ctx.settings.get<Hidden>("hidden", {});

export const isHidden = (ctx: PluginContext, c: Of) => (hiddenOf(ctx)[c.account_id] ?? []).includes(c.href);

export function showCalendar(ctx: PluginContext, c: Of, on: boolean) {
  const all = hiddenOf(ctx);
  const rest = (all[c.account_id] ?? []).filter((h) => h !== c.href);
  ctx.settings.set("hidden", { ...all, [c.account_id]: on ? rest : [...rest, c.href] });
}

export const toggleCalendar = (ctx: PluginContext, c: Of) => showCalendar(ctx, c, isHidden(ctx, c));

// Of the mailboxes' `calendars` now: a calendar gone since it was hidden does not count.
export const hiddenCount = (ctx: PluginContext, calendars: CalendarOf[]) => calendars.filter((c) => isHidden(ctx, c)).length;
