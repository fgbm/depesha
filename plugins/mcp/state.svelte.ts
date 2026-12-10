import type { PluginContext, Text } from "@depesha/plugin-api";
import type { Entry } from "./journal";
import { S } from "./strings";

export type Right = "read" | "order" | "drafts" | "others_drafts" | "send" | "delete_forever" | "settings" | "mailboxes";

// The order of the form; the backend lists a client's rights in the same order.
// A `danger` group stands after the «Опасное» line; a group is on only with the one it `needs`.
// `inList` names a group inside a list where a lowered first letter would spoil a proper noun.
export const RIGHTS: { id: Right; name: Text; note: Text; danger?: boolean; needs?: Right; inList?: Text }[] = [
  { id: "read", name: S.rightRead, note: S.rightReadNote },
  { id: "order", name: S.rightOrder, note: S.rightOrderNote },
  { id: "drafts", name: S.rightDrafts, note: S.rightDraftsNote },
  { id: "others_drafts", name: S.rightOthersDrafts, note: S.rightOthersDraftsNote, danger: true, needs: "drafts" },
  { id: "send", name: S.rightSend, note: S.rightSendNote, danger: true, needs: "drafts" },
  { id: "delete_forever", name: S.rightForever, note: S.rightForeverNote, danger: true },
  { id: "settings", name: S.rightSettings, note: S.rightSettingsNote, danger: true, inList: S.rightSettingsInList },
  { id: "mailboxes", name: S.rightMailboxes, note: S.rightMailboxesNote, danger: true },
];

// Only the first letter goes down: a group name may hold a proper noun.
export function rightNames(ctx: PluginContext, rights: readonly Right[]): { id: Right; name: string; danger: boolean }[] {
  return RIGHTS.filter((g) => rights.includes(g.id)).map((g, i) => {
    const name = ctx.t(g.name);
    const listed = g.inList ? ctx.t(g.inList) : name.charAt(0).toLocaleLowerCase(ctx.lang()) + name.slice(1);
    return { id: g.id, name: i === 0 ? name : listed, danger: g.danger === true };
  });
}

export interface Client {
  id: string;
  name: string;
  rights: Right[];
  accounts: string[];
  created_at: number;
  seen_at: number | null;
}

interface Asked {
  id: number;
  client: string;
  // Unix seconds; the backend drops the question at `until`.
  at: number;
  until: number;
}

// A part of a sign-in: a server as `host:port tls` or the URL of Exchange; a password has "" on both sides.
export interface SignInChange {
  what: "imap" | "smtp" | "exchange" | "username" | "password";
  before: string;
  after: string;
}

// An action the agent asks the user about first. `subjects` holds the first five drafts and `letters`
// the first three letters, "" for no subject; `folder` is the name as the server knows it; `outbox`
// counts the letters of the mailbox to remove that wait in the Outbox and go with it.
export type Question = Asked &
  (
    | { kind: "delete_drafts"; count: number; subjects: string[] }
    | { kind: "delete_forever"; count: number; account_id: string; folder: string; letters: { subject: string; from: string }[] }
    | { kind: "send_draft"; account_id: string; copy: { id: number; message_id: string } }
    | { kind: "remove_mailbox"; account_id: string; email: string; outbox: number }
    | { kind: "change_sign_in"; account_id: string; email: string; changes: SignInChange[] }
  );

// Seconds. An allowed letter waits at least a minute in the Outbox, where the user can still cancel it, and at most a day.
export const LEAST_DELAY = 60;
export const MOST_DELAY = 86400;

export function delayWithin(secs: unknown): number {
  return typeof secs === "number" && Number.isFinite(secs) ? Math.min(MOST_DELAY, Math.max(LEAST_DELAY, Math.round(secs))) : LEAST_DELAY;
}

export const sendDelay = (ctx: Pick<PluginContext, "settings">): number => delayWithin(ctx.settings.get<unknown>("sendDelay", LEAST_DELAY));

export interface McpView {
  status: "off" | "running" | "busy" | "failed";
  error: string | null;
  port: number;
  url: string;
  clients: Client[];
  journal: Entry[];
  // Oldest first.
  questions: Question[];
}

/** The server as the backend last reported it; null until the first answer. */
export const mcp = $state<{ view: McpView | null }>({ view: null });

export async function refresh(ctx: PluginContext) {
  mcp.view = await ctx.backend<McpView>("mcp_state");
}

/** Follows `mcp-changed`; a burst of events costs one read. Returns what stops it. */
export function watch(ctx: PluginContext): () => void {
  // `listen` hears the events sent to other windows too.
  if (!ctx.mail.main()) return () => {};
  let timer: ReturnType<typeof setTimeout> | null = null;
  ctx.onBackend("mcp-changed", () => {
    if (timer) return;
    timer = setTimeout(() => {
      timer = null;
      // The next event or the next time the page opens reads it again.
      refresh(ctx).catch(() => {});
    }, 300);
  });
  return () => {
    if (timer) clearTimeout(timer);
    timer = null;
  };
}
