<script lang="ts">
  import TriangleAlert from "@lucide/svelte/icons/triangle-alert";
  import { Popover, type PluginContext } from "@depesha/plugin-api";
  import { untrack } from "svelte";
  import type { Failed } from "./events";
  import { calendarColor } from "./map";
  import { S } from "./strings";

  // The mailboxes and calendars that did not answer, behind a button of the page's bar. `onlost`
  // takes the focus the button or its list holds before they go with the failures.
  let { ctx, failed, onretry, onlost }: { ctx: PluginContext; failed: Failed[]; onretry: () => void; onlost: () => void } = $props();
  const uid = $props.id();

  let open = $state(false);
  let anchor = $state<HTMLSpanElement | null>(null);

  const label = $derived(ctx.t(S.errors, { n: failed.length }));
  const rows = $derived(
    failed.map((f) => {
      const a = ctx.mail.accounts().find((x) => x.id === f.account_id);
      const message = f.error.message;
      return {
        key: `${f.account_id} ${f.href ?? ""}`,
        name: a?.label?.trim() || a?.email || f.account_id,
        color: calendarColor(ctx.mail.accountColor(f.account_id), 0),
        calendar: f.calendar,
        message: `${message.charAt(0).toUpperCase()}${message.slice(1)}`,
        stop: /[.!?…]$/.test(message) ? "" : ".",
      };
    }),
  );

  // Before the button leaves the DOM, which would drop the focus to the body. A list closed here
  // does not open again by itself with the next failure.
  $effect.pre(() => {
    if (failed.length) return;
    untrack(() => {
      if (anchor?.contains(document.activeElement)) onlost();
      open = false;
    });
  });

  // The grid's retry puts the focus on the title, and the list closing leaves it there.
  function retry() {
    open = false;
    onretry();
  }
</script>

{#if failed.length}
  <span class="anchor" bind:this={anchor}>
    <button class="btn fails" type="button" aria-haspopup="menu" aria-expanded={open} aria-label={label} title={label} onclick={() => (open = !open)}>
      <TriangleAlert size={14} />{failed.length}
    </button>
    <Popover bind:open>
      <div class="list" id="{uid}-list">
        {#each rows as r (r.key)}
          <div class="row">
            <div class="head">
              <span class="dot" style:--c={r.color}></span><span class="name">{r.name}</span>{#if r.calendar !== null}<span class="sr">,</span> <span class="cal">{ctx.t(S.errorCalendar, { name: r.calendar })}</span>{/if}<span class="sr">: </span>
            </div>
            <p class="msg">{r.message}<span class="sr">{r.stop}</span></p>
          </div>
        {/each}
      </div>
      <hr />
      <!-- Only the button is an item of the menu: its description reads the list out. -->
      <button class="mi" type="button" role="menuitem" aria-describedby="{uid}-list" onclick={retry}>{ctx.t(S.retry)}</button>
    </Popover>
  </span>
{/if}

<style>
  .anchor {
    position: relative;
    display: inline-flex;
  }

  .fails {
    color: var(--warn);
    font-variant-numeric: tabular-nums;
  }

  .list {
    flex: none;
    width: 300px;
    max-width: 100%;
  }

  .row {
    padding: 6px 10px;
  }

  .head {
    display: flex;
    align-items: center;
    gap: 7px;
    font-size: 13px;
    font-weight: 600;
    white-space: nowrap;
  }

  .dot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--c);
  }

  .name,
  .cal {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .cal {
    color: var(--muted);
    font-weight: 400;
  }

  /* Punctuation for a screen reader, which reads the list as the description of «Повторить»: on
     screen the layout parts the name, the calendar and the message. Out of the selection, so a
     quote of the server's words stays as it is. */
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
    -webkit-user-select: none;
    user-select: none;
  }

  /* Under the name, past the dot and the gap. The server's words may be quoted to a support. */
  .msg {
    margin: 2px 0 0 15px;
    color: var(--muted);
    font-size: 12.5px;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
