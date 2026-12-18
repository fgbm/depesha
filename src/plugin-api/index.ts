// The contract between Depesha's core and its plugins. A plugin imports from here and
// nowhere else in the app (plugin-api/boundary.test.ts checks it), so it can later move
// to its own repository. Everything a plugin adds goes through `PluginContext.ui` and is
// removed by the core when the plugin is switched off.

import type { Component } from "svelte";
import type { ActsOn, Addr, ComposeDraft, FolderInfo, FollowupInfo, FollowupPlan, ListQuery, MessageRow, Moved, OpenedMessage, Waiting } from "../lib/types";

export type { ActsOn, Addr, ComposeDraft, FolderInfo, FollowupInfo, FollowupPlan, ListQuery, MessageRow, Moved, OpenedMessage, Waiting };
export type { Answer, Attendee, Meeting, Notice, Party, Wall } from "../lib/types";
export { Keys, LaterMenu, MeetingCard, Popover, Select, type KeysProps, type LaterMenuProps, type MeetingCardProps, type PopoverProps, type SelectProps } from "./components";
export { fromLocalInput, sendLaterPresets, toLocalInput, when, type Preset } from "../lib/later";
// @experimental, not part of the v1 contract (see whenMenu.svelte.ts).
export { closeWhenMenu, openWhenMenu, provideWhenMenu, whenMenuAvailable, whenMenuRequest, type WhenExtras, type WhenMenuRequest } from "./whenMenu.svelte";
export { anchorOf, placeMenu, placeSide, type Anchor, type Placed } from "../lib/anchor";
export { DEFAULT_WORK_TIME, formatClock, parseClock, type Clock, type WorkTime } from "../lib/workTime";
export { addrName, listDate, matches, roleLabel, size } from "../lib/format";
export { keyText } from "../lib/keymap";
export { instant } from "../lib/meeting";
export type { FileViewer, ViewedFile } from "../lib/viewer";
import type { FileViewer } from "../lib/viewer";
import type { Meeting, Notice } from "../lib/types";
import type { Anchor } from "../lib/anchor";
import type { WorkTime } from "../lib/workTime";
import { meetingAnswers } from "../lib/meetingAnswers.svelte";

/** Opens the core's menu of answers at `at` for an invitation letter, the one «Answer the invitation» opens in the reader, with the same toast, undo and `z`; `onclose` runs once the menu goes, whatever the way. */
export function openAnswerMenu(request: { letter: { account_id: string; message_id: string }; at: Anchor; onclose?: () => void }): void {
  // A letter without a Message-ID takes no answer: the menu would take the pick and send nothing.
  if (!request.letter.message_id) return;
  meetingAnswers.openFor(request.letter, request.at, request.onclose);
}

export type Lang = "en" | "ru";

/** Text in the interface languages; plugins carry their own strings. */
export interface Text {
  en: string;
  ru: string;
}

/** Plural forms by Intl.PluralRules category; `other` is required. */
export interface PluralForms {
  one?: string;
  few?: string;
  many?: string;
  other: string;
}

export interface PluginManifest {
  id: string;
  name: Text;
  description: Text;
  /** Off until the user switches it on in Settings → Plugins; without it a plugin is on from the start. */
  defaultOff?: boolean;
}

export interface Plugin {
  manifest: PluginManifest;
  /** Registers contributions; whatever it registers is undone when the plugin is switched off. */
  activate(ctx: PluginContext): void | (() => void);
}

/** A component with the props to render it. Props are the plugin's business, hence `any`. */
export interface Rendered {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  component: Component<any>;
  props?: Record<string, unknown>;
}

export interface Command {
  id: string;
  title: () => string;
  /** Shown next to the title, e.g. "h". */
  hint?: () => string;
  /** Extra words the palette finds the command by, besides its title. */
  synonyms?: () => string;
  /** Offered only when this holds. */
  when?: () => boolean;
  run: () => void;
}

