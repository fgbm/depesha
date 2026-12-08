// The quick answer under the conversation: write without leaving it, unfold into a window
// when it grows. The state, the effects and the order are the component's of old;
// QuickReply.svelte brings the markup, so every `t("…")` of this answer stays in a component.
//
// A composable in the plain sense: it keeps no markup and no wording, only the state and
// the actions, and returns from `useQuickReply()`.

import { untrack } from "svelte";
import { api } from "../../lib/api";
import { app } from "../../lib/store.svelte";
import { formatFor, reply } from "../../lib/compose";
import { AUTOSAVE_MS, ComposeAutosave } from "../../lib/compose/autosave.svelte";
import { newKey, type ComposeWindow } from "../../lib/composes.svelte";
import { replySignature, withSignature } from "../../lib/signatures";
import { htmlLetterText, paragraphsHtml } from "../../lib/richtext";
import { sendWarnings } from "../../lib/sendChecks";
import { composeAction } from "../../lib/composeKeys";
import type { ComposeDraft } from "../../lib/types";

/** What the answer needs from its component: the wording. */
export interface QuickReplyHost {
  /** An answer left behind was kept as a draft; `open` brings it back in a window, null when the saved copy is not known. */
  keptAsDraft(open: (() => void) | null): void;
}

/** How the open answer is kept: by the autosave of a window that is not shown. */
interface Keeper {
  win: ComposeWindow;
  auto: ComposeAutosave;
}

function keeper(account_id: string, draft: ComposeDraft): Keeper {
  const win: ComposeWindow = { id: 0, mode: "min", account_id, draft, draft_id: null, unsaved: true, savedAt: null, local_id: newKey() };
  return { win, auto: new ComposeAutosave({ win, localOnly: true, setError: () => {}, clearError: () => {} }) };
}

export class QuickReplyState {
  /** The letter being read; the answer is built from it. */
  readonly msg = $derived(app.reader.opened);
  /** The letter's mailbox: the answer comes from its address, in its format. */
  readonly account = $derived(this.msg ? app.mailboxes.account(this.msg.row.account_id) : undefined);
  /** "All" is offered only when it reaches someone a plain reply does not. */
  readonly manyRecipients = $derived.by(() => {
    const msg = this.msg;
    const account = this.account;
    if (!msg || !account) return false;
    const me = { name: account.display_name, email: account.email };
    const one = reply(msg, me, false);
    const all = reply(msg, me, true);
    return all.to.length + all.cc.length > one.to.length + one.cc.length;
  });

  /** The answer being typed: built from the letter when the box opened. */
  quick = $state<{ account_id: string; email: string; draft: ComposeDraft; all: boolean; to: number } | null>(null);
  text = $state("");
  box = $state<HTMLTextAreaElement | null>(null);
  busy = $state(false);

  // Plain fields: a component being destroyed may read the old value of a state just changed.
  private kept: Keeper | null = null;
  private sending: Promise<void> | null = null;
  private gone = false;

  constructor(private host: QuickReplyHost) {
    // Another letter opened with an answer half-written: it is kept in the drafts.
    $effect(() => {
      void this.msg?.row.id;
      untrack(() => this.leaveIfMoved());
    });
    // So it is when the pane goes: a view without letters was opened.
    $effect(() => () => {
      this.gone = true;
      this.leaveIfMoved();
    });
    const typed = $derived(!!this.quick && !!this.text.trim());
    $effect(() => (typed ? app.compose.hold(() => this.save()) : undefined));
    $effect(() => {
      void this.quick;
      void this.text;
      const timer = setTimeout(() => this.saveCopy(), AUTOSAVE_MS);
      return () => clearTimeout(timer);
    });
  }

  /**
   * The answer belongs to a letter no longer open: it is saved as a draft, no window opens
   * over the next letter. Not while it is being sent, or it would be sent and kept as a
   * draft too; `send` looks again.
   */
  private leaveIfMoved() {
    const { kept, quick } = this;
    if (!kept || !quick || this.sending || (!this.gone && quick.to === this.msg?.row.id)) return;
    const answer = this.typed();
    this.clear();
    if (answer) void this.keep(answer);
    else void this.throwAway(kept);
  }

  /** The keeper with what is typed put into its draft; null when nothing is typed. */
  private typed(): Keeper | null {
    if (!this.kept || !this.quick || !this.text.trim()) return null;
    this.kept.win.draft = this.draft(this.quick);
    return this.kept;
  }

  /** Writes the copy on this computer, or drops it when the text is emptied. */
  private saveCopy() {
    const answer = this.typed();
    if (answer) void answer.auto.save(false);
    else if (this.kept) void this.drop(this.kept, "discard");
  }

  /** A quit or a closing window: the answer goes to the drafts, unless it is being sent and leaves. */
  private async save(): Promise<boolean> {
    if (this.sending) {
      // The quit may not wait for the send to end.
      this.saveCopy();
      await this.sending;
    }
    return (await this.typed()?.auto.save(true)) ?? true;
  }

