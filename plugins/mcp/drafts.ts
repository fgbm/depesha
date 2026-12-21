import type { NewDraft, PluginContext } from "@depesha/plugin-api";
import type { McpDraft as DraftAsk } from "./generated";
import { S } from "./strings";

const SUBJECT_SHOWN = 60;

export type { McpDraft as DraftAsk } from "./generated";

const cut = (subject: string) => (subject.length > SUBJECT_SHOWN ? `${subject.slice(0, SUBJECT_SHOWN)}…` : subject);

// The agent chose who gets it, and a letter can talk it into writing to a stranger: the toast names them.
function forWhom(ctx: PluginContext, a: DraftAsk, what: string): string {
  const [first, ...rest] = a.reply_to === null ? [...a.to, ...a.cc] : [];
  if (!first) return what;
  return ctx.t(S.forWhom, { what, to: rest.length ? ctx.t(S.andMore, { to: first.email, n: rest.length }) : first.email });
}

function wording(ctx: PluginContext, a: DraftAsk, subject: string): string {
  if (a.old_to_trash) {
    const what = ctx.t(S.revisedYours, { client: a.client });
    return ctx.t(S.oldInTrash, { what: forWhom(ctx, a, subject ? ctx.t(S.yoursSubject, { what, subject: cut(subject) }) : what) });
  }
  const said = a.replace ? S.revisedDraft : a.forward !== null ? S.preparedForward : a.reply_to === null ? S.preparedLetter : S.preparedAnswer;
  const what = forWhom(ctx, a, ctx.t(said, { client: a.client }));
  return subject ? ctx.t(S.draftSubject, { what, subject: cut(subject) }) : what;
}

async function write(ctx: PluginContext, a: DraftAsk): Promise<void> {
  const draft: NewDraft =
    a.forward !== null
      ? { account_id: a.account_id, text: a.text, forward: a.forward, to: a.to, cc: a.cc }
      : a.reply_to === null
        ? { account_id: a.account_id, text: a.text, to: a.to, cc: a.cc, subject: a.subject }
        : { account_id: a.account_id, text: a.text, reply_to: a.reply_to, all: a.reply_all };
  if (a.replace) draft.replace = a.replace;
  let saved;
  try {
    saved = await ctx.mail.saveDraft(draft);
  } catch {
    // The agent hears that it failed and the journal says so; the user is not troubled with a toast.
    await ctx.backend("mcp_drafted", { ask: a.ask, saved: false, copy: null });
    return;
  }
  const { copy } = saved;
  await ctx.backend("mcp_drafted", { ask: a.ask, saved: true, copy });
  const open = copy ? { label: ctx.t(S.open), run: () => void ctx.mail.editDraft(copy).catch((e: unknown) => ctx.fail(e)) } : undefined;
  ctx.toast(wording(ctx, a, saved.subject), open && { action: open });
}

/** Writes the drafts an agent asks for, with no window and no change of focus. Main window only. */
export function followDrafts(ctx: PluginContext) {
  if (!ctx.mail.main()) return;
  ctx.onBackend("mcp-draft", (payload) => {
    void write(ctx, payload as DraftAsk).catch((e: unknown) => ctx.fail(e));
  });
}
