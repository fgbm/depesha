<script lang="ts">
  import { Calendar, TimeGrid } from "@event-calendar/core";
  import type { Lang, PluginContext, WorkTime } from "@depesha/plugin-api";
  import { onDestroy, onMount, untrack } from "svelte";
  import type { GridView, Range } from "./bar";
  import { eventsBetween, type Failed } from "./events";
  import { latest } from "./loader";
  import { shown } from "./map";
  import { S } from "./strings";

  let { ctx, view, date, onrange }: { ctx: PluginContext; view: GridView; date: Date | undefined; onrange: (range: Range) => void } = $props();

  let failed = $state<Failed[]>([]);
  // Until the list of mailboxes comes, nothing is said about Exchange.
  let exchange = $state(true);

  const loader = latest(
    (from, to) => eventsBetween(ctx, from, to),
    (span) => {
      options.events = shown(span.events, (id) => ctx.mail.accountColor(id), ctx.lang());
      failed = span.failed;
    },
    (e) => ctx.fail(e),
  );
  onDestroy(() => loader.stop());

  onMount(() => {
    ctx
      .backend<{ ews?: unknown }[]>("accounts")
      .then((list) => (exchange = list.some((a) => a.ews)))
      .catch(() => {
        // The line only explains an empty grid; the grid itself does not need the list.
      });
  });

  const dayHeader = (lang: Lang) => (d: Date) => {
    const weekday = new Intl.DateTimeFormat(lang, { weekday: "short" }).format(d);
    return `${weekday.charAt(0).toUpperCase()}${weekday.slice(1)} ${d.getDate()}`;
  };

  // The library names the columns `ec-sun` … `ec-sat`, Sunday first; the user's days are ISO, Monday 1.
  const theme = (work: WorkTime) => (t: Calendar.Theme) => ({
    ...t,
    weekdays: (t.weekdays as string[]).map((cls, i) => (work.days.includes(i || 7) ? cls : `${cls} off`)),
  });

  const scrollTime = (work: WorkTime) => work.day.h * 3600 + work.day.m * 60;

  const name = (id: string) => {
    const a = ctx.mail.accounts().find((x) => x.id === id);
    return a?.label?.trim() || a?.email || id;
  };

  let options: Calendar.Options = $state(
    untrack(() => ({
      view,
      date,
      locale: ctx.lang(),
      firstDay: 1,
      headerToolbar: { start: "", center: "", end: "" },
      buttonText: (texts: Calendar.ButtonTextMapping) => ({ ...texts, today: ctx.t(S.today), prev: ctx.t(S.back), next: ctx.t(S.forward) }),
      height: "100%",
      nowIndicator: true,
      scrollTime: scrollTime(ctx.workTime()),
      theme: theme(ctx.workTime()),
      dayHeaderFormat: dayHeader(ctx.lang()),
      events: [],
      datesSet: ({ start, end }: Calendar.DatesSetInfo) => {
        onrange({ start, end });
        loader.range(Math.floor(start.getTime() / 1000), Math.floor(end.getTime() / 1000));
      },
    })),
  );

  $effect(() => {
    options.view = view;
  });
  $effect(() => {
    if (date) options.date = date;
  });
  $effect(() => {
    const lang = ctx.lang();
    options.locale = lang;
    options.dayHeaderFormat = dayHeader(lang);
  });
  $effect(() => {
    const work = ctx.workTime();
    options.scrollTime = scrollTime(work);
    options.theme = theme(work);
  });
</script>

<div class="lines">
  {#if !exchange}
    <p class="muted">{ctx.t(S.noExchange)}</p>
  {/if}
  {#each failed as f (f.account_id)}
    <p class="muted" role="status">
      {ctx.t(S.failed, { name: name(f.account_id), message: f.error.message })}
      <button class="retry" type="button" onclick={() => loader.again()}>{ctx.t(S.retry)}</button>
    </p>
  {/each}
</div>
<div class="grid">
  <Calendar plugins={[TimeGrid]} {options}>
    {#snippet allDayContent()}{ctx.t(S.allDay)}{/snippet}
    {#snippet eventContent({ event }: Calendar.EventContentInfo)}
      <b>{event.title}</b>
      {#if event.extendedProps.sub}<small>{String(event.extendedProps.sub)}</small>{/if}
    {/snippet}
  </Calendar>
</div>

<style>
  .lines p {
    margin: 0;
    padding: 0 18px 8px;
    font-size: 12.5px;
  }

  .retry {
    padding: 0;
    border: none;
    background: none;
    color: var(--link);
  }

  .retry:focus-visible {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 55%, transparent);
    outline-offset: 2px;
  }

  .grid {
    flex: 1;
    min-height: 0;
  }

  /* The library's own colours give way to the app's look, light and dark. */
  .grid :global(.ec) {
    color-scheme: inherit;
    --ec-bg-color: var(--paper);
    --ec-text-color: var(--ink);
    --ec-border-color: var(--line);
    --ec-today-bg-color: var(--paper);
    --ec-highlight-color: var(--hover);
    --ec-event-text-color: var(--ink);
    --ec-event-col-gap: 4px;
    --ec-now-indicator-color: var(--bad);
    --ec-popup-bg-color: var(--paper);
  }

  .grid :global(.ec-toolbar) {
    display: none;
  }

  .grid :global(.ec-main) {
    border-inline: none;
    border-block-end: none;
  }

  .grid :global(.ec-col-head) {
    padding: 6px 8px;
    text-align: start;
    font-size: 12.5px;
    font-weight: 600;
    white-space: nowrap;
  }

  .grid :global(.ec-col-head.ec-today) {
    color: var(--accent-text);
  }

  .grid :global(.ec-col-head.off) {
    color: var(--muted);
    font-weight: 400;
  }

  .grid :global(.ec-sidebar) {
    color: var(--muted);
    font-size: 11px;
  }

  /* Hour lines only, and light: the half hours are not drawn. */
  .grid :global(.ec-lines > div) {
    border-block-end-color: color-mix(in srgb, var(--line) 70%, transparent);
  }

  .grid :global(.ec-lines > div > div) {
    border-block-end: none;
  }

  .grid :global(.ec-event) {
    padding: 2px 6px;
    border-radius: 6px;
    border-inline-start: 3px solid var(--c);
    box-shadow: none;
    background: color-mix(in srgb, var(--c) 15%, var(--paper));
    font-size: 12px;
    line-height: 1.3;
    overflow: hidden;
  }

  .grid :global(.ec-event b),
  .grid :global(.ec-event small) {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .grid :global(.ec-event b) {
    font-weight: 600;
  }

  .grid :global(.ec-event small) {
    color: var(--muted);
    font-size: 11px;
  }

  .grid :global(.ec-event.ask) {
    border: 1.5px dashed var(--c);
    background: var(--paper);
  }

  .grid :global(.ec-event.pale) {
    border-inline-start-color: color-mix(in srgb, var(--c) 40%, var(--paper));
    background: color-mix(in srgb, var(--c) 6%, var(--paper));
    color: var(--muted);
  }

  .grid :global(.ec-event.pale b) {
    text-decoration: line-through;
  }

  .grid :global(.ec-event.over) {
    box-shadow: -2px 2px 6px rgb(0 0 0 / 14%);
  }
</style>
