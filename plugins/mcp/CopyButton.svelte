<script lang="ts">
  import { onDestroy } from "svelte";
  import type { PluginContext, Text } from "@depesha/plugin-api";
  import { S } from "./strings";

  let { ctx, text, what }: { ctx: PluginContext; text: string; what: Text } = $props();

  let done = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let button: HTMLButtonElement;

  export function focus() {
    button.focus();
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
    } catch (e) {
      ctx.fail(e);
      return;
    }
    done = true;
    clearTimeout(timer);
    timer = setTimeout(() => (done = false), 1500);
  }

  onDestroy(() => clearTimeout(timer));
</script>

<button class="btn" type="button" bind:this={button} onclick={copy} aria-label={done ? undefined : ctx.t(what)}>
  {ctx.t(done ? S.copied : S.copy)}
</button>
<span class="sr" aria-live="polite">{done ? ctx.t(S.copied) : ""}</span>

<style>
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
