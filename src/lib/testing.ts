// Stand-ins for Tauri and the backend in unit tests of the store and its modules. A test
// file mocks the modules with these:
//
//   vi.mock("@tauri-apps/api/event", () => import("./testing").then((m) => m.eventModule));
//   vi.mock("./api", async (orig) => ({ ...(await orig<object>()), api: (await import("./testing")).api }));

import { vi, type Mock } from "vitest";
import type { api as realApi } from "./api";
import type { AppStore } from "./store.svelte";
import type { Answer, MessageRow, OpenedMessage, Settings } from "./types";
import type { MeetingCardAt, Rendered } from "../plugin-api";

/** The host's `ctx.storage`, for plugin tests: they may take only this module from the core. */
export { pluginStorage } from "../plugin-host/storage";

type Api = typeof realApi;
type Handler = (e: { payload: unknown }) => void;

/** Every backend command, a mock answering `undefined` unless a test says otherwise. */
export const api = new Proxy({} as Record<string, Mock>, {
  get: (target, key: string) => (target[key] ??= vi.fn(async () => undefined)),
}) as unknown as { [K in keyof Api]: Mock<Api[K]> };

/** Handlers of backend events, by name, as the store subscribed them. */
export const handlers = new Map<string, Handler>();

export const eventModule = {
  listen: vi.fn(async (name: string, h: Handler) => {
    handlers.set(name, h);
    return () => {};
  }),
  emit: vi.fn(async () => {}),
  emitTo: vi.fn(async () => {}),
};

/** Listeners of the current webview: they hear only what is sent to it, unlike the global `listen`. */
export const webviewListen = vi.fn(async (name: string, h: Handler) => {
  handlers.set(name, h);
  // Stopping takes the handler away, so that a later event reaches nobody.
  return () => {
    if (handlers.get(name) === h) handlers.delete(name);
  };
});
export const webviewOnDragDrop = vi.fn(async (_h: Handler) => () => {});
export const webviewModule = { getCurrentWebview: () => ({ listen: webviewListen, onDragDropEvent: webviewOnDragDrop }) };

export const win = { close: vi.fn(async () => {}), setFocus: vi.fn(async () => {}) };
export const windowModule = { getCurrentWindow: () => win };
export const appModule = { getVersion: vi.fn(async () => "0.0.0") };

/** Pushes one to the handlers, as the backend does. */
export function emit(name: string, payload: unknown = null) {
  const h = handlers.get(name);
  if (!h) throw new Error(`nobody listens to ${name}`);
  h({ payload });
}

// What the backend's `meeting-answered` does to the core's answers. A plugin's test may not import
// them (eslint.config.js). They load on the call: they pull in the store, which other tests mock.
export async function answered(p: { account_id: string; message_id: string; answer: Answer | null }) {
  (await import("./meetingAnswers.svelte")).meetingAnswers.heard(p);
}

// The core's menu of answers, drawn as the main window draws it, for a plugin's test that opens it
// with `openAnswerMenu`. The window's last input is marked too, as main.ts does: the Popover gives
// the focus to a key's menu only. The way to take it away closes the menu too.
export async function answerMenu(target: HTMLElement): Promise<() => void> {
  const [{ mount, unmount }, { default: MeetingMenu }, { meetingAnswers }, { trackInput }] = await Promise.all([
    import("svelte"),
    import("../components/MeetingMenu.svelte"),
    import("./meetingAnswers.svelte"),
    import("./inputMode"),
  ]);
  const stopTracking = trackInput();
  const shown = mount(MeetingMenu, { target });
  return () => {
    meetingAnswers.close();
    void unmount(shown);
    stopTracking();
    delete document.documentElement.dataset.input;
  };
}

// A control a plugin's provider puts in a meeting's card, as `ctx.ui.meetingAction` does, for a
// plugin's test that draws the card without the host. Returns the way to take it away.
export async function meetingAction(provider: (card: MeetingCardAt) => Rendered | null): Promise<() => void> {
  const { registry } = await import("../plugin-host/registry.svelte");
  registry.add("meetingActions", "test", provider);
  return () => registry.removeOwner("test");
}

export const settings = (): Settings => ({
  undo_send_secs: 10,
  notify: "people",
  dnd_until: 0,
  threads: true,
  list_avatars: true,
  bulk_ask_above: 20,
  templates: [],
  updates: "auto",
  language: "auto",
  theme: "system",
  look: "ink",
  disabled_plugins: [],
  enabled_plugins: [],
  plugin_settings: {},
  keybindings: { custom: {}, dismissed: [] },
  disabled_extensions: [],
  oauth_clients: {},
  offline: "30",
  offline_attachments: false,
  sender_logos: true,
  letter_view: "sender",
  meeting_letter: "stay",
  default_account_id: null,
  attachments_dir: "",
  list_sort: [],
  view_sorts: {},
  large_mb: 25,
  image_max_px: 1600,
  compose_format: "plain",
  quota_warn: true,
  quota_levels: [90, 95],
  quota_repeat: "threshold",
  close_action: "ask",
  background_without_tray: false,
  autostart: "off",
  tray_count: true,
  tray_always: true,
  hints: true,
  markdown_parts_note: true,
  day_start: "9:00",
  evening_start: "18:00",
  work_days: [1, 2, 3, 4, 5],
});

