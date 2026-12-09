<script lang="ts">
  import TriangleAlert from "@lucide/svelte/icons/triangle-alert";
  import { untrack } from "svelte";
  import type { MeetingAt, PluginContext } from "@depesha/plugin-api";
  import { eventsBetween, type Event } from "./events";
  import { clash, NOTE } from "./overlap";

  let { ctx, at }: { ctx: PluginContext; at: MeetingAt } = $props();

  // The card hands new props each time it redraws, `ctx` too: the calendar is asked again only for
  // another time, so the line neither blinks nor costs Exchange another request.
  const start = $derived(at.start);
  const end = $derived(at.end);
  let events = $state.raw<Event[]>([]);
  const line = $derived(clash(events, at, ctx));

  $effect(() => {
    const [from, to] = [start, end];
    let gone = false;
    events = [];
    untrack(() => eventsBetween(ctx, from, to)).then(
      (span) => {
        if (!gone) events = span.events;
      },
      // A calendar that did not answer, in whole or one mailbox of it, is the grid's to tell about:
      // the card only shows fewer meetings or no line.
      () => {},
    );
    return () => {
      gone = true;
    };
  });
</script>

{#if line}
  <div class="clash">
    <TriangleAlert size={14} />
    <span>{ctx.t(NOTE.at)} <b>{line.title}</b>, {line.time}{line.more ? ` ${line.more}` : ""}</span>
  </div>
{/if}

<style>
  /* A row of the card (MeetingCard.svelte, `.cr`): its spacing, size and muted icon. */
  .clash {
    display: flex;
    gap: 7px;
    align-items: baseline;
    margin-top: 4px;
    font-size: 13px;
    line-height: 1.4;
  }

  .clash :global(svg) {
    color: var(--muted);
    align-self: center;
    flex: none;
  }

  b {
    font-weight: 600;
  }
</style>
