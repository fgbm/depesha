<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import type { PluginContext } from "@depesha/plugin-api";
  import CopyButton from "./CopyButton.svelte";
  import { mailboxName } from "./journal";
  import { setups, tabFor } from "./setup";
  import { RIGHTS, rightNames, sendDelay, type Right } from "./state.svelte";
  import { S } from "./strings";

  let { ctx, url, onclose }: { ctx: PluginContext; url: string; onclose: () => void } = $props();

  const accounts = untrack(() => ctx.mail.accounts());
  let name = $state(untrack(() => ctx.t(S.defaultName)));
  let picked = $state<Right[]>(["read"]);
  let chosen = $state<string[]>([]);
  let busy = $state(false);
  // The token lives here and nowhere else: it is not stored, logged or put in the journal.
  let made = $state<{ name: string; rights: Right[]; boxes: string; token: string } | null>(null);
  let tab = $state("claude");
  let field: HTMLInputElement | undefined = $state();
  let command: CopyButton | undefined = $state();

  const rights = $derived(RIGHTS.filter((g) => picked.includes(g.id)).map((g) => g.id));
  const ok = $derived(name.trim() !== "" && chosen.length > 0 && !busy);
  const tabs = $derived(made ? setups(url, made.token, ctx.t) : []);
  const active = $derived(tabs.find((s) => s.id === tab) ?? tabs[0]);
  const delay = $derived(sendDelay(ctx));

  onMount(() => {
    field?.focus();
    field?.select();
  });

  async function submit(e: Event) {
    e.preventDefault();
    if (!ok) return;
    busy = true;
    try {
      const given = name.trim();
      const { token } = await ctx.backend<{ id: string; token: string }>("mcp_connect", { name: given, rights, accounts: $state.snapshot(chosen) });
      const boxes = accounts.filter((a) => chosen.includes(a.id)).map(mailboxName).join(", ");
      made = { name: given, rights, boxes, token };
      tab = tabFor(given);
      await tick();
      command?.focus();
    } catch (err) {
      ctx.fail(err);
    } finally {
      busy = false;
    }
  }

  // A group comes on with the one it needs and goes off with the ones that need it, as the backend stores them.
  function toggle(g: (typeof RIGHTS)[number], on: boolean) {
    if (on) picked = picked.filter((r) => r !== g.id && RIGHTS.find((x) => x.id === r)?.needs !== g.id);
    else picked = [...picked, g.id, ...(g.needs && !picked.includes(g.needs) ? [g.needs] : [])];
  }

  // Esc cancels the first step and leaves the second alone: the token is gone with it.
  function onKey(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    e.stopPropagation();
    e.preventDefault();
    if (!made) onclose();
  }

  function onTabKey(e: KeyboardEvent) {
    const at = tabs.findIndex((s) => s.id === active?.id);
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: tabs.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    const next = tabs[(to + tabs.length) % tabs.length];
    tab = next.id;
    void tick().then(() => document.getElementById(`mcp-tab-${next.id}`)?.focus());
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="form" role="group" aria-label={ctx.t(S.formTitle)} onkeydown={onKey}>
  {#if !made}
    <form onsubmit={submit}>
      <h5>{ctx.t(S.formTitle)}</h5>
      <div class="row">
        <label for="mcp-name">{ctx.t(S.nameField)}</label>
        <input id="mcp-name" class="input" bind:value={name} bind:this={field} autocomplete="off" />
      </div>
      {#snippet right(g: (typeof RIGHTS)[number])}
        {@const always = g.id === "read"}
        {@const on = picked.includes(g.id)}
        <label class="opt">
          <button
            type="button"
            class="sw"
            role="switch"
            value={g.id}
            aria-checked={on}
            aria-label={ctx.t(g.name)}
            aria-describedby={`mcp-right-${g.id}`}
            disabled={always}
            onclick={() => toggle(g, on)}
          ></button>
          <span>
            {ctx.t(g.name)}
            {#if always}<span class="muted small">· {ctx.t(S.always)}</span>{/if}
            <small id={`mcp-right-${g.id}`}>{ctx.t(g.note, { secs: delay })}</small>
          </span>
        </label>
      {/snippet}
      <fieldset>
        <legend>{ctx.t(S.rights)}</legend>
        {#each RIGHTS.filter((g) => !g.danger) as g (g.id)}{@render right(g)}{/each}
        <div role="group" aria-labelledby="mcp-danger" aria-describedby="mcp-danger-note">
          <div class="dz" id="mcp-danger">{ctx.t(S.danger)}</div>
          <p class="dzt" id="mcp-danger-note">{ctx.t(S.dangerNote)}</p>
          {#each RIGHTS.filter((g) => g.danger) as g (g.id)}{@render right(g)}{/each}
        </div>
        <p class="muted small shut">{ctx.t(S.closed)}</p>
      </fieldset>
      <fieldset>
        <legend>{ctx.t(S.mailboxes)} <span class="muted">· {ctx.t(S.mailboxesNote)}</span></legend>
        {#each accounts as a (a.id)}
          <label class="opt">
            <input type="checkbox" name="mcp-box" value={a.id} bind:group={chosen} />
            <span>{mailboxName(a)} <span class="muted">· {a.email}</span></span>
          </label>
        {/each}
      </fieldset>
      <div class="warn">
        <span aria-hidden="true">⚠</span>
        <span><b>{ctx.t(S.warnTitle)}</b> {ctx.t(S.warnText)}</span>
      </div>
      <div class="acts">
        <button class="btn primary" type="submit" disabled={!ok}>{ctx.t(S.submit)}</button>
        <button class="btn ghost" type="button" onclick={onclose}>{ctx.t(S.cancel)}</button>
        <span class="grow"></span>
        {#if chosen.length === 0}<span class="muted small">{ctx.t(S.chooseMailbox)}</span>{/if}
      </div>
    </form>
  {:else}
    <h5>{ctx.t(S.connected, { name: made.name })}</h5>
    <p class="muted small first">{#each rightNames(ctx, made.rights) as r, i (r.id)}{i ? ", " : ""}<span class:wn={r.danger}>{r.name}</span>{/each} · {made.boxes}</p>
    <h5>{ctx.t(S.token)}</h5>
    <div class="tok">
      <input class="input" readonly value={made.token} aria-label={ctx.t(S.token)} />
      <CopyButton {ctx} text={made.token} what={S.copyToken} />
    </div>
    <p class="small once"><b>{ctx.t(S.tokenOnce)}</b> {ctx.t(S.tokenLost)}</p>
    <h5>{ctx.t(S.command)}</h5>
    <div class="tabs" role="tablist" aria-label={ctx.t(S.tabs)}>
      {#each tabs as s (s.id)}
        <button
          class="tab"
          type="button"
          role="tab"
          id={`mcp-tab-${s.id}`}
          aria-selected={s.id === active?.id}
          aria-controls="mcp-panel"
          tabindex={s.id === active?.id ? 0 : -1}
          onclick={() => (tab = s.id)}
          onkeydown={onTabKey}>{s.title}</button
        >
      {/each}
    </div>
    {#if active}
      <div id="mcp-panel" role="tabpanel" aria-labelledby={`mcp-tab-${active.id}`}>
        {#if active.note}<p class="muted small">{active.note}</p>{/if}
        <div class="code">
          <pre>{active.text}</pre>
          <div class="copy"><CopyButton bind:this={command} {ctx} text={active.text} what={S.copySetup} /></div>
        </div>
      </div>
    {/if}
    <div class="acts"><button class="btn primary" type="button" onclick={onclose}>{ctx.t(S.done2)}</button></div>
  {/if}
</div>

<style>
  .form {
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 4px 14px 14px;
    margin-top: 10px;
  }

  h5 {
    margin: 10px 0 4px;
    font-size: 13px;
    font-weight: 600;
  }

  .small {
    font-size: 12px;
  }

  .first {
    margin-top: 0;
  }

  /* The 16 px before «Ящики» is here: WebKit and Blink ignore the top margin of a legend. */
  .shut {
    margin: 8px 8px 16px;
    line-height: 1.45;
  }

  .row {
    display: flex;
    gap: 10px;
    align-items: center;
    margin: 8px 0;
  }

  .row label {
    width: 70px;
    color: var(--muted);
  }

  .row .input {
    flex: 1;
  }

  fieldset {
    border: none;
    margin: 0;
    padding: 0;
  }

  legend {
    padding: 0;
    margin: 10px 0 4px;
    font-size: 13px;
    font-weight: 600;
  }

  legend .muted {
    font-weight: 400;
  }

  .opt {
    display: flex;
    gap: 9px;
    align-items: flex-start;
    padding: 6px 8px;
    border-radius: 6px;
    line-height: 1.4;
  }

  .opt small {
    display: block;
    color: var(--muted);
    font-size: 12px;
  }

  .dz {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 12px 8px 2px;
    color: var(--warn);
    font-weight: 600;
    font-size: 12.5px;
  }

  .dz::after {
    content: "";
    flex: 1;
    border-top: 1px solid color-mix(in srgb, var(--warn) 35%, var(--paper));
  }

  .dzt {
    margin: 0 8px 4px;
    font-size: 12px;
    line-height: 1.45;
    color: var(--warn);
  }

  .wn {
    color: var(--warn);
  }

  /* The look of the core's settings switch, which a plugin cannot import. */
  .sw {
    position: relative;
    flex: none;
    width: 36px;
    height: 20px;
    margin-top: 1px;
    padding: 0;
    border: none;
    border-radius: 10px;
    background: color-mix(in srgb, var(--muted) 45%, var(--paper));
    cursor: pointer;
    transition: background 0.12s;
  }

  .sw::after {
    content: "";
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgb(0 0 0 / 30%);
    transition: left 0.12s;
  }

  .sw[aria-checked="true"] {
    background: var(--accent);
  }

  .sw[aria-checked="true"]::after {
    left: 18px;
  }

  .sw:disabled {
    cursor: default;
    opacity: 0.55;
  }

  .sw:focus-visible {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 55%, transparent);
    outline-offset: 2px;
  }

  .warn {
    display: flex;
    gap: 10px;
    padding: 9px 12px;
    margin: 10px 0;
    border-radius: 8px;
    border: 1px solid color-mix(in srgb, var(--warn) 35%, var(--paper));
    background: color-mix(in srgb, var(--warn) 10%, var(--paper));
    line-height: 1.5;
    font-size: 13px;
  }

  .warn b {
    color: var(--warn);
  }

  .acts {
    display: flex;
    gap: 8px;
    margin-top: 12px;
    align-items: center;
  }

  .grow {
    flex: 1;
  }

  .tok {
    display: flex;
    gap: 8px;
    align-items: center;
  }

  .tok .input {
    flex: 1;
    font-family: var(--mono);
    font-size: 12.5px;
  }

  .once {
    color: var(--warn);
  }

  .tabs {
    display: flex;
    gap: 2px;
    flex-wrap: wrap;
    margin-top: 8px;
    border-bottom: 1px solid var(--line);
  }

  .tab {
    border: none;
    background: none;
    padding: 6px 11px;
    border-radius: 6px 6px 0 0;
    color: var(--muted);
    border-bottom: 2px solid transparent;
  }

  .tab[aria-selected="true"] {
    color: var(--ink);
    font-weight: 600;
    border-bottom-color: var(--accent);
  }

  .code {
    position: relative;
    margin: 8px 0;
    background: var(--side);
    color: var(--side-ink);
    border-radius: 8px;
    padding: 10px 12px;
    font-family: var(--mono);
    font-size: 12px;
    line-height: 1.55;
  }

  .code pre {
    margin: 0;
    padding-right: 110px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font: inherit;
    user-select: text;
  }

  .copy {
    position: absolute;
    right: 8px;
    top: 8px;
    font-family: var(--font);
  }

  .copy :global(.btn) {
    font-size: 12px;
    padding: 2px 9px;
    background: var(--side-2);
    border-color: var(--side-muted);
    color: var(--side-ink);
  }
</style>
