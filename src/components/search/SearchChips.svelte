<script lang="ts" module>
  import type { CondKey } from "../../lib/searchQuery";

  const IN_MENU: CondKey[] = ["from", "to", "when", "files", "unread", "folder"];
  /** How many buttons `place="menu"` draws, «More» among them. */
  export const MENU_CHIPS = IN_MENU.length + 1;
</script>

<script lang="ts">
  // The conditions of a search as buttons, in the search menu and over the results. They are
  // read from the query text and written back into it; nothing else keeps them.
  import Check from "@lucide/svelte/icons/check";
  import { tick } from "svelte";
  import { i18n, t } from "../../lib/i18n.svelte";
  import { addTyped, condLabel, condToken, joinQuery, splitQuery, withCond } from "../../lib/searchQuery";
  import Popover from "../Popover.svelte";
  import ConditionPicker from "./ConditionPicker.svelte";
  import { condContext } from "./context";

  let {
    text,
    place,
    onchange,
    active = -1,
    optionId,
  }: {
    text: string;
    place: "menu" | "bar";
    onchange: (text: string) => void;
    /** The button the search box has lit, in the menu. */
    active?: number;
    optionId?: (i: number) => string;
  } = $props();

  const ALL: CondKey[] = ["from", "to", "subject", "files", "unread", "flagged", "important", "when", "size", "folder", "account", "label"];
  const IN_BAR: CondKey[] = ["from", "when", "files", "folder"];
  const FLAGS = new Set<CondKey>(["files", "unread", "flagged", "important"]);

  interface Chip {
    id: string;
    key: CondKey;
    /** The condition's name before a value, shown muted; "" when the value reads by itself. */
    name: string;
    /** "" for a flag and for a condition not set: `name` or `title` stands alone. */
    value: string;
    set: boolean;
    title: string;
    /** The query without what this button holds. */
    without: string;
    /** The one condition a button of the bar holds, by its place in the query. */
    at?: number;
  }

  const query = $derived(splitQuery(text));
  const context = $derived(condContext());

  function idle(key: CondKey): string {
    if (key === "from") return t("search.chip.from");
    if (key === "folder" && place === "bar") return t("search.chip.anywhere");
    return t(`search.cond.${key}`);
  }

  function said(at: number): { name: string; value: string; title: string } {
    const cond = query.conds[at];
    const { name, value } = condLabel(cond, context);
    if (!value) return { name: "", value: "", title: name };
    if (cond.key === "when" || cond.key === "size") return { name: "", value, title: value };
    return { name: `${name}:`, value, title: `${name}: ${value}` };
  }

  function unset(key: CondKey): Chip {
    return { id: `add-${key}`, key, name: "", value: "", set: false, title: idle(key), without: text };
  }

  /** In the menu one button stands for every condition of its key. */
  function inMenu(key: CondKey): Chip {
    const found = query.conds.flatMap((c, i) => (c.key === key ? [said(i)] : []));
    if (!found.length) return unset(key);
    const value = found.map((f) => f.value).filter(Boolean).join(", ");
    const { name } = found[0];
    const title = value ? [name, value].filter(Boolean).join(" ") : found[0].title;
    return { id: key, key, name, value, set: true, title, without: withCond(text, key, null) };
  }

  function inBar(): Chip[] {
    const { words, conds } = query;
    const set = conds.map((c, at) => {
      const without = FLAGS.has(c.key) ? withCond(text, c.key, null) : joinQuery(words, conds.filter((_, i) => i !== at));
      return { id: `set-${at}`, key: c.key, set: true, at, ...said(at), without };
    });
    return [...set, ...IN_BAR.filter((k) => !conds.some((c) => c.key === k)).map(unset)];
  }

  const chips = $derived(place === "menu" ? IN_MENU.map(inMenu) : inBar());
  /** A date bounded on one side only: the bar offers to bound the other. */
  const halfDated = $derived.by(() => {
    const dates = query.conds.filter((c) => c.key === "when");
    return place === "bar" && dates.length === 1 && !/^(year|год):/i.test(dates[0].token);
  });
  /** What «More» offers: the conditions that have no button of their own, and the other bound of a date. */
  const rest = $derived(ALL.filter((k) => !chips.some((c) => c.key === k) || (k === "when" && halfDated)));

  let open = $state<string | null>(null);
  /** The condition chosen under «More», its values shown in the same popover. */
  let step = $state<CondKey | null>(null);
  let root = $state<HTMLDivElement | null>(null);

  function toggle(id: string) {
    step = null;
    open = open === id ? null : id;
  }

  function close(id: string) {
    if (open === id) open = null;
  }

  function change(next: string, key: CondKey) {
    open = null;
    onchange(next);
    // The button pressed may be gone with the change: the keyboard goes to the one of the same condition.
    void tick().then(() => {
      if (document.documentElement.dataset.input !== "keyboard" || document.activeElement !== document.body) return;
      (root?.querySelector<HTMLElement>(`[data-chip="${key}"]`) ?? root?.querySelector<HTMLElement>("[data-chip='more']"))?.focus();
    });
  }

  function replaced(chip: Chip, token: string): string {
    if (chip.at === undefined) return withCond(text, chip.key, token);
    return joinQuery(query.words, query.conds.map((c, i) => (i === chip.at ? { ...c, token } : c)));
  }

  /** A date chosen under «More» stands beside the bound that is set. */
  function added(key: CondKey, token: string): string {
    return key === "when" ? addTyped(text, joinQuery(query.words, [{ key, token, value: "" }])) : withCond(text, key, token);
  }

  const flag = (key: CondKey) => withCond(text, key, condToken(key, "", i18n.lang));

  function activate(chip: Chip) {
    if (!FLAGS.has(chip.key)) toggle(chip.id);
    else change(chip.set ? chip.without : flag(chip.key), chip.key);
  }

  function offer(key: CondKey) {
    if (!FLAGS.has(key)) step = key;
    else change(query.conds.some((c) => c.key === key) ? withCond(text, key, null) : flag(key), key);
  }

  /** What a click on the i-th button does, for Enter in the search box. */
  export function press(i: number) {
    if (i === chips.length) toggle("more");
    else if (chips[i]) activate(chips[i]);
  }

  /** Takes off the condition of the i-th button; false when it holds none. */
  export function remove(i: number): boolean {
    const chip = chips[i];
    if (chip?.set) change(chip.without, chip.key);
    return !!chip?.set;
  }

  // In the menu the focus stays in the search box.
  function hold(e: PointerEvent) {
    if (place === "menu") e.preventDefault();
  }
