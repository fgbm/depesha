// @vitest-environment jsdom
// What is typed into the quick answer is kept whatever becomes of the pane, the window or the app.
// The pane is mounted for real: on the server side of Svelte the effects that keep it do not run.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));

import { flushSync, mount, unmount } from "svelte";
import Reader from "../Reader.svelte";
import { app } from "../../lib/store.svelte";
import { bus } from "../../lib/bus";
import { i18n } from "../../lib/i18n.svelte";
import { api, deferred, flush, opened, resetFakes, row, settings } from "../../lib/testing";
import type { AccountView } from "../../lib/types";

const account = { id: "a", display_name: "Я", email: "me@example.com", signatures: [] } as unknown as AccountView;
/** Longer than the pause after which what is typed is kept. */
const PAUSE = 3500;

let view: ReturnType<typeof mount> | null = null;

const field = () => document.querySelector<HTMLTextAreaElement>(".quick textarea")!;
const press = (selector: string) => {
  document.querySelector<HTMLButtonElement>(selector)!.click();
  flushSync();
};
const send = () => press(".quick .btn.primary");
const discard = () => press(".quick .btn.icon");

function type(text: string) {
  if (!field()) press(".quick-bar");
  field().value = text;
  field().dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
}

function leavePane() {
  void unmount(view!);
  view = null;
  flushSync();
}

function openLetter(id: number) {
  app.reader.opened = opened(row(id));
  flushSync();
}

/** The keys of the copies put on this computer and not dropped since. */
function copies(): string[] {
  const left = new Map<string, number>();
  for (const [i, [key]] of api.draftCachePut.mock.calls.entries()) left.set(key, api.draftCachePut.mock.invocationCallOrder[i]);
  for (const [i, [key]] of api.draftCacheDrop.mock.calls.entries()) if ((left.get(key) ?? 0) < api.draftCacheDrop.mock.invocationCallOrder[i]) left.delete(key);
  return [...left.keys()];
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  resetFakes();
  vi.unstubAllGlobals();
  // jsdom has no layout: the pane listens for its own width through a ResizeObserver.
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  i18n.lang = "ru";
  app.settingsCtl.settings = settings();
  app.mailboxes.accounts = [account];
  app.compose.windows = [];
  app.ui.toasts = [];
  api.people.mockResolvedValue([]);
  api.hints.mockResolvedValue([]);
  api.draftSave.mockResolvedValue({ id: 7, message_id: "<m@x>" });
  api.send.mockResolvedValue({ id: 1, at: 0 });
  app.reader.conversation = [];
  app.reader.opened = opened(row(1));
  view = mount(Reader, { target: document.body, props: { onReply: () => {}, onForward: () => {} } });
  flushSync();
});

afterEach(async () => {
  if (view) void unmount(view);
  view = null;
  // An answer left by the unmount is saved before the next test counts the saves.
  await flush();
  await flush();
  app.compose.windows = [];
  expect(app.compose.unsaved).toBe(false);
  app.reader.opened = null;
  app.compose.windows = [];
  document.body.innerHTML = "";
  vi.useRealTimers();
});

describe("a quit or a closing window with a quick answer typed", () => {
  it("saves the answer in the drafts", async () => {
    type("Приеду завтра");
    await app.compose.saveAll(1000);
    expect(api.draftSave).toHaveBeenCalledTimes(1);
    expect(api.draftSave.mock.calls[0][1].text).toContain("Приеду завтра");
    expect(copies()).toEqual([]);
  });

  it("counts the answer as unsaved, an open and empty box not", () => {
    expect(app.compose.unsaved).toBe(false);
    type("  ");
    expect(app.compose.unsaved).toBe(false);
    type("Приеду");
    expect(app.compose.unsaved).toBe(true);
    discard();
    expect(app.compose.unsaved).toBe(false);
  });

  it("leaves a copy on this computer when the server does not take the draft in time", async () => {
    const saved = deferred<null>();
    api.draftSave.mockReturnValue(saved.promise);
    type("Приеду завтра");
    const through = app.compose.saveAll(1000);
    await vi.advanceTimersByTimeAsync(1100);
    await through;
    expect(copies()).toHaveLength(1);
    expect(api.draftCachePut.mock.calls[0][2].text).toContain("Приеду завтра");
    saved.resolve(null);
  });

  it("leaves the copy when the server refuses the draft", async () => {
    api.draftSave.mockRejectedValue({ kind: "network", message: "offline" });
    type("Приеду завтра");
    await app.compose.saveAll(1000);
    expect(copies()).toHaveLength(1);
    // The answer is still in its box, should the quit be called off.
    expect(field().value).toBe("Приеду завтра");
  });

  it("asks nobody once the pane is gone and its answer saved", async () => {
    type("Приеду");
    leavePane();
    await flush();
    expect(bus.count("compose.save-all")).toBe(0);
    expect(app.compose.unsaved).toBe(false);
  });
});

