<script lang="ts">
  import { onDestroy } from "svelte";
  import type { PluginContext } from "@depesha/plugin-api";
  import { calendarConnect, calendarList, type CalendarOf } from "./events";
  import { shade } from "./map";
  import { ready, waiting } from "./status.svelte";
  import { BOXES } from "./strings";

  let { ctx }: { ctx: PluginContext } = $props();

  const APP_PASSWORDS = "https://id.yandex.ru/security/app-passwords";

  type Fault = { kind: string; message: string };

  // The passwords typed live here only: never in the settings, never in a log.
  let typed = $state<Record<string, string>>({});
  let busy = $state<Record<string, boolean>>({});
  let faults = $state<Record<string, Fault | null>>({});
  let lists = $state<Record<string, CalendarOf[] | Fault>>({});
  const rowOf: Record<string, HTMLElement | null> = {};
  const asked = new Set<string>();

  onDestroy(() => (typed = {}));

  const rows = $derived.by(() => {
    const told = [...ready(), ...waiting()];
    return ctx.mail.accounts().flatMap((a) => {
      const status = told.find((s) => s.account_id === a.id);
      return status ? [{ id: a.id, name: a.label?.trim() || a.email, email: a.email, status }] : [];
    });
  });
  const hidden = $derived(ctx.settings.get<Record<string, string[]>>("hidden", {}));

  const fault = (e: unknown): Fault => {
    const f = e as Partial<Fault> | null;
    return { kind: f?.kind ?? "other", message: f?.message ?? String(e) };
  };

  // A check under way brings the list with its answer.
  $effect(() => {
    for (const { id, status } of rows) {
      if (status.kind !== "yandex" || status.state !== "ready" || busy[id] || lists[id] || asked.has(id)) continue;
      asked.add(id);
      calendarList(ctx, id).then(
        (list) => (lists[id] = list),
        (e: unknown) => (lists[id] = fault(e)),
      );
    }
  });

  async function check(id: string) {
    const password = typed[id] ?? "";
    if (busy[id]) return;
    if (!password.trim()) {
      rowOf[id]?.querySelector("input")?.focus();
      return;
    }
    busy[id] = true;
    faults[id] = null;
    const within = () => !!rowOf[id]?.contains(document.activeElement);
    const wasWithin = within();
    try {
      lists[id] = await calendarConnect(ctx, id, password);
      typed[id] = "";
      // The field goes once the row is connected, maybe before this answer, as the backend tells
      // `calendar-changed` first. The focus waits on the row, unless it was moved away meanwhile.
      const lost = !document.activeElement || document.activeElement === document.body;
      if (wasWithin && (lost || within())) rowOf[id]?.focus();
    } catch (e) {
      faults[id] = fault(e);
    } finally {
      busy[id] = false;
    }
  }

  function show(id: string, href: string, on: boolean) {
    const all = ctx.settings.get<Record<string, string[]>>("hidden", {});
    const rest = (all[id] ?? []).filter((h) => h !== href);
    ctx.settings.set("hidden", { ...all, [id]: on ? rest : [...rest, href] });
  }

  // A row holds either the field or the ticks.
  function onRowKey(e: KeyboardEvent & { currentTarget: HTMLElement }) {
    const into = e.currentTarget.querySelector("input");
    if (e.key !== "Enter" || e.target !== e.currentTarget || !into) return;
    e.preventDefault();
    into.focus();
  }

  function onFieldKey(e: KeyboardEvent, id: string) {
    if (e.isComposing) return;
    if (e.key === "Enter") {
      e.preventDefault();
      void check(id);
    } else if (e.key === "Escape") {
      // Esc closes the settings window; in the field it only leaves the field.
      e.preventDefault();
      e.stopPropagation();
      rowOf[id]?.focus();
    }
  }
</script>

