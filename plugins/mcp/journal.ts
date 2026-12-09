import type { PluginContext, Text } from "@depesha/plugin-api";
import { S } from "./strings";

export interface Entry {
  id: number;
  at: number;
  client: string;
  tool: string;
  mailbox: string | null;
  letters: number;
  outcome: "done" | "refused" | "failed" | "undone" | "declined" | "unanswered";
  undo: number | null;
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
    case "mark_letters":
      return entry.letters === 0 ? ctx.t(S.didMarkNone) : ctx.plural(entry.letters, S.didMark);
    case "move_letters":
      return entry.letters === 0 ? ctx.t(S.didMoveNone) : ctx.plural(entry.letters, S.didMove);
    case "snooze_letters":
      return entry.letters === 0 ? ctx.t(S.didSnoozeNone) : ctx.plural(entry.letters, S.didSnooze);
    case "write_draft":
      return ctx.t(entry.letters === 0 ? S.didDraftNone : S.didDraft);
    // A declined or unanswered call may still count what it asked for.
    case "delete_drafts":
      return entry.letters > 0 && (entry.outcome === "done" || entry.outcome === "undone") ? ctx.plural(entry.letters, S.didDeleteDrafts) : ctx.t(S.didDeleteDraftsNone);
    case "delete_forever":
      return entry.letters > 0 && entry.outcome === "done" ? ctx.plural(entry.letters, S.didErase) : ctx.t(S.didEraseNone);
    case "send_draft":
      return ctx.t(entry.outcome === "done" ? S.didSend : S.didSendNone);
    case "undo":
      return ctx.t(S.didUndo);
    default:
      return entry.tool;
  }
}

const RESULT: Record<Entry["outcome"], Text> = {
  done: S.done,
  refused: S.refused,
  failed: S.failedResult,
  undone: S.undoneResult,
  declined: S.declinedResult,
  unanswered: S.unansweredResult,
};

export function result(outcome: Entry["outcome"], ctx: Say): string {
  return ctx.t(RESULT[outcome]);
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
