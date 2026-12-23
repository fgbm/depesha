<script lang="ts">
  // The value of one condition of a search: a filter and the rows it leaves. It keeps its
  // keys to itself, so Escape closes this choice alone and no shortcut of the app fires.
  import { untrack } from "svelte";
  import { t } from "../../lib/i18n.svelte";
  import { condOptions, type CondKey } from "../../lib/searchQuery";
  import { condContext, freshContacts } from "./context";

  let { cond, onpick, onclose }: { cond: CondKey; onpick: (token: string) => void; onclose: () => void } = $props();

  const uid = $props.id();
  const optionId = (i: number) => `${uid}-option-${i}`;

  const HINTS = {
    from: "search.pick.contact",
    to: "search.pick.contact",
    subject: "search.pick.subject",
    when: "search.pick.when",
    folder: "search.pick.folder",
    account: "search.pick.account",
    label: "search.pick.label",
  } as const;
  const hint = $derived(cond in HINTS ? HINTS[cond as keyof typeof HINTS] : null);

  if (untrack(() => cond === "from" || cond === "to")) freshContacts();

  let filter = $state("");
  const options = $derived(condOptions(cond, filter, condContext()));
  let active = $derived.by(() => {
    void filter;
    return 0;
  });
  const lit = $derived(options.length ? optionId(Math.min(active, options.length - 1)) : undefined);

  let control = $state<HTMLElement | null>(null);
  // A frame later: the popover is still hidden when this runs, and a hidden element takes no focus.
  $effect(() => {
    const el = control;
    const frame = requestAnimationFrame(() => el?.focus({ preventScroll: true }));
    return () => cancelAnimationFrame(frame);
  });

  function move(step: number) {
    if (!options.length) return;
    active = (active + step + options.length) % options.length;
    document.getElementById(optionId(active))?.scrollIntoView({ block: "nearest" });
  }

  function onKey(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    e.stopPropagation();
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      move(e.key === "ArrowDown" ? 1 : -1);
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (options[active]) onpick(options[active].token);
    } else if (e.key === "Escape") {
      e.preventDefault();
      onclose();
    } else if (e.key === "Tab") {
      onclose();
    }
  }
</script>

<div class="picker">
  {#if hint}
    <input
      class="input"
      data-own
      bind:this={control}
      bind:value={filter}
      onkeydown={onKey}
      placeholder={t(hint)}
      aria-label={t(`search.cond.${cond}`)}
      role="combobox"
      aria-expanded="true"
      aria-controls="{uid}-list"
      aria-activedescendant={lit}
      aria-autocomplete="list"
    />
  {/if}
  {#if hint}
    <div class="rows" id="{uid}-list" role="listbox" aria-label={t(`search.cond.${cond}`)}>
      {@render rows()}
    </div>
  {:else}
    <div class="rows" role="listbox" tabindex="-1" data-own bind:this={control} onkeydown={onKey} aria-label={t(`search.cond.${cond}`)} aria-activedescendant={lit}>
      {@render rows()}
    </div>
  {/if}
  {#if !options.length && (filter || cond !== "subject")}<div class="none">{t("search.pick.none")}</div>{/if}
</div>

{#snippet rows()}
  {#each options as o, i (i)}
    <button
      type="button"
      class="row"
      class:active={i === active}
      id={optionId(i)}
      role="option"
      aria-selected={i === active}
      tabindex="-1"
      title={o.server ?? (o.detail ? `${o.title} · ${o.detail}` : o.title)}
      onpointerdown={(e) => e.preventDefault()}
      onpointermove={() => (active = i)}
      onclick={() => onpick(o.token)}
    >
      <span class="name">{o.title}</span>
      {#if o.detail}<span class="detail">{o.detail}</span>{/if}
    </button>
  {/each}
{/snippet}

<style>
  .picker {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .input {
    width: 100%;
    font-size: 13px;
  }

  .rows {
    max-height: 280px;
    overflow-y: auto;
    outline: none;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    border: none;
    background: none;
    color: var(--ink);
    text-align: left;
    padding: 6px 10px;
    border-radius: 5px;
    font-size: 13px;
  }

  .row.active {
    background: var(--selected);
  }

  .name,
  .detail {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .name {
    flex: 1 0 auto;
    max-width: 100%;
  }

  .detail {
    color: var(--muted);
    font-size: 12px;
  }

  .none {
    padding: 6px 10px;
    color: var(--muted);
    font-size: 13px;
  }
</style>