/**
 * A command with a key. It is listed on the «Keys» page, where the user may change the
 * key; a default key taken already (by the core, the user or a plugin before) is not
 * taken from them: the command goes without one, and the user is told once.
 * Keys are named "Mod+k" (Ctrl, Cmd on macOS), "Shift+r", "h", "Delete"; letters by
 * their Latin letter, so they work on any layout.
 */
export interface KeyBinding {
  id: string;
  title: () => string;
  key?: string;
  run: () => void;
  when?: () => boolean;
  /** `everywhere` in the main window, or `list` (default): the list and the letter. */
  where?: "everywhere" | "list";
}

/** A command of the «Keys» page, as the page shows it. */
export interface KeyInfo {
  id: string;
  title: string;
  /** The keys in force now, best first: a default key someone else took is not among them. */
  keys: string[];
  defaults: string[];
  /** `main`: the main window outside text fields; `compose`: the composition window; `all`: both. */
  scope: "main" | "compose" | "all";
  /** The area of the page; `other` holds the commands of the palette. */
  group: "everywhere" | "list" | "compose" | "other";
  /** "core" or the plugin's id. */
  owner: string;
  /** Its keys are not changed: Ctrl+K of the palette. */
  locked: boolean;
  /** The user gave it keys other than the defaults. */
  changed: boolean;
}

/** What giving a command exactly some keys would do; nothing is saved. */
export type KeyCheck =
  | {
      ok: {
        keys: string[];
        /** The command's entry of `keybindings.custom` to save; null when the keys are the defaults and the entry goes. */
        entry: string[] | null;
        /** The user's keys the check was made against, by command id. */
        base: Record<string, string[]>;
      };
    }
  | { unknown: true }
  | { locked: true }
  /** A text that names no key, as it was written. */
  | { bad: { key: string } }
  | {
      problem: {
        key: string;
        /** `system`: copy, paste and cut; `palette`: Ctrl+K; `letter`: a key that types, in the composition window. */
        kind: "system" | "palette" | "letter";
      };
    }
  /** The key is another command's that works at the same time; it is never taken from it. */
  | { conflict: { key: string; other: string; otherTitle: string } };

export interface MessageAction {
  id: string;
  title: () => string;
  icon?: Component;
  hint?: string;
  when?: (msg: OpenedMessage) => boolean;
  run: (msg: OpenedMessage) => void;
}

/**
 * An item in the context menu of list rows. `ids` are the rows it applies to: the
 * selection, or the row clicked. With `menu`, the item opens that component in its
 * place; the core adds the props `ids` and `done` (closes the menu).
 */
export interface RowAction {
  id: string;
  title: () => string;
  icon?: Component;
  hint?: string;
  /** The command whose key the item shows, as the user set it (instead of `hint`). */
  command?: string;
  when?: (ids: number[], rows: MessageRow[]) => boolean;
  /** `at`: the pointer, where a menu of the plugin's own opens. */
  run?: (ids: number[], at?: Anchor) => void;
  menu?: Rendered;
}

export interface Banner {
  text: string;
  /** `good`: something went as hoped, e.g. the awaited answer came. */
  tone?: "info" | "warn" | "good";
  icon?: Component;
  /** Lines under the text, shown as they are (line breaks kept): what an action will send. */
  details?: { label: string; value: string }[];
  /** In a narrow window the details fold into the "⋯" menu under this title; without it they stay shown. */
  detailsTitle?: string;
  /** In a narrow window the first one stays a button, the others fold into "⋯". */
  actions?: { title: string; run: () => void; primary?: boolean }[];
}

export interface RowTag {
  icon?: Component;
  text: string;
  /** Small and quiet in the first line, before the date, e.g. the kind of a reminder; hidden in a narrow list. */
  note?: { text: string; icon?: Component };
  title?: string;
  alert?: boolean;
  /** Green: e.g. an answer came. */
  good?: boolean;
  /** Blue: where the letter is going, e.g. "to Waiting for reply". */
  info?: boolean;
}

