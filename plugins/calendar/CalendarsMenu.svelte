<script lang="ts">
  import Check from "@lucide/svelte/icons/check";
  import ChevronDown from "@lucide/svelte/icons/chevron-down";
  import { Popover, type PluginContext } from "@depesha/plugin-api";
  import { tick } from "svelte";
  import type { CalendarOf } from "./events";
  import { hiddenCount, isHidden, toggleCalendar } from "./hidden";
  import { calendarColor } from "./map";
  import { CALENDARS_KEY } from "./page";
  import { SHELL } from "./shell";
  import { ready } from "./status.svelte";
  import { MENU } from "./strings";

  // The menu «Calendars» of the page's bar (decision 1.1 А of 04-week-of-use.html). `onlost` gets
  // the element the menu was opened from when the core's menu could not give the focus back to it:
  // a meeting the grid drew anew meanwhile. A `narrow` bar has no room for the count, which goes first.
  let { ctx, calendars, narrow, onlost }: { ctx: PluginContext; calendars: CalendarOf[]; narrow: boolean; onlost: (from: Element) => void } = $props();
  const uid = $props.id();

  let open = $state(false);
  let from: Element | null = null;

  // The mailboxes connected, in the app's order, each with its calendars in the server's order, the
  // order the grid's shades go by.
  const groups = $derived(
    ctx.mail.accounts().flatMap((a) => {
      const status = ready().find((s) => s.account_id === a.id);
      const own = calendars.filter((c) => c.account_id === a.id);
      return status && own.length ? [{ id: a.id, name: a.label?.trim() || a.email, kind: status.kind, color: ctx.mail.accountColor(a.id), own }] : [];
    }),
  );
  const hidden = $derived(hiddenCount(ctx, calendars));

  export function show() {
    if (open || !groups.length) return;
    from = document.activeElement;
    open = true;
  }

  // A mailbox gone while the menu is open takes its calendars with it, and an empty menu goes too.
  $effect(() => {
    if (!groups.length) open = false;
  });

  $effect(() => {
    if (open) return;
    const was = from;
    from = null;
    void tick().then(() => {
      const at = document.activeElement;
      if (was && !was.isConnected && (!at || at === document.body)) onlost(was);
    });
  });
</script>

<span class="anchor">
  <button
    class="btn"
    type="button"
    aria-haspopup="menu"
    aria-expanded={open}
    aria-disabled={!groups.length}
    title={ctx.keyTitle(ctx.t(SHELL.menu), CALENDARS_KEY)}
    onclick={() => (open ? (open = false) : show())}
  >
    <!-- The leading space parts the name and the count when read: the flex gap parts them on screen only. -->
    {ctx.t(SHELL.menu)}{#if hidden && !narrow}<span class="cnt">{` · ${ctx.plural(hidden, MENU.hidden)}`}</span>{/if}<ChevronDown size={14} />
  </button>
  <Popover bind:open>
    {#each groups as g, n (g.id)}
      <div class="group" role="group" aria-labelledby="{uid}-{n}">
        <div class="mg" id="{uid}-{n}"><span class="dot" style:--c={calendarColor(g.color, 0)}></span><span class="name">{g.name}</span> <span class="k">{ctx.t(MENU[g.kind])}</span></div>
        {#each g.own as c, i (c.href)}
          {@const on = !isHidden(ctx, c)}
          <button class="ci" type="button" role="menuitemcheckbox" aria-checked={on} onclick={() => toggleCalendar(ctx, c)}>
            <span class="ck" class:on>{#if on}<Check size={11} strokeWidth={3} />{/if}</span>
            <span class="dot" style:--c={calendarColor(g.color, i)}></span>
            <span class="name">{c.name}</span>
          </button>
        {/each}
      </div>
    {/each}
  </Popover>
</span>

<style>
  .anchor {
    position: relative;
    display: inline-flex;
  }

  .cnt {
    color: var(--muted);
    font-size: 12.5px;
  }

  /* The mockup's `.menu`, `.mg` and `.mi`: 272 px wide with the menu's padding and border. */
  .group {
    flex: none;
    width: 262px;
    max-width: 100%;
  }

  .mg {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 9px 9px 3px;
    color: var(--muted);
    font-size: 12px;
    font-weight: 600;
    white-space: nowrap;
  }

  .group:first-child .mg {
    padding-top: 5px;
  }

  .k {
    flex: none;
    font-weight: 400;
  }

  .ci {
    display: flex;
    align-items: center;
    gap: 9px;
    width: 100%;
    padding: 5px 9px;
    border: none;
    border-radius: 5px;
    background: none;
    color: var(--ink);
    font-size: 13px;
    text-align: start;
    white-space: nowrap;
  }

  .ci:hover {
    background: var(--hover);
  }

  /* The row the keys are on shows by the ground of the selection only. After a click WebKitGTK
     gives no :focus-visible to the item a key's menu focuses (Popover.svelte). */
  .ci:focus-visible,
  :global(:root[data-input="keyboard"]) .ci:focus {
    outline: none;
    background: var(--selected);
  }

  .ck {
    flex: none;
    display: grid;
    place-items: center;
    width: 15px;
    height: 15px;
    border: 1.5px solid var(--muted);
    border-radius: 3px;
  }

  .ck.on {
    border-color: var(--accent);
    background: var(--accent);
    color: var(--accent-ink);
  }

  .dot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--c);
  }

  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
