import { roleLabel, type PluginContext } from "@depesha/plugin-api";
import { refresh } from "./state.svelte";
import { S } from "./strings";

// What `mcp-moved` carries.
export interface Moved {
  action: number | null;
  client: string;
  letters: number;
  to: "archive" | "inbox" | "trash" | "spam" | "snoozed" | "folder";
  folder: { account_id: string; name: string } | null;
  /** Unix seconds. */
  until: number | null;
  // Drafts deleted, not letters moved; `to` is then "trash".
  drafts: boolean;
}

// What `mcp-erased` carries.
export interface Erased {
  client: string;
  letters: number;
}

const WHERE = { archive: S.toArchive, inbox: S.toInbox, trash: S.toTrash, spam: S.toSpam } as const;

/** Numbers already asked for: a second press must not ask again. */
const asked = new Set<number>();

/** The name the sidebar shows for a folder; `name` is the server's. */
export function folderName(ctx: PluginContext, account_id: string, name: string): string {
  const known = ctx.mail.folders().find((f) => f.account_id === account_id && f.name === name);
  // `display_name` is the server's name decoded, «INBOX» for the inbox.
  if (known?.role) return roleLabel(known.role);
  return known?.display_name || name;
}

function destination(ctx: PluginContext, m: Moved): string {
  if (m.to === "folder") return m.folder ? folderName(ctx, m.folder.account_id, m.folder.name) : "";
  return m.to === "snoozed" ? "" : ctx.t(WHERE[m.to]);
}

export function movedText(ctx: PluginContext, m: Moved): string {
  const count = ctx.plural(m.letters, m.drafts ? S.drafts : S.letters);
  if (m.to === "snoozed") {
    const day = new Intl.DateTimeFormat(ctx.lang(), { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
    return ctx.t(S.snoozedUntil, { client: m.client, count, when: day.format(new Date((m.until ?? 0) * 1000)) });
  }
  return ctx.t(m.drafts ? S.deletedDrafts : S.movedTo, { client: m.client, count, to: destination(ctx, m) });
}

/** Takes back an agent's action, as the user asks. */
export async function undo(ctx: PluginContext, id: number): Promise<void> {
  if (asked.has(id)) return;
  asked.add(id);
  try {
    await ctx.backend("mcp_undo", { id });
    ctx.toast(ctx.t(S.undone));
  } catch (e) {
    asked.delete(id);
    ctx.fail(e);
  }
  // The next event or the next time the page opens reads it again.
  await refresh(ctx).catch(() => {});
}

/** Tells the user what an agent moved, with a way back, and what it erased. Main window only. */
export function follow(ctx: PluginContext) {
  if (!ctx.mail.main()) return;
  ctx.onBackend("mcp-moved", (payload) => {
    const m = payload as Moved;
    const { action } = m;
    ctx.toast(movedText(ctx, m), action === null ? undefined : { action: { label: ctx.t(S.undo), run: () => void undo(ctx, action) } });
  });
  // No «Отменить»: the letters are gone from the server.
  ctx.onBackend("mcp-erased", (payload) => {
    const e = payload as Erased;
    ctx.toast(ctx.t(S.erased, { client: e.client, count: ctx.plural(e.letters, S.letters) }));
  });
}
