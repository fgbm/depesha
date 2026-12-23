// Moving through the list with the keys (#71): a held `j` must go on to the next letter
// at once, not wait for the previous one to open and then open the same letter again.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", async (orig) => ({ ...(await orig<object>()), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => import("./testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("./testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("./testing").then((m) => m.appModule));
vi.mock("./api", async (orig) => ({ ...(await orig<object>()), api: (await import("./testing")).api }));
vi.mock("./theme", () => ({ applyTheme: () => {} }));

import { invoke } from "@tauri-apps/api/core";
import { AppStore } from "./store.svelte";
import { api, deferred, flush, opened, resetFakes, row, rows } from "./testing";
import type { OpenedMessage } from "./types";

beforeEach(() => resetFakes());
afterEach(() => vi.useRealTimers());

describe("moving through the list", () => {
  it("goes on with every key while a letter is still opening", async () => {
    api.messages.mockResolvedValue(rows(1, 30));
    api.open.mockImplementation(async (id: number) => opened(row(id)));
    const s = new AppStore();
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "INBOX" });
    await s.selection.select(1);
    expect(s.reader.opened?.row.id).toBe(1);

    // Every open from now on hangs: the reader keeps showing letter 1 meanwhile.
    api.open.mockClear();
    const pending = deferred<OpenedMessage>();
    api.open.mockReturnValue(pending.promise);
    vi.useFakeTimers();
    for (let i = 0; i < 30; i++) s.selection.move(1);
    vi.advanceTimersByTime(200);
    await flush();

    expect([...s.selection.selected]).toEqual([30]);
    expect(api.open.mock.calls.length).toBeLessThanOrEqual(2);
    expect(api.open).toHaveBeenLastCalledWith(30, false, expect.any(Number));
  });

  it("syncs only the folder the clicks stopped on", async () => {
    api.messages.mockResolvedValue([]);
    api.folders.mockResolvedValue([
      { account_id: "a", name: "INBOX", role: "inbox" },
      { account_id: "a", name: "Archive", role: "archive" },
    ] as never);
    const s = new AppStore();
    vi.useFakeTimers();
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "Archive" });
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "INBOX" });
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "Archive" });
    expect(api.syncNow).not.toHaveBeenCalled();

    vi.advanceTimersByTime(300);
    await flush();
    expect(api.syncNow).toHaveBeenCalledTimes(1);
    expect(api.syncNow).toHaveBeenCalledWith("a", "Archive", true);
  });
});

// Opening a folder syncs it by itself: the list is already on screen from the cache, so the
// progress line belongs to what the user asked for and not to what the app does on its own.
describe("syncing a folder on opening it", () => {
  it("syncs it once without holding the progress line", async () => {
    const s = new AppStore();
    const answer = deferred<void>();
    api.syncNow.mockReturnValue(answer.promise);
    vi.useFakeTimers();
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "INBOX" });
    expect(api.syncNow).not.toHaveBeenCalled();

    vi.advanceTimersByTime(300);
    await flush();
    expect(api.syncNow).toHaveBeenCalledTimes(1);
    expect(api.syncNow).toHaveBeenCalledWith("a", "INBOX", true);
    expect(s.ui.busy).toBe(0);

    answer.resolve();
    await flush();
    expect(s.ui.busy).toBe(0);
  });

  it("keeps a failed sync out of the progress line and the toasts", async () => {
    const s = new AppStore();
    api.syncNow.mockRejectedValue(new Error("offline"));
    vi.useFakeTimers();
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "INBOX" });

    vi.advanceTimersByTime(300);
    await flush();
    expect(api.syncNow).toHaveBeenCalledTimes(1);
    expect(s.ui.busy).toBe(0);
    expect(s.ui.toasts).toEqual([]);
  });

  it("holds nothing while the sync of the folder left behind still runs", async () => {
    const s = new AppStore();
    const left = deferred<void>();
    api.syncNow.mockReturnValueOnce(left.promise).mockResolvedValue(undefined);
    vi.useFakeTimers();
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "INBOX" });
    vi.advanceTimersByTime(300);
    await flush();

    await s.selection.setView({ kind: "folder", account_id: "a", folder: "Archive" });
    vi.advanceTimersByTime(300);
    await flush();
    expect(api.syncNow).toHaveBeenLastCalledWith("a", "Archive", true);
    expect(s.ui.busy).toBe(0);

    left.resolve();
    await flush();
    expect(s.ui.busy).toBe(0);
  });

  it("still holds the progress line for a change the user asked for", async () => {
    const s = new AppStore();
    const answer = deferred<void>();
    api.setFlag.mockReturnValue(answer.promise);
    const p = s.selection.flag("seen", true, [1]);
    await flush();
    expect(s.ui.busy).toBe(1);

    answer.resolve();
    await p;
    expect(s.ui.busy).toBe(0);
  });
});

