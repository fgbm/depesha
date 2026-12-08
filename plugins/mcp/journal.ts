import type { PluginContext } from "@depesha/plugin-api";
import { S } from "./strings";

export interface Entry {
  at: number;
  client: string;
  tool: string;
  mailbox: string | null;
  letters: number;
  outcome: "done" | "refused" | "failed";
}

type Say = Pick<PluginContext, "t" | "plural">;

/** What an agent did, in words; a tool this list does not know stays as its own name. */
export function what(entry: Entry, ctx: Say): string {
  switch (entry.tool) {
    case "list_mailboxes":
      return ctx.t(S.didMailboxes);
    case "search_letters":
      return entry.letters === 0 ? ctx.t(S.didSearchNone) : ctx.plural(entry.letters, S.didSearch);
    case "read_letter":
      return ctx.t(S.didRead);
    case "read_thread":
      return ctx.plural(entry.letters, S.didThread);
    case "read_attachment":
      return ctx.t(S.didAttachment);
    default:
      return entry.tool;
  }
}

export function result(outcome: Entry["outcome"], ctx: Say): string {
  return ctx.t(outcome === "done" ? S.done : outcome === "refused" ? S.refused : S.failedResult);
}

/** «5 мин назад» for the list of agents; `at` and `now` are unix seconds. */
export function ago(at: number, now: number, ctx: Say): string {
  const minutes = Math.max(0, Math.floor((now - at) / 60));
  if (minutes < 1) return ctx.t(S.justNow);
  if (minutes < 60) return ctx.t(S.agoMinutes, { n: minutes });
  if (minutes < 1440) return ctx.t(S.agoHours, { n: Math.floor(minutes / 60) });
  return ctx.t(S.agoDays, { n: Math.floor(minutes / 1440) });
}

interface Named {
  id: string;
  email: string;
  display_name: string;
  label?: string;
}

/** The name the user knows a mailbox by. */
export function mailboxName(a: Named): string {
  return a.label || a.display_name || a.email;
}
