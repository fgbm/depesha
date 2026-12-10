<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import type { PluginContext } from "@depesha/plugin-api";
  import { calendarAllow, calendarConnect, calendarList, oauthCancel, type CalendarOf, type Kind } from "./events";
  import { shade } from "./map";
  import { ready, waiting } from "./status.svelte";
  import { BOXES } from "./strings";

  let { ctx }: { ctx: PluginContext } = $props();
  const uid = $props.id();

  const APP_PASSWORDS = "https://id.yandex.ru/security/app-passwords";

  type Fault = { kind: string; message: string };

  // The passwords typed live here only: never in the settings, never in a log.
  let typed = $state<Record<string, string>>({});
  let busy = $state<Record<string, boolean>>({});
  // A connected row says its failure in place of the list, so these serve the other rows only.
  let faults = $state<Record<string, Fault | null>>({});
  let lists = $state<Record<string, CalendarOf[] | Fault>>({});
  const rowOf: Record<string, HTMLElement | null> = {};
  const cancelOf: Record<string, HTMLElement | null> = {};
  const asked = new Set<string>();
  // `oauth_cancel` ends every wait for the browser, so one Google wait runs at a time. Its end is
  // `auth` whoever cancels it, the wizard too: only `stopped` tells the user's own «Отмена».
  let consenting: string | null = null;
  let stopped = false;

  onDestroy(() => {
    typed = {};
    // Else the backend waits ten minutes and holds one of its three loopback ports.
    if (consenting) oauthCancel(ctx).catch(() => {});
  });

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

  // A check or a consent under way brings the list with its answer, or the failure that stands in
  // for it: asked again, it would only fail again. A row connected meanwhile drops the failure of
  // its field.
  $effect(() => {
    for (const { id, status } of rows) {
      if (status.state === "ready" && faults[id]) faults[id] = null;
      if (status.kind === "exchange" || status.state !== "ready" || busy[id] || lists[id] || asked.has(id)) continue;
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

  // A Google mailbox's calendar is allowed on Google's page in the browser. The backend keeps the
  // token and tells `calendar-changed` before it asks the calendars, so a row connected by the end
  // failed on its list, not on the access. The status may still come after the failure: the list
  // of an earlier access goes, and the row connected then asks its own.
  async function allow(id: string) {
    if (consenting) {
      cancelOf[consenting]?.focus();
      return;
    }
    delete lists[id];
    asked.delete(id);
    consenting = id;
    busy[id] = true;
    faults[id] = null;
    await tick();
    cancelOf[id]?.focus();
    try {
      lists[id] = await calendarAllow(ctx, id);
    } catch (e) {
      const f = fault(e);
      if (rows.find((r) => r.id === id)?.status.state === "ready") lists[id] = f;
      else if (!stopped || f.kind !== "auth") faults[id] = f;
    } finally {
      // «Отмена» goes with the wait. The focus waits on the row, unless it was moved away meanwhile.
      const lost = !document.activeElement || document.activeElement === document.body;
      if (lost || rowOf[id]?.contains(document.activeElement)) rowOf[id]?.focus();
      busy[id] = false;
      consenting = null;
      stopped = false;
    }
  }

  const cancel = () => {
    stopped = true;
    return oauthCancel(ctx).catch((e: unknown) => ctx.fail(e));
  };

  function wording(kind: Kind, f: Fault): string {
    if (kind === "yandex") return f.kind === "auth" ? ctx.t(BOXES.wrong) : ctx.t(BOXES.failed, { message: f.message });
    return f.kind === "bad-request" ? f.message : ctx.t(BOXES.notAllowed, { message: f.message });
  }

  function show(id: string, href: string, on: boolean) {
    const all = ctx.settings.get<Record<string, string[]>>("hidden", {});
    const rest = (all[id] ?? []).filter((h) => h !== href);
    ctx.settings.set("hidden", { ...all, [id]: on ? rest : [...rest, href] });
  }

  type Row = (typeof rows)[number];
  const asking = (r: Row) => r.status.kind === "google" && !!busy[r.id];

  // A row holds the field, the ticks or the button that asks Google.
  function onRowKey(e: KeyboardEvent & { currentTarget: HTMLElement }, r: Row) {
    if (e.isComposing) return;
    if (e.key === "Escape" && asking(r)) {
      // Esc closes the settings window; while Google is asked it only stops the wait.
      e.preventDefault();
      e.stopPropagation();
      void cancel();
      return;
    }
    if (e.key !== "Enter" || e.target !== e.currentTarget) return;
    const into = e.currentTarget.querySelector("input");
    if (asking(r)) cancelOf[r.id]?.focus();
    else if (into) into.focus();
    else if (r.status.kind === "google" && r.status.state !== "ready") void allow(r.id);
    else return;
    e.preventDefault();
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
    <div
      class="rw"
      role="group"
      aria-label={r.name}
      aria-busy={asking(r) ? "true" : undefined}
      tabindex="0"
      bind:this={rowOf[r.id]}
      onkeydown={(e) => onRowKey(e, r)}
    >
      <div class="lab">
        <div class="t"><span class="dot" style:--c={color}></span>{r.name}</div>
        <div class="h">{r.email}{r.status.kind === "exchange" ? " · Exchange" : ""}</div>
      </div>
      <div class="c">
        {#if asking(r)}
          <div class="line">
            <span class="sm" id="{uid}-wait">{ctx.t(BOXES.waiting)}</span>
            <button class="link" type="button" aria-describedby="{uid}-wait" bind:this={cancelOf[r.id]} onclick={cancel}>{ctx.t(BOXES.cancel)}</button>
          </div>
        {:else if r.status.state === "ready"}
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
        {:else if r.status.kind === "google"}
          <span class="state warn">{ctx.t(BOXES.needsAccess)}</span>
          <div class="line">
            <button class="btn" type="button" onclick={() => allow(r.id)}>{ctx.t(BOXES.allow)}</button>
          </div>
          {#if failed}
            <div class="h warn" role="alert">{wording(r.status.kind, failed)}</div>
          {:else if r.status.state === "refused"}
            <div class="h warn">{ctx.t(BOXES.revoked)}</div>
          {/if}
          <span class="sm">{ctx.t(BOXES.inBrowser)}</span>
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
            <div class="h warn" role="alert">{wording(r.status.kind, failed)}</div>
          {:else if r.status.state === "refused"}
            <div class="h warn">{ctx.t(BOXES.refused)}</div>
          {/if}
          <button class="link" type="button" onclick={() => ctx.openLink(APP_PASSWORDS)}>{ctx.t(BOXES.how)}</button>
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

  .sm {
    font-size: 12px;
    line-height: 1.45;
    color: var(--muted);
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

  .link {
    padding: 0;
    border: none;
    background: none;
    color: var(--link);
  }

  .link:focus-visible {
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
