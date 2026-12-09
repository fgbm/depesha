import type { PluginContext, Text } from "@depesha/plugin-api";
import { S } from "./strings";

export interface Entry {
  id: number;
  at: number;
  client: string;
  tool: string;
  mailbox: string | null;
  letters: number;
  // `allowed`: the user said yes to its question and it did its work; `no_right`: the client lacks the tool's right.
  outcome: "done" | "refused" | "failed" | "undone" | "declined" | "unanswered" | "allowed" | "no_right";
  undo: number | null;
  // A sent letter's first recipient and how many others; null for anything else.
  to: { first: string; more: number } | null;
}

type Say = Pick<PluginContext, "t" | "plural">;

const did = (o: Entry["outcome"]) => o === "done" || o === "allowed";
const wanted = (o: Entry["outcome"]) => o === "declined" || o === "unanswered";

function sent(entry: Entry, ctx: Say): string {
  if (!did(entry.outcome)) return ctx.t(wanted(entry.outcome) ? S.didSendWanted : S.didSendTried);
  if (!entry.to) return ctx.t(S.didSend);
  const { first, more } = entry.to;
  return ctx.t(S.didSendTo, { to: more > 0 ? ctx.t(S.andMore, { to: first, n: more }) : first });
}

function erased(entry: Entry, ctx: Say): string {
  if (entry.letters > 0 && did(entry.outcome)) return ctx.plural(entry.letters, S.didErase);
  if (entry.letters > 0 && wanted(entry.outcome)) return ctx.t(S.didEraseWanted, { count: ctx.plural(entry.letters, S.letters) });
  return ctx.t(S.didEraseNone);
}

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
      return entry.letters > 0 && (did(entry.outcome) || entry.outcome === "undone") ? ctx.plural(entry.letters, S.didDeleteDrafts) : ctx.t(S.didDeleteDraftsNone);
    case "delete_forever":
      return erased(entry, ctx);
    case "send_draft":
      return sent(entry, ctx);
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
  allowed: S.allowedResult,
  no_right: S.noRightResult,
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