/** The meeting of an invitation's card, as `ui.meetingNote` is told it. */
export interface MeetingAt {
  meeting: Meeting;
  /** Unix seconds: the wall clock read in its zone, else by its offset, else by the reader's clock (a date without a zone). */
  start: number;
  /** Unix seconds, read as `start`; without an end, the start again, or a day after it for a whole day. */
  end: number;
  /** The mailbox the card is shown for. */
  account_id: string;
}

/** The card as `ui.meetingAction` is told it: the props of `MeetingCard`, with an empty `message_id` for a card without its letter. */
export interface MeetingCardAt {
  notice: Notice;
  row: { account_id: string; message_id: string };
}

/** A list view of its own, e.g. "Snoozed": a sidebar entry and a query. */
export interface View {
  id: string;
  title: () => string;
  icon: Component;
  /** Sidebar badge; the entry is hidden while it returns 0. */
  count: () => number;
  query: () => ListQuery;
  /** Recipients instead of senders in the list (sent mail). */
  showRecipients?: boolean;
  empty: () => string;
  /** A segmented switch over the list, e.g. Active / Closed; `query` reads what it chose. */
  tabs?: ViewTabs;
  /** The sidebar entry shows while this holds, even with nothing to count. */
  shown?: () => boolean;
}

/** A page in place of the list and the reader, with a sidebar entry after «Contacts», e.g. a calendar. */
export interface Page {
  id: string;
  title: () => string;
  icon: Component;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  component: Component<any>;
  props?: Record<string, unknown>;
  /** The sidebar entry and the palette command are there while this holds; a page shown when it stops goes home. */
  shown?: () => boolean;
}

export interface ViewTabs {
  options: () => { id: string; title: string; count?: number }[];
  current: () => string;
  select: (id: string) => void;
}

/** The list a filter applies to: each list keeps its own choice. */
export interface ListScope {
  /** Stable key of the list, e.g. `folder:<account>:INBOX` or `unified:inbox`. */
  key: string;
  /** An inbox: all inboxes, or the inbox of one mailbox. */
  inbox: boolean;
}

/**
 * Which messages a list shows, e.g. All / People / Newsletters: a section of the list's
 * "View" menu, next to the order. The first option means "no filter"; any other is
 * named on the "View" button so hidden mail is not forgotten.
 */
export interface ListFilter {
  /** The section's title, e.g. "Show". */
  title: () => string;
  options: () => { id: string; title: string }[];
  current: (list: ListScope) => string;
  select: (list: ListScope, id: string) => void;
  /** Extra conditions for the list's query under its current option. */
  query: (list: ListScope) => Partial<ListQuery>;
  /**
   * What an option counts, e.g. unread newsletters: extra conditions for a count over the
   * list's own scope. The number shows beside the option; none when it returns nothing.
   */
  count?: (list: ListScope, id: string) => Partial<ListQuery> | undefined;
}

/** One entry of a typography table: the characters typed, and those that stand in their place. */
export interface Replacement {
  from: string;
  to: string;
}

/** A letter for `mail.saveDraft`. */
export interface NewDraft {
  account_id: string;
  /** The letter it answers, by its number: the recipients, the subject and the quote come from it. */
  reply_to?: number;
  /** With `reply_to`: the answer goes to everyone. */
  all?: boolean;
  /** The letter it forwards, by its number: the subject, the forwarded letter and its files come from it. */
  forward?: number;
  /** The next three: of a letter that answers none; a forward takes only `to` and `cc`. */
  to?: Addr[];
  cc?: Addr[];
  subject?: string;
  /** What is written, above the signature and the quote; plain text. */
  text: string;
  /** The saved draft this one takes the place of. */
  replace?: { id: number; message_id: string };
}

