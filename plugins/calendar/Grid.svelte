<script lang="ts">
  import { Calendar, TimeGrid } from "@event-calendar/core";
  import { anchorOf, MeetingCard, openAnswerMenu, type Clock, type Lang, type Notice, type PluginContext, type WorkTime } from "@depesha/plugin-api";
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { rangeTitle, showsToday, stepFrom, type GridView, type Range } from "./bar";
  import CalendarsMenu from "./CalendarsMenu.svelte";
  import { beside, noticeOf } from "./card";
  import { eventsBetween, hear, meetingLetter, onAnswered, savedBetween, shownId, type Event, type Span } from "./events";
  import Failures from "./Failures.svelte";
  import { hiddenOf } from "./hidden";
  import { toggleWorkHours, WORK_HOURS_KEY, workHoursOn } from "./hours";
  import { letterLabel, lettersAsked, lettersKey, onChanged, pillLabel, pillsIn, VIEW, type Letter } from "./letters";
  import { latest } from "./loader";
  import { fittedSlot, keptTop, LABEL_PX, SLOT, shown, shownPills, spanTop, workSpan, type Shown } from "./map";
  import { across, entering, pageDate, spots, upcoming, vertical, type Dir } from "./nav";
  import { gridShown } from "./page";
  import Quiet from "./Quiet.svelte";
  import { gone, isGone, removable } from "./removable";
  import { removeMeeting } from "./remove";
  import { ready } from "./status.svelte";
  import { S } from "./strings";

  let { ctx, view }: { ctx: PluginContext; view: GridView } = $props();

  let span = $state.raw<Span | null>(null);
  let range = $state<Range | null>(null);
  const failed = $derived(span?.failed ?? []);
  const byId = $derived(new Map((span?.events ?? []).map((e) => [shownId(e), e])));
  const work = $derived(ctx.workTime());
  const fitted = $derived(workHoursOn(ctx));
  // In px: the grid's body in sight, under the sticky header of the days.
  let bodyPx = $state(0);
  const slot = $derived(fitted ? fittedSlot(bodyPx, work) : SLOT.px);

  let root: HTMLDivElement;
  let heading: HTMLHeadingElement;
  // Holds the focus while a range has no meetings or its meetings are on their way, so the keys go on working.
  let area: HTMLDivElement;
  let calendarsMenu: ReturnType<typeof CalendarsMenu> | undefined;
  let showing: Shown[] = [];

  // A meeting's card, or the list of the letters of a pill, read from the pill as it is now.
  type OfMeeting = { id: string; notice: Notice; row: { account_id: string; message_id: string } };
  type Card = OfMeeting | { id: string };
  let card = $state.raw<Card | null>(null);
  let cardEl = $state<HTMLDivElement | null>(null);
  let anchor: HTMLElement | null = null;
  let pos = $state<{ left: number; top: number; maxHeight: number } | null>(null);

  // Where the focus goes once the meetings of the range come: the first one to come, or the one
  // nearest to a time of day past the edge it was crossed at. The page opens with the first one.
  type Want = "first" | { edge: Dir; at: number };
  let want: Want | null = "first";

  // «Повторить» was pressed and its ask has not left yet.
  let retrying = false;
  const loader = latest(
    (from, to) => {
      const retry = retrying;
      retrying = false;
      return eventsBetween(ctx, from, to, true, retry);
    },
    (answer, wasSaved) => {
      // A saved answer has no failures: the ones shown stay until the servers answer.
      span = wasSaved && span ? { ...answer, failed: span.failed } : answer;
      void tick().then(() => land(wasSaved));
    },
    (e) => ctx.fail(e),
    (from, to) => savedBetween(ctx, from, to),
  );

  // The snoozed letters and the waits for an answer, each kind only while its plugin is on.
  let known = $state.raw<Letter[]>([]);
  const snoozeOn = $derived(ctx.plugins.enabled("snooze"));
  const waitsOn = $derived(ctx.plugins.enabled("followups"));
  const pills = $derived(range ? pillsIn(known, range.start.getTime(), range.end.getTime(), { back: snoozeOn, answer: waitsOn }, slot) : []);
  const pillById = $derived(new Map(pills.map((p) => [p.id, p])));
  const cardPill = $derived(card && !("notice" in card) ? pillById.get(card.id) : undefined);
  const clock = $derived(new Intl.DateTimeFormat(ctx.lang(), { hour: "numeric", minute: "2-digit" }));

  // The library draws every meeting anew for new events: the focus drops and comes back, a screen
  // reader reads again, a click in between is lost. Letters asked again unchanged leave the grid be.
  let knownKey = "";
  const letters = latest(
    () => lettersAsked(ctx, { back: snoozeOn, answer: waitsOn }),
    (found) => {
      const key = lettersKey(found);
      if (key === knownKey) return;
      knownKey = key;
      known = found;
    },
    (e) => ctx.fail(e),
  );
  const sizes = new ResizeObserver(measure);
  onMount(() => {
    sizes.observe(area);
    return gridShown({ root, calendars: showCalendars });
  });
  onDestroy(() => {
    loader.stop();
    letters.stop();
    sizes.disconnect();
  });
  $effect(() => onChanged(ctx, () => letters.soon()));
  // The meeting follows the answer once the mailbox has it; a burst of answers asks once.
  $effect(() => onAnswered(ctx, () => loader.soon()));
  // The backend tells every window of a removal, from a letter's window too.
  $effect(() => hear(ctx, "calendar-removed", () => loader.soon()));
  // A meeting given back by an undo or a refusal is asked again: a refusal means the server's copy
  // changed since the grid read it. The count is enough, as no press gives one back and takes another.
  let away = 0;
  $effect(() => {
    if (gone.size < away) untrack(() => loader.soon());
    away = gone.size;
  });

  // A plugin switched on brings its letters; one switched off takes them away at once, in `pills`.
  $effect(() => {
    if (snoozeOn || waitsOn) untrack(() => letters.again());
  });

  // A meeting or a pill: the keys and the focus go through both.
  const ENTRY = ".ec-event, .mailp";

  const meetings = $derived(
    shown(
      (span?.events ?? []).filter((e) => !isGone(e)),
      (id) => ctx.mail.accountColor(id),
      ctx.lang(),
      span?.calendars ?? [],
      slot,
    ),
  );

  // The list of a pill gone with letters asked again closes, and so does the card of a meeting gone
  // from the grid, as one declined and sent. The focus in it stays on the page, on the next meeting
  // for one taken out of the calendar. Before the card leaves the DOM, which would drop the focus to
  // the body.
  $effect.pre(() => {
    if (!card || ("notice" in card ? meetings.some((m) => m.id === card?.id) : cardPill)) return;
    const id = card.id;
    const inside = untrack(() => !!cardEl?.contains(document.activeElement));
    card = null;
    if (inside) untrack(() => (gone.has(id) ? focusAfter(id) : area.focus({ preventScroll: true })));
  });

  // A colour or a language changed while the page is shown repaints the meetings it has. The library
  // draws each meeting anew for a new object, and the focus on one drops to the body: it goes back.
  $effect(() => {
    const on = area.contains(document.activeElement) ? document.activeElement?.closest<HTMLElement>(ENTRY)?.dataset.id : undefined;
    const moments = pills.map((p) => ({ id: p.id, at: p.at, label: pillLabel(ctx, p) }));
    showing = [...meetings, ...shownPills(moments, meetings, ctx.lang(), slot)];
    options.events = showing;
    if (on) void tick().then(() => (!document.activeElement || document.activeElement === document.body) && focusEntry(on, false));
  });

  // A mailbox's calendar connected or gone, or a calendar hidden or shown again in the settings,
  // changes which meetings the range holds.
  const sources = $derived(
    `${ready()
      .map((s) => s.account_id)
      .sort()
      .join(" ")} ${JSON.stringify(hiddenOf(ctx))}`,
  );
  let sourcesAsked: string | null = null;
  $effect(() => {
    if (sourcesAsked !== null && sources !== sourcesAsked) loader.again();
    sourcesAsked = sources;
  });

  // The button of the failures goes once the mailbox answers: the focus waits on the title and goes
  // on to a meeting with the answer.
  function retry() {
    heading.focus();
    want = "first";
    retrying = true;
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

  const hours = (c: Clock) => c.h + c.m / 60;

  // In s: the `scrollTime` that puts the top edge `top` px down at `slot` px a slot. The library
  // scrolls to half a slot above it.
  const scrollTime = (top: number, slot: number) => (top / slot + 0.5) * SLOT.seconds;

  // The header is watched as well: the all-day meetings make it taller. The room is the area's, as
  // the library's scroller is only as high as a day shorter than the window. Its border and its
  // scrollbar are not the body's.
  function measure() {
    const main = area.querySelector<HTMLElement>(".ec-main");
    const head = main?.querySelector<HTMLElement>(".ec-header");
    if (!main || !head) return;
    sizes.observe(head);
    bodyPx = area.clientHeight - (main.offsetHeight - main.clientHeight) - head.offsetHeight;
  }

  const entryEl = (id: string) => [...area.querySelectorAll<HTMLElement>(ENTRY)].find((el) => el.dataset.id === id);

  function focusEntry(id: string, scroll = true) {
    (entryEl(id) ?? area).focus({ preventScroll: !scroll });
  }

  // A card the menu «Calendars» opens over closes as the menu takes the focus: the focus goes back to
  // its meeting.
  let calendarsOver: string | undefined;

  function showCalendars() {
    calendarsOver = card && cardEl?.contains(document.activeElement) ? card.id : undefined;
    calendarsMenu?.show();
  }

  // The meeting the menu «Calendars» was opened from, or over whose card, is found again by its id;
  // one hidden with its calendar leaves the focus to the grid.
  function backFromCalendars(from: Element) {
    const id = from.closest<HTMLElement>(ENTRY)?.dataset.id ?? calendarsOver;
    if (id) focusEntry(id, false);
    else area.focus({ preventScroll: true });
  }

  const focusTarget = (box: HTMLElement) => box.querySelector<HTMLElement>(".letter") ?? box;

  // One's own meeting and a cancelled one take no answer: no letter would give them answers.
  const uidToAnswer = (e: Event) => (e.mine === "organizer" || e.cancelled ? null : e.uid);

  function openCard(id: string, el: HTMLElement) {
    const e = byId.get(id);
    if (!e) return;
    anchor = el;
    pos = null;
    const opened: OfMeeting = { id, notice: noticeOf(e), row: { account_id: e.account_id, message_id: "" } };
    card = opened;
    const uid = uidToAnswer(e);
    if (uid) void answers(opened, uid);
  }

  // The card answers through the meeting's invitation letter, as the reader does, when the mailbox
  // has one it can answer. The answer the backend keeps for the letter stands over the calendar's.
  async function answers(opened: OfMeeting, uid: string) {
    // A failed lookup only leaves the card without answers, as a meeting with no letter is.
    const letter = await meetingLetter(ctx, opened.row.account_id, uid).catch(() => null);
    if (card !== opened || !letter?.answerable) return;
    // A letter to answer is an invitation, whatever the calendar says of the meeting: the heading
    // says what the reader says for it.
    const notice: Notice = { ...opened.notice, method: "request", answerable: true, answer: letter.answer ?? opened.notice.answer };
    card = { ...opened, notice, row: { ...opened.row, message_id: letter.message_id } };
  }

  // The meeting a key acts on: the one whose entry or whose card has the focus.
  function meetingOf(el: Element | null): string | undefined {
    if (!el || !root.contains(el)) return;
    const id = card && "notice" in card && cardEl?.contains(el) ? card.id : el.closest<HTMLElement>(ENTRY)?.dataset.id;
    return id && byId.has(id) ? id : undefined;
  }

  // The core's menu takes the focus from the card and gives it back as it goes: the card stays open
  // meanwhile.
  let asking = false;

  // The core gives the focus back where it was. A meeting the grid drew anew meanwhile has a new
  // entry, and the focus goes there, or into the card it came from. A focus the user put outside
  // the card closes it, as leaving it does.
  function backFromMenu(id: string, fromCard: boolean) {
    asking = false;
    // The page went while the menu was open: there is nothing to give the focus to.
    if (!area) return;
    const at = document.activeElement;
    if (at && at !== document.body && at.isConnected) {
      if (fromCard && !cardEl?.contains(at)) card = null;
    } else if (fromCard && card?.id === id && cardEl) {
      cardEl.focus({ preventScroll: true });
    } else {
      focusEntry(id, false);
    }
  }

  // The core's keys on a meeting as on a letter. «Answer the invitation» answers it through its
  // invitation letter, in the core's menu under the meeting; «Delete» takes a cancelled one out of the
  // calendar. A meeting with no letter to answer, or not one to remove, takes the press too and does
  // nothing, as such a letter does in the reader. A field of the page keeps its letters.
  function meetingKey(e: KeyboardEvent, target: HTMLElement): boolean {
    const answer = !typing(target) && ctx.isKey(e, "core.meeting-answer");
    const id = answer || (!typing(target) && ctx.isKey(e, "core.delete")) ? meetingOf(target) : undefined;
    if (!id) return false;
    e.preventDefault();
    e.stopPropagation();
    if (answer) void askAnswer(id);
    else removeFromGrid(id);
    return true;
  }

  async function askAnswer(id: string) {
    const e = byId.get(id);
    const uid = e && uidToAnswer(e);
    if (!e || !uid) return;
    const known = card && "notice" in card && card.id === id && card.row.message_id ? card.row : null;
    const letter = known ?? (await answerable(e.account_id, uid));
    // A user who went on to another meeting meanwhile is not called back.
    const focus = document.activeElement;
    if (!letter || meetingOf(focus) !== id) return;
    const fromCard = !!cardEl?.contains(focus);
    // Set after the call: a menu it replaces calls its own `onclose`, which clears the flag.
    openAnswerMenu({ letter, at: anchorOf((entryEl(id) ?? area).getBoundingClientRect()), onclose: () => backFromMenu(id, fromCard) });
    asking = fromCard;
  }

  function removeFromGrid(id: string) {
    const m = byId.get(id);
    if (!m?.cancelled || !removable(m.account_id)) return;
    focusAfter(id);
    removeMeeting(ctx, m);
  }

  // As after a deleted letter: the next meeting, or the one before at the end, else the grid. Read
  // while the grid still shows the meeting.
  function focusAfter(id: string) {
    const list = range ? spots(showing, range).filter((s) => !s.letter) : [];
    const at = list.findIndex((s) => s.id === id);
    const next = at < 0 ? undefined : (list[at + 1] ?? list[at - 1]);
    if (next) focusEntry(next.id);
    else area.focus({ preventScroll: true });
  }

  async function answerable(accountId: string, uid: string) {
    // A failed lookup opens nothing, as a meeting with no letter does.
    const letter = await meetingLetter(ctx, accountId, uid).catch(() => null);
    return letter?.answerable ? { account_id: accountId, message_id: letter.message_id } : null;
  }

  // One letter opens in the list of its plugin; the letters of several are listed in a card.
  function openPill(id: string, el: HTMLElement) {
    const p = pillById.get(id);
    if (!p) return;
    if (p.letters.length === 1) return openLetter(p.letters[0]);
    anchor = el;
    pos = null;
    card = { id };
  }

  function openLetter(l: Letter) {
    card = null;
    ctx.mail.open(l.id, VIEW[l.kind]).catch((e: unknown) => ctx.fail(e));
  }

  // ↑ and ↓ go through the letters of a card, and stop at its first and last.
  function inList(target: HTMLElement, key: string): boolean {
    if (!target.matches(".letter") || (key !== "ArrowUp" && key !== "ArrowDown")) return false;
    const all = [...(cardEl?.querySelectorAll<HTMLElement>(".letter") ?? [])];
    all[all.indexOf(target) + (key === "ArrowUp" ? -1 : 1)]?.focus();
    return true;
  }

  // The focus gone from the card closes it. A window left for another (Alt+Tab) gives no element
  // the focus, and the card is there when the user comes back. A modal question of the core, as the
  // one before a link opens, gives the focus back into the card as it goes. A click on no control
  // gives none either, and neither does a focused button the card takes away, as an answer told
  // does. The next frame tells them apart: the card takes back the focus a removed button dropped to
  // the body.
  function leftCard(e: FocusEvent) {
    const to = e.relatedTarget as Element | null;
    if (asking || cardEl?.contains(to) || to?.closest("[aria-modal=true]") || (!to && !document.hasFocus())) return;
    if (to) {
      card = null;
      return;
    }
    const box = cardEl;
    const from = e.target as Node;
    requestAnimationFrame(() => {
      const at = document.activeElement;
      if (!box || cardEl !== box || box.contains(at)) return;
      if ((!at || at === document.body) && !from.isConnected) focusTarget(box).focus({ preventScroll: true });
      else card = null;
    });
  }

  // The card is last on the page, so Tab out of it would leave the page. Tab goes through the
  // buttons and links of a meeting's card, and past them back to the meeting; the arrows go through the
  // letters of a pill's card, and Tab goes back to the pill.
  function tab(target: HTMLElement, back: boolean) {
    const stops = card && "notice" in card ? [...(cardEl?.querySelectorAll<HTMLElement>("button:not(:disabled), a[href]") ?? [])] : [];
    const at = stops.indexOf(target);
    const next = at < 0 ? (back ? undefined : stops[0]) : stops[at + (back ? -1 : 1)];
    if (next) next.focus();
    else closeCard();
  }

  // The focus inside the card goes back to its meeting or pill, without scrolling the grid under the user.
  function closeCard() {
    const id = card?.id;
    const inside = !!cardEl?.contains(document.activeElement);
    card = null;
    if (id && inside) focusEntry(id, false);
  }

  // A card is placed again when it grows with the answers of its letter, and the focus stays where it
  // is. A meeting the grid has drawn anew since is found again by its id.
  $effect(() => {
    if (!card || !cardEl) return;
    const box = cardEl;
    const opening = untrack(() => !pos);
    if (anchor && !anchor.isConnected) anchor = entryEl(card.id) ?? anchor;
    if (anchor && (opening || anchor.isConnected)) pos = beside(anchor.getBoundingClientRect(), root.getBoundingClientRect(), { w: box.offsetWidth, h: box.scrollHeight });
    // The card is hidden until placed, and a hidden element takes no focus.
    if (opening) requestAnimationFrame(() => focusTarget(box).focus({ preventScroll: true }));
  });

  // Only while the focus is still the page's, or nowhere: a user who went elsewhere keeps it there.
  function land(saved = false) {
    const w = want;
    if (!w || !range) return;
    const list = spots(showing, range);
    const id = w === "first" ? upcoming(list, Date.now()) : entering(list, w.edge, w.at);
    // A saved answer with nothing to land on leaves the landing to the servers' answer.
    if (saved && !id) return;
    want = null;
    const at = document.activeElement;
    if (at && at !== document.body && !at.contains(root) && !root.contains(at)) return;
    if (id) focusEntry(id);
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
      const first = upcoming(list, Date.now()) ?? list[0]?.id;
      if (first) focusEntry(first);
      else if (key === "ArrowLeft" || key === "ArrowRight") turn(stepFrom(range, dir), { edge: dir, at: 0 });
      return;
    }
    const move = key === "ArrowUp" || key === "ArrowDown" ? { id: vertical(list, id, dir) } : across(list, id, dir);
    if (move && "edge" in move) turn(stepFrom(range, move.edge), move);
    else if (move?.id) {
      card = null;
      focusEntry(move.id);
    } else closeCard();
  }

  const ARROWS = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"]);

  const typing = (el: HTMLElement) => el.matches("input, textarea, select") || el.isContentEditable;

  // The menu «Calendars» moves through its rows itself: ← → and the pages would move the grid under it.
  const ownKeys = (el: HTMLElement) => typing(el) || !!el.closest("[role=menu]");

  // The library opens a meeting's card itself on Enter and Space; a pill is not its event.
  function enter(e: KeyboardEvent, entry: HTMLElement) {
    e.stopPropagation();
    if (!entry.classList.contains("mailp")) return;
    e.preventDefault();
    openPill(entry.dataset.id ?? "", entry);
  }

  // The page's keys stay in the page: the main window's would act on a list that is not shown.
  function onKey(e: KeyboardEvent) {
    const target = e.target as HTMLElement;
    const entry = target.closest<HTMLElement>(ENTRY);
    if ((e.key === "Enter" || e.key === " ") && entry) return enter(e, entry);
    if (meetingKey(e, target)) return;
    if (e.altKey || e.ctrlKey || e.metaKey || !range) return;
    if (e.key === "Tab" && cardEl?.contains(target)) {
      tab(target, e.shiftKey);
    } else if (e.shiftKey) {
      return;
    } else if (e.key === "Escape") {
      if (!card) return;
      closeCard();
    } else if (ownKeys(target)) {
      return;
    } else if (e.key === "PageUp" || e.key === "PageDown" || e.key === "Home") {
      turn(pageDate(range, e.key), "first");
    } else if (ARROWS.has(e.key)) {
      if (!inList(target, e.key)) arrow(e.key, card?.id ?? entry?.dataset.id ?? null);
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
      scrollTime: scrollTime(spanTop(ctx.workTime(), SLOT.px), SLOT.px),
      theme: theme(ctx.workTime()),
      dayHeaderFormat: dayHeader(ctx.lang()),
      events: [],
      eventClick: ({ event, el }: Calendar.EventClickInfo) => openCard(String(event.id), el),
      // The keys find a meeting or a pill by its id: the library draws its elements anew with every range.
      // It gives a background event no keys and no clicks, so a pill gets them here.
      eventDidMount: ({ event, el }: Calendar.EventDidMountInfo) => {
        el.dataset.id = String(event.id);
        if (event.display !== "background") return;
        el.tabIndex = 0;
        el.setAttribute("role", "button");
        el.setAttribute("aria-label", String(event.extendedProps.aria));
        el.addEventListener("click", () => openPill(String(event.id), el));
      },
      // Read inside the library's own derived state, so the ring follows the card.
      eventClassNames: ({ event }: Calendar.EventClassNamesInfo) => (String(event.id) === card?.id ? ["sel"] : []),
      datesSet: ({ start, end }: Calendar.DatesSetInfo) => {
        range = { start, end };
        loader.range(Math.floor(start.getTime() / 1000), Math.floor(end.getTime() / 1000));
        letters.range(Math.floor(start.getTime() / 1000), Math.floor(end.getTime() / 1000));
      },
    })),
  );
  const hourPx = $derived((slot * 3600) / SLOT.seconds);

  $effect(() => {
    options.view = view;
  });
  $effect(() => {
    const lang = ctx.lang();
    options.locale = lang;
    options.dayHeaderFormat = dayHeader(lang);
  });
  $effect(() => {
    options.theme = theme(work);
  });
  // The library scrolls for a new `scrollTime` and a new range only, and a slot that grows or shrinks
  // would move the hours under the user. The toggle, a changed working time, a new range and the body
  // in sight measured after none (a page opened or shown again) bring the hour before the working day
  // back to the top; a toggle that keeps the height in a low window does too. The scroll made before
  // that measurement is at 24 px a slot, and a browser holds it above that hour when so short a day
  // fits the window. A slot resized for another reason (the window, an all-day row, the quiet line,
  // the bar wrapping) keeps the time at the top edge, and the meeting the user is on stays in sight.
  // The library alone scrolls, so the scroll it makes for a new range cannot come after this one.
  let lastSlot = { px: 0, aim: "" };
  const measured = $derived(bodyPx > 0);
  $effect(() => {
    const { from, to } = workSpan(work);
    const aim = `${fitted} ${from} ${to} ${range?.start.getTime()} ${measured}`;
    const main = area.querySelector<HTMLElement>(".ec-main");
    const top = aim === lastSlot.aim && main ? keptTop(main.scrollTop, lastSlot.px, slot) : spanTop(work, slot);
    lastSlot = { px: slot, aim };
    options.slotHeight = slot;
    options.scrollTime = scrollTime(top, slot);
  });