/** Answers of an empty mailbox; tests change what they look at. */
export function resetFakes() {
  for (const m of Object.values(api)) (m as Mock).mockReset();
  for (const m of [...Object.values(eventModule), ...Object.values(win), webviewListen]) m.mockReset();
  handlers.clear();
  api.accounts.mockResolvedValue([]);
  api.folders.mockResolvedValue([]);
  api.outbox.mockResolvedValue([]);
  api.settings.mockResolvedValue(settings());
  api.language.mockResolvedValue("en");
  api.tasks.mockResolvedValue([]);
  api.extensions.mockResolvedValue([]);
  api.messages.mockResolvedValue([]);
  api.messagesById.mockResolvedValue([]);
  api.thread.mockResolvedValue([]);
  api.setFlag.mockResolvedValue(undefined);
  api.syncNow.mockResolvedValue(undefined);
  api.undo.mockResolvedValue(undefined);
  for (const a of ["archive", "remove", "spam", "move"] as const) {
    api[a].mockImplementation(async (ids: number[]) => [{ account_id: "a", from: "INBOX", to: "Archive", message_ids: ids.map(String), unseen: [], snoozed: [], waits: [] }]);
  }
  // The extension host listens to its frames on the window; there is no DOM here.
  vi.stubGlobal("window", { addEventListener: () => {}, removeEventListener: () => {} });
}

/** What the backend always sends of a row and a fixture does not care about. */
export const rowDefaults = {
  thread_size: 1,
  followup: null,
  marks: [],
  my_answer: null,
  outgoing: null,
  answer_came: false,
  meeting_answer: null,
  dmarc: false,
  importance: "normal" as const,
  thread_voices: [],
};

/** Filled in for a summary's missing fields. */
export const summaryDefaults = { importance: "normal" as const, thread_index: null, dmarc: false };

export function row(id: number, extra: Partial<MessageRow> = {}): MessageRow {
  return {
    id,
    account_id: "a",
    folder: "INBOX",
    uid: id,
    message_id: `<${id}@example.com>`,
    in_reply_to: null,
    references: [],
    subject: `Letter ${id}`,
    from: { name: null, email: "someone@example.com" },
    to: [],
    cc: [],
    reply_to: [],
    date: 1_000_000 - id,
    size: 1,
    flags: { seen: false, flagged: false, answered: false, draft: false, deleted: false, forwarded: false, answered_all: false },
    has_attachments: false,
    thread: `t${id}`,
    bulk: false,
    thread_count: 1,
    thread_date: 1_000_000 - id,
    thread_senders: [],
    thread_draft: false,
    snoozed_until: null,
    followup_due: null,
    ...rowDefaults,
    thread_size: extra.size ?? 1,
    ...extra,
  };
}

export function rows(from: number, n: number): MessageRow[] {
  return Array.from({ length: n }, (_, i) => row(from + i));
}

export function opened(r: MessageRow): OpenedMessage {
  return {
    row: structuredClone(r),
    view: {
      summary: {
        message_id: r.message_id,
        in_reply_to: r.in_reply_to,
        references: r.references,
        subject: r.subject,
        from: r.from,
        to: r.to,
        cc: r.cc,
        reply_to: r.reply_to,
        date: r.date,
        has_attachments: r.has_attachments,
        bulk: r.bulk,
        unsubscribe: null,
        ...summaryDefaults,
      },
      text: "",
      html: null,
      has_remote_content: false,
      authenticated: false,
      attachments: [],
      send_at: null,
      format: null,
      acts_on: null,
      markdown: null,
      views: ["text"],
      calendar: null,
    },
    trusted_sender: false,
    sender_unverified: false,
    why_unverified: null,
    server_checks_sender: false,
  };
}

/** A promise settled from the outside. */
export function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** Lets every settled promise run its continuations. */
export async function flush() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

/**
 * What a test puts in place of `app` (`vi.mock("../store.svelte", …)`): only the parts the code
 * under test reads. Typed against the store, so a renamed member breaks the mock, not a run.
 */
export interface AppMock {
  ui?: Partial<AppStore["ui"]>;
  selection?: Partial<AppStore["selection"]>;
  compose?: Partial<AppStore["compose"]>;
  settingsCtl?: { settings?: Partial<AppStore["settingsCtl"]["settings"]> };
  mailboxes?: Partial<AppStore["mailboxes"]>;
}

export const appMock = <T extends AppMock>(parts: T) => parts satisfies AppMock;