export interface SavedDraft {
  /** The copy in Drafts; null when the server does not show it. */
  copy: { id: number; message_id: string } | null;
  subject: string;
}

/** The compose window as plugins see it. */
export interface ComposeContext {
  /**
   * The letter being written. In a plain or Markdown letter `draft.text` may be set as a
   * whole; in an HTML letter (`draft.format === "html"`) it is only the plain version of
   * the HTML and is read-only: a value set there is put back. Use `insertText` instead.
   */
  readonly draft: ComposeDraft;
  accountEmail(): string;
  /** The mailbox the letter is written from, as chosen in "From". */
  accountId(): string;
  /** The colour that marks that mailbox: a plugin may tint the window's title with it. */
  accountColor(): string;
  /** Inserts at the caret. */
  insertText(text: string): void;
  /** Send parameters the core passes to the backend; plugins set them. */
  /**
   * `followupSecs`: remind when no answer comes that long after sending; `followupDays` is the older form of it.
   * `followup`: the rest of that wait (a deadline, repeats, the awaited recipient, the choice's name).
   */
  /** `park`: the answer takes its letter out of the inbox, to the archive (a chosen wait takes it to "Waiting for reply" instead); null: as the mailbox says. */
  options: { at: number | null; followupDays: number | null; followupSecs: number | null; followup: FollowupPlan | null; park: boolean | null };
  /**
   * The window's Alt keys that a plugin's control answers: `park` (Alt+I, the box "out of the
   * inbox") and `remind` (Alt+R, the reminder's menu). Returns the way to stop answering.
   */
  onAction(action: "park" | "remind", run: () => void): () => void;
  /** Sends now, or at `at`, after the checks. */
  send(at?: number | null): void;
}

/**
 * A plugin's own small store, read synchronously: what it needs at its first frame, such as the
 * count of a sidebar row. Keys are the plugin's alone, values are JSON. A missing or broken
 * value reads as `fallback`, and a store that refuses does not throw. Not reactive, kept when
 * the plugin is switched off, and not synced between machines.
 */
export interface PluginStorage {
  get<T>(key: string, fallback: T): T;
  set(key: string, value: unknown): void;
  remove(key: string): void;
}

export interface PluginContext {
  readonly id: string;
  lang(): Lang;
  t(text: Text, params?: Record<string, string | number>): string;
  /** `{n}` in the form for `n`. */
  plural(n: number, forms: { en: PluralForms; ru: PluralForms }): string;
  /** Every command on offer now: the core's and all plugins'. */
  commands(): Command[];
  /** The key of a command now, as the user set it ("Mod+k", "h"); none without one. */
  keyOf(commandId: string): string | undefined;
  /** A tooltip with the command's key: "Snooze (h/р)"; without a key, the text alone. */
  keyTitle(text: string, commandId: string): string;
  /** True when the press is the command's key in the main window, as the core reads it: the user's keys, on any layout. */
  isKey(e: KeyboardEvent, commandId: string): boolean;
  /**
   * Opens Settings → «Keys» at a command, highlighting its row: the entry from the palette
   * (Alt+Enter). A command the page has no row for — a context one — is searched for by
   * `title` instead (#46).
   */
  editKeys(commandId: string, title: string): void;
  /**
   * The address book (#104), for a plugin that offers people: who matches what was typed, by
   * name, address or note, and the way to a person's card and to all their letters. The book
   * is the main window's.
   */
  people: {
    find(query: string): { name: string; email: string; emails: string[] }[];
    /** Opens the book at the person: their card. */
    open(email: string): void;
    /** Shows every letter of the person, from any of their addresses. */
    allMail(email: string): void;
  };

  /** Whether other built-in plugins are switched on, e.g. for a calendar that shows snoozed letters only while the snooze plugin is on. */
  plugins: {
    /** True while the plugin of this id is there and switched on; reactive. */
    enabled(id: string): boolean;
  };

