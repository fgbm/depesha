<script lang="ts">
  import { Calendar, TimeGrid } from "@event-calendar/core";
  import { MeetingCard, type Lang, type Notice, type PluginContext, type WorkTime } from "@depesha/plugin-api";
  import { onDestroy, tick, untrack } from "svelte";
  import { rangeTitle, showsToday, stepFrom, type GridView, type Range } from "./bar";
  import { beside, noticeOf } from "./card";
  import { eventsBetween, type Span } from "./events";
  import { latest } from "./loader";
  import { SLOT, shown, shownId, type Shown } from "./map";
  import { across, entering, pageDate, spots, upcoming, vertical, type Dir } from "./nav";
  import { S } from "./strings";

  let { ctx, view }: { ctx: PluginContext; view: GridView } = $props();

  let span = $state.raw<Span | null>(null);
  let range = $state<Range | null>(null);
  const failed = $derived(span?.failed ?? []);
  const byId = $derived(new Map((span?.events ?? []).map((e) => [shownId(e), e])));

  let root: HTMLDivElement;
  let heading: HTMLHeadingElement;
  // Holds the focus while a range has no meetings or its meetings are on their way, so the keys go on working.
  let area: HTMLDivElement;
  let showing: Shown[] = [];

  let card = $state<{ id: string; notice: Notice; row: { account_id: string; message_id: string } } | null>(null);
  let cardEl = $state<HTMLDivElement | null>(null);
  let anchor: HTMLElement | null = null;
  let pos = $state<{ left: number; top: number; maxHeight: number } | null>(null);

  // Where the focus goes once the meetings of the range come: the first one to come, or the one
  // nearest to a time of day past the edge it was crossed at. The page opens with the first one.
  type Want = "first" | { edge: Dir; at: number };
  let want: Want | null = "first";

  const loader = latest(
    (from, to) => eventsBetween(ctx, from, to),
    (answer) => {
      span = answer;
      void tick().then(land);
    },
    (e) => ctx.fail(e),
  );
  onDestroy(() => loader.stop());

  // A colour or a language changed while the page is shown repaints the meetings it has. The library
  // draws each meeting anew for a new object, and the focus on one drops to the body: it goes back.
  $effect(() => {
    if (!span) return;
    const on = area.contains(document.activeElement) ? document.activeElement?.closest<HTMLElement>(".ec-event")?.dataset.id : undefined;
    showing = shown(span.events, (id) => ctx.mail.accountColor(id), ctx.lang());
    options.events = showing;
    if (on) void tick().then(() => (!document.activeElement || document.activeElement === document.body) && focusMeeting(on, false));
  });

  // An Exchange mailbox added or taken away changes whose meetings the range holds.
  const boxes = $derived(
    ctx.mail
      .accounts()
      .filter((a) => a.exchange)
      .map((a) => a.id)
      .sort()
      .join(" "),
  );
  let boxesAsked: string | null = null;
  $effect(() => {
    if (boxesAsked !== null && boxes !== boxesAsked) loader.again();
    boxesAsked = boxes;
  });

  // The line goes once the mailbox answers, and its button with it: the focus waits on the title
  // and goes on to a meeting with the answer.
  function retry() {
    heading.focus();
    want = "first";
    loader.again();
  }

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

  const meetingEl = (id: string) => [...area.querySelectorAll<HTMLElement>(".ec-event")].find((el) => el.dataset.id === id);

  function focusMeeting(id: string, scroll = true) {
    (meetingEl(id) ?? area).focus({ preventScroll: !scroll });
  }

  function openCard(id: string, el: HTMLElement) {
    const e = byId.get(id);
    if (!e) return;
    anchor = el;
    pos = null;
    card = { id, notice: noticeOf(e), row: { account_id: e.account_id, message_id: "" } };
  }

  // The focus gone from the card closes it. A window left for another (Alt+Tab) gives no element
  // the focus, and the card is there when the user comes back.
  function leftCard(e: FocusEvent) {
    const to = e.relatedTarget as Node | null;
    if (cardEl?.contains(to) || (!to && !document.hasFocus())) return;
    card = null;
  }

  // The focus inside the card goes back to its meeting, without scrolling the grid under the user.
  function closeCard() {
    const id = card?.id;
    const inside = !!cardEl?.contains(document.activeElement);
    card = null;
    if (id && inside) focusMeeting(id, false);
  }

  $effect(() => {
    if (!card || !cardEl) return;
    const box = cardEl;
    if (anchor) pos = beside(anchor.getBoundingClientRect(), root.getBoundingClientRect(), { w: box.offsetWidth, h: box.scrollHeight });
    // The card is hidden until placed, and a hidden element takes no focus.
    requestAnimationFrame(() => box.focus({ preventScroll: true }));
  });

  // Only while the focus is still the page's, or nowhere: a user who went elsewhere keeps it there.
  function land() {
    const w = want;
    if (!w || !range) return;
    want = null;
    const at = document.activeElement;
    if (at && at !== document.body && !at.contains(root) && !root.contains(at)) return;
    const list = spots(showing, range);
    const id = w === "first" ? upcoming(list, Date.now()) : entering(list, w.edge, w.at);
    if (id) focusMeeting(id);
    else area.focus({ preventScroll: true });
  }

  // A range already shown gets no new meetings to wait for.
  function turn(date: Date, next: Want) {
    card = null;
    want = next;
    if (range && range.start <= date && date < range.end) return land();
    area.focus({ preventScroll: true });
    options.date = date;
  }

  // The user who moved is not taken back by a range that answers later.
  function arrow(key: string, id: string | null) {
    if (!range) return;
    want = null;
    const list = spots(showing, range);
    const dir: Dir = key === "ArrowUp" || key === "ArrowLeft" ? -1 : 1;
    if (!id) {
      const first = upcoming(list, Date.now());
      if (first) focusMeeting(first);
      else if (key === "ArrowLeft" || key === "ArrowRight") turn(stepFrom(range, dir), { edge: dir, at: 0 });
      return;
    }
    const move = key === "ArrowUp" || key === "ArrowDown" ? { id: vertical(list, id, dir) } : across(list, id, dir);
    if (move && "edge" in move) turn(stepFrom(range, move.edge), move);
    else if (move?.id) {
      card = null;
      focusMeeting(move.id);
    } else closeCard();
  }

  const ARROWS = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"]);

  const typing = (el: HTMLElement) => el.matches("input, textarea, select") || el.isContentEditable;

  // The page's keys stay in the page: the main window's would act on a list that is not shown. The
  // card is last on the page, so Tab out of it would leave the page: it goes back to the meeting.
  function onKey(e: KeyboardEvent) {
    const target = e.target as HTMLElement;
    const meeting = target.closest<HTMLElement>(".ec-event");
    // The library opens the card itself on Enter and Space.
    if ((e.key === "Enter" || e.key === " ") && meeting) return e.stopPropagation();
    if (e.altKey || e.ctrlKey || e.metaKey || !range) return;
    if (e.key === "Tab" && cardEl?.contains(target)) {
      closeCard();
    } else if (e.shiftKey) {
      return;
    } else if (e.key === "Escape") {
      if (!card) return;
      closeCard();
    } else if (typing(target)) {
      return;
    } else if (e.key === "PageUp" || e.key === "PageDown" || e.key === "Home") {
      turn(pageDate(range, e.key), "first");
    } else if (ARROWS.has(e.key)) {
      arrow(e.key, card?.id ?? meeting?.dataset.id ?? null);
    } else {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
  }

  let options: Calendar.Options = $state(
    untrack(() => ({
      view,
      locale: ctx.lang(),
      firstDay: 1,
      headerToolbar: { start: "", center: "", end: "" },
      height: "100%",
      slotHeight: SLOT.px,
      slotDuration: SLOT.seconds,
      nowIndicator: true,
      scrollTime: scrollTime(ctx.workTime()),
      theme: theme(ctx.workTime()),
      dayHeaderFormat: dayHeader(ctx.lang()),
      events: [],
      eventClick: ({ event, el }: Calendar.EventClickInfo) => openCard(String(event.id), el),
      // The keys find a meeting by its id: the library draws its elements anew with every range.
      eventDidMount: ({ event, el }: Calendar.EventDidMountInfo) => {
        el.dataset.id = String(event.id);
      },
      // Read inside the library's own derived state, so the ring follows the card.
      eventClassNames: ({ event }: Calendar.EventClassNamesInfo) => (String(event.id) === card?.id ? ["sel"] : []),
      datesSet: ({ start, end }: Calendar.DatesSetInfo) => {
        range = { start, end };
        loader.range(Math.floor(start.getTime() / 1000), Math.floor(end.getTime() / 1000));
      },
    })),
  );

  $effect(() => {
    options.view = view;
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

<svelte:window onresize={() => card && closeCard()} />

<div class="week" bind:this={root} role="presentation" onkeydown={onKey}>
  <div class="bar" data-tauri-drag-region>
    <h2 bind:this={heading} tabindex="-1" aria-live="polite" data-tauri-drag-region>{range ? rangeTitle(range, ctx.lang()) : ""}</h2>
    <!-- Not `disabled`: a disabled button drops the focus to the body. -->
    <button class="btn" type="button" title="{ctx.t(S.today)} (Home)" aria-disabled={!range || showsToday(range)} onclick={() => range && !showsToday(range) && (options.date = new Date())}>{ctx.t(S.today)}</button>
    <button class="btn" type="button" aria-label={ctx.t(S.back)} title="{ctx.t(S.back)} (PageUp)" disabled={!range} onclick={() => range && (options.date = stepFrom(range, -1))}>‹</button>
    <button class="btn" type="button" aria-label={ctx.t(S.forward)} title="{ctx.t(S.forward)} (PageDown)" disabled={!range} onclick={() => range && (options.date = stepFrom(range, 1))}>›</button>
  </div>
  <!-- Always there: a region born with its text is often not read out. -->
  <div class="lines" role="status">
    {#each failed as f (f.account_id)}
      <p class="muted">
        {ctx.t(S.failed, { name: name(f.account_id), message: f.error.message })}
        <button class="retry" type="button" onclick={retry}>{ctx.t(S.retry)}</button>
      </p>
    {/each}
  </div>
  <div class="grid" bind:this={area} tabindex="-1" onscrollcapture={() => card && closeCard()}>
    <Calendar plugins={[TimeGrid]} {options}>
      {#snippet allDayContent()}{ctx.t(S.allDay)}{/snippet}
      {#snippet eventContent({ event }: Calendar.EventContentInfo)}
        <b>{event.title}</b>
        {#if event.extendedProps.sub}<small>{String(event.extendedProps.sub)}</small>{/if}
      {/snippet}
    </Calendar>
  </div>
  {#if card}
    <div
      class="card"
      bind:this={cardEl}
      role="dialog"
      aria-label={card.notice.events[0].title}
      tabindex="-1"
      style:left={pos ? `${pos.left}px` : "0"}
      style:top={pos ? `${pos.top}px` : "0"}
      style:max-height={pos ? `${pos.maxHeight}px` : undefined}
      style:visibility={pos ? "visible" : "hidden"}
      onfocusout={leftCard}
    >
      <MeetingCard notice={card.notice} row={card.row} />
    </div>
  {/if}
</div>

<style>
  .week {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }

  .bar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 10px var(--wincontrols-room) 10px 14px;
  }

  h2 {
    min-width: 0;
    margin: 0 auto 0 4px;
    font-size: 16px;
    font-weight: 700;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  h2:focus {
    outline: none;
  }

  .btn[aria-disabled="true"] {
    opacity: 0.5;
    cursor: default;
  }

  .btn[aria-disabled="true"]:hover {
    background: var(--paper);
  }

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

  .grid:focus {
    outline: none;
  }

  /* The card of the reader, standing beside the meeting (decision 4.1 А). */
  .card {
    position: fixed;
    z-index: 45;
    width: 298px;
    max-width: calc(100vw - 16px);
    overflow-y: auto;
    border-radius: 6px;
    background: var(--paper);
    box-shadow: 0 14px 36px rgb(0 0 0 / 28%);
  }

  .card:focus {
    outline: none;
  }

  .card :global(.cal) {
    margin: 0;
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

  /* A meeting too short for two lines (map.ts): its title and its start on one line. */
  .grid :global(.ec-event.short .ec-event-body) {
    display: block;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .grid :global(.ec-event.short b),
  .grid :global(.ec-event.short small) {
    display: inline;
  }

  /* An overlap as the mockup draws it: the first meeting keeps the whole column, and each later one
     is shifted over it by the step of its level and lies above in its order (map.ts). The grid
     writes its own columns inline. The edge of the paper parts a meeting from the one under it in
     the dark. */
  .grid :global(.ec-event.under) {
    inset-inline-start: 0 !important;
    inline-size: calc(100% - var(--ec-event-col-gap)) !important;
  }

  .grid :global(.ec-event.over) {
    --shift: calc(34% + (var(--level) - 1) * 14%);
    z-index: calc(1 + var(--order)) !important;
    inset-inline-start: var(--shift) !important;
    inline-size: calc(100% - var(--shift) - var(--ec-event-col-gap)) !important;
    box-shadow:
      0 0 0 1px var(--paper),
      -2px 2px 6px rgb(0 0 0 / 14%);
  }

  /* The meeting of the open card, and the one the keys are on: a ring of its colour. It keeps its
     place in an overlap, so the meetings shifted over it may hide a part of the ring. */
  .grid :global(.ec-event.sel),
  .grid :global(.ec-event:focus-visible) {
    outline: none;
    box-shadow: 0 0 0 2px var(--c);
  }
</style>
