// The main window's list: which view it shows and in what order, the selection of rows,
// opening and moving through it. The list itself (./list.svelte) reads the rows; here is
// what the user does with them. `app.*` on the store delegates straight to these methods.

import type { MailboxController } from "./mailboxes.svelte";
import type { SettingsController } from "./settings.svelte";
import type { UiController } from "./ui.svelte";
import { emitTo } from "@tauri-apps/api/event";
import { api } from "./api";
import { debounce } from "./debounce";
import { t } from "./i18n.svelte";
import type { ListController, View } from "./list.svelte";
import type { Reader } from "./reader.svelte";
import type { MessageRow, SortKey } from "./types";

/** What the list view and the selection need from the app store. */
export interface SelectionHost {
  readonly mailboxes: Pick<MailboxController, "folder" | "home">;
  readonly settingsCtl: Pick<SettingsController, "patchSettings" | "settings">;
  readonly list: Pick<ListController, "collapse" | "inboxLike" | "listFilter" | "listKey" | "loadMore" | "mark" | "messages" | "ownSort" | "placed" | "reload" | "remove" | "reset" | "scheduleReload" | "searchServer" | "sort" | "threadRow" | "unpin" | "view">;
  readonly reader: Pick<Reader, "close" | "conversation" | "flagEpoch" | "open" | "openError" | "opened" | "openingRow" | "showing">;
  readonly ui: Pick<UiController, "fail" | "track">;
  /** The letter of a separate message window; null in the main window. */
  readonly windowOf: number | null;
  /** A folder was opened: read its rights and labels (#42); quietly from the cache, from the server when never checked. */
  folderOpened?(accountId: string, folder: string): void;
}

export class SelectionController {
  selected = $state<Set<number>>(new Set());
  anchor = $state<number | null>(null);
  /** The letter a key move waits to open: the last key wins. */
  private pendingOpen: number | null = null;
  private openSoon = debounce(() => {
    const id = this.pendingOpen;
    this.pendingOpen = null;
    if (id !== null) void this.host.reader.open(id);
  }, 120, 400);
  /** The folder to sync once the clicks stop: the last folder wins (#71). */
  private syncTimer: ReturnType<typeof setTimeout> | null = null;
  /** Where the shown search was started from. */
  private origin = $state.raw<{ view: View; letter: number | null } | null>(null);

  constructor(private host: SelectionHost) {}

  /** Inbox lists: all inboxes, or the inbox of one mailbox. */
  inboxLike() { return this.host.list.inboxLike(); }
  /** The key the current list keeps its own order and filter under; null for lists without them. */
  listKey() { return this.host.list.listKey(); }
  /** The filter of plugins (People / Newsletters) with the list it applies to. */
  listFilter() { return this.host.list.listFilter(); }
  sort() { return this.host.list.sort(); }
  ownSort() { return this.host.list.ownSort(); }

  /** Orders the current list (`own`), or every list without an order of its own. */
  async setSort(sort: SortKey[], own = this.ownSort()) {
    const key = this.listKey();
    const view_sorts = { ...(this.host.settingsCtl.settings.view_sorts ?? {}) };
    let list_sort = this.host.settingsCtl.settings.list_sort ?? [];
    if (own && key) view_sorts[key] = sort;
    else {
      if (key) delete view_sorts[key];
      list_sort = sort;
    }
    this.host.list.unpin();
    await this.host.settingsCtl.patchSettings({ list_sort, view_sorts });
    this.reload();
  }

  /** Bytes of the selected rows: a conversation counts with its letters in the list. */
  selectedSize(): number {
    return this.host.list.placed().reduce((sum, r) => (this.selected.has(r.m.id) ? sum + (r.m.thread_size ?? r.m.size) : sum), 0);
  }

  /** Selects every row of the list: "Select all found" in a search, Ctrl+A. */
  selectAll() {
    // The rows the list shows now, the letters of an unfolded thread among them (#179).
    const ids = this.host.list.placed().map((r) => r.m.id);
    if (this.host.windowOf !== null || !ids.length) return;
    this.selected = new Set(ids);
  }

  scheduleReload() { this.host.list.scheduleReload(); }

  /** Reloads the current list keeping as many rows as are shown now; a message window has none. */
  async reload() {
    if (this.host.windowOf === null) await this.host.list.reload();
  }

  /** Letters the reader shows now: the open one and its conversation. */
  showing(): number[] { return this.host.reader.showing(); }

  /** The list was read again: selections of rows that disappeared (moved, deleted elsewhere) go. */
  async listed(ids: Set<number>, search: boolean) {
    const kept = [...this.selected].filter((id) => ids.has(id));
    if (kept.length !== this.selected.size) this.selected = new Set(kept);
    // Not in the list is not gone: a letter opened from its conversation (an older one,
    // my answer in Sent) is not a row of a grouped list. Closed only when it left the cache.
    const opened = this.host.reader.opened;
    if (opened && !ids.has(opened.row.id) && !search) {
      // A failed check keeps the letter open; it is repeated on the next list change.
      const rows = await api.messagesById([opened.row.id]).catch(() => null);
      if (rows?.length === 0 && this.host.reader.opened === opened) this.host.reader.opened = null;
    }
  }

