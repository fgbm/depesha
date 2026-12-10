<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import type { PluginContext, Text } from "@depesha/plugin-api";
  import SendLetter from "./SendLetter.svelte";
  import { mailboxName } from "./journal";
  import { mcp, sendDelay, type Question, type SignInChange } from "./state.svelte";
  import { S } from "./strings";
  import { folderName } from "./toasts";

  let { ctx }: { ctx: PluginContext } = $props();

  // A click or key aimed at what stood here a moment ago (a question that went, the app while typing)
  // does not answer a question the user has not seen yet.
  const HOLD_MS = 400;

  // Answered here: the dialog goes at once, before `mcp-changed` brings the state without them.
  let answered = $state<number[]>([]);
  let busy = $state(false);
  let held = $state(false);
  let hold: ReturnType<typeof setTimeout> | undefined;
  let decline: HTMLButtonElement | undefined = $state();
  let allow: HTMLButtonElement | undefined = $state();
  let shown: number | null = null;
  let before: HTMLElement | null = null;
  // The send question whose letter has come: the user allows only what they have seen.
  let loaded = $state<number | null>(null);
  let letter: HTMLElement | undefined = $state();

  const q = $derived(mcp.view?.questions.find((x) => !answered.includes(x.id)) ?? null);
  const blocked = $derived(q?.kind === "send_draft" && loaded !== q.id);
  const subject = (s: string) => s || ctx.t(S.noSubject);

  // The main button where it names the action; elsewhere «Разрешить».
  const YES: Partial<Record<Question["kind"], Text>> = { remove_mailbox: S.removeMailbox, change_sign_in: S.changeSignIn };
  const SIGN_IN_PART = { imap: S.signInImap, smtp: S.signInSmtp, exchange: S.signInExchange, username: S.signInLogin };

  function title(ask: Question): string {
    if (ask.kind === "send_draft") return ctx.t(S.askSend, { client: ask.client });
    if (ask.kind === "delete_forever") return ctx.t(S.askForever, { client: ask.client, count: ctx.plural(ask.count, S.letters) });
    if (ask.kind === "remove_mailbox") return ctx.t(S.askRemove, { client: ask.client, email: ask.email });
    if (ask.kind === "change_sign_in") return ctx.t(S.askSignIn, { client: ask.client, email: ask.email });
    if (ask.count === 1) return ctx.t(S.askDraft, { client: ask.client, subject: subject(ask.subjects[0] ?? "") });
    return ctx.t(S.askDrafts, { client: ask.client, count: ask.count });
  }

  function mailbox(id: string): string[] {
    const a = ctx.mail.accounts().find((x) => x.id === id);
    if (!a) return [ctx.t(S.noMailbox)];
    const name = mailboxName(a);
    return name === a.email ? [name] : [name, a.email];
  }

  // A letter that comes after its question went must not open «Разрешить» on the next one.
  function ready(id: number) {
    if (id === q?.id) loaded = id;
  }

  function note(ask: Question): string {
    if (ask.kind === "send_draft") return ctx.t(S.askSendWaits, { client: ask.client, secs: sendDelay(ctx) });
    if (ask.kind === "delete_drafts") return ctx.t(S.askWaits, { client: ask.client });
    if (ask.kind === "remove_mailbox") return ctx.t(S.askRemoveNote, { client: ask.client });
    if (ask.kind === "change_sign_in") return ctx.t(signInNote(ask.changes), { client: ask.client });
    return ctx.t(ask.count === 1 ? S.askForeverWaitsOne : S.askForeverWaits, { client: ask.client });
  }

  // Which way mail goes through the new server; Exchange carries it both ways.
  function signInNote(changes: SignInChange[]): Text {
    const comes = changes.some((c) => c.what === "imap" || c.what === "exchange");
    const goes = changes.some((c) => c.what === "smtp" || c.what === "exchange");
    if (comes && !goes) return S.askSignInNoteIn;
    if (goes && !comes) return S.askSignInNoteOut;
    return S.askSignInNote;
  }

  // The parts of the dialog a screen reader reads after the title, in their order.
  function described(ask: Question): string {
    if (ask.kind === "delete_forever") return "mcp-ask-where mcp-ask-letters mcp-ask-note";
    if (ask.kind === "send_draft") return "mcp-ask-letter mcp-ask-note";
    if (ask.kind === "remove_mailbox" && ask.outbox > 0) return "mcp-ask-outbox mcp-ask-note";
    if (ask.kind === "change_sign_in") return "mcp-ask-changes mcp-ask-note";
    return "mcp-ask-note";
  }

  // The next question takes the focus as the first one did; the last one gives it back.
  $effect(() => {
    const id = q?.id ?? null;
    if (id === shown) return;
    if (shown === null) before = document.activeElement as HTMLElement | null;
    shown = id;
    clearTimeout(hold);
    held = id !== null;
    if (id !== null) {
      hold = setTimeout(() => (held = false), HOLD_MS);
      void tick().then(() => decline?.focus());
      return;
    }
    if (before?.isConnected) before.focus();
    before = null;
  });

  onDestroy(() => clearTimeout(hold));

  async function answer(yes: boolean) {
    const ask = q;
    if (!ask || busy || held || (yes && blocked)) return;
    busy = true;
    try {
      // False: the question timed out or was withdrawn before the answer came.
      const took = await ctx.backend<boolean>("mcp_answer", { id: ask.id, allow: yes });
      answered = [...answered, ask.id];
      if (!took) ctx.toast(ctx.t(S.askGone));
    } catch (e) {
      ctx.fail(e);
    } finally {
      busy = false;
    }
  }

  // Pixels; about a line of the letter.
  const LINE = 40;

  function scroll(key: string): boolean {
    if (!letter) return false;
    const step: Record<string, number> = { ArrowUp: -LINE, ArrowDown: LINE, PageUp: -letter.clientHeight, PageDown: letter.clientHeight };
    if (!(key in step)) return false;
    letter.scrollTop += step[key];
    return true;
  }

  // Capture on the window: no key reaches the app underneath while the agent waits. The window's
  // later capture listeners (a core dialog under the question) must not hear it either.
  function onKey(e: KeyboardEvent) {
    if (!q) return;
    e.stopImmediatePropagation();
    if (e.key === "Escape" || e.key === "Enter") {
      e.preventDefault();
      void answer(e.key === "Enter" && document.activeElement === allow);
    } else if (e.key === "Tab") {
      e.preventDefault();
      (document.activeElement === decline ? allow : decline)?.focus();
    } else if (scroll(e.key)) {
      e.preventDefault();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

<!-- Each name and address in its own <bdi>: a U+202E in one must not reorder the rest of the row. -->
{#snippet parts(list: string[])}{#each list as p, i (i)}{i ? " · " : ""}<bdi>{p}</bdi>{/each}{/snippet}

{#snippet more(listed: number, count: number)}
  {#if count > listed}<li class="muted">{ctx.t(S.askMore, { n: count - listed })}</li>{/if}
{/snippet}

{#if q}
  <div class="modal-backdrop ask-backdrop" role="presentation" onpointerdown={(e) => e.target === e.currentTarget && answer(false)}>
    <div
      class="modal ask"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="mcp-ask-title"
      aria-describedby={described(q)}
    >
      <h3 id="mcp-ask-title" class="selectable">{title(q)}</h3>
      {#if q.kind === "delete_forever"}
        <dl id="mcp-ask-where" class="kv selectable">
          <dt>{ctx.t(S.askMailbox)}</dt>
          <dd>{@render parts(mailbox(q.account_id))}</dd>
          <dt>{ctx.t(S.askFolder)}</dt>
          <dd><bdi>{folderName(ctx, q.account_id, q.folder)}</bdi></dd>
        </dl>
        <ul id="mcp-ask-letters" class="items selectable">
          {#each q.letters as l, i (i)}<li><b><bdi>{subject(l.subject)}</bdi></b>{l.from ? " · " : ""}{#if l.from}<bdi>{l.from}</bdi>{/if}</li>{/each}
          {@render more(q.letters.length, q.count)}
        </ul>
      {:else if q.kind === "send_draft"}
        {#key q.id}<SendLetter {ctx} ask={q} from={mailbox(q.account_id)} onready={ready} bind:box={letter} />{/key}
      {:else if q.kind === "change_sign_in"}
        <ul id="mcp-ask-changes" class="items selectable">
          {#each q.changes as c, i (i)}<li>{#if c.what === "password"}{ctx.t(S.signInPassword)}{:else}{ctx.t(SIGN_IN_PART[c.what])}: <bdi>{c.before}</bdi> → <bdi>{c.after}</bdi>{/if}</li>{/each}
        </ul>
      {:else if q.kind === "delete_drafts" && q.count > 1}
        <ul class="items selectable">
          {#each q.subjects as s, i (i)}<li>{subject(s)}</li>{/each}
          {@render more(q.subjects.length, q.count)}
        </ul>
      {/if}
      <!-- The outbox line before the note: every question ends with the line that the agent waits. -->
      {#if q.kind === "remove_mailbox" && q.outbox > 0}
        <p id="mcp-ask-outbox" class="note">{ctx.t(q.outbox === 1 ? S.askRemoveOutboxOne : S.askRemoveOutbox, { count: ctx.plural(q.outbox, S.letters) })}</p>
      {/if}
      <p id="mcp-ask-note" class="note">{note(q)}</p>
      <div class="buttons">
        <!-- aria-disabled, not disabled: a disabled button loses the focus, and it must stay on «Отклонить». -->
        <button class="btn" type="button" bind:this={decline} aria-disabled={busy || held} onclick={() => answer(false)}>{ctx.t(S.decline)}</button>
        <button class="btn primary" type="button" bind:this={allow} aria-disabled={busy || held || blocked} onclick={() => answer(true)}>{ctx.t(YES[q.kind] ?? S.allow)}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  /* The tier of the palette, the folder card's dialog and the window controls; the controls come
     later in the page and stay usable. A palette or card over the question is safe: the question
     still takes the keys, Esc and Enter decline, and a decline changes nothing. */
  .ask-backdrop {
    z-index: 60;
  }

  .ask {
    width: min(440px, calc(100vw - 40px));
    padding: 20px 20px 16px;
    gap: 10px;
  }

  h3 {
    margin: 0;
    font-size: 15px;
    line-height: 1.4;
    overflow-wrap: anywhere;
  }

  .kv {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 3px 12px;
    margin: 0;
    line-height: 1.45;
  }

  .kv dt {
    color: var(--muted);
  }

  .kv dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .items {
    margin: 0;
    padding: 8px 10px;
    list-style: none;
    border-radius: 6px;
    background: var(--paper-2);
    border: 1px solid var(--line);
    line-height: 1.5;
    max-height: 120px;
    overflow-y: auto;
    overflow-wrap: anywhere;
  }

  .note {
    margin: 0;
    font-size: 12px;
    color: var(--muted);
  }

  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 6px;
  }

  /* The ring of the app's buttons, after a mouse press too: it shows which answer Enter gives. */
  .btn:focus {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 55%, transparent);
    outline-offset: 2px;
  }

  /* The look of `.btn:disabled`; no hover and no press. */
  .btn[aria-disabled="true"] {
    opacity: 0.5;
    pointer-events: none;
  }
</style>
