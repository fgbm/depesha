<script lang="ts">
  // One letter of a conversation read as an accordion (0.8.4, #180; decision 4.0 Б): a folded row
  // (sender, preview, date, folder) or an unfolded letter with its own header and its own line of
  // buttons. The pane (Reader.svelte) keeps the letter that is open; Conversation.svelte holds the
  // group and which letters are unfolded — this draws one of them and its own actions.
  //
  // Quick reply stays with the letter the pane has open (4.3 А), so an unfolded letter here
  // carries its own buttons but no answer box of its own. Its files open in the pane's viewer.
  import ChevronDown from "@lucide/svelte/icons/chevron-down";
  import Paperclip from "@lucide/svelte/icons/paperclip";
  import Trash from "@lucide/svelte/icons/trash-2";
  import Ellipsis from "@lucide/svelte/icons/ellipsis";
  import Flag from "@lucide/svelte/icons/flag";
  import Mail from "@lucide/svelte/icons/mail";
  import MailOpen from "@lucide/svelte/icons/mail-open";
  import Archive from "@lucide/svelte/icons/archive";
  import Printer from "@lucide/svelte/icons/printer";
  import Reply from "@lucide/svelte/icons/reply";
  import Forward from "@lucide/svelte/icons/forward";
  import Popover from "../Popover.svelte";
  import ReaderHeader from "./ReaderHeader.svelte";
  import ReaderBody from "./ReaderBody.svelte";
  import MeetingCard from "./MeetingCard.svelte";
  import { addMeeting, meetingFile } from "../../lib/meetingActions";
  import type { AttachmentViewerState } from "./useAttachmentViewer.svelte";
  import { app } from "../../lib/store.svelte";
  import { addrName, avatarColor, initials, listDate } from "../../lib/format";
  import { t } from "../../lib/i18n.svelte";
  import { avatarOf } from "../../lib/avatars.svelte";
  import { printRow } from "../../lib/print";
  import type { MessageRow, OpenedMessage } from "../../lib/types";

  let {
    m,
    open,
    body,
    viewer,
    onToggle,
    onReply,
    onForward,
  }: {
    /** The letter this row is about. */
    m: MessageRow;
    /** The letter is unfolded: its body and its buttons are shown. */
    open: boolean;
    /** The unfolded letter's body; undefined while the backend is still answering. */
    body: OpenedMessage | undefined;
    /** The pane's attachment viewer: the letter's files are shown and saved through it. */
    viewer: AttachmentViewerState;
    /** A click or a key folds the letter back or unfolds it. */
    onToggle: () => void;
    onReply: (all: boolean) => void;
    onForward: () => void;
  } = $props();

  let menuOpen = $state(false);

  function isMine(row: MessageRow): boolean {
    const mine = app.mailboxes.accounts.map((a) => a.email.toLowerCase());
    return !!row.from && mine.includes(row.from.email.toLowerCase());
  }

  function roleOf(row: MessageRow) {
    return app.mailboxes.folder(row.account_id, row.folder)?.role;
  }

  /** The folder of the letter, when it is not the one the pane reads (разбор №8). */
  function folderLabel(row: MessageRow): string | null {
    const f = app.mailboxes.folder(row.account_id, row.folder);
    const here = app.list.view.kind === "folder" ? app.list.view.folder : null;
    if (here === row.folder) return null;
    if (here === null && (f?.role ?? "") === "inbox") return null;
    return f?.display_name ?? row.folder;
  }

  const pic = $derived(avatarOf(m.account_id, m.from?.email, null));
  /** The letter's mailbox, for the header of the unfolded letter (дата, размер, ящик). */
  const account = $derived(app.mailboxes.account(m.account_id));

  /** The letter's files, minus the pictures drawn in its text: the reader's list (4.8). */
  const attachments = $derived((body?.view.attachments ?? []).filter((a) => !(a.inline && a.content_id)));
  /** The meeting the letter invites to: its card stands where the file's chip would (1.1 А). */
  const notice = $derived(body?.view.calendar ?? null);
  /** The `.ics` the card speaks for; a calendar of the letter's own forms has none. */
  const ics = $derived(meetingFile(body?.view));
  /** The files left to the chips: a file that did not read stays among them and says why above. */
  const chips = $derived(ics && !notice?.problem ? attachments.filter((a) => a !== ics) : attachments);

  /** The keyboard does what a click does; the button's own activation is taken over, so the
   *  letter is not unfolded twice. */
  function headKey(e: KeyboardEvent) {
    if (e.key !== "Enter" && e.key !== " " && e.key !== "Spacebar") return;
    e.preventDefault();
    onToggle();
  }
</script>

