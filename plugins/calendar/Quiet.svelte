<script lang="ts">
  import X from "@lucide/svelte/icons/x";
  import type { PluginContext } from "@depesha/plugin-api";
  import { connected, waiting } from "./status.svelte";
  import { QUIET } from "./strings";

  // `onhide` takes the focus the line holds before it goes.
  let { ctx, onhide }: { ctx: PluginContext; onhide: () => void } = $props();

  const boxes = $derived(
    waiting().map((s) => {
      const a = ctx.mail.accounts().find((x) => x.id === s.account_id);
      return { name: a?.label?.trim() || a?.email || s.account_id, color: ctx.mail.accountColor(s.account_id) };
    }),
  );
  // With no calendar connected the line is the only word why the week is empty, so it cannot go.
  const hideable = $derived(connected());
  const off = $derived(hideable && ctx.settings.get("quietOff", false));
  const said = $derived(ctx.t(boxes.length === 1 ? QUIET.one : QUIET.several).split("{names}"));
  // The list as the language joins it; the n-th name is the n-th mailbox, drawn with its dot.
  const names = $derived.by(() => {
    let n = 0;
    const parts = new Intl.ListFormat(ctx.lang(), { type: "conjunction" }).formatToParts(boxes.map((b) => b.name));
    return parts.map((p) => ({ text: p.value, color: p.type === "element" ? boxes[n++].color : null }));
  });

  function hide() {
    ctx.settings.set("quietOff", true);
    onhide();
  }

  // The line goes once the mailbox connects: Settings give the focus back to what takes it here.
  function connect() {
    onhide();
    ctx.ui.openSettings();
  }
</script>

{#if boxes.length && !off}
  <p class="quiet">
    <span class="what">{said[0]}{#each names as part, i (i)}{#if part.color === null}{part.text}{:else}<span class="box"><span class="dot" style:--c={part.color}></span>{part.text}</span>{/if}{/each}{said[1] ?? ""}</span>
    <button class="connect" type="button" onclick={connect}>{ctx.t(QUIET.connect)}</button>
    {#if hideable}
      <button class="btn ghost hide" type="button" aria-label={ctx.t(QUIET.hide)} title={ctx.t(QUIET.hide)} onclick={hide}><X size={14} /></button>
    {/if}
  </p>
{/if}

<style>
  /* One muted line under the bar, without a frame (03-connect.html, `.quiet`). */
  .quiet {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0;
    padding: 0 14px 8px 18px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .what {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .box {
    color: var(--ink);
  }

  .dot {
    display: inline-block;
    vertical-align: middle;
    width: 8px;
    height: 8px;
    margin-inline-end: 5px;
    border-radius: 50%;
    background: var(--c);
  }

  .connect {
    flex: none;
    padding: 0;
    border: none;
    background: none;
    color: var(--link);
  }

  .connect:focus-visible {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 55%, transparent);
    outline-offset: 2px;
  }

  .hide {
    flex: none;
    margin-inline-start: auto;
    padding: 2px 4px;
    color: var(--muted);
  }
</style>