  mail: {
    opened(): OpenedMessage | null;
    /** Selected messages, or the opened one. */
    selection(): number[];
    accounts(): { id: string; email: string; display_name: string; label?: string; waiting?: Waiting }[];
    /** The colour that marks the mailbox in the sidebar, as `ComposeContext.accountColor` gives it. */
    accountColor(id: string): string;
    folders(): FolderInfo[];
    /** Takes messages out of the list, runs `run`, offers undo of the moves it returns. */
    perform(text: string | ((moved: Moved[]) => string), ids: number[], run: (ids: number[]) => Promise<Moved[]>, failText: string): Promise<void>;
    /**
     * Offers to take back something that is not a move: a toast with a button, and "z" does the same.
     * `done` runs once when the offer runs out with nothing taken back, or at once when its window closes, which waits a few seconds for the promise it returns.
     */
    offerUndo(text: string, run: () => Promise<void>, done?: () => void | Promise<void>): void;
    reload(): void;
    /** Like `reload`, but for backend events in bursts: waits out the burst, then reloads once. */
    scheduleReload(): void;
    showView(id: string): void;
    /** From a letter window too: the main window shows it. */
    showPage(id: string): void;
    /** The list shows this plugin view now. */
    viewing(id: string): boolean;
    /** Opens an empty compose window. */
    compose(): void;
    /** Answers the opened letter; to one's own sent letter, to its recipients again. */
    reply(all: boolean): void;
    /** Saves a letter into Drafts without a window, with the mailbox's signature and format. */
    saveDraft(draft: NewDraft): Promise<SavedDraft>;
    /** Opens a draft in its composition window. */
    editDraft(copy: { id: number; message_id: string }): Promise<void>;
    /** The saved draft as it would leave, with what the checks before sending warn about; refused when the copy is gone, changed or open in a window. */
    draftToSend(copy: { id: number; message_id: string }): Promise<{ account_id: string; draft: ComposeDraft; warnings: string[] }>;
    /**
     * Queues the saved draft as it is to leave after `delaySecs`, refused as `draftToSend` is. With a
     * delay, a toast that names `by` and the recipients lives 10 s, and its undo takes the letter back
     * into a window; the Outbox row names `by` too. Answers when the letter leaves, in Unix seconds,
     * and the addresses it goes to (to, cc and bcc).
     */
    sendDraft(copy: { id: number; message_id: string }, o: { delaySecs: number; by: string }): Promise<{ at: number; to: string[] }>;
    /** Opens a letter with its conversation, as a click on its row; with `view`, that plugin view's list is shown first. Main window only. */
    open(id: number, view?: string): Promise<void>;
    /** The main window, with the list; false in a window of one letter. */
    main(): boolean;
  };
  /** Backend commands (see src-tauri/src/commands.rs); the core's IPC contract. */
  backend<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  /** Backend events, e.g. "counters-changed". Unsubscribed with the plugin. */
  onBackend(event: string, run: (payload: unknown) => void): void;
  /** Opens a web link after the user confirms the real address. */
  openLink(url: string): void;
  toast(text: string, opts?: { error?: boolean; action?: { label: string; run: () => void }; ms?: number }): void;
  fail(e: unknown, prefix?: string): void;

  /** Where a menu opened by a key hangs: under the selected row of the list, over it when there is no room below (#96). */
  anchor(): Anchor;
  /** The user's day from Settings → Snooze and waiting: when the day and the evening begin, the working days. Reactive. */
  workTime(): WorkTime;
  /** What Settings calls a field of the app settings (`threads`, `dnd_until`), in the user's language; none for a key it does not name. */
  settingName(key: string): string | undefined;
  /** A built-in plugin's name from its manifest, in the user's language; none for an unknown id. */
  pluginName(id: string): string | undefined;
  /** What a mailbox's page calls a field of the mailbox (`label`, `waiting`), in the user's language; none for a key it does not name. */
  mailboxFieldName(key: string): string | undefined;
  /** The «Keys» page in the main window; a letter's window lists no command and knows none. */
  keys: {
    list(): KeyInfo[];
    /** What giving the command exactly `keys` would do: written as people write them, duplicates dropped, none taking all its keys away. */
    check(id: string, keys: string[]): KeyCheck;
  };

