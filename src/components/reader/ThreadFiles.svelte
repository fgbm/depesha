<script lang="ts">
  // «Файлы цепочки» beside the subject (0.9.7, 2А): the files of every letter of the conversation
  // in one list; the picked one is shown in the pane's viewer without unfolding its letter.
  import { tick } from "svelte";
  import { SvelteMap, SvelteSet } from "svelte/reactivity";
  import ChevronDown from "@lucide/svelte/icons/chevron-down";
  import Download from "@lucide/svelte/icons/download";
  import FolderOutput from "@lucide/svelte/icons/folder-output";
  import Forward from "@lucide/svelte/icons/forward";
  import Paperclip from "@lucide/svelte/icons/paperclip";
  import AttachmentMenu, { type RowAction } from "../AttachmentMenu.svelte";
  import type { AttachmentViewerState } from "./useAttachmentViewer.svelte";
  import { api } from "../../lib/api";
  import { bus } from "../../lib/bus";
  import { forwardableFiles } from "../../lib/compose";
  import { addrName, listDate } from "../../lib/format";
  import { t, tn } from "../../lib/i18n.svelte";
  import { hasThreadFiles } from "../../lib/reader.svelte";
  import { shortcuts } from "../../lib/shortcuts.svelte";
  import { app } from "../../lib/store.svelte";
  import type { MessageRow, OpenedMessage } from "../../lib/types";

  /** Letters asked of the backend at once. */
  const AT_ONCE = 4;

  let { viewer }: { viewer: AttachmentViewerState } = $props();

  /** What was read for the letter in the pane. A late answer lands in a session nobody shows. */
  class Session {
    open = $state(false);
    pressed = $state(false);
    letters = new SvelteMap<number, OpenedMessage>();
    failed = new SvelteSet<number>();
    asked = new SvelteSet<number>();
    queue: number[] = [];
    workers = 0;
    /** The pane's scroll before (`from`) and after (`to`) the key brought the button into sight. */
    place: { pane: Element; from: number; to: number } | null = null;
  }

  const msg = $derived(app.reader.opened);
  const openId = $derived(msg?.row.id);
  const session = $derived.by(() => (void openId, new Session()));
  const shown = $derived(openId !== undefined && hasThreadFiles(app.reader.conversation, openId));
  const loading = $derived(session.asked.size > 0);
  /** A count that leaves letters out would read as the whole. */
  const counted = $derived(session.pressed && app.reader.conversation.every((m) => !m.has_attachments || m.id === openId || session.letters.has(m.id)));

  /** Newest letter first, the letter's own files in its order. */
  const rows = $derived(
    [...app.reader.conversation].reverse().flatMap((m) => {
      const letter = m.id === openId ? msg : session.letters.get(m.id);
      if (!letter) return [];
      return forwardableFiles(letter).map((file) => ({ key: `${m.id}:${file.index}`, name: file.name, size: file.size, file, letter, m }));
    }),
  );
  const current = $derived(
    viewer.viewing ? rows.findIndex((r) => r.letter.row.id === viewer.viewingId && r.file.index === viewer.files[viewer.at]?.index) : -1,
  );

  function load() {
    const s = session;
    s.pressed = true;
    for (const m of app.reader.conversation) {
      if (!m.has_attachments || m.id === openId || s.letters.has(m.id) || s.asked.has(m.id)) continue;
      s.failed.delete(m.id);
      s.asked.add(m.id);
      s.queue.push(m.id);
    }
    for (let n = Math.min(AT_ONCE - s.workers, s.queue.length); n > 0; n--) void work(s);
  }

  async function work(s: Session) {
    s.workers++;
    for (let id = s.queue.shift(); id !== undefined && s === session; id = s.queue.shift()) {
      try {
        // No `seq`: the open letter stays. `peek`: the person has not read this one.
        s.letters.set(id, await api.open(id, false, undefined, true));
      } catch {
        // Not lost: the list counts it and offers to ask again.
        s.failed.add(id);
      }
      s.asked.delete(id);
    }
    s.workers--;
  }

  function show() {
    session.open = true;
    load();
  }

  let button = $state<HTMLButtonElement | null>(null);

  $effect(() =>
    bus.on("reader.thread-files", () => {
      // A narrow window keeps the pane out of sight while the list is shown.
      if (!button || button.closest(".away, [inert]")) return;
      // The menu hangs under the button. It opens a frame later: a scroll closes an open menu.
      const pane = button.closest(".scroll");
      const from = pane?.scrollTop ?? 0;
      button.scrollIntoView?.({ block: "nearest" });
      if (pane && pane.scrollTop !== from) session.place = { pane, from, to: pane.scrollTop };
      requestAnimationFrame(show);
    }),
  );

  /** Where the pane was before the key scrolled it; nothing once the user scrolled it themselves. */
  function takePlace() {
    const place = session.place;
    session.place = null;
    // A fraction of a pixel is the engine's rounding, not the user's scroll.
    return place && Math.abs(place.pane.scrollTop - place.to) < 1 ? place : null;
  }

  /** The list closed with no file picked: the reader goes back to where it was read. */
  function close() {
    session.open = false;
    const place = takePlace();
    if (place) place.pane.scrollTop = place.from;
  }

  /** A file chosen in the list is shown; the focus follows it into the viewer. */
  async function pick(i: number) {
    const row = rows[i];
    // The file shown already: Enter keeps it.
    if (i === current) close();
    else {
      session.open = false;
      viewer.viewAttachment(row.file, row.letter, takePlace()?.from);
    }
    await tick();
    const pane = button?.closest(".scroll")?.querySelector<HTMLElement>(".viewer");
    (pane ?? button)?.focus({ preventScroll: true });
  }

  function hint(row: MessageRow): string {
    const mine = app.mailboxes.accounts.some((a) => a.email.toLowerCase() === row.from?.email.toLowerCase());
    return `${mine ? t("list.me") : addrName(row.from) || t("list.noSender")} · ${listDate(row.date)}`;
  }

  const actions = $derived<RowAction[]>([
    { label: t("file.forward"), icon: Forward, run: (i) => app.compose.forwardAttachmentsOpened(rows[i].file, rows[i].letter) },
    { label: t("file.save"), icon: Download, run: (i) => viewer.saveAttachment(rows[i].file, rows[i].letter) },
    {
      label: t("file.saveAs"),
      icon: FolderOutput,
      run: (i) => viewer.saveAttachmentAs(rows[i].file, rows[i].letter),
      shown: (i) => !!viewer.saveDirOf(rows[i].letter),
    },
  ]);
