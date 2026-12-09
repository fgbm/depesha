<script lang="ts">
  import type { PluginContext } from "@depesha/plugin-api";
  import { viewFor } from "./bar";
  import Grid from "./Grid.svelte";

  let { ctx }: { ctx: PluginContext } = $props();

  let width = $state(0);
</script>

<div class="calendar" bind:clientWidth={width}>
  <!-- The first view depends on the width, so the grid waits for it. -->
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
