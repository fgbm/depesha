<script lang="ts">
  // The menu of a typed query: what Enter can search, the contacts and letters found by the
  // words, the operators. A value of an operator takes the whole menu. The focus stays in
  // the search box, which hands its keys here.
  import { addrName, listDate, roleLabel } from "../../lib/format";
  import { t } from "../../lib/i18n.svelte";
  import { api } from "../../lib/api";
  import { addTyped, condLabel, condOptions, condToken, joinQuery, splitQuery, typedOperator, withCond, type CondKey } from "../../lib/searchQuery";
  import { applyCompletion, completions, lastToken } from "../../lib/searchSuggest";
  import { app } from "../../lib/store.svelte";
  import type { MessageRow } from "../../lib/types";
  import { condContext } from "./context";

  let {
    field,
    current,
    onrun,
    oncond,
    onletter,
    onfill,
  }: {
    /** The words and operators as typed. */
    field: string;
    /** The query of the search shown, "" outside one. */
    current: string;
    onrun: (query: string) => void;
    /** A condition was chosen; `words` stay in the box. */
    oncond: (query: string, words: string) => void;
    onletter: (query: string, id: number) => void;
    onfill: (field: string) => void;
  } = $props();

  interface Row {
    key: string;
    group: "" | "contacts" | "letters" | "operators";
    title: string;
    detail?: string;
    code?: string;
    enter?: boolean;
    /** Lit first: Enter must take what the user typed, not a longer or shorter name above it. */
    exact?: boolean;
    pick: () => void;
  }

  const uid = $props.id();
  const optionId = (i: number) => `${uid}-option-${i}`;
  const PICKED: CondKey[] = ["from", "to", "subject", "folder", "account", "label"];

  const context = $derived(condContext());
  const query = $derived(addTyped(current, field));

  function valueRows(): Row[] | null {
    const last = lastToken(field);
    const typed = typedOperator(last.token);
    if (!typed) return null;
    const found = PICKED.includes(typed.key)
      ? condOptions(typed.key, typed.value.replace(/\/\*$/, ""), context)
      : completions(field, context)
          .filter((c) => c.kind === "year" || c.kind === "size")
          .map((c) => ({ token: c.token, title: c.token, detail: c.detail }));
    // A finished value with nothing to offer is searched like any text.
    if (!found.length) return typed.value ? null : [];
    const head = field.slice(0, last.start);
    const words = splitQuery(head).words;
    return found.map((o) => ({
      key: `value:${o.token}`,
      group: "",
      title: o.title,
      detail: o.detail,
      exact: splitQuery(o.token).conds[0].value.toLowerCase() === typed.value.toLowerCase(),
      pick: () => oncond(addTyped(current, head + o.token), words && `${words} `),
    }));
  }

  const values = $derived(valueRows());

  let found = $state.raw<{ query: string; letters: MessageRow[] }>({ query: "", letters: [] });
  const wanted = $derived(values ? "" : query);
  $effect(() => {
    const q = wanted;
    if (!q) return;
    let gone = false;
    const timer = setTimeout(() => {
      api.search(q, []).then(
        (rows) => {
          if (!gone) found = { query: q, letters: rows.slice(0, 5) };
        },
        (e) => {
          if (!gone) app.ui.fail(e, t("search.title"));
        },
      );
    }, 200);
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  });

  function findRows(words: string): Row[] {
    const label = words || field.trim();
    const folder = splitQuery(query).conds.find((c) => c.key === "folder");
    const out: Row[] = [
      {
        key: "find",
        group: "",
        title: t(folder ? "suggest.find" : "suggest.everywhere", { words: label }),
        detail: folder && condLabel(folder, context).value,
        enter: true,
        pick: () => onrun(query),
      },
    ];
    const from = app.selection.searchedFrom ?? app.list.view;
    const info = !folder && from.kind === "folder" ? app.mailboxes.folder(from.account_id, from.folder) : null;
    if (info) {
      const name = info.role ? roleLabel(info.role) : info.display_name;
      out.push({ key: "folder", group: "", title: t("suggest.inFolder", { folder: name }), pick: () => onrun(withCond(query, "folder", condToken("folder", name, context.lang))) });
    }
    return out;
  }

  function contactRows(words: string): Row[] {
    if (!words) return [];
    return condOptions("from", words.replace(/"/g, ""), context)
      .filter((o) => !o.literal)
      .slice(0, 3)
      .map((o) => ({
        key: `contact:${o.token}`,
        group: "contacts",
        title: t("suggest.from", { name: o.title }),
        detail: o.detail,
        pick: () => onrun(joinQuery("", splitQuery(withCond(query, "from", o.token)).conds)),
      }));
  }

  function letterRows(): Row[] {
    if (found.query !== query) return [];
    return found.letters.map((m) => ({
      key: `letter:${m.id}`,
      group: "letters",
      title: m.subject || t("noSubject"),
      detail: `${addrName(m.from)} · ${listDate(m.date)}`,
      pick: () => onletter(query, m.id),
    }));
  }

  function operatorRows(): Row[] {
    return completions(field, context)
      .filter((c) => c.kind === "operator")
      .slice(0, 3)
      .map((c) => {
        const key = typedOperator(c.token)!.key;
        const title = t(key === "from" ? "search.chip.from" : `search.cond.${key}`);
        return { key: `operator:${c.token}`, group: "operators", title, code: c.token, pick: () => onfill(applyCompletion(field, c)) };
      });
  }

  const rows = $derived.by(() => {
    if (values) return values;
    const { words } = splitQuery(field);
    return [...findRows(words), ...contactRows(words), ...letterRows(), ...operatorRows()];
  });

  const GROUPS = ["", "contacts", "letters", "operators"] as const;
  const groups = $derived(GROUPS.map((id) => ({ id, rows: rows.filter((r) => r.group === id) })).filter((g) => g.rows.length));

  /** The row the keys or the pointer chose; by its key, as rows come and go above it. */
  let chosen = $derived.by((): string | null => {
    void field;
    return null;
  });
  const active = $derived(Math.max(0, rows.findIndex((r) => (chosen ? r.key === chosen : r.exact))));

  export function count(): number {
    return rows.length;
  }

  export function lit(): string | undefined {
    return rows.length ? optionId(active) : undefined;
  }

  export function move(step: 1 | -1) {
    if (!rows.length) return;
    const next = (active + step + rows.length) % rows.length;
    chosen = rows[next].key;
    document.getElementById(optionId(next))?.scrollIntoView?.({ block: "nearest" });
  }

  export function enter(): boolean {
    rows[active]?.pick();
    return rows.length > 0;
  }

  /** Completes the operator, or takes the value: false when Tab is not ours. */
  export function tab(): boolean {
    const row = values || rows[active]?.group === "operators" ? rows[active] : rows.find((r) => r.group === "operators");
    row?.pick();
    return !!row;
  }
</script>

<div role="listbox" id="{uid}-list" aria-label={t("suggest.list")}>
  {#each groups as g (g.id)}
    <div role="group" aria-labelledby={g.id ? `${uid}-${g.id}` : undefined}>
      {#if g.id}<div class="head" id="{uid}-{g.id}">{t(`suggest.${g.id}`)}</div>{/if}
      {#each g.rows as r (r.key)}
        {@const i = rows.indexOf(r)}
        <button
          type="button"
          class="sg"
          class:active={i === active}
          id={optionId(i)}
          role="option"
          aria-selected={i === active}
          tabindex="-1"
          onpointerdown={(e) => e.preventDefault()}
          onpointermove={() => (chosen = r.key)}
          onclick={r.pick}
        >
          <span class="title">{r.title}</span>
          {#if r.code}<code>{r.code}</code>{/if}
          {#if r.detail}<span class="detail">{r.detail}</span>{/if}
          {#if r.enter}<kbd class:alone={!r.detail}>Enter</kbd>{/if}
        </button>
      {/each}
    </div>
  {/each}
</div>

<style>
  .head {
    padding: 6px 10px 2px;
    font-size: 12px;
    color: var(--muted);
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

  .sg.active {
    background: var(--selected);
  }

  .title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  code {
    font-size: 12px;
    background: var(--paper-2);
    border-radius: 4px;
    padding: 1px 5px;
    white-space: nowrap;
  }

  .detail {
    margin-left: auto;
    padding-left: 12px;
    min-width: 0;
    max-width: 55%;
    font-size: 12px;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  kbd {
    flex: none;
    font-size: 11px;
    color: var(--muted);
  }

  kbd.alone {
    margin-left: auto;
  }
</style>
