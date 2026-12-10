<script lang="ts">
  import type { PluginContext } from "@depesha/plugin-api";
  import type { Event } from "./events";

  let { ctx, event }: { ctx: PluginContext; event: Event } = $props();

  // The button and its strings load with the first card of a cancelled meeting, not with the app.
  const loading = import("./Remove.svelte");
</script>

{#await loading then { default: Remove }}
  <Remove {ctx} {event} />
{/await}