// A folder that opens by itself is the one quiet sync. A sync the user asks for stays exactly
// as it was: asked for, waited on, and its errors shown.
describe("the quiet flag of a sync", () => {
  it("is off for a sync the user asks for", async () => {
    const real = await vi.importActual<typeof import("./api")>("./api");
    await real.api.syncNow("a", "INBOX");
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("sync_now", {
      accountId: "a",
      folder: "INBOX",
      quiet: false,
    });
    await real.api.syncNow("a", "INBOX", true);
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("sync_now", {
      accountId: "a",
      folder: "INBOX",
      quiet: true,
    });
  });
});

describe("archiving through the list", () => {
  it("takes the next letter with every key while the previous one is still opening", async () => {
    // Rows of conversations: reading one costs the answer of the server, and the key after it
    // must still act on the next row, not on the one still on its way out (#196).
    api.messages.mockResolvedValue(rows(1, 30).map((m) => ({ ...m, thread_count: 2 })));
    api.open.mockImplementation(async (id: number) => opened(row(id)));
    api.thread.mockResolvedValue([]);
    const s = new AppStore();
    await s.selection.setView({ kind: "folder", account_id: "a", folder: "INBOX" });
    await s.selection.select(1);

    api.open.mockClear();
    api.setFlag.mockClear();
    const pending = deferred<OpenedMessage>();
    api.open.mockReturnValue(pending.promise);
    const gone = new Set<number>();
    api.archive.mockImplementation(async (ids: number[]) => {
      for (const id of ids) gone.add(id);
      return [{ account_id: "a", from: "INBOX", to: "Archive", message_ids: ids.map(String), unseen: [], snoozed: [], waits: [] }];
    });
    api.messages.mockImplementation(async () => rows(1, 30).filter((m) => !gone.has(m.id)).map((m) => ({ ...m, thread_count: 2 })));
    vi.useFakeTimers();

    for (let n = 1; n <= 20; n++) {
      void s.actions.archive();
      expect(s.list.messages.map((m) => m.id)).not.toContain(n);
      expect([...s.selection.selected]).toEqual([n + 1]);
    }
    // Nothing reached the server yet: every press moves the cursor on before the answer.
    expect(gone.size).toBe(0);
    await flush();
    expect([...gone]).toEqual(Array.from({ length: 20 }, (_, i) => i + 1));

    vi.advanceTimersByTime(200);
    await flush();
    expect(api.open.mock.calls.length).toBeLessThanOrEqual(2);
    expect(api.open).toHaveBeenLastCalledWith(21, false, expect.any(Number));
    // Archived letters are marked read by the move, not by a flag between the moves:
    // that flag would split the series. Letters we only passed are not marked either.
    const acted = api.setFlag.mock.calls.filter(([, change]) => change?.flag === "seen").flatMap(([ids]) => ids);
    expect(acted).toEqual([]);
    pending.resolve(opened(row(21)));
    await flush();
    vi.advanceTimersByTime(1000);
    await flush();
    const marked = api.setFlag.mock.calls.filter(([, change]) => change?.flag === "seen").flatMap(([ids]) => ids);
    // Stopping opens 21 and marks it; nothing past it.
    expect(marked).toEqual([21]);
  });
});