<div class="boxes">
  {#each rows as r (r.id)}
    {@const color = ctx.mail.accountColor(r.id)}
    {@const list = lists[r.id]}
    {@const failed = faults[r.id]}
    <!-- A row is a stop of the keyboard, as a row of the settings is; Enter goes into it. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div class="rw" role="group" aria-label={r.name} tabindex="0" bind:this={rowOf[r.id]} onkeydown={onRowKey}>
      <div class="lab">
        <div class="t"><span class="dot" style:--c={color}></span>{r.name}</div>
        <div class="h">{r.email}{r.status.kind === "exchange" ? " · Exchange" : ""}</div>
      </div>
      <div class="c">
        {#if r.status.state === "ready"}
          <span class="state ok">{ctx.t(BOXES.ready)}</span>
          {#if Array.isArray(list)}
            {#each list as c, i (c.href)}
              <label class="tick">
                <input type="checkbox" checked={!(hidden[r.id] ?? []).includes(c.href)} onchange={(e) => show(r.id, c.href, e.currentTarget.checked)} />
                <span class="dot" style:--c={shade(color, i)}></span>{c.name}
              </label>
            {/each}
          {:else if list}
            <span class="h">{ctx.t(BOXES.listFailed, { message: list.message })}</span>
          {/if}
        {:else}
          <span class="state warn">{ctx.t(BOXES.needsPassword)}</span>
          <div class="line">
            <input
              class="input password"
              type="password"
              autocomplete="off"
              placeholder={ctx.t(BOXES.password)}
              aria-label={ctx.t(BOXES.password)}
              bind:value={typed[r.id]}
              onkeydown={(e) => onFieldKey(e, r.id)}
            />
            <button class="btn" type="button" aria-busy={busy[r.id] ? "true" : undefined} onclick={() => check(r.id)}>
              {ctx.t(busy[r.id] ? BOXES.checking : BOXES.check)}
            </button>
          </div>
          {#if failed}
            <div class="h warn" role="alert">{failed.kind === "auth" ? ctx.t(BOXES.wrong) : ctx.t(BOXES.failed, { message: failed.message })}</div>
          {:else if r.status.state === "refused"}
            <div class="h warn">{ctx.t(BOXES.refused)}</div>
          {/if}
          <button class="how" type="button" onclick={() => ctx.openLink(APP_PASSWORDS)}>{ctx.t(BOXES.how)}</button>
        {/if}
      </div>
    </div>
  {:else}
    <p class="muted">{ctx.t(BOXES.none)}</p>
  {/each}
</div>

<style>
  /* The rows of the settings (SettingsRow.svelte), with the controls in a column (03-connect.html, `.c.col`). */
  .boxes {
    container-type: inline-size;
  }

  .rw {
    display: grid;
    grid-template-columns: 250px minmax(0, 1fr);
    gap: 16px;
    align-items: start;
    min-height: 44px;
    padding: 9px 0;
    border-radius: 6px;
    outline: none;
  }

  .rw:focus-visible {
    box-shadow: 0 0 0 2px var(--link);
    background: color-mix(in srgb, var(--link) 6%, transparent);
  }

  .t {
    display: flex;
    align-items: center;
    gap: 8px;
    line-height: 1.35;
  }

  .h {
    margin-top: 2px;
    font-size: 12px;
    line-height: 1.45;
    color: var(--muted);
  }

  .h.warn {
    color: var(--warn);
  }

  .c {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 7px;
    min-width: 0;
  }

  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .state {
    font-size: 12.5px;
    color: var(--muted);
  }

  .state::before {
    content: "";
    display: inline-block;
    width: 7px;
    height: 7px;
    margin-inline-end: 6px;
    border-radius: 50%;
    background: currentColor;
    vertical-align: 1px;
  }

  .state.ok {
    color: var(--ok);
  }

  .state.warn {
    color: var(--warn);
  }

  .dot {
    flex: none;
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--c);
  }

  .password {
    width: 190px;
  }

  .tick {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .how {
    padding: 0;
    border: none;
    background: none;
    color: var(--link);
  }

  .how:focus-visible {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 55%, transparent);
    outline-offset: 2px;
  }

  /* In a narrow window the controls go under the name. */
  @container (max-width: 470px) {
    .rw {
      grid-template-columns: minmax(0, 1fr);
      gap: 5px;
    }
  }
</style>