</script>

{#if shown}
  <span class="anchor">
    <button
      class="btn"
      data-thread-files
      bind:this={button}
      onclick={() => (session.open ? close() : show())}
      aria-haspopup="menu"
      aria-expanded={session.open}
      title={shortcuts.titled(t("cmd.threadFiles"), "core.thread-files")}
    >
      <Paperclip size={14} />
      {counted ? t("conv.filesCount", { n: rows.length }) : t("conv.files")}
      <ChevronDown size={14} />
    </button>
    <AttachmentMenu
      bind:open={() => session.open, (v) => (v ? show() : close())}
      title={t("conv.files")}
      wide
      files={rows}
      {current}
      rowTitle={t("file.open")}
      hint={(_, i) => hint(rows[i].m)}
      {actions}
      {loading}
      onPick={pick}
    >
      {#snippet status()}
        {#if loading}
          <p class="note muted" role="status">{t("loading")}</p>
        {:else if !rows.length && !session.failed.size}
          <p class="note muted">{t("conv.filesNone")}</p>
        {/if}
        {#if !loading && session.failed.size}
          <p class="note muted" role="status">{tn("conv.filesFailed", session.failed.size)}</p>
          <button class="mi" role="menuitem" onclick={load}>{t("retry")}</button>
        {/if}
      {/snippet}
    </AttachmentMenu>
  </span>
{/if}

<style>
  .anchor {
    position: relative;
    display: inline-flex;
    flex: none;
  }

  .btn {
    white-space: nowrap;
  }

  .note {
    flex: none;
    margin: 0;
    padding: 6px 10px;
    font-size: 13px;
  }
</style>
