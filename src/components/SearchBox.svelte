<script lang="ts">
  // The search box above the list. It holds only the words of the search; the conditions are
  // buttons. The list changes by Enter, a row or a condition, never while words are typed.
  // An untouched box offers the conditions and the recent searches, a typed one what
  // SearchSuggestions finds.
  import { tick, untrack } from "svelte";
  import History from "@lucide/svelte/icons/rotate-ccw-clock";
  import { arrivals } from "../lib/arrivals.svelte";
  import { t } from "../lib/i18n.svelte";
  import { layout } from "../lib/layout.svelte";
  import { recentSearches } from "../lib/recentSearches.svelte";
  import { addTyped, describe, splitQuery } from "../lib/searchQuery";
  import { lastToken } from "../lib/searchSuggest";
  import { app } from "../lib/store.svelte";
  import { condContext } from "./search/context";
  import SearchChips, { MENU_CHIPS } from "./search/SearchChips.svelte";
  import SearchSuggestions from "./search/SearchSuggestions.svelte";

  let { input = $bindable() }: { input: HTMLInputElement | null } = $props();
  const uid = $props.id();
  const optionId = (i: number) => `${uid}-option-${i}`;

  let text = $state("");
  /** The text as the box itself last set it: untouched, whatever its trailing space. */
  let put = $state("");
  let open = $state(false);
  let root = $state<HTMLDivElement | null>(null);
  let chips = $state<ReturnType<typeof SearchChips> | null>(null);
  let typed = $state<ReturnType<typeof SearchSuggestions> | null>(null);

  const searching = $derived(app.list.view.kind === "search");
  const current = $derived(app.list.view.kind === "search" ? app.list.view.text : "");
  const dirty = $derived(!!text.trim() && text !== put && text.replace(/\s+/g, " ").trimStart() !== splitQuery(current).words);
  const query = $derived(addTyped(current, text));
  const shown = $derived(open && (!dirty || (typed?.count() ?? 0) > 0));

  /** The lit button or recent search of an untouched box; -1 for none. */
  let active = $derived.by(() => {
    void text;
    void open;
    return -1;
  });
  /** The button ↑ goes back to from the recent searches. */
  let chip = 0;
  const lit = $derived(!shown ? undefined : dirty ? typed?.lit() : active >= 0 ? optionId(active) : undefined);

  // The box follows the search the list shows, however it was started ("Mail from", Ctrl+K).
  $effect(() => {
    const view = app.list.view;
    const words = view.kind === "search" ? splitQuery(view.text).words : "";
    const held = untrack(() => splitQuery(text));
    if (held.conds.length || held.words !== words) text = words;
    put = untrack(() => text);
  });

  function edit(value: string, caret: number, deleting = false) {
    text = value;
    open = true;
    // A space after a whole operator makes it a button.
    const before = value.slice(0, caret);
    if (deleting || !/\s$/.test(before) || lastToken(before).token) return;
    const last = lastToken(before.slice(0, -1));
    if (!splitQuery(last.token).conds.length) return;
    const head = before.slice(0, last.start);
    const rest = head + value.slice(caret);
    refine(addTyped(current, `${rest} ${last.token}`), rest, head.length);
  }

  /** A condition was chosen: the search shows it, the keyboard stays in the box. */
  function refine(next: string, words: string, caret = words.length) {
    // Before closing: a choice that held the focus would give it back later and open the menu again.
    input?.focus();
    open = false;
    text = put = words;
    // Svelte skips a value equal to the last one it rendered, as after an operator pasted whole.
    if (input) input.value = words;
    if (!next.trim()) return void app.selection.leaveSearch();
    recentSearches.remember(next);
    void app.selection.setView({ kind: "search", text: next });
    void tick().then(() => input?.setSelectionRange(caret, caret));
  }

  /** Starts a search and waits for its rows; false when the user has gone elsewhere since. */
  async function search(q: string): Promise<boolean> {
    recentSearches.remember(q);
    open = false;
    text = put = splitQuery(q).words;
    const read = app.selection.setView({ kind: "search", text: q });
    const view = app.list.view;
    await read;
    return app.list.view === view;
  }

  /** The list takes the keyboard on its first row, which stays unopened. */
  function focusFirst() {
    const first = app.list.placed()[0];
    if (!first) return;
    app.selection.point(first.m.id);
    layout.showList();
    arrivals.focus = first.m.id;
  }

  async function run(q: string) {
    if (!q.trim()) {
      // An emptied search is left; the app's keys need the focus out of the box.
      if (!searching) return;
      open = false;
      input?.blur();
      return app.selection.leaveSearch();
    }
    // The focus or the typing of the user is not taken from them.
    if ((await search(q.trim())) && !open && document.activeElement === input) focusFirst();
  }

  async function letter(q: string, id: number) {
    input?.blur();
    if (!(await search(q))) return;
    layout.showLetter();
    void app.selection.select(id);
    if (app.list.placed().some((r) => r.m.id === id)) arrivals.focus = id;
  }

  function clear() {
    if (searching) {
      open = false;
      void app.selection.leaveSearch();
    } else {
      text = put = "";
      input?.focus();
    }
  }

  /** ↑↓ over the buttons (one row) and the recent searches below them. */
  function walk(key: string): boolean {
    const end = MENU_CHIPS + recentSearches.list.length;
    const onChip = active >= 0 && active < MENU_CHIPS;
    if (onChip) chip = active;
    if (key === "ArrowDown") active = active < 0 ? 0 : onChip ? (end > MENU_CHIPS ? MENU_CHIPS : active) : Math.min(active + 1, end - 1);
    else if (key === "ArrowUp") active = active > MENU_CHIPS ? active - 1 : active === MENU_CHIPS ? chip : -1;
    else if (onChip && key === "ArrowRight") active = (active + 1) % MENU_CHIPS;
    else if (onChip && key === "ArrowLeft") active = (active + MENU_CHIPS - 1) % MENU_CHIPS;
    else return false;
    return true;
  }

  function enter() {
    if (shown && dirty && typed?.enter()) return;
    if (!shown || dirty || active < 0) void run(query);
    else if (active < MENU_CHIPS) chips?.press(active);
    else void run(recentSearches.list[active - MENU_CHIPS]);
  }

  function arrow(e: KeyboardEvent) {
    if (!shown) {
      if (e.key !== "ArrowDown") return;
      if (searching) focusFirst();
      else open = true;
    } else if (dirty) {
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      typed?.move(e.key === "ArrowDown" ? 1 : -1);
    } else if (!walk(e.key)) return;
    e.preventDefault();
  }

  function escape(e: KeyboardEvent) {
    if (shown) {
      e.preventDefault();
      e.stopPropagation();
      open = false;
      return;
    }
    // Not stopped: the app takes the focus out of the box.
    open = false;
    if (searching) void app.selection.leaveSearch();
    else text = put = "";
  }

  /** Escape from a button or a row of the menu; an open choice keeps its own to itself. */
  function onInsideKey(e: KeyboardEvent) {
    if (e.key !== "Escape" || e.defaultPrevented || !shown) return;
    e.preventDefault();
    e.stopPropagation();
    input?.focus();
    open = false;
  }

  /** Delete or Backspace on a lit button that holds a condition takes it off. */
  function drop(e: KeyboardEvent) {
    if (shown && !dirty && active >= 0 && active < MENU_CHIPS && chips?.remove(active)) e.preventDefault();
  }

  function onKey(e: KeyboardEvent) {
    if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === "Escape") escape(e);
    else if (e.key === "Delete" || e.key === "Backspace") drop(e);
    else if (e.key === "Enter") {
      e.preventDefault();
      enter();
    } else if (e.key === "Tab") {
      if (!e.shiftKey && shown && dirty && typed?.tab()) e.preventDefault();
    } else if (!e.shiftKey && e.key.startsWith("Arrow")) arrow(e);
  }

  function onFocusOut(e: FocusEvent) {
    if (e.relatedTarget) {
      if (!root?.contains(e.relatedTarget as Node)) open = false;
      return;
    }
    // A choice that closes drops the focus for a moment, and the next one takes it a frame later.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (root && !root.contains(document.activeElement)) open = false;
      }),
    );
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="search" bind:this={root} onfocusout={onFocusOut} onkeydown={onInsideKey}>
  <input
    class="input"
    placeholder={t("search.placeholder")}
    bind:this={input}
    value={text}
    oninput={(e) => edit(e.currentTarget.value, e.currentTarget.selectionStart ?? e.currentTarget.value.length, (e as Event as InputEvent).inputType?.startsWith("delete"))}
    onfocus={() => (open = true)}
    onclick={() => (open = true)}
    onkeydown={onKey}
    role="combobox"
    aria-expanded={shown}
    aria-controls="{uid}-menu"
    aria-activedescendant={lit}
    aria-autocomplete="list"
  />
  {#if text || searching}<button type="button" class="btn ghost clear" onclick={clear} aria-label={t("clear")}>×</button>{/if}
  {#if open}
    <!-- A click between the rows leaves the focus here, inside the box, and it goes back to the input. -->
    <div class="suggest" id="{uid}-menu" role="group" aria-label={t("search.title")} tabindex="-1" hidden={!shown} onfocus={() => input?.focus()}>
      {#if dirty}
        <SearchSuggestions bind:this={typed} field={text} {current} onrun={run} oncond={refine} onletter={letter} onfill={(v) => edit(v, v.length)} />
      {:else}
        <div class="head">{t("suggest.title")}</div>
        <div class="conds">
          <SearchChips bind:this={chips} place="menu" text={query} onchange={(next) => refine(next, splitQuery(next).words)} active={active < MENU_CHIPS ? active : -1} {optionId} />
        </div>
        {#if recentSearches.list.length}
          <div class="head" id="{uid}-recent">{t("suggest.recent")}</div>
          <div role="listbox" aria-labelledby="{uid}-recent">
            {#each recentSearches.list as q, i (q)}
              <button
                type="button"
                class="sg"
                class:active={active === MENU_CHIPS + i}
                id={optionId(MENU_CHIPS + i)}
                role="option"
                aria-selected={active === MENU_CHIPS + i}
                tabindex="-1"
                title={q}
                onpointerdown={(e) => e.preventDefault()}
                onpointermove={() => (active = MENU_CHIPS + i)}
                onclick={() => run(q)}
              >
                <History size={14} />
                <span class="title">{describe(q, condContext())}</span>
              </button>
            {/each}
          </div>
        {/if}
      {/if}
    </div>
  {/if}
</div>

<style>
  .search {
    position: relative;
  }

  .search .input {
    width: 100%;
    padding-right: 30px;
  }

  .clear {
    position: absolute;
    right: 2px;
    top: 2px;
    padding: 3px 8px;
  }

  .suggest {
    position: absolute;
    top: calc(100% + 4px);
    left: 0;
    right: 0;
    min-width: min(420px, calc(100vw - 16px));
    z-index: 30;
    max-height: 70vh;
    overflow-y: auto;
    background: var(--paper);
    border: 1px solid var(--line);
    border-radius: 8px;
    box-shadow: 0 10px 28px rgb(0 0 0 / 18%);
    padding: 4px;
    outline: none;
  }

  .suggest[hidden] {
    display: none;
  }

  .head {
    padding: 6px 10px 2px;
    font-size: 12px;
    color: var(--muted);
  }

  .conds {
    padding: 4px 10px;
  }

  .sg {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    border: none;
    background: none;
    color: var(--ink);
    text-align: left;
    padding: 6px 10px;
    border-radius: 5px;
    min-width: 0;
  }

  .sg :global(svg) {
    flex: none;
    color: var(--muted);
  }

  .sg.active {
    background: var(--selected);
  }

  .title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