  /** Per-plugin settings, kept with the app settings. Reactive; `get` hands out a copy, only `set` changes them. */
  settings: {
    get<T>(key: string, fallback: T): T;
    set(key: string, value: unknown): void;
  };
  storage: PluginStorage;

  ui: {
    command(c: Command): void;
    keybinding(b: KeyBinding): void;
    /** A key without a command of its own: on the «Keys» page under the plugin's name. */
    keybinding(key: string, run: () => void, when?: () => boolean): void;
    /** Buttons in the reader toolbar, before "Delete". */
    readerToolbar(r: Rendered): void;
    /** Buttons in the panel for several selected messages. */
    bulkToolbar(r: Rendered): void;
    /** Next to the sender's name in the reader. */
    readerHeader(r: Rendered): void;
    /** Items in the reader's "More" menu. */
    messageAction(a: MessageAction): void;
    /** Items in the context menu of list rows. */
    rowAction(a: RowAction): void;
    banner(provider: (msg: OpenedMessage) => Banner | null): void;
    rowTag(provider: (row: MessageRow) => RowTag | null): void;
    /** A line in a meeting card, last of its rows, e.g. what else is on then; none on a cancelled meeting or an answer, and a throw costs only that line. */
    meetingNote(provider: (m: MeetingAt) => Rendered | null): void;
    /** A control in a meeting card's row of actions, before «⋯», on a cancelled meeting too; a throw costs only that control. */
    meetingAction(provider: (card: MeetingCardAt) => Rendered | null): void;
    view(v: View): void;
    page(p: Page): void;
    /** Which messages lists show; lists without mail from outside (Sent, Drafts) do not offer it. */
    listFilter(f: ListFilter): void;
    /** Controls in the compose window; the core adds the `compose` prop to `props`. */
    composeControl(c: {
      component: Component<{ compose: ComposeContext; ctx: PluginContext }>;
      props: { ctx: PluginContext };
      order?: number;
      /**
       * `send`: joined to the Send button; `footer` (default): after the core's buttons;
       * `line`: a quiet line above them; `from`: in the window's title bar, beside the mailbox label.
       */
      slot?: "send" | "footer" | "line" | "from";
    }): void;
    /**
     * A table of typography replacements for the compose editor: `from` as the user typed it,
     * `to` in its place. The core keeps the order of the tables it holds.
     */
    composeReplacements(table: Replacement[]): void;
    /** Warnings before sending; returning any stops sending until the user confirms. */
    sendCheck(check: (draft: ComposeDraft, accountEmail: string) => string[]): void;
    /**
     * A group in Settings, marked as the plugin's. It stands on the plugins' page, whatever the
     * plugin is about. `page` is accepted and ignored: it was a page of its own for the group in
     * 0.8.0–0.8.1, and a plugin that still passes it works.
     */
    settingsSection(s: {
      title: () => string;
      component: Component<{ ctx: PluginContext }>;
      props: { ctx: PluginContext };
      /** @deprecated Ignored: every group stands on the plugins' page. */
      page?: string;
    }): void;
    /** Shows this plugin's page of Settings with its first group lit, as a search hit is. */
    openSettings(): void;
    /** Rendered on top of the window, e.g. a command palette. */
    overlay(r: Rendered): void;
    /**
     * A renderer of attachments in the viewer: a new format, or a better one for a format
     * the core shows (the core's have priority 0). The component gets `file` besides `props`.
     */
    fileViewer(v: FileViewer): void;
  };
}
