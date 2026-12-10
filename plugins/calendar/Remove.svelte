<script lang="ts">
  import Trash from "@lucide/svelte/icons/trash-2";
  import type { PluginContext } from "@depesha/plugin-api";
  import type { Event } from "./events";
  import { isGone } from "./removable";
  import { REMOVE, removeMeeting } from "./remove";

  let { ctx, event }: { ctx: PluginContext; event: Event } = $props();
</script>

<!-- No key in a letter: Delete there deletes the letter (decision 5.1 Б). -->
{#if isGone(event)}
  <span class="gone">{ctx.t(REMOVE.gone)}</span>
{:else}
  <button class="btn" type="button" onclick={() => removeMeeting(ctx, event)}><Trash size={14} /> {ctx.t(REMOVE.remove)}</button>
{/if}

<style>
  /* In the row of the card's actions (MeetingCard.svelte, `.cal-a`), in the size of its answer told. */
  .gone {
    color: var(--muted);
    font-size: 13px;
  }
</style>