  /** Searches on the servers too: finds mail older than the local cache. */
  searchServer() { return this.host.list.searchServer(); }
  loadMore() { return this.host.list.loadMore(); }

  async setView(v: View) {
    if (this.host.windowOf !== null) {
      // A message window has no list: the main window shows it.
      await emitTo("main", "window-view", v);
      return;
    }
    this.remember(v);
    this.host.list.reset(v);
    this.host.reader.close();
    this.host.reader.openError = null;
    this.selected = new Set();
    // The list shows the cache at once; fresh mail from the server follows quietly after it.
    if (v.kind === "folder") this.scheduleSync(v.account_id, v.folder);
    else this.cancelSync();
    await this.reload();
    // The folder's rights and labels are read on its opening (#42): quietly from the cache,
    // and from the server when the folder was never checked. No "check all folders" button.
    if (v.kind === "folder") this.host.folderOpened?.(v.account_id, v.folder);
  }

  get searchedFrom(): View | null {
    return this.origin?.view ?? null;
  }

  /** Called before the view changes: a search from a search keeps the first way back. */
  private remember(next: View) {
    if (next.kind !== "search") this.origin = null;
    else if (this.host.list.view.kind !== "search") {
      const letter = this.pendingOpen ?? this.host.reader.openingRow?.id ?? this.host.reader.opened?.row.id ?? null;
      this.origin = { view: this.host.list.view, letter };
    }
  }

  /** Closes the search: back to the view and the letter it was started from. */
  async leaveSearch() {
    if (this.host.list.view.kind !== "search") return;
    const back = this.origin;
    const view = back?.view ?? this.host.mailboxes.home();
    await this.setView(view);
    if (back?.letter == null) return;
    // The letter may be gone since, and the user may have gone on while the list was read.
    const rows = await api.messagesById([back.letter]).catch(() => null);
    const moved = this.host.list.view !== view || this.selected.size || this.host.reader.openingRow || this.host.reader.opened;
    if (rows?.length && !moved) await this.select(back.letter);
  }

  /** Syncs a folder only once the user stopped on it: clicking through folders asks for one. */
  private scheduleSync(accountId: string, folder: string) {
    this.cancelSync();
    this.syncTimer = setTimeout(() => {
      this.syncTimer = null;
      // Nothing is asked of the user here, so the sync stays off the progress line and off the
      // user's queue: it waits behind their actions and does not lift a network pause. A
      // failure is shown by the tasks of the backend (tasks-changed), not here.
      void api.syncNow(accountId, folder, true).catch(() => {});
    }, 300);
  }

  private cancelSync() {
    if (this.syncTimer) clearTimeout(this.syncTimer);
    this.syncTimer = null;
  }

  async select(id: number, mode: "single" | "toggle" | "range" = "single", defer = false) {
    if (mode === "toggle") {
      const s = new Set(this.selected);
      if (s.has(id)) s.delete(id);
      else s.add(id);
      this.selected = s;
      this.anchor = id;
      if (s.size !== 1) return;
      id = [...s][0];
    } else if (mode === "range" && this.anchor !== null) {
      // The rows the list shows now, the letters of an unfolded thread among them (#179).
      const rows = this.host.list.placed().map((r) => r.m.id);
      const a = rows.indexOf(this.anchor);
      const b = rows.indexOf(id);
      if (a >= 0 && b >= 0) {
        const [from, to] = a < b ? [a, b] : [b, a];
        this.selected = new Set(rows.slice(from, to + 1));
        return;
      }
    } else {
      this.selected = new Set([id]);
      this.anchor = id;
    }
    // A letter going to "Waiting for reply" goes once the user leaves it.
    this.host.list.collapse(this.selected);
    if (defer) {
      // A key move: the reader opens the letter once the keys stop (#71).
      this.pendingOpen = id;
      this.openSoon();
      return;
    }
    // A click or a call from elsewhere opens at once; a pending key move is dropped.
    this.openSoon.cancel();
    this.pendingOpen = null;
    await this.host.reader.open(id);
  }

  /** Puts the cursor of the keys on a row; the letter stays unopened. */
  point(id: number) {
    this.openSoon.cancel();
    this.pendingOpen = null;
    // Another letter left open would not be the one the keys act on.
    if (this.host.reader.opened?.row.id !== id) this.host.reader.close();
    this.selected = new Set([id]);
    this.anchor = id;
  }

  move(step: 1 | -1) {
    // The rows the list shows now: the letters of an unfolded thread are rows of it too (#179).
    const rows = this.host.list.placed().map((r) => r.m);
    if (rows.length === 0) return;
    // The selection follows the keys at once; `opened` is the previous letter until the
    // open returns, so it must not be what the next move counts from (#71).
    const current = [...this.selected][0] ?? this.host.reader.openingRow?.id ?? this.host.reader.opened?.row.id;
    const i = rows.findIndex((m) => m.id === current);
    const next = rows[Math.min(rows.length - 1, Math.max(0, i < 0 ? 0 : i + step))];
    if (next) void this.select(next.id, "single", true);
  }