describe("a quick answer saved by a quit called off", () => {
  it("has one draft: the next save replaces it and the send removes it", async () => {
    type("Приеду");
    await app.compose.saveAll(1000);
    type("Приеду завтра");
    api.draftSave.mockResolvedValue({ id: 8, message_id: "<n@x>" });
    await app.compose.saveAll(1000);
    expect(api.draftSave.mock.calls[1].slice(2, 4)).toEqual([7, "<m@x>"]);
    send();
    await flush();
    expect(api.send.mock.calls[0].slice(2, 4)).toEqual([8, "<n@x>"]);
    expect(app.compose.unsaved).toBe(false);
  });

  it("takes the draft with it when it is thrown away", async () => {
    type("Приеду");
    await app.compose.saveAll(1000);
    discard();
    await flush();
    expect(api.draftDiscard).toHaveBeenCalledWith("a", 7, "<m@x>");
  });

  it("takes the draft with it when it is emptied and left", async () => {
    type("Приеду");
    await app.compose.saveAll(1000);
    type("");
    openLetter(2);
    await flush();
    expect(api.draftDiscard.mock.calls).toEqual([["a", 7, "<m@x>"]]);
    expect(api.draftSave).toHaveBeenCalledTimes(1);
  });
});

describe("a quick answer whose pane goes", () => {
  it("is saved in the drafts once, and said so", async () => {
    type("Приеду завтра");
    leavePane();
    await flush();
    expect(api.draftSave).toHaveBeenCalledTimes(1);
    expect(api.draftSave.mock.calls[0][1].text).toContain("Приеду завтра");
    expect(app.ui.toasts.map((x) => x.text)).toContain("Ответ сохранён в черновиках");
  });

  it("is not saved twice when another letter was opened just before", async () => {
    type("Приеду завтра");
    openLetter(2);
    leavePane();
    await flush();
    expect(api.draftSave).toHaveBeenCalledTimes(1);
  });

  it("waits in a folded window when the server refuses the draft", async () => {
    api.draftSave.mockRejectedValue({ kind: "network", message: "offline" });
    type("Приеду завтра");
    leavePane();
    await flush();
    expect(app.compose.windows).toHaveLength(1);
    expect(app.compose.windows[0]).toMatchObject({ mode: "min", unsaved: true });
    expect(app.compose.windows[0].draft.text).toContain("Приеду завтра");
    // The copy goes on under the window's key, so the window's own save drops it.
    expect(copies()).toEqual([app.compose.windows[0].local_id]);
  });

  it("holds a quit until its draft is saved", async () => {
    const saved = deferred<{ id: number; message_id: string }>();
    api.draftSave.mockReturnValue(saved.promise);
    type("Приеду завтра");
    leavePane();
    await flush();
    expect(app.compose.unsaved).toBe(true);
    saved.resolve({ id: 7, message_id: "<m@x>" });
    await flush();
    expect(app.compose.unsaved).toBe(false);
    expect(copies()).toEqual([]);
  });

  it("leaves nothing behind when nothing was typed", async () => {
    press(".quick-bar");
    leavePane();
    await flush();
    expect(api.draftSave).not.toHaveBeenCalled();
    expect(app.compose.windows).toHaveLength(0);
  });
});