</script>

<svelte:window onresize={() => card && closeCard()} />

<div class="week" bind:this={root} role="presentation" onkeydown={onKey}>
  <div class="bar" data-tauri-drag-region>
    <h2 bind:this={heading} tabindex="-1" aria-live="polite" data-tauri-drag-region>{range ? rangeTitle(range, ctx.lang()) : ""}</h2>
    <Failures {ctx} {failed} onretry={retry} onlost={() => heading.focus()} />
    <CalendarsMenu bind:this={calendarsMenu} {ctx} calendars={span?.calendars ?? []} onlost={backFromCalendars} />
    <button class="btn" type="button" aria-pressed={fitted} title={ctx.keyTitle(ctx.t(S.workHours), WORK_HOURS_KEY)} onclick={() => toggleWorkHours(ctx)}>{ctx.t(S.workHours)}</button>
    <!-- Not `disabled`: a disabled button drops the focus to the body. -->
    <button class="btn" type="button" title="{ctx.t(S.today)} (Home)" aria-disabled={!range || showsToday(range)} onclick={() => range && !showsToday(range) && (options.date = new Date())}>{ctx.t(S.today)}</button>
    <button class="btn" type="button" aria-label={ctx.t(S.back)} title="{ctx.t(S.back)} (PageUp)" disabled={!range} onclick={() => range && (options.date = stepFrom(range, -1))}>‹</button>
    <button class="btn" type="button" aria-label={ctx.t(S.forward)} title="{ctx.t(S.forward)} (PageDown)" disabled={!range} onclick={() => range && (options.date = stepFrom(range, 1))}>›</button>
  </div>
  <!-- Always there: a region born with its text is often not read out. -->
  <div class="lines" role="status">
    <Quiet {ctx} onhide={() => heading.focus()} />
    {#if failed.length}<span class="sr">{ctx.t(S.errors, { n: failed.length })}</span>{/if}
  </div>
  <div
    class="grid"
    bind:this={area}
    tabindex="-1"
    style:--work-from={hours(work.day)}
    style:--work-to={hours(work.evening)}
    style:--hour="{hourPx}px"
    style:--label="{LABEL_PX}px"
    onscrollcapture={() => card && closeCard()}
  >
    <Calendar plugins={[TimeGrid]} {options}>
      {#snippet allDayContent()}{ctx.t(S.allDay)}{/snippet}
      {#snippet eventContent({ event }: Calendar.EventContentInfo)}
        {#if event.display === "background"}
          {event.title}
        {:else}
          <b>{event.title}</b>
          {#if event.extendedProps.sub}<small>{String(event.extendedProps.sub)}</small>{/if}
        {/if}
      {/snippet}
    </Calendar>
  </div>
  {#if card}
    <div
      class="card"
      bind:this={cardEl}
      role="dialog"
      aria-label={"notice" in card ? card.notice.events[0].title : cardPill && pillLabel(ctx, cardPill)}
      tabindex="-1"
      style:left={pos ? `${pos.left}px` : "0"}
      style:top={pos ? `${pos.top}px` : "0"}
      style:max-height={pos ? `${pos.maxHeight}px` : undefined}
      style:visibility={pos ? "visible" : "hidden"}
      onfocusout={leftCard}
    >
      {#if "notice" in card}
        <MeetingCard notice={card.notice} row={card.row} />
      {:else if cardPill}
        <ul class="letters">
          {#each cardPill.letters as l (`${l.kind}:${l.id}`)}
            <li>
              <button class="letter" type="button" onclick={() => openLetter(l)}><span class="at">{clock.format(l.at)}</span> {letterLabel(ctx, l)}</button>
            </li>
          {/each}
        </ul>
      {/if}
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

  /* The buttons a narrow page has no room for beside the title go to a second row: under the
     window's controls they could not be pressed. */
  .bar {
    flex: none;
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    align-items: center;
    gap: 6px;
    padding: 10px var(--wincontrols-room) 10px 14px;
  }

  /* The title is all that names the month: the buttons go to the second row before it is cut, and a
     title longer than its row is cut to no less than 10em. */
  h2 {
    flex: 1 1 auto;
    min-width: min(10em, 100%);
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

  .bar :global(.btn[aria-disabled="true"]) {
    opacity: 0.5;
    cursor: default;
  }

  .bar :global(.btn[aria-disabled="true"]:hover) {
    background: var(--paper);
  }

  /* The app's buttons have no pressed look: a toggle on and a menu open take the mockup's `.b.on`
     (04-week-of-use.html). */
  .bar :global(.btn[aria-pressed="true"]),
  .bar :global(.btn[aria-pressed="true"]:hover),
  .bar :global(.btn[aria-expanded="true"]),
  .bar :global(.btn[aria-expanded="true"]:hover) {
    border-color: color-mix(in srgb, var(--link) 45%, var(--line));
    background: var(--selected);
  }

  /* Read out as the failures come and go; on screen the button of the bar counts them. */
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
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

  /* The three answers stand in one row, as in the reader; a long title wraps at the bound. */
  .card:has(:global(.cal)) {
    width: max-content;
    min-width: min(298px, calc(100vw - 16px));
    max-width: min(380px, calc(100vw - 16px));
  }

  .card:focus {
    outline: none;
  }

  .card :global(.cal) {
    margin: 0;
  }

  /* A meeting's card brings its own frame; the letters of a pill take the frame of the app's menus. */
  .letters {
    margin: 0;
    padding: 4px;
    list-style: none;
    border: 1px solid var(--line);
    border-radius: 6px;
  }

  .letter {
    display: block;
    width: 100%;
    padding: 6px 10px;
    border: none;
    border-radius: 5px;
    background: none;
    color: var(--ink);
    text-align: start;
    font-size: 12.5px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .at {
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .letter:hover,
  .letter:focus-visible {
    background: var(--hover);
    outline: none;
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

  /* The time outside the working hours is shaded (mockup 04): before and after them on a working
     day, a day off whole, in the body and in the all-day row. A day cell of the body spans 0:00 to
     24:00, so a band ends at its hour times the height of an hour. Near black the eye parts two
     greys less than near white at the same OKLab ΔL (APCA): in the dark the shading goes halfway to
     the hour lines, so it reads, and the lines and a pill on their colour stay apart from it. */
  .grid :global(.ec-day) {
    --shade: light-dark(var(--paper-2), color-mix(in srgb, var(--paper-2), var(--line) 50%));
  }

  .grid :global(.ec-body .ec-day:not(.off)) {
    --from: calc(var(--work-from) * var(--hour));
    --to: calc(var(--work-to) * var(--hour));
    background-image: linear-gradient(var(--shade) var(--from), transparent var(--from), transparent var(--to), var(--shade) var(--to));
  }

  .grid :global(.ec-day.off) {
    background: var(--shade);
  }

  /* 24 px, the height of a slot with «Working hours» off. A row that grew with the slot would take
     room from the body the slot is fitted into, and the fit would swing between two heights. */
  .grid :global(.ec-all-day) {
    min-block-size: 24px;
  }

  .grid :global(.ec-sidebar) {
    color: var(--muted);
    font-size: 11px;
  }

  /* The labels of the hours are as high as map.ts keeps room for past the working span. */
  .grid :global(.ec-body .ec-sidebar) {
    line-height: var(--label);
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

  /* A letter at its minute (decision 7.1 Б): quiet and dashed, in no mailbox's colour, above the
     meetings. The library draws it as a background event, so no meeting moves for it (map.ts). Its
     ground is apart from the paper and from the shading of the hours outside the working time. */
  .grid :global(.ec-bg-event.mailp) {
    z-index: 100;
    box-sizing: border-box;
    inline-size: calc(100% - var(--ec-event-col-gap));
    padding: 2px 6px;
    border: 1px dashed var(--muted);
    border-radius: 6px;
    background: var(--line);
    opacity: 1;
    color: var(--muted);
    font-size: 11px;
    line-height: 14px;
    pointer-events: all;
    cursor: pointer;
  }

  .grid :global(.mailp .ec-event-body) {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Past the highest level of the meetings under it, by their rule (map.ts). */
  .grid :global(.ec-bg-event.mailp.aside) {
    --shift: calc(34% + (var(--level) - 1) * 14%);
    margin-inline-start: var(--shift);
    inline-size: calc(100% - var(--shift) - var(--ec-event-col-gap));
  }

  .grid :global(.mailp.sel),
  .grid :global(.mailp:focus-visible) {
    outline: none;
    box-shadow: 0 0 0 2px var(--muted);
  }

  /* The meeting of the open card, and the one the keys are on: a ring of its colour. It keeps its
     place in an overlap, so the meetings shifted over it may hide a part of the ring. */
  .grid :global(.ec-event.sel),
  .grid :global(.ec-event:focus-visible) {
    outline: none;
    box-shadow: 0 0 0 2px var(--c);
  }
</style>
