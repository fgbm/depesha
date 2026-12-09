<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { size, type Addr, type PluginContext } from "@depesha/plugin-api";
  import type { Question } from "./state.svelte";
  import { S } from "./strings";

  type Letter = Awaited<ReturnType<PluginContext["mail"]["draftToSend"]>>;

  let {
    ctx,
    ask,
    from,
    onready,
    box = $bindable(),
  }: {
    ctx: PluginContext;
    ask: Extract<Question, { kind: "send_draft" }>;
    // The mailbox as [name, address], or a single part when its name is its address.
    from: string[];
    onready: (id: number) => void;
    // The question scrolls it from the keys, while the focus stays on its buttons.
    box?: HTMLElement;
  } = $props();

  // Read once: the parent's question is null as soon as it is answered, before this goes.
  const shown = untrack(() => ({ id: ask.id, copy: ask.copy, from }));
  let letter = $state<Letter | null>(null);
  let error = $state<string | null>(null);

  onMount(() => {
    ctx.mail.draftToSend(shown.copy).then(
      (got) => {
        letter = got;
        onready(shown.id);
      },
      (e: unknown) => (error = e !== null && typeof e === "object" && "message" in e ? String(e.message) : String(e)),
    );
  });
</script>

<!-- Each name and address in its own <bdi>: a U+202E in a name must not reorder the rest of the row. -->
{#snippet people(list: Addr[])}{#each list as a, i (i)}{i ? ", " : ""}{#if a.name?.trim()}<bdi>{a.name}</bdi> &lt;<bdi>{a.email}</bdi>&gt;{:else}<bdi>{a.email}</bdi>{/if}{/each}{/snippet}

<div id="mcp-ask-letter" class="letter">
  {#if letter}
    {@const d = letter.draft}
    <dl class="kv selectable">
      <dt>{ctx.t(S.askFrom)}</dt>
      <dd>{#each shown.from as p, i (i)}{i ? " · " : ""}<bdi>{p}</bdi>{/each}</dd>
      <dt>{ctx.t(S.askTo)}</dt>
      <dd>{#if d.to.length}{@render people(d.to)}{:else}—{/if}</dd>
      {#if d.cc.length}<dt>{ctx.t(S.askCc)}</dt><dd>{@render people(d.cc)}</dd>{/if}
      {#if d.bcc.length}<dt>{ctx.t(S.askBcc)}</dt><dd>{@render people(d.bcc)}</dd>{/if}
      <dt>{ctx.t(S.askSubject)}</dt>
      <dd>{d.subject || ctx.t(S.noSubject)}</dd>
      {#if d.attachments.length}
        <dt>{ctx.t(d.attachments.length === 1 ? S.askAttachment : S.askAttachments)}</dt>
        <dd>{#each d.attachments as f, i (i)}<span class="file"><bdi>{f.name}</bdi> · {size(f.size)}</span>{/each}</dd>
      {/if}
    </dl>
    <div class="text selectable" bind:this={box}>{d.text}</div>
    {#if letter.warnings.length}
      <div class="warn">
        <span aria-hidden="true">⚠</span>
        <div>
          <b>{ctx.t(S.askWarnings)}</b>
          <ul>{#each letter.warnings as w, i (i)}<li>{w}</li>{/each}</ul>
        </div>
      </div>
    {/if}
  {:else if error !== null}
    <p class="danger-text selectable" role="alert">{error}</p>
  {:else}
    <p class="muted">{ctx.t(S.askLoading)}</p>
  {/if}
</div>

<style>
  /* Shrinks in a low window, the text box first, so the buttons stay in view. */
  .letter {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-height: 0;
  }

  .letter p {
    margin: 0;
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

  .file {
    display: block;
  }

  .text {
    min-height: 3em;
    max-height: 40vh;
    padding: 8px 10px;
    overflow-y: auto;
    border-radius: 6px;
    background: var(--paper-2);
    border: 1px solid var(--line);
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .warn {
    display: flex;
    gap: 10px;
    padding: 9px 12px;
    border-radius: 8px;
    border: 1px solid color-mix(in srgb, var(--warn) 35%, var(--paper));
    background: color-mix(in srgb, var(--warn) 10%, var(--paper));
    line-height: 1.5;
  }

  .warn b {
    color: var(--warn);
  }

  .warn ul {
    margin: 2px 0 0;
    padding-left: 18px;
  }
</style>
