<script lang="ts">
  import { tick } from "svelte";
  import type { PluginContext } from "@depesha/plugin-api";
  import { mcp, type Question } from "./state.svelte";
  import { S } from "./strings";

  let { ctx }: { ctx: PluginContext } = $props();

  // Answered here: the dialog goes at once, before `mcp-changed` brings the state without them.
  let answered = $state<number[]>([]);
  let busy = $state(false);
  let decline: HTMLButtonElement | undefined = $state();
  let allow: HTMLButtonElement | undefined = $state();
  let shown: number | null = null;
  let before: HTMLElement | null = null;

  const q = $derived(mcp.view?.questions.find((x) => !answered.includes(x.id)) ?? null);
  const subject = (s: string) => s || ctx.t(S.noSubject);

  function title(ask: Question): string {
    if (ask.count === 1) return ctx.t(S.askDraft, { client: ask.client, subject: subject(ask.subjects[0] ?? "") });
    return ctx.t(S.askDrafts, { client: ask.client, count: ask.count });
  }

  // The next question takes the focus as the first one did; the last one gives it back.
  $effect(() => {
    const id = q?.id ?? null;
    if (id === shown) return;
    if (shown === null) before = document.activeElement as HTMLElement | null;
    shown = id;
    if (id !== null) {
      void tick().then(() => decline?.focus());
      return;
    }
    if (before?.isConnected) before.focus();
    before = null;
  });

  async function answer(yes: boolean) {
    const ask = q;
    if (!ask || busy) return;
    busy = true;
    try {
      await ctx.backend("mcp_answer", { id: ask.id, allow: yes });
      answered = [...answered, ask.id];
    } catch (e) {
      ctx.fail(e);
    } finally {
      busy = false;
    }
  }

  // Capture on the window: no key reaches the app underneath while the agent waits.
  function onKey(e: KeyboardEvent) {
    if (!q) return;
    e.stopPropagation();
    if (e.key === "Escape" || e.key === "Enter") {
      e.preventDefault();
      void answer(e.key === "Enter" && document.activeElement === allow);
    } else if (e.key === "Tab") {
      e.preventDefault();
      (document.activeElement === decline ? allow : decline)?.focus();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if q}
  <div class="modal-backdrop ask-backdrop" role="presentation" onpointerdown={(e) => e.target === e.currentTarget && answer(false)}>
    <div class="modal ask" role="alertdialog" aria-modal="true" aria-labelledby="mcp-ask-title" aria-describedby="mcp-ask-note">
      <h3 id="mcp-ask-title" class="selectable">{title(q)}</h3>
      {#if q.count > 1}
        <ul class="items selectable">
          {#each q.subjects as s, i (i)}<li>{subject(s)}</li>{/each}
          {#if q.count > q.subjects.length}<li class="muted">{ctx.t(S.askMore, { n: q.count - q.subjects.length })}</li>{/if}
        </ul>
      {/if}
      <p id="mcp-ask-note" class="note">{ctx.t(S.askWaits, { client: q.client })}</p>
      <div class="buttons">
        <button class="btn" type="button" bind:this={decline} disabled={busy} onclick={() => answer(false)}>{ctx.t(S.decline)}</button>
        <button class="btn primary" type="button" bind:this={allow} disabled={busy} onclick={() => answer(true)}>{ctx.t(S.allow)}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  /* Over the core's dialogs and its question (55): the agent waits on this one. */
  .ask-backdrop {
    z-index: 58;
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

  .btn:focus-visible {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 45%, transparent);
    outline-offset: 2px;
  }
</style>