  /** Saves an answer left behind; when the server refuses, it waits folded in a window that says why. */
  private async keep({ win, auto }: Keeper) {
    const { account_id, draft } = win;
    const saving = auto.save(true);
    const release = app.compose.hold(() => saving);
    if (await saving) {
      // The answer is closed: «Clear» in Drafts may take its draft. A lost call spares it, the safe side.
      void api.draftOpen(win.local_id, null).catch(() => {});
      const { draft_id, draft_message_id } = win;
      // Without the saved copy's id a window would save a second draft beside it.
      this.host.keptAsDraft(draft_id === null ? null : () => app.compose.open({ account_id, draft, draft_id, draft_message_id }));
    } else this.unfold(win, "min");
    release();
  }

  /** The answer goes on in a window, unsaved, with its copy on this computer. */
  private unfold({ account_id, draft, draft_id, draft_message_id, local_id }: ComposeWindow, mode: "open" | "min") {
    app.compose.open({ account_id, draft, draft_id, draft_message_id, local_id, unsaved: true }, mode);
  }

  /** The copy goes, after a save of it that is under way. */
  private async drop({ auto }: Keeper, reason: "sent" | "discard") {
    auto.cancel();
    await auto.settled();
    await auto.forgetLocal(reason);
  }

  private clear() {
    this.quick = null;
    this.text = "";
    this.kept = null;
  }

  openQuick(all: boolean) {
    const msg = this.msg;
    const account = this.account;
    if (!msg || !account) return;
    const me = { name: account.display_name, email: account.email };
    // No format switch here: the answer goes in the mailbox's format.
    const draft = withSignature(reply(msg, me, all, formatFor(account, app.settingsCtl.settings)), replySignature(account));
    this.quick = { account_id: account.id, email: account.email, draft, all, to: msg.row.id };
    this.kept = keeper(account.id, draft);
    queueMicrotask(() => this.box?.focus());
  }

  /** "All" in the open box: the recipients change, what was typed stays. */
  setAll(all: boolean) {
    const msg = this.msg;
    const account = this.account;
    if (!msg || !account || !this.quick) return;
    const me = { name: account.display_name, email: account.email };
    this.quick = { ...this.quick, all, draft: withSignature(reply(msg, me, all, this.quick.draft.format), replySignature(account)) };
    this.box?.focus();
  }

  private draft(q: NonNullable<typeof this.quick>): ComposeDraft {
    if (q.draft.format !== "html") return { ...q.draft, text: this.text.trimEnd() + q.draft.text };
    // In an HTML mailbox: paragraphs by empty lines, addresses as links, above the empty line
    // the reply keeps over its signature — not instead of it, or the caret has nowhere to go (#61).
    const html = paragraphsHtml(this.text) + (q.draft.html ?? "");
    return { ...q.draft, html, text: htmlLetterText(html) };
  }

  /** Moves what was typed into a composition window; nothing typed is lost. */
  toWindow(mode: "open" | "min" = "open") {
    if (!this.sending) this.intoWindow(mode);
  }

  private intoWindow(mode: "open" | "min") {
    const { kept, quick } = this;
    if (!kept || !quick) return;
    kept.win.draft = this.draft(quick);
    this.unfold(kept.win, mode);
    this.clear();
  }

  async discard() {
    const { kept } = this;
    if (!kept || this.sending) return;
    this.clear();
    await this.throwAway(kept);
  }

  private async throwAway(kept: Keeper) {
    await this.drop(kept, "discard");
    // A quit called off since left a draft.
    const { account_id, draft_id, draft_message_id } = kept.win;
    if (draft_id !== null) api.draftDiscard(account_id, draft_id, draft_message_id ?? null).catch((e) => app.ui.fail(e));
  }

  async send() {
    const { kept, quick } = this;
    if (!kept || !quick || !this.text.trim() || this.sending) return;
    // The pane may go before the letter does.
    const release = app.compose.hold(() => this.save());
    this.busy = true;
    this.sending = this.sendOnce(quick, kept).finally(() => {
      this.sending = null;
      this.busy = false;
      // Not sent and another letter opened meanwhile: the answer is kept.
      this.leaveIfMoved();
      release();
    });
    await this.sending;
  }

  private async sendOnce(q: NonNullable<typeof this.quick>, kept: Keeper) {
    const draft = this.draft(q);
    try {
      const found = await sendWarnings(draft, q.email);
      // Warnings are read and answered in the full window.
      if (found.length) return this.intoWindow("open");
      // The draft saved by a quit called off goes once the letter is sent: its number must be known.
      await kept.auto.settled();
      await app.compose.send(q.account_id, draft, kept.win.draft_id, kept.win.draft_message_id ?? null, null, null);
      this.clear();
      await this.drop(kept, "sent");
    } catch (e) {
      app.ui.fail(e);
    }
  }

  onKey(e: KeyboardEvent) {
    // The keys of the composition window: Ctrl+Enter sends, Esc folds, unless changed.
    const action = composeAction(e);
    if (action === "send") {
      e.preventDefault();
      this.send();
    } else if (action === "fold") {
      e.preventDefault();
      e.stopPropagation();
      if (this.text.trim()) this.toWindow("min");
      else void this.discard();
    }
  }
}

/** The quick answer under the conversation: the state and the actions, no markup. */
export function useQuickReply(host: QuickReplyHost): QuickReplyState {
  return new QuickReplyState(host);
}
