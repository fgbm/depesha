// @vitest-environment jsdom
// An undo still on offer in a letter's own window ends with the window: what it held back, a
// meeting's removal from the calendar, reaches the server before the window goes, whatever closes it.
import { afterEach, beforeEach, expect, it, vi } from "vitest";

type Ask = (e: { preventDefault(): void }) => Promise<void>;
const { closing, order } = vi.hoisted(() => ({ closing: { ask: null as Ask | null }, order: [] as string[] }));

vi.mock("@tauri-apps/api/event", () => import("./lib/testing").then((m) => m.eventModule));
// As @tauri-apps/api 2 does it: `close` waits for the listener and destroys the window unless told not to.
vi.mock("@tauri-apps/api/window", () => {
  const own: Record<string, unknown> = {
    onCloseRequested: async (ask: Ask) => {
      closing.ask = ask;
      return () => {};
    },
    close: async () => {
      let kept = false;
      await closing.ask?.({ preventDefault: () => (kept = true) });
      if (!kept) order.push("destroy");
    },
    destroy: async () => void order.push("destroy"),
    hide: async () => void order.push("hide"),
  };
  const win = new Proxy(own, { get: (o, name: string) => o[name] ?? (async () => (name.startsWith("on") ? () => {} : false)) });
  return { getCurrentWindow: () => win };
});
vi.mock("@tauri-apps/api/app", () => import("./lib/testing").then((m) => m.appModule));
vi.mock("@tauri-apps/api/webview", () => import("./lib/testing").then((m) => m.webviewModule));
vi.mock("./lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("./lib/testing")).api }));
vi.mock("./components/Reader.svelte", () => ({ default: () => {} }));
vi.mock("./components/Dock.svelte", () => ({ default: () => {} }));
vi.mock("./components/WindowControls.svelte", () => ({ default: () => {} }));

import { flushSync, mount, unmount } from "svelte";
import MessageWindow from "./MessageWindow.svelte";
import { app } from "./lib/store.svelte";
import { i18n } from "./lib/i18n.svelte";
import { api, deferred, flush, opened, resetFakes, row, settings } from "./lib/testing";
import { getCurrentWindow } from "@tauri-apps/api/window";

const win = () => getCurrentWindow() as unknown as { close(): Promise<void> };

let view: ReturnType<typeof mount> | null = null;

beforeEach(async () => {
  resetFakes();
  // `resetFakes` stands a window without a DOM in; this test has the DOM.
  vi.unstubAllGlobals();
  order.length = 0;
  i18n.lang = "ru";
  api.settings.mockResolvedValue(settings());
  api.language.mockResolvedValue("ru");
  api.accounts.mockResolvedValue([]);
  api.people.mockResolvedValue([]);
  api.hints.mockResolvedValue([]);
  api.open.mockResolvedValue(opened(row(1)));
  view = mount(MessageWindow, { target: document.body, props: { id: 1 } });
  await vi.waitFor(() => expect(app.reader.opened?.row.id).toBe(1));
  flushSync();
});

afterEach(async () => {
  vi.useRealTimers();
  await app.actions.flush(0);
  if (view) void unmount(view);
  view = null;
  document.body.innerHTML = "";
});

// The calendar's removal as `ctx.mail.offerUndo` hands it to the core: the server answers when `server` is resolved.
function removalHeldBack() {
  const server = deferred<void>();
  const removal = vi.fn(async () => {
    order.push("calendar_remove");
    await server.promise;
    order.push("removed");
  });
  app.actions.offer("Встреча удалена из календаря", async () => {}, undefined, removal);
  return { server, removal };
}

it("removes the meeting before the window goes when the letter is archived from the window", async () => {
  const { server, removal } = removalHeldBack();
  api.archive.mockResolvedValue([{ account_id: "a", from: "INBOX", to: "Archive", message_ids: ["<m1@example.org>"], unseen: [], snoozed: [], waits: [] }]);
  const archived = app.actions.archive([1]);
  await vi.waitFor(() => expect(order).toEqual(["hide", "calendar_remove"]));
  server.resolve();
  await archived;
  expect(order).toEqual(["hide", "calendar_remove", "removed", "destroy"]);
  expect(removal).toHaveBeenCalledTimes(1);
});

it("removes the meeting before the window goes on Esc", async () => {
  const { server } = removalHeldBack();
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  await vi.waitFor(() => expect(order).toEqual(["hide", "calendar_remove"]));
  server.resolve();
  await vi.waitFor(() => expect(order).toEqual(["hide", "calendar_remove", "removed", "destroy"]));
});

// Hidden, the window takes no key while it waits: an answer begun there would go with it unasked.
it("hides the window first also when a quit closes it, and destroys it once the server answers", async () => {
  const { server } = removalHeldBack();
  const closed = win().close();
  await vi.waitFor(() => expect(order).toEqual(["hide", "calendar_remove"]));
  server.resolve();
  await closed;
  expect(order).toEqual(["hide", "calendar_remove", "removed", "destroy"]);
});

it("closes at once, without hiding first, when nothing is held back", async () => {
  await win().close();
  expect(order).toEqual(["destroy"]);
});

it("goes after four seconds when the server does not answer", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const { server } = removalHeldBack();
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  await vi.advanceTimersByTimeAsync(3_999);
  expect(order).toEqual(["hide", "calendar_remove"]);
  await vi.advanceTimersByTimeAsync(2);
  expect(order).toEqual(["hide", "calendar_remove", "destroy"]);
  // The next test's window starts with nothing held back.
  server.resolve();
});

it("tells the backend it holds something while a removal is held back, so that a quit closes it first", async () => {
  const { server } = removalHeldBack();
  flushSync();
  expect(api.composeUnsaved).toHaveBeenLastCalledWith(true);
  server.resolve();
  await app.actions.flush(4000);
  await flush();
  flushSync();
  expect(api.composeUnsaved).toHaveBeenLastCalledWith(false);
});
