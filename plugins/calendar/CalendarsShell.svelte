<script lang="ts">
  import type { PluginContext } from "@depesha/plugin-api";

  let { ctx }: { ctx: PluginContext } = $props();

  // The group loads when the plugin's page of the settings opens, not with the app.
  const loading = import("./CalendarsSettings.svelte");
</script>

{#await loading then { default: Settings }}
  <Settings {ctx} />
{/await}
