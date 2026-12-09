<script lang="ts">
  import type { MeetingAt, PluginContext } from "@depesha/plugin-api";

  let { ctx, at }: { ctx: PluginContext; at: MeetingAt } = $props();

  // The line and what it reads load with the first card that needs them, not with the app.
  const loading = import("./OverlapNote.svelte");
</script>

{#await loading then { default: Note }}
  <Note {ctx} {at} />
{/await}