</script>

<div class="chips" data-place={place} bind:this={root} role="group" aria-label={t("search.chips")}>
  {#each chips as c, i (c.id)}
    <span class="wrap">
      <span class="cond" class:on={c.set} class:lit={i === active}>
        <button
          type="button"
          class="main"
          data-chip={c.key}
          id={optionId?.(i)}
          title={c.title}
          aria-pressed={FLAGS.has(c.key) ? c.set : undefined}
          aria-haspopup={FLAGS.has(c.key) ? undefined : "menu"}
          aria-expanded={FLAGS.has(c.key) ? undefined : open === c.id}
          onpointerdown={hold}
          onclick={() => activate(c)}
        >
          {#if c.value}
            {#if c.name}<span class="name">{c.name}</span>{/if}
            <span class="value">{c.value}</span>
          {:else}
            <span class="value">{c.title}</span>
          {/if}
          {#if c.set && FLAGS.has(c.key)}<span class="mark" aria-hidden="true">×</span>
          {:else if !c.set && !FLAGS.has(c.key) && place === "bar"}<span class="mark" aria-hidden="true">▾</span>{/if}
        </button>
        {#if c.set && !FLAGS.has(c.key)}
          <button type="button" class="drop" aria-label={t("search.chip.remove", { cond: c.title })} onpointerdown={hold} onclick={() => change(c.without, c.key)}>×</button>
        {/if}
      </span>
      <Popover align="left" bind:open={() => open === c.id, (v) => !v && close(c.id)}>
        <div class="choice">
          <ConditionPicker cond={c.key} onpick={(token) => change(replaced(c, token), c.key)} onclose={() => close(c.id)} />
        </div>
      </Popover>
    </span>
  {/each}
  <span class="wrap">
    <span class="cond" class:lit={active === chips.length}>
      <button
        type="button"
        class="main"
        data-chip="more"
        id={optionId?.(chips.length)}
        aria-haspopup="menu"
        aria-expanded={open === "more"}
        onpointerdown={hold}
        onclick={() => toggle("more")}
      >
        <span class="value">{t("search.chip.more")}</span><span class="mark" aria-hidden="true">▾</span>
      </button>
    </span>
    <Popover align="left" bind:open={() => open === "more", (v) => !v && close("more")}>
      <div class="choice">
        {#if step}
          {@const key = step}
          <ConditionPicker cond={key} onpick={(token) => change(added(key, token), key)} onclose={() => close("more")} />
        {:else}
          {#each rest as key (key)}
            {@const on = query.conds.some((c) => c.key === key)}
            <button
              type="button"
              class="mi"
              role={FLAGS.has(key) ? "menuitemcheckbox" : "menuitem"}
              aria-checked={FLAGS.has(key) ? on : undefined}
              onpointerdown={hold}
              onclick={() => offer(key)}
            >
              {t(`search.cond.${key}`)}
              {#if on && FLAGS.has(key)}<span class="hint"><Check size={14} /></span>{/if}
            </button>
          {/each}
        {/if}
      </div>
    </Popover>
  </span>
</div>

<style>
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
    min-width: 0;
  }

  .chips[data-place="bar"] {
    padding: 2px 12px 6px;
  }

  .wrap {
    display: inline-flex;
    min-width: 0;
  }

  .cond {
    display: inline-flex;
    align-items: stretch;
    min-width: 0;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: var(--paper);
    color: var(--ink);
    font-size: 12px;
  }

  .cond.on {
    background: var(--selected);
  }

  .cond.lit {
    background: var(--selected);
    border-color: var(--accent-text);
  }

  button.main,
  button.drop {
    border: none;
    background: none;
    color: inherit;
    font: inherit;
    border-radius: 11px;
    line-height: 18px;
  }

  button.main {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    padding: 1px 9px;
  }

  button.drop {
    padding: 1px 8px 1px 2px;
    color: var(--muted);
  }

  .cond:has(.drop) button.main {
    padding-right: 4px;
  }

  button:hover {
    background: var(--hover);
  }

  button:focus-visible,
  :global(:root[data-input="keyboard"]) .cond button:focus {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }

  .name,
  .mark {
    color: var(--muted);
  }

  .value {
    max-width: 220px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* One width for the list of «More» and the values that take its place: the popover is placed once. */
  .choice {
    display: flex;
    flex-direction: column;
    width: 260px;
    max-width: 100%;
  }
</style>
