<script lang="ts">
  import type { PluginContext } from "@depesha/plugin-api";
  import { rangeTitle, showsToday, stepFrom, viewFor, type Range } from "./bar";
  import { S } from "./strings";

  let { ctx }: { ctx: PluginContext } = $props();

  // The grid brings the library and its stylesheet: they load when the page opens, not with the app.
  const loading = import("./Grid.svelte");

  let width = $state(0);
  let range = $state<Range | null>(null);
  let date = $state<Date | undefined>();
  const view = $derived(viewFor(width));
</script>

<div class="calendar" bind:clientWidth={width}>
  <div class="bar">
    <h2 aria-live="polite">{range ? rangeTitle(range, ctx.lang()) : ""}</h2>
    <button class="btn" type="button" disabled={!range || showsToday(range)} onclick={() => (date = new Date())}>{ctx.t(S.today)}</button>
    <button class="btn" type="button" aria-label={ctx.t(S.back)} title={ctx.t(S.back)} disabled={!range} onclick={() => range && (date = stepFrom(range, -1))}>‹</button>
    <button class="btn" type="button" aria-label={ctx.t(S.forward)} title={ctx.t(S.forward)} disabled={!range} onclick={() => range && (date = stepFrom(range, 1))}>›</button>
  </div>
  <!-- The first view depends on the width, so the grid waits for it. -->
  {#if width}
    {#await loading then { default: Grid }}
      <Grid {ctx} {view} {date} onrange={(r: Range) => (range = r)} />
    {:catch e}
      <p class="muted broken" role="alert">{ctx.t(S.broken, { message: String(e) })}</p>
    {/await}
  {/if}
</div>

<style>
  .calendar {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }

  .bar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 10px 14px;
  }

  h2 {
    min-width: 0;
    margin: 0 auto 0 4px;
    font-size: 16px;
    font-weight: 700;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .broken {
    margin: 0;
    padding: 0 18px;
    font-size: 12.5px;
  }
</style>
