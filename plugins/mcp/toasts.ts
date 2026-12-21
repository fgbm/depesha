import { roleLabel, type PluginContext } from "@depesha/plugin-api";
import type { McpErased as Erased, McpMoved as Moved, McpSet as Changed } from "./generated";
import { setText, type SetWords } from "./journal";
import { refresh } from "./state.svelte";
import { S } from "./strings";

export type { McpErased as Erased, McpMoved as Moved, McpSet as Changed } from "./generated";

const TOLD: SetWords = {
  one: S.setOne,
  many: S.setMany,
  added: S.sigAdded,
  changed: S.sigChanged,
  deleted: S.sigDeleted,
  rule: S.ruleSet,
  keys: S.keysSet,
  mailbox: S.mailboxSet,
  mailbox_added: S.mailboxAdded,
  mailbox_sign_in: S.signInSet,
  mailbox_removed: S.mailboxRemoved,
};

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
  if (m.to === "folder") return m.folder ? folderName(ctx, m.folder.account_id ?? "", m.folder.name) : "";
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

const undoable = (ctx: PluginContext, action: number | null) => (action === null ? undefined : { action: { label: ctx.t(S.undo), run: () => void undo(ctx, action) } });

/** Tells the user what an agent moved, erased or changed apart from the mail, with a way back where there is one. Main window only. */
export function follow(ctx: PluginContext) {
  if (!ctx.mail.main()) return;
  ctx.onBackend("mcp-moved", (payload) => {
    const m = payload as Moved;
    ctx.toast(movedText(ctx, m), undoable(ctx, m.action));
  });
  ctx.onBackend("mcp-set", (payload) => {
    const c = payload as Changed;
    ctx.toast(setText(c, ctx, TOLD, { client: c.client }), undoable(ctx, c.action));
  });
  // No «Отменить»: the letters are gone from the server.
  ctx.onBackend("mcp-erased", (payload) => {
    const e = payload as Erased;
    ctx.toast(ctx.t(S.erased, { client: e.client, count: ctx.plural(e.letters, S.letters) }));
  });
}