  selectedIds(): number[] {
    // A message window acts on the letter it shows, also after a click in its conversation.
    if (this.host.windowOf !== null) return this.host.reader.opened ? [this.host.reader.opened.row.id] : [];
    if (this.selected.size) return [...this.selected];
    return this.host.reader.opened ? [this.host.reader.opened.row.id] : [];
  }

  /** Takes rows out of the list and opens the next one: triage keeps going. */
  takeOut(ids: number[]) {
    // A message window keeps showing its letter until the action is through.
    if (this.host.windowOf !== null) return;
    // The place of the first row taken out, in the order the list shows: a letter of an
    // unfolded thread is a row of it too, and the cursor goes on to the next one (#179).
    const at = this.host.list.placed().findIndex((r) => ids.includes(r.m.id));
    this.host.list.remove(ids);
    // The letter we took out must not come back from an open still in flight, nor be
    // marked read because that open finished. The next row is current at once.
    this.host.reader.close();
    const rows = this.host.list.placed().map((r) => r.m);
    const next = at >= 0 ? rows[Math.min(at, rows.length - 1)] : undefined;
    if (next) {
      // A held e/#/!/h keeps moving; the letter opens once the keys stop, as j/k do (#71).
      void this.select(next.id, "single", true);
      return;
    }
    this.openSoon.cancel();
    this.pendingOpen = null;
    this.selected = new Set();
    this.anchor = null;
  }

  async flag(change: "seen" | "flagged", value: boolean, ids = this.selectedIds()) {
    if (!ids.length) return;
    const opened = this.host.reader.opened;
    // A change of the read flag by hand stays the last word; tagging a letter is not a
    // change of read state, so it does not cancel the read mark the window is about to make.
    // Only the open letter's own read state is that last word: a change on another letter
    // does not cancel the mark the open one waits for (#71, 0.8.4, #180).
    if (change === "seen" && opened && ids.includes(opened.row.id)) this.host.reader.flagEpoch++;
    for (const id of ids) {
      // A letter of an unfolded thread is a row on screen, but no row of its conversation was
      // acted on: keeping it would hold that conversation in "Unread"/"Flagged" (#179).
      if (!this.host.list.threadRow(id)) this.host.list.mark(id, this.host.list.messages.find((m) => m.id === id));
    }
    // The rows the list shows now, the letters of an unfolded thread among them (#179).
    for (const r of this.host.list.placed()) if (ids.includes(r.m.id)) r.m.flags[change] = value;
    // A letter unfolded in the conversation (0.8.4, #180): its row there follows its flags too.
    for (const m of this.host.reader.conversation) if (ids.includes(m.id)) m.flags[change] = value;
    if (opened && ids.includes(opened.row.id)) opened.row.flags[change] = value;
    try {
      await this.host.ui.track(api.setFlag(ids, { flag: change, value }));
    } catch (e) {
      this.host.ui.fail(e);
    }
  }

  /**
   * `u`: reads or unreads the letters by their own state (#71), never by the letter that
   * was open a moment ago — `j` then `u` within the key window must not carry the previous
   * letter's read state onto the selected one.
   */
  toggleSeen(ids = this.selectedIds()) {
    if (!ids.length) return;
    const seen = (id: number) => {
      // The open letter's own state: opening it marked it read at once (its `opened` row).
      if (this.host.reader.opened?.row.id === id) return this.host.reader.opened.row.flags.seen;
      const m = this.host.list.messages.find((r) => r.id === id) ?? this.host.list.threadRow(id) ?? this.host.reader.conversation.find((r) => r.id === id);
      return m?.flags.seen ?? true;
    };
    return this.flag("seen", !ids.every(seen), ids);
  }

  /** `s`: flags or unflags the letters by their own state, as `toggleSeen` does for read. */
  toggleFlagged(ids = this.selectedIds()) {
    if (!ids.length) return;
    const flagged = (id: number) => {
      if (this.host.reader.opened?.row.id === id) return this.host.reader.opened.row.flags.flagged;
      const m = this.host.list.messages.find((r) => r.id === id) ?? this.host.list.threadRow(id) ?? this.host.reader.conversation.find((r) => r.id === id);
      return m?.flags.flagged ?? false;
    };
    return this.flag("flagged", !ids.every(flagged), ids);
  }

  /** Opens a letter in a window of its own; a draft opens in the composer instead. */
  async openWindow(row: MessageRow) {
    if (this.host.mailboxes.folder(row.account_id, row.folder)?.role === "drafts") {
      await this.select(row.id);
      return;
    }
    try {
      await api.messageWindow(row.id, row.subject || t("noSubject"));
    } catch (e) {
      this.host.ui.fail(e);
    }
  }
}
