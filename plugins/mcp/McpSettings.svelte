<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { PluginContext } from "@depesha/plugin-api";
  import ConnectForm from "./ConnectForm.svelte";
  import CopyButton from "./CopyButton.svelte";
  import { ago, mailboxName, result, what } from "./journal";
  import { delayWithin, LEAST_DELAY, mcp, MOST_DELAY, refresh, rightNames, sendDelay, type Client } from "./state.svelte";
  import { S } from "./strings";
  import { undo } from "./toasts";

  let { ctx }: { ctx: PluginContext } = $props();

  let adding = $state(false);
  let typed = $state<string | null>(null);
  let list: HTMLElement | undefined = $state();
  let connect: HTMLButtonElement | undefined = $state();
  let journal: HTMLElement | undefined = $state();

  const view = $derived(mcp.view);
  const port = $derived(typed ?? String((view?.port ?? 25142) + 1));
  const portOk = $derived(/^\d+$/.test(port) && Number(port) >= 1024 && Number(port) <= 65535);
  const time = $derived(new Intl.DateTimeFormat(ctx.lang(), { hour: "2-digit", minute: "2-digit" }));
  const delay = $derived(sendDelay(ctx));

  onMount(() => {
    refresh(ctx).catch((e) => ctx.fail(e));
  });

  function boxes(c: Client): string {
    const known = ctx.mail.accounts();
    const names = c.accounts.map((id) => known.find((a) => a.id === id)).filter((a) => a !== undefined).map(mailboxName);
    return names.length ? ` · ${names.join(", ")}` : "";
  }

  const seen = (c: Client) => (c.seen_at === null ? ctx.t(S.neverSeen) : ctx.t(S.seen, { ago: ago(c.seen_at, Date.now() / 1000, ctx) }));
  const boxOf = (id: string | null) => {
    const a = id === null ? undefined : ctx.mail.accounts().find((x) => x.id === id);
    return a ? mailboxName(a) : ctx.t(S.noMailbox);
  };

  async function apply() {
    if (!portOk) return;
    try {
      await ctx.backend("mcp_port", { port: Number(port) });
      typed = null;
      if (view && view.clients.length > 0) ctx.toast(ctx.t(S.portChanged));
      await refresh(ctx);
    } catch (e) {
      ctx.fail(e);
      return;
    }
    // The panel with the field is gone when the new port works: the focus fell to the page.
    await tick();
    if (!document.activeElement || document.activeElement === document.body) connect?.focus();
  }

  // A delay out of bounds is brought to the nearest one, and the field shows what is kept; a slip of the keys keeps the old one.
  function setDelay(field: HTMLInputElement) {
    const typed = field.value.trim() === "" ? NaN : Number(field.value);
    const secs = Number.isFinite(typed) ? delayWithin(typed) : delay;
    if (secs !== delay) ctx.settings.set("sendDelay", secs);
    field.value = String(secs);
  }

  async function revoke(c: Client, at: number) {
    try {
      await ctx.backend("mcp_revoke", { id: c.id });
      ctx.toast(ctx.t(S.revoked, { name: c.name }));
      await refresh(ctx);
    } catch (e) {
      ctx.fail(e);
      return;
    }
    await tick();
    const left = list?.querySelectorAll<HTMLButtonElement>("[data-revoke]") ?? [];
    (left.length ? left[Math.min(at, left.length - 1)] : connect)?.focus();
  }

  async function takeBack(button: HTMLButtonElement, id: number) {
    const all = () => [...(journal?.querySelectorAll<HTMLButtonElement>("[data-undo]") ?? [])];
    const at = all().indexOf(button);
    await undo(ctx, id);
    await tick();
    if (button.isConnected) return;
    const left = all();
    (left[at] ?? left[at - 1] ?? journal?.querySelector("summary"))?.focus();
  }

  async function closeForm() {
    adding = false;
    await tick();
    connect?.focus();
  }
