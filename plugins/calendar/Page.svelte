<script lang="ts">
  import type { PluginContext } from "@depesha/plugin-api";
  import { viewFor } from "./bar";
  import Grid from "./Grid.svelte";

  let { ctx }: { ctx: PluginContext } = $props();

  // The last width measured: a page hidden later measures 0 and keeps its grid and view.
  let width = $state(0);
</script>

<div class="calendar" bind:clientWidth={null, (w) => w && (width = w)}>
  <!-- The first view depends on the width, so the grid waits for the first measurement. -->
  {#if width}
    <Grid {ctx} view={viewFor(width)} />
  {/if}
</div>

<style>
  .calendar {
    height: 100%;
    min-height: 0;
  }
</style>
