<script lang="ts">
  import Trash from "@lucide/svelte/icons/trash-2";
  import { tick, untrack } from "svelte";
  import type { PluginContext } from "@depesha/plugin-api";
  import type { Event } from "./events";
  import { isGone } from "./removable";
  import { REMOVE, removeMeeting } from "./remove";

  let { ctx, event }: { ctx: PluginContext; event: Event } = $props();

  let button = $state<HTMLButtonElement | null>(null);
  let line = $state<HTMLElement | null>(null);
  const removed = $derived(isGone(event));

  // The button and the line take each other's place as the meeting goes and as an undo brings it
  // back. The focus of the one that goes passes to the other, not to the body. Read before the swap.
  $effect.pre(() => {
    const now = removed;
    const going = untrack(() => (now ? button : line));
    if (!going || document.activeElement !== going) return;
    void tick().then(() => (now ? line : button)?.focus());
  });
</script>

<!-- No key in a letter: Delete there deletes the letter (decision 5.1 Б). -->
{#if removed}
  <span class="gone" tabindex="-1" bind:this={line}>{ctx.t(REMOVE.gone)}</span>
{:else}
  <button class="btn" type="button" bind:this={button} onclick={() => removeMeeting(ctx, event)}><Trash size={14} /> {ctx.t(REMOVE.remove)}</button>
{/if}

<style>
  /* The size of the answer told in the same row of the card (`.you` in MeetingCard.svelte). */
  .gone {
    color: var(--muted);
    font-size: 13px;
  }
</style>