</script>

{#if view}
  {#if view.status === "busy" || view.status === "failed"}
    <div class="srv bad" role="alert">
      <span class="grow">
        <i class="dot"></i>
        {#if view.status === "busy"}
          <b>{ctx.t(S.busy, { port: view.port })}</b><br />
          <span class="muted small">{ctx.t(S.busyHint)}</span>
        {:else}
          <b>{ctx.t(S.failed, { error: view.error ?? "" })}</b>
        {/if}
      </span>
      {#if view.status === "busy" || view.status === "failed"}
        <label class="muted" for="mcp-port">{ctx.t(S.port)}</label>
        <input
          id="mcp-port"
          class="input port"
          inputmode="numeric"
          value={port}
          oninput={(e) => (typed = e.currentTarget.value)}
          onkeydown={(e) => e.key === "Enter" && (e.preventDefault(), apply())}
        />
        <button class="btn primary" type="button" disabled={!portOk} onclick={apply}>{ctx.t(S.apply)}</button>
      {/if}
    </div>
  {:else}
    <div class="srv">
      <span class="grow">
        <i class="dot" class:idle={view.status === "off"}></i>
        {#if view.status === "running"}{ctx.t(S.running)} · <code>{view.url}</code>{:else}{ctx.t(S.starting)}{/if}
      </span>
      {#if view.status === "running"}<CopyButton {ctx} text={view.url} what={S.copyAddress} />{/if}
    </div>
  {/if}

  <div class="delay">
    <div>
      <label for="mcp-delay">{ctx.t(S.delayLabel)}</label>
      <div class="muted small hint" id="mcp-delay-note">{ctx.t(S.delayNote)}</div>
    </div>
    <div class="secs">
      <input
        id="mcp-delay"
        class="input"
        inputmode="numeric"
        min={LEAST_DELAY}
        max={MOST_DELAY}
        autocomplete="off"
        spellcheck="false"
        aria-describedby="mcp-delay-note"
        value={delay}
        onchange={(e) => setDelay(e.currentTarget)}
        onkeydown={(e) => e.key === "Enter" && (e.preventDefault(), setDelay(e.currentTarget))}
      />
      <span class="muted">{ctx.t(S.seconds)}</span>
    </div>
  </div>

  {#if view.clients.length === 0}
    {#if !adding}<div class="empty"><b>{ctx.t(S.emptyTitle)}</b><br />{ctx.t(S.emptyText)}</div>{/if}
  {:else}
    <div class="list" bind:this={list}>
      {#each view.clients as c, i (c.id)}
        <div class="ag">
          <div class="t">
            <b>{c.name}</b><small>{#each rightNames(ctx, c.rights) as r, i (r.id)}{i ? ", " : ""}<span class:wn={r.danger}>{r.name}</span>{/each}{boxes(c)}</small>
          </div>
          <span class="muted small">{seen(c)}</span>
          <button class="btn ghost" type="button" data-revoke onclick={() => revoke(c, i)}>{ctx.t(S.revoke)}</button>
        </div>
      {/each}
    </div>
  {/if}

  {#if adding}
    <ConnectForm {ctx} url={view.url} onclose={closeForm} />
  {:else}
    <div class="acts" class:center={view.clients.length === 0}>
      <button class="btn" class:primary={view.clients.length === 0} type="button" bind:this={connect} onclick={() => (adding = true)}>
        {ctx.t(S.connect)}
      </button>
    </div>
  {/if}

  {#if view.journal.length === 0}
    <div class="jr empty-journal">{ctx.t(S.journal)} <span class="muted">· {ctx.t(S.journalEmpty)}</span></div>
  {:else}
    <details class="jr" bind:this={journal}>
      <summary>{ctx.t(S.journal)} <small class="muted">· {ctx.t(S.journalNote, { count: ctx.plural(view.journal.length, S.entries) })}</small></summary>
      <table>
        <thead>
          <tr>
            <th scope="col">{ctx.t(S.colTime)}</th><th scope="col">{ctx.t(S.colAgent)}</th><th scope="col">{ctx.t(S.colDid)}</th>
            <th scope="col">{ctx.t(S.colMailbox)}</th><th scope="col">{ctx.t(S.colResult)}</th>
          </tr>
        </thead>
        <tbody>
          {#each view.journal as e (e.id)}
            <tr>
              <td>{time.format(new Date(e.at * 1000))}</td><td>{e.client}</td><td>{what(e, ctx)}</td><td>{boxOf(e.mailbox)}</td><td>
                {result(e.outcome, ctx)}
                {#if e.undo !== null}
                  {@const id = e.undo}
                  <button
                    class="undo"
                    type="button"
                    data-undo
                    aria-label={ctx.t(S.undoLabel, { what: what(e, ctx) })}
                    onclick={(ev) => takeBack(ev.currentTarget, id)}>{ctx.t(S.undo)}</button
                  >
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </details>
  {/if}
{:else}
  <p class="muted">{ctx.t(S.starting)}</p>
{/if}

<style>
  .small {
    font-size: 12px;
  }

  .grow {
    flex: 1;
    min-width: 150px;
  }

  .srv {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    padding: 8px 12px;
    margin: 8px 0;
    border: 1px solid var(--line);
    border-radius: 8px;
  }

  .srv.bad {
    background: color-mix(in srgb, var(--bad) 8%, var(--paper));
    border-color: color-mix(in srgb, var(--bad) 35%, var(--paper));
  }

  .dot {
    display: inline-block;
    width: 9px;
    height: 9px;
    margin-right: 6px;
    border-radius: 50%;
    background: var(--ok);
  }

  .dot.idle {
    background: var(--muted);
  }

  .bad .dot {
    background: var(--bad);
  }

  .port {
    width: 84px;
  }

  /* The grid of the core's settings rows: the name takes 250 px, the field stands at its right. */
  .delay {
    display: grid;
    grid-template-columns: 250px minmax(0, 1fr);
    gap: 16px;
    align-items: start;
    padding: 9px 0;
    margin-top: 4px;
  }

  .hint {
    margin-top: 2px;
    line-height: 1.45;
  }

  .secs {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .secs input {
    width: 72px;
    padding: 4px 8px;
    font-size: 13px;
    text-align: right;
  }

  .list {
    border-top: 1px solid var(--line);
    margin-top: 6px;
  }

  .ag {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 2px;
    border-bottom: 1px solid var(--line);
  }

  .t {
    flex: 1;
    min-width: 0;
    line-height: 1.35;
  }

  .t small {
    display: block;
    color: var(--muted);
    font-size: 12px;
  }

  .wn {
    color: var(--warn);
  }

  .ag > .muted {
    white-space: nowrap;
  }

  .empty {
    text-align: center;
    color: var(--muted);
    padding: 22px 10px;
    margin: 10px 0;
    border: 1px dashed var(--line);
    border-radius: 8px;
    line-height: 1.5;
  }

  .empty b {
    color: var(--ink);
  }

  .acts {
    display: flex;
    margin-top: 12px;
  }

  .acts.center {
    justify-content: center;
  }

  .jr {
    margin-top: 12px;
    border-top: 1px solid var(--line);
  }

  summary {
    padding: 8px 2px;
    cursor: pointer;
  }

  .empty-journal {
    padding: 8px 2px;
  }

  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 12.5px;
  }

  th,
  td {
    text-align: left;
    padding: 5px 6px;
    border-bottom: 1px solid var(--line);
    vertical-align: top;
  }

  .undo {
    margin-left: 6px;
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
    color: var(--link);
    cursor: pointer;
  }

  .undo:hover {
    text-decoration: underline;
  }

  .undo:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }

  th {
    color: var(--muted);
    font-weight: 400;
    font-size: 12px;
  }
</style>