const inbox = { kind: "folder", account_id: "a", folder: "INBOX" } as const;
const start = async () => {
  api.messages.mockResolvedValue(rows(1, 5));
  api.search.mockResolvedValue(rows(1, 5));
  api.open.mockImplementation(async (id: number) => opened(row(id)));
  const s = new AppStore();
  await s.selection.setView(inbox);
  return s;
};

describe("leaving a search", () => {
  it("brings back the folder and the letter it was started from", async () => {
    const s = await start();
    await s.selection.select(3);
    await s.selection.setView({ kind: "search", text: "a" });
    expect(s.selection.searchedFrom).toEqual(inbox);
    // A search from a search keeps the way back.
    await s.selection.setView({ kind: "search", text: "ab" });
    expect(s.selection.searchedFrom).toEqual(inbox);
    api.messagesById.mockResolvedValue(rows(3, 1));
    await s.selection.leaveSearch();
    expect(s.list.view).toEqual(inbox);
    expect(s.reader.opened?.row.id).toBe(3);
    expect([...s.selection.selected]).toEqual([3]);
    expect(s.selection.searchedFrom).toBeNull();
  });

  it("forgets the way back once the search is left otherwise", async () => {
    const s = await start();
    await s.selection.select(3);
    await s.selection.setView({ kind: "search", text: "a" });
    await s.selection.setView({ kind: "unified", role: "sent" });
    expect(s.selection.searchedFrom).toBeNull();
  });

  it("goes home without anything remembered, and nowhere outside a search", async () => {
    const s = await start();
    await s.selection.setView({ kind: "unified", role: "sent" });
    await s.selection.leaveSearch();
    expect(s.list.view).toEqual({ kind: "unified", role: "sent" });
    // Shown past setView, so nothing is remembered.
    s.list.reset({ kind: "search", text: "a" });
    await s.selection.leaveSearch();
    expect(s.list.view).toEqual(s.mailboxes.home());
    expect(s.reader.opened).toBeNull();
  });

  it("opens no letter when the user went elsewhere meanwhile", async () => {
    const s = await start();
    await s.selection.select(3);
    await s.selection.setView({ kind: "search", text: "a" });
    const back = s.selection.leaveSearch();
    await s.selection.setView({ kind: "unified", role: "sent" });
    await back;
    expect(s.reader.opened).toBeNull();
  });
});

describe("coming back to a letter", () => {
  it("comes back without a letter that is gone", async () => {
    const s = await start();
    await s.selection.select(3);
    await s.selection.setView({ kind: "search", text: "a" });
    api.open.mockClear();
    api.messagesById.mockResolvedValue([]);
    await s.selection.leaveSearch();
    expect(s.list.view).toEqual(inbox);
    expect(api.open).not.toHaveBeenCalled();
  });

  it("opens nothing over a letter chosen meanwhile", async () => {
    const s = await start();
    await s.selection.select(3);
    await s.selection.setView({ kind: "search", text: "a" });
    api.messagesById.mockImplementation(async () => {
      await s.selection.select(5);
      return rows(3, 1);
    });
    await s.selection.leaveSearch();
    expect(s.reader.opened?.row.id).toBe(5);
  });
});

describe("the cursor of the keys", () => {
  it("does not move from a row left behind in another view", async () => {
    const s = await start();
    await s.selection.select(3);
    await s.selection.setView({ kind: "unified", role: "sent" });
    s.selection.move(1);
    expect([...s.selection.selected]).toEqual([1]);
  });

  it("puts the cursor on a row without opening it", async () => {
    const s = await start();
    await s.selection.setView({ kind: "search", text: "a" });
    api.open.mockClear();
    s.selection.point(1);
    expect([...s.selection.selected]).toEqual([1]);
    expect(s.selection.anchor).toBe(1);
    expect(api.open).not.toHaveBeenCalled();
    expect(api.setFlag).not.toHaveBeenCalled();
    s.selection.move(1);
    expect([...s.selection.selected]).toEqual([2]);
  });
});