describe("the copy of a quick answer on this computer", () => {
  it("is written on a typing pause, without a draft on the server", async () => {
    type("Приеду завтра");
    expect(copies()).toEqual([]);
    await vi.advanceTimersByTimeAsync(PAUSE);
    expect(copies()).toHaveLength(1);
    expect(api.draftCachePut.mock.calls[0][2].text).toContain("Приеду завтра");
    await vi.advanceTimersByTimeAsync(120_000);
    expect(api.draftSave).not.toHaveBeenCalled();
  });

  it("goes when the text is emptied", async () => {
    type("Приеду");
    await vi.advanceTimersByTimeAsync(PAUSE);
    type("");
    await vi.advanceTimersByTimeAsync(PAUSE);
    expect(copies()).toEqual([]);
  });

  it("goes when the answer is sent", async () => {
    type("Приеду");
    await vi.advanceTimersByTimeAsync(PAUSE);
    send();
    await vi.advanceTimersByTimeAsync(PAUSE);
    expect(api.send).toHaveBeenCalledTimes(1);
    expect(copies()).toEqual([]);
  });

  it("goes when the answer is thrown away", async () => {
    type("Приеду");
    await vi.advanceTimersByTimeAsync(PAUSE);
    discard();
    await vi.advanceTimersByTimeAsync(PAUSE);
    expect(copies()).toEqual([]);
  });

  it("goes when the answer is saved as a draft", async () => {
    type("Приеду");
    await vi.advanceTimersByTimeAsync(PAUSE);
    openLetter(2);
    await flush();
    expect(copies()).toEqual([]);
  });

  it("is dropped even when it is still being written as the answer leaves", async () => {
    const written = deferred<void>();
    api.draftCachePut.mockReturnValue(written.promise);
    type("Приеду");
    await vi.advanceTimersByTimeAsync(PAUSE);
    send();
    await flush();
    expect(api.draftCacheDrop).not.toHaveBeenCalled();
    written.resolve();
    await flush();
    expect(copies()).toEqual([]);
  });
});

describe("a quick answer being sent", () => {
  let sent: ReturnType<typeof deferred<{ id: number; at: number }>>;

  beforeEach(async () => {
    sent = deferred();
    api.send.mockReturnValue(sent.promise);
    type("Приеду завтра");
    send();
    await flush();
    expect(api.send).toHaveBeenCalledTimes(1);
  });

  it("is not saved as a draft by a quit, which waits for the send", async () => {
    let through = false;
    void app.compose.saveAll(1000).then(() => (through = true));
    await flush();
    expect(through).toBe(false);
    sent.resolve({ id: 1, at: 0 });
    await vi.advanceTimersByTimeAsync(100);
    expect(through).toBe(true);
    expect(api.draftSave).not.toHaveBeenCalled();
    expect(copies()).toEqual([]);
  });

  it("is saved by the quit when the send fails", async () => {
    const through = app.compose.saveAll(1000);
    sent.reject({ kind: "network", message: "offline" });
    await through;
    expect(api.draftSave).toHaveBeenCalledTimes(1);
  });

  it("leaves a copy when the quit does not wait for the send", async () => {
    const through = app.compose.saveAll(1000);
    await vi.advanceTimersByTimeAsync(1100);
    await through;
    expect(copies()).toHaveLength(1);
    sent.resolve({ id: 1, at: 0 });
  });

  it("is not saved as a draft when the pane goes meanwhile", async () => {
    leavePane();
    sent.resolve({ id: 1, at: 0 });
    await flush();
    expect(api.draftSave).not.toHaveBeenCalled();
    expect(app.compose.unsaved).toBe(false);
  });

  it("is kept when the pane goes and the send fails", async () => {
    leavePane();
    expect(app.compose.unsaved).toBe(true);
    sent.reject({ kind: "network", message: "offline" });
    await flush();
    expect(api.draftSave).toHaveBeenCalledTimes(1);
    expect(api.draftSave.mock.calls[0][1].text).toContain("Приеду завтра");
  });

  it("opens no window beside the letter under way", async () => {
    press(".quick-actions .btn.ghost:not(.icon)");
    field()?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true }));
    await flush();
    expect(app.compose.windows).toHaveLength(0);
    sent.resolve({ id: 1, at: 0 });
  });
});
