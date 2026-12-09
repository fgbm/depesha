<script lang="ts">
  import type { PluginContext } from "@depesha/plugin-api";
  import { SHELL } from "./shell";

  let { ctx }: { ctx: PluginContext } = $props();

  // The page, its library and its strings load when the page opens, not with the app.
  const loading = import("./Page.svelte");
</script>

{#await loading then { default: Page }}
  <Page {ctx} />
{:catch e}
  <p class="muted broken" role="alert">{ctx.t(SHELL.broken, { message: String(e) })}</p>
{/await}

<style>
  .broken {
    margin: 0;
    padding: 10px 18px;
    font-size: 12.5px;
  }
</style>
