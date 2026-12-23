<script module lang="ts">
  import type { Component } from "svelte";

  export interface RowAction {
    /** The word for the button's name and tooltip. */
    label: string;
    icon: Component<{ size?: number }>;
    run: (i: number) => void;
    /** Absent: every row has the button. */
    shown?: (i: number) => boolean;
  }
</script>

<script lang="ts">
  // The list of a letter's attachments behind «+N more ›»: the composition window's (a click
  // takes the file off) and the opened letter's (a click shows it). One list for both, so that
  // it is made the same: ↑↓ walk the files, Enter does the row's main thing, → and ← reach the
  // row's own actions (Save), Esc closes. The caller gives the row's meaning and the footer.
  import type { Snippet } from "svelte";
  import Popover from "./Popover.svelte";
  import { size } from "../lib/format";
  import { scrollToRow } from "../lib/menuScroll";

  let {
    open = $bindable(false),
    title,
    files,
    current = -1,
    start = 0,
    rowTitle = "",
    hint,
    actions = [],
    onPick,
    onRowKey,
    footer,
    status,
    loading,
    wide = false,
  }: {
    open: boolean;
    title: string;
    /** `key` keeps a row's element, and the focus on it, when rows appear above it. */
    files: { name: string; size: number; key?: string }[];
    /** The row of the file shown now (the opened letter's viewer). */
    current?: number;
    /** The row the cursor starts on when no file is shown: the first folded one. */
    start?: number;
    /** The tooltip of a row: what Enter does to it. */
    rowTitle?: string;
    /** The grey text at the row's end; the file's size by default. */
    hint?: (file: { name: string; size: number }, i: number) => string;
    /** The row's own buttons, after the name: reached by →. */
    actions?: RowAction[];
    onPick: (i: number) => void;
    onRowKey?: (e: KeyboardEvent, i: number) => void;
    /** Under a rule at the end of the list: «Add files», «Save all». */
    footer?: Snippet;
    /** Under the rows, with no rule: what is still being read or did not read. */
    status?: Snippet;
    /** Rows are still coming; the cursor settles when they have. */
    loading?: boolean;
    /** A fixed width: the popover is placed once, before late rows could widen it. */
    wide?: boolean;
  } = $props();

  // The Popover focuses only a key's menu, on its current or first item. The list focuses the file
  // shown now, or the `start` one, however it opened: a frame later, once it is shown. ↑↓ go on from there.
  let box = $state<HTMLElement | null>(null);
  /** The element the list itself focused first. */
  let settled: Element | null = null;
  $effect(() => {
    if (!open || !box) {
      settled = null;
      return;
    }
    if (loading) void files.length;
    const frame = requestAnimationFrame(() => {
      const active = document.activeElement;
      // Once settled, only the title gives the cursor up: late rows do not move it off a file.
      if (settled && box?.contains(active) && !active?.classList.contains("mt")) return;
      const row =
        box?.querySelector<HTMLElement>(`[data-att="${current >= 0 ? current : start}"]`) ??
        (loading === undefined ? null : ((loading ? null : box?.querySelector<HTMLElement>("[role='menuitem']")) ?? box?.querySelector<HTMLElement>(".mt")));
      const pop = row?.closest<HTMLElement>(".pop");
      if (!row || !pop) return;
      // Without preventScroll the page scrolls too, and a scrolled page closes the list.
      row.focus({ preventScroll: true });
      settled = row;
      pop.scrollTop = scrollToRow({ top: row.offsetTop, height: row.offsetHeight, scrollTop: pop.scrollTop, viewHeight: pop.clientHeight });
    });
    return () => cancelAnimationFrame(frame);
  });

  /** → from the name to its first action, ← back; the row's buttons are one stop for ↑↓. */
  function onKey(e: KeyboardEvent, i: number) {
    const row = (e.currentTarget as HTMLElement).closest<HTMLElement>("[data-menu-row]");
    const buttons = row ? [...row.querySelectorAll<HTMLElement>("button")] : [];
    const at = buttons.indexOf(e.target as HTMLElement);
    if (actions.length && (e.key === "ArrowRight" || e.key === "ArrowLeft") && at >= 0) {
      const to = buttons[at + (e.key === "ArrowRight" ? 1 : -1)];
      if (to) {
        e.preventDefault();
        e.stopPropagation();
        to.focus();
      }
      return;
    }
    if ((e.target as HTMLElement).dataset.act === undefined) onRowKey?.(e, i);
  }
</script>

<Popover bind:open align="left">
  <div class="list" bind:this={box}>
  <div class="mt" class:wide tabindex="-1">{title}</div>
  {#each files as a, i (a.key ?? i)}
    <div class="menu-row" data-menu-row onkeydown={(e) => onKey(e, i)} role="presentation">
      <button class="mi" role="menuitem" data-att={i} class:current={i === current} aria-current={i === current ? "true" : undefined} onclick={() => onPick(i)} title={rowTitle}>
        <span class="fname">{a.name}</span><span class="hint">{hint ? hint(a, i) : size(a.size)}</span>
      </button>
      {#each actions.filter((x) => x.shown?.(i) ?? true) as act (act.label)}
        <button class="act" data-act tabindex="-1" onclick={() => act.run(i)} title={act.label} aria-label={`${act.label}: ${a.name}`}><act.icon size={14} /></button>
      {/each}
    </div>
  {/each}
  {@render status?.()}
  {#if footer}
    <hr />
    {@render footer()}
  {/if}
  </div>
</Popover>

<style>
  /* No box of its own: the rows stay items of the popover's column. */
  .list {
    display: contents;
  }

  .wide {
    width: min(400px, calc(100vw - 32px));
  }

  .mt:focus {
    outline: none;
  }

  .menu-row {
    display: flex;
    align-items: center;
    flex: none;
    gap: 2px;
  }

  .menu-row :global(button.mi) {
    flex: 1;
    min-width: 0;
    width: auto;
  }

  .fname {
    min-width: 0;
    max-width: 280px;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .current {
    background: var(--selected);
  }

  .act {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 28px;
    height: 28px;
    padding: 0;
    border: none;
    border-radius: 5px;
    background: none;
    color: var(--muted);
  }

  .act:hover,
  .act:focus-visible {
    background: var(--hover);
    color: var(--ink);
    outline: none;
  }
</style>