<article class="letter" class:unread={!m.flags.seen}>
  <button class="head" class:bare={open} aria-expanded={open} onclick={onToggle} onkeydown={headKey}>
    {#if open}
      <span class="chev open"><ChevronDown size={14} /></span>
    {:else}
      <span class="mini" class:pic style:background={pic ? null : avatarColor(m.from?.email ?? "")}>
        {#if pic}<img src={pic} alt="" />{:else}{initials(m.from)}{/if}
      </span>
      <!-- Folded: the name alone, the address on hover; the unfolded letter wears the pane's
           full header (4.6 revised 2026-10-14). -->
      <span class="who" title={m.from?.email || undefined}>{isMine(m) ? t("list.me") : addrName(m.from) || t("list.noSender")}</span>
      {#if roleOf(m) === "drafts"}<span class="draft-tag">{t("conv.draft")}</span>
      {:else if roleOf(m) === "sent" && !isMine(m)}<span class="muted">· {t("conv.youReplied")}</span>{/if}
      {#if m.snippet}<span class="peek muted">{m.snippet}</span>{/if}
      {#if m.has_attachments}<span class="clip muted" title={t("list.hasFiles")}><Paperclip size={13} /></span>{/if}
      <span class="when muted">{listDate(m.date)}</span>
      {#if folderLabel(m)}<span class="folder muted">{folderLabel(m)}</span>{/if}
      <span class="chev"><ChevronDown size={14} /></span>
    {/if}
  </button>

  {#if open}
    {#if body}
      <!-- The same header as the letter open in the pane (4.6 revised 2026-10-14): the sender
           with the address, «Кому» and «Копия», the marks, the date, the size and the mailbox. -->
      <ReaderHeader
        msg={body}
        picture={pic}
        {account}
        files={chips}
        viewing={false}
        viewingAt={0}
        onViewAttachment={(a) => viewer.viewAttachment(a, body)}
        onSaveAttachment={(a) => viewer.saveAttachment(a, body)}
        onSaveAttachmentAs={(a) => viewer.saveAttachmentAs(a, body)}
        onForwardAttachment={(a) => app.compose.forwardAttachmentsOpened(a, body)}
        onSaveAll={() => viewer.saveAll(body)}
        saveDir={viewer.saveDirOf(body)}
      />
      {#if notice}
        <div class="letter-card">
          <MeetingCard
            {notice}
            row={m}
            attachment={ics}
            onAdd={(a) => void addMeeting(m.id, a)}
            onSave={(a) => viewer.saveAttachment(a, body)}
            onOpenAsText={(a) => viewer.viewAttachment(a, body)}
          />
        </div>
      {/if}
      <div class="letter-body"><ReaderBody msg={body} viewing={false} fit /></div>
    {:else}
      <p class="loading muted">{t("loading")}</p>
    {/if}
    <div class="acts">
      <button class="btn ghost" onclick={() => onReply(false)}><Reply size={14} /> {t("act.reply")}</button>
      <button class="btn ghost" onclick={onForward}><Forward size={14} /> {t("act.forward")}</button>
      <button class="btn ghost" onclick={() => app.actions.remove([m.id], true)}><Trash size={14} /> {t("act.delete")}</button>
      <span class="anchor">
        <button class="btn ghost icon" onclick={() => (menuOpen = !menuOpen)} title={t("act.more")} aria-label={t("act.more")}><Ellipsis size={14} /></button>
        <Popover bind:open={menuOpen} align="left">
          <button class="mi" onclick={() => { menuOpen = false; app.selection.flag("flagged", !m.flags.flagged, [m.id]); }}>
            <Flag size={15} /> {m.flags.flagged ? t("act.unflag") : t("act.setFlag")}
          </button>
          <button class="mi" onclick={() => { menuOpen = false; app.selection.flag("seen", !m.flags.seen, [m.id]); }}>
            {#if m.flags.seen}<Mail size={15} /> {t("act.markUnread")}{:else}<MailOpen size={15} /> {t("act.markRead")}{/if}
          </button>
          <button class="mi" onclick={() => { menuOpen = false; app.actions.archive([m.id], true); }}><Archive size={15} /> {t("act.done")}</button>
          <button class="mi" onclick={() => { menuOpen = false; printRow(m.id); }}><Printer size={15} /> {t("act.print")}</button>
        </Popover>
      </span>
    </div>
  {/if}
</article>

<style>
  .letter {
    border-bottom: 1px solid var(--line);
  }

  /* The last letter of a side closes it, whether «Ещё N писем» stands above or below it. */
  .letter:last-of-type {
    border-bottom: none;
  }

  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 9px 12px;
    border: none;
    background: none;
    text-align: left;
    font-size: 13px;
  }

  .head:hover {
    background: var(--hover);
  }

  /* Unfolded: the strip above the pane's header only folds the letter back (4.6 revised). */
  .head.bare {
    justify-content: flex-end;
    padding: 4px 12px;
  }

  .unread .who {
    font-weight: 650;
  }

  .mini {
    width: 24px;
    height: 24px;
    border-radius: 50%;
    color: #fff;
    font-size: 10px;
    font-weight: 700;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  /* A photo fills the circle; logos are drawn for a white ground. */
  .mini.pic {
    background: #fff;
    overflow: hidden;
    box-shadow: inset 0 0 0 1px var(--line);
  }

  .mini.pic img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }

  .who {
    flex: none;
    max-width: 45%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* The preview of a folded letter takes the rest of the row and is cut to it. */
  .peek {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .when,
  .folder {
    flex: none;
    margin-left: auto;
    font-size: 12px;
  }

  .folder {
    margin-left: 0;
  }

  /* The paperclip takes over the date's place at the right end. */
  .clip {
    flex: none;
    display: inline-flex;
    margin-left: auto;
  }

  .clip + .when {
    margin-left: 0;
  }

  .chev {
    flex: none;
    display: inline-flex;
    color: var(--muted);
  }

  .chev.open {
    transform: rotate(180deg);
  }

  .draft-tag {
    flex: none;
    color: var(--accent-text);
    font-weight: 600;
    font-size: 12px;
  }

  .letter-body {
    padding: 0 12px 10px;
  }

  /* The card of the meeting keeps the row's margins, as the body does: the pane's own are wider. */
  .letter-card :global(.cal) {
    margin: 8px 12px 10px;
  }

  /* The letter's own card is the pane's (ReaderBody): inside the row it keeps the row's margins. */
  .letter-body :global(.body) {
    margin: 0;
  }

  .loading {
    padding: 8px 12px 10px;
    margin: 0;
  }

  .acts {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 0 12px 10px;
  }

  .anchor {
    position: relative;
    display: inline-flex;
  }

  .icon {
    min-width: 32px;
    justify-content: center;
    font-size: 15px;
  }
</style>
