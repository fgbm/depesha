// @vitest-environment jsdom
// A quick answer typed in a letter's own window: closing the window and quitting the app ask it first.
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const { closing, destroy } = vi.hoisted(() => ({ closing: { ask: null as ((e: { preventDefault(): void }) => Promise<void>) | null }, destroy: vi.fn(async () => {}) }));

vi.mock("@tauri-apps/api/event", () => import("./lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () =>
    new Proxy(
      {
        destroy,
        onCloseRequested: async (ask: typeof closing.ask) => {
          closing.ask = ask;
          return () => {};
        },
      } as Record<string, unknown>,
      { get: (own, name: string) => own[name] ?? (async () => (name.startsWith("on") ? () => {} : false)) },
    ),
}));
vi.mock("@tauri-apps/api/app", () => import("./lib/testing").then((m) => m.appModule));
vi.mock("@tauri-apps/api/webview", () => import("./lib/testing").then((m) => m.webviewModule));
vi.mock("./lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("./lib/testing")).api }));
vi.mock("./components/WindowControls.svelte", () => ({ default: () => {} }));

import { flushSync, mount, unmount } from "svelte";
import MessageWindow from "./MessageWindow.svelte";
import { app } from "./lib/store.svelte";
import { i18n } from "./lib/i18n.svelte";
import { api, opened, resetFakes, row, settings } from "./lib/testing";
import type { AccountView } from "./lib/types";

(globalThis as { CSS?: unknown }).CSS ??= { escape: (s: string) => s };

let view: ReturnType<typeof mount> | null = null;

beforeEach(async () => {
  resetFakes();
  vi.unstubAllGlobals();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  destroy.mockClear();
  i18n.lang = "ru";
  api.settings.mockResolvedValue(settings());
  api.language.mockResolvedValue("ru");
  api.accounts.mockResolvedValue([{ id: "a", display_name: "Я", email: "me@example.com", signatures: [] } as unknown as AccountView]);
  api.people.mockResolvedValue([]);
  api.hints.mockResolvedValue([]);
  api.open.mockResolvedValue(opened(row(1)));
  api.draftSave.mockResolvedValue({ id: 7, message_id: "<m@x>" });
  view = mount(MessageWindow, { target: document.body, props: { id: 1 } });
  await vi.waitFor(() => expect(document.querySelector(".quick-bar")).not.toBeNull());
  document.querySelector<HTMLButtonElement>(".quick-bar")!.click();
  flushSync();
  const field = document.querySelector<HTMLTextAreaElement>(".quick textarea")!;
  field.value = "Приеду завтра";
  field.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
});

afterEach(() => {
  app.ui.confirmation?.resolve(null);
  if (view) void unmount(view);
  view = null;
  document.body.innerHTML = "";
});

it("tells the backend, so that a quit asks this window first", () => {
  expect(api.composeUnsaved).toHaveBeenLastCalledWith(true);
});

it("asks before the window closes, and saves the answer once told to", async () => {
  const preventDefault = vi.fn();
  const asked = closing.ask!({ preventDefault });
  expect(preventDefault).toHaveBeenCalled();
  app.ui.confirmation!.resolve(true);
  await asked;
  expect(api.draftSave.mock.calls[0][1].text).toContain("Приеду завтра");
  expect(destroy).toHaveBeenCalled();
});

it("keeps the question on screen when the window is asked to close again", async () => {
  const asked = closing.ask!({ preventDefault: vi.fn() });
  const question = app.ui.confirmation;
  const again = vi.fn();
  const second = closing.ask!({ preventDefault: again });
  expect(again).toHaveBeenCalled();
  expect(app.ui.confirmation).toBe(question);
  app.ui.confirmation!.resolve(true);
  await Promise.all([asked, second]);
  // A quit waiting for this window is not called off.
  expect(api.quitCancel).not.toHaveBeenCalled();
  expect(destroy).toHaveBeenCalledTimes(1);
});

it("asks anew once the first question is answered", async () => {
  const asked = closing.ask!({ preventDefault: vi.fn() });
  app.ui.confirmation!.resolve(false);
  await asked;
  expect(api.quitCancel).toHaveBeenCalledTimes(1);
  void closing.ask!({ preventDefault: vi.fn() });
  expect(app.ui.confirmation).not.toBeNull();
});
