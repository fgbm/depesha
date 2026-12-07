import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("./testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("./testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("./testing").then((m) => m.appModule));
vi.mock("./api", async (orig) => ({ ...(await orig<object>()), api: (await import("./testing")).api }));
vi.mock("./theme", () => ({ applyTheme: () => {} }));

import { AppStore } from "./store.svelte";
import { listenMain } from "./events";
import { RELOAD_CAP, rowsInSight, type View } from "./list.svelte";
import { api, deferred, emit, flush, opened, resetFakes, row, rows, settings } from "./testing";
import { registry } from "../plugin-host/registry.svelte";
import type { ListFilter } from "../plugin-api";
import type { FolderInfo, ListQuery, MessageRow } from "./types";

const inbox: View = { kind: "folder", account_id: "a", folder: "INBOX" };
const archive: View = { kind: "folder", account_id: "a", folder: "Archive" };

/** A cache of rows the fake backend answers list queries from. */
function serve(cache: MessageRow[]) {
  api.messages.mockImplementation(async (q: ListQuery) => cache.slice(q.offset ?? 0, (q.offset ?? 0) + (q.limit ?? 200)));
}

const lastQuery = () => api.messages.mock.calls.at(-1)![0];

beforeEach(() => resetFakes());
afterEach(() => vi.useRealTimers());

describe("list reloads", () => {
  it("show the answer to the latest reload when an earlier one answers last", async () => {
    const s = new AppStore();
    await s.selection.setView(inbox);
    const first = deferred<MessageRow[]>();
    const second = deferred<MessageRow[]>();
    api.messages.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const a = s.selection.reload();
    const b = s.selection.reload();
    second.resolve(rows(10, 2));
    await b;
    first.resolve(rows(1, 3));
    await a;
    expect(s.list.messages.map((m) => m.id)).toEqual([10, 11]);
  });

  it("hold a search asked again while one is in flight, and show the latest", async () => {
    const s = new AppStore();
    const first = deferred<MessageRow[]>();
    api.search.mockResolvedValue([row(7)]);
    api.search.mockReturnValueOnce(first.promise);
    const a = s.selection.setView({ kind: "search", text: "invoice" });
    await flush();
    expect(api.search).toHaveBeenCalledTimes(1);
    const b = s.selection.setView({ kind: "search", text: "invoice" });
    await flush();
    // The second waits: no request while the first is in flight.
    expect(api.search).toHaveBeenCalledTimes(1);
    first.resolve([row(1), row(2)]);
    await Promise.all([a, b]);
    await flush();
    expect(s.list.messages.map((m) => m.id)).toEqual([7]);
  });

  it("of a search by size put the largest first, keep their own order and count what they found", async () => {
    const s = new AppStore();
    await s.settingsCtl.loadSettings();
    api.search.mockResolvedValue([row(1)]);
    api.searchTotals.mockResolvedValue({ count: 412, size: 9 * 1024 ** 3 });
    await s.selection.setView({ kind: "search", text: "larger:25MB year:2024" });
    expect(s.selection.listKey()).toBe("search:size");
    expect(api.search).toHaveBeenLastCalledWith("larger:25MB year:2024", [{ by: "size", desc: true }]);
    expect(s.list.totals).toEqual({ count: 412, size: 9 * 1024 ** 3 });

    // Another order for searches by size stays theirs; other searches keep theirs.
    api.settingsPatch.mockResolvedValue(undefined);
    await s.selection.setSort([{ by: "date", desc: false }], true);
    expect(s.settingsCtl.settings.view_sorts["search:size"]).toEqual([{ by: "date", desc: false }]);
    // The order is saved as a patch of its own keys, not the whole settings from memory.
    const patch = api.settingsPatch.mock.calls.at(-1)?.[0] as Record<string, unknown>;
    expect(Object.keys(patch).sort()).toEqual(["list_sort", "view_sorts"]);
    await s.selection.setView({ kind: "search", text: "invoice" });
    expect(s.selection.listKey()).toBe("search");
    expect(api.search).toHaveBeenLastCalledWith("invoice", []);

    // Only a lower bound asks for large letters: "smaller than" keeps the search's order.
    await s.selection.setView({ kind: "search", text: "меньше:1М" });
    expect(s.selection.listKey()).toBe("search");

    // Without totals the list still shows what it found.
    api.searchTotals.mockRejectedValue(new Error("old backend"));
    await s.selection.setView({ kind: "search", text: "larger:1MB" });
    expect(s.list.messages.map((m) => m.id)).toEqual([1]);
    expect(s.list.totals).toBeNull();
  });

  it("sum the size of the selection and select everything found", async () => {
    const s = new AppStore();
    api.search.mockResolvedValue([row(1, { size: 30 * 1024 ** 2 }), row(2, { size: 10 * 1024 ** 2, thread_size: 10 * 1024 ** 2 }), row(3, { size: 5 })]);
    api.searchTotals.mockResolvedValue({ count: 3, size: 40 * 1024 ** 2 + 5 });
    await s.selection.setView({ kind: "search", text: "larger:1M" });
    await s.selection.select(1);
    await s.selection.select(2, "toggle");
    expect(s.selection.selectedSize()).toBe(40 * 1024 ** 2);
    s.selection.selectAll();
    expect([...s.selection.selected]).toEqual([1, 2, 3]);
    expect(s.selection.selectedSize()).toBe(40 * 1024 ** 2 + 5);
  });

  it("asked for by the previous view do not run after switching views", async () => {
    vi.useFakeTimers();
    const s = new AppStore();
    await s.selection.setView(inbox);
    api.messages.mockClear();
    s.selection.scheduleReload();
    await s.selection.setView(archive);
    vi.advanceTimersByTime(300);
    await flush();
    expect(api.messages).toHaveBeenCalledTimes(1);
    expect(lastQuery().folder).toBe("Archive");
  });

  it("after a server change read only the top of a long list and keep the rest", async () => {
    const cache = rows(1, 1500);
    serve(cache);
    api.accounts.mockResolvedValue([{ id: "a" } as never]);
    api.folders.mockResolvedValue([{ account_id: "a", name: "INBOX", role: "inbox" } as never]);
    const s = new AppStore();
    await s.init();
    while (s.list.messages.length < 1400) await s.selection.loadMore();
    s.selection.selected = new Set([1300]);
    cache.unshift(row(9999));

    vi.useFakeTimers();
    emit("mail-changed", { account_id: "a", folder: "INBOX" });
    vi.advanceTimersByTime(300);
    vi.useRealTimers();
    await flush();

    expect(lastQuery().limit).toBeLessThanOrEqual(RELOAD_CAP);
    expect(s.list.messages.length).toBe(1401);
    expect(s.list.messages[0].id).toBe(9999);
    expect(new Set(s.list.messages.map((m) => m.id)).size).toBe(1401);
    expect([...s.selection.selected]).toEqual([1300]);
  });

  it("read the whole loaded list again when asked directly", async () => {
    serve(rows(1, 1500));
    const s = new AppStore();
    await s.selection.setView(inbox);
    while (s.list.messages.length < 1400) await s.selection.loadMore();
    await s.selection.reload();
    expect(lastQuery().limit).toBe(1400);
  });
});

describe("the count beside a plugin's filter option", () => {
  const filter: ListFilter = {
    title: () => "Показывать",
    options: () => [
      { id: "all", title: "Все" },
      { id: "bulk", title: "Рассылки" },
    ],
    current: () => "all",
    select: () => {},
    query: () => ({}),
    count: (_list, id) => (id === "bulk" ? { bulk: true, unread_only: true } : undefined),
  };

  afterEach(() => registry.removeOwner("test-filter"));

  it("comes from the backend for the open list, and follows a reload", async () => {
    registry.add("listFilters", "test-filter", filter);
    api.countMessages.mockResolvedValue(3);
    const s = new AppStore();
    await s.selection.setView(inbox);
    await flush();
    expect(api.countMessages).toHaveBeenCalledWith(expect.objectContaining({ account_id: "a", folder: "INBOX", bulk: true, unread_only: true }));
    expect(s.list.filterCounts).toEqual({ bulk: 3 });

    // A letter read: the backend counts one fewer, and the reload shows it.
    api.countMessages.mockResolvedValue(2);
    await s.selection.reload();
    await flush();
    expect(s.list.filterCounts).toEqual({ bulk: 2 });
  });

  it("counts the flagged view with its flag, not the whole inbox", async () => {
    registry.add("listFilters", "test-filter", filter);
    api.countMessages.mockResolvedValue(3);
    const s = new AppStore();
    await s.selection.setView({ kind: "unified", role: "inbox", flagged: true });
    await flush();
    expect(api.countMessages).toHaveBeenCalledWith(expect.objectContaining({ role: "inbox", flagged_only: true, bulk: true }));
  });

  it("does not hold the list back while the number is asked for", async () => {
    registry.add("listFilters", "test-filter", filter);
    api.messages.mockResolvedValue([row(1)]);
    // The count never answers: the list must be shown anyway.
    api.countMessages.mockReturnValue(new Promise(() => {}));
    const s = new AppStore();
    await s.selection.setView(inbox);
    expect(s.list.messages.map((m) => m.id)).toEqual([1]);
  });

  it("lets the plugin narrow the list but not move the count to another folder", async () => {
    registry.add("listFilters", "test-filter", { ...filter, count: () => ({ folder: "Other", bulk: true }) });
    api.countMessages.mockResolvedValue(1);
    const s = new AppStore();
    await s.selection.setView(inbox);
    await flush();
    expect(api.countMessages).toHaveBeenCalledWith(expect.objectContaining({ account_id: "a", folder: "INBOX", bulk: true }));
    expect(api.countMessages.mock.calls.every((c) => (c[0] as ListQuery).folder === "INBOX")).toBe(true);
  });
});

describe("a search while one is already in flight", () => {
  it("waits its turn, and the latest text wins", async () => {
    api.search.mockResolvedValue([row(2)]);
    const first = deferred<MessageRow[]>();
    api.search.mockReturnValueOnce(first.promise);
    const s = new AppStore();
    const a = s.selection.setView({ kind: "search", text: "one" });
    await flush();
    expect(api.search).toHaveBeenCalledTimes(1);

    // Asked again while the first is in flight: held, not sent.
    const b = s.selection.setView({ kind: "search", text: "two" });
    await flush();
    expect(api.search).toHaveBeenCalledTimes(1);

    first.resolve([row(1)]);
    await Promise.all([a, b]);
    await flush();
    expect(api.search).toHaveBeenCalledTimes(2);
    expect(api.search).toHaveBeenLastCalledWith("two", []);
    expect(s.list.messages.map((m) => m.id)).toEqual([2]);
  });
});

describe("marks kept by the view", () => {
  it("are let go once the letters left it", async () => {
    const cache = rows(1, 60);
    serve(cache);
    api.open.mockImplementation(async (id: number) => opened(cache.find((m) => m.id === id) ?? row(id)));
    const s = new AppStore();
    s.settingsCtl.settings = { ...settings(), threads: false, list_sort: [{ by: "unread", desc: true }] };
    await s.selection.setView({ kind: "unified", role: "inbox", unread: true });
    const gone = cache.slice(0, 50).map((m) => m.id);
    for (const id of gone) await s.reader.open(id);
    await s.selection.reload();
    expect(lastQuery().keep_ids).toHaveLength(50);

    cache.splice(0, 50);
    const p = s.actions.archive(gone);
    await flush();
    s.ui.confirmation!.resolve(true);
    await p;
    await flush();
    await s.selection.reload();
    const q = lastQuery();
    expect(q.keep_ids!.filter((id) => gone.includes(id))).toEqual([]);
    expect(q.pins!.filter((p) => gone.includes(p.id))).toEqual([]);
  });

  it("do not keep a letter of an unfolded thread: no row of its conversation was acted on (#179)", async () => {
    serve([row(1, { thread: "t9", thread_count: 3 }), row(2)]);
    api.thread.mockResolvedValue([row(1, { thread: "t9" }), row(11, { thread: "t9" }), row(12, { thread: "t9" })]);
    const s = new AppStore();
    s.settingsCtl.settings = { ...settings(), threads: true };
    await s.selection.setView({ kind: "unified", role: "inbox", unread: true });
    await s.list.toggleThread(s.list.messages[0]);
    await flush();
    await s.selection.flag("seen", true, [11]);
    await s.selection.reload();
    expect(lastQuery().keep_ids ?? []).not.toContain(11);
  });
});

describe("the rows of the list in sight (#179)", () => {
  it("are found by their places, letters of threads among them", () => {
    const placed = [
      { m: row(1), sub: false, top: 0, height: 64 },
      { m: row(2), sub: false, top: 64, height: 64 },
      { m: row(3), sub: true, top: 128, height: 58 },
      { m: row(4), sub: true, top: 186, height: 58 },
      { m: row(5), sub: false, top: 244, height: 64 },
    ];
    const ids = (from: number, to: number) => rowsInSight(placed, from, to).map((r) => r.m.id);
    expect(ids(0, 128)).toEqual([1, 2]);
    expect(ids(64, 186)).toEqual([2, 3]);
    expect(ids(300, 400)).toEqual([5]);
    expect(ids(-100, 400)).toEqual([1, 2, 3, 4, 5]);
    expect(ids(1000, 2000)).toEqual([]);
  });
});

describe("a letter whose answer takes it to Waiting for reply", () => {
  const going = (id: number, scheduled = false) => row(id, { outgoing: { act: "reply", at: 2_000_000_000, park: true, scheduled } });
  const ids = (s: AppStore) => s.list.messages.map((m) => m.id);

  const folder = (name: string, role: FolderInfo["role"]): FolderInfo => ({ account_id: "a", name, display_name: name, delimiter: "/", role, selectable: true, hidden: false, total: 0, unread: 0 });

  async function storeWith(cache: MessageRow[], view: View) {
    serve(cache);
    api.open.mockImplementation(async (id: number) => opened(cache.find((m) => m.id === id) ?? row(id)));
    api.folders.mockResolvedValue([folder("INBOX", "inbox"), folder("Archive", "archive")]);
    const s = new AppStore();
    await s.mailboxes.loadFolders();
    await s.selection.setView(view);
    return s;
  }
  const inboxOf = (cache: MessageRow[]) => storeWith(cache, inbox);

  it("stays under the hand while it is open, and goes once another letter is opened", async () => {
    const cache = [row(1), row(2), row(3)];
    const s = await inboxOf(cache);
    await s.selection.select(2);
    cache[1] = going(2);
    await s.selection.reload();
    expect(ids(s)).toEqual([1, 2, 3]);
    // Sent: the server moved it while it is still open.
    cache.splice(1, 1);
    await s.selection.reload();
    expect(ids(s)).toEqual([1, 2, 3]);
    expect(s.reader.opened?.row.id).toBe(2);
    await s.selection.select(3);
    expect(ids(s)).toEqual([1, 3]);
    await s.selection.reload();
    expect(ids(s)).toEqual([1, 3]);
  });

  it("is not shown while its answer leaves when nobody is on it", async () => {
    const s = await inboxOf([row(1), going(2), row(3, { followup: { status: "waiting", due: 0, deadline: 0, own_deadline: false, repeat_secs: 0, expect: "", kind: "", ended: null, answered_by: null, answer: null, reminded: [], sent: 1, park: "pending", park_folder: "", auto_reply: null } })]);
    expect(ids(s)).toEqual([1]);
  });

  it("comes back when the sending is taken back", async () => {
    const cache = [row(1), row(2), row(3)];
    const s = await inboxOf(cache);
    await s.selection.select(2);
    cache[1] = going(2);
    await s.selection.reload();
    await s.selection.select(1);
    expect(ids(s)).toEqual([1, 3]);
    cache[1] = row(2);
    await s.selection.reload();
    expect(ids(s)).toEqual([1, 2, 3]);
  });

  it("an answer sent later leaves the letter in the inbox until then", async () => {
    const s = await inboxOf([row(1), going(2, true)]);
    expect(ids(s)).toEqual([1, 2]);
  });

  it("only inbox lists let it go: another folder shows it as it is", async () => {
    const s = await storeWith([row(1, { folder: "Archive" }), going(2)], archive);
    expect(ids(s)).toEqual([1, 2]);
  });
});

describe("the verdict of a letter learned when it is opened (#108)", () => {
  it("gives the row of a folder its logo at once", async () => {
    const s = new AppStore();
    serve([row(7), row(8)]);
    await s.selection.setView(inbox);
    expect(s.list.messages.map((m) => m.dmarc)).toEqual([false, false]);
    s.list.verdict(7, true);
    expect(s.list.messages.find((m) => m.id === 7)?.dmarc).toBe(true);
    expect(s.list.messages.find((m) => m.id === 8)?.dmarc).toBe(false);
  });

  it("does the same in «All inboxes», where the rows come from every mailbox", async () => {
    const s = new AppStore();
    const all = { kind: "unified", role: "inbox" } as const;
    serve([row(7, { folder: "INBOX" }), row(8, { folder: "INBOX", account_id: "b" })]);
    await s.selection.setView(all);
    expect(s.list.messages.find((m) => m.id === 8)?.dmarc).toBe(false);
    s.list.verdict(8, true);
    expect(s.list.messages.find((m) => m.id === 8)?.dmarc).toBe(true);
  });

  it("reaches the row by the event the backend sends, and names the letter as a writer of a conversation", async () => {
    const s = new AppStore();
    await s.init();
    serve([row(7, { thread_count: 2, thread_voices: [{ from: { name: null, email: "ivan@example.com" }, dmarc: false, id: 9 }] })]);
    await s.selection.setView(inbox);
    emit("letter-verdict", { account_id: "a", folder: "INBOX", id: 9, logo: true });
    expect(s.list.messages[0].thread_voices).toEqual([{ from: { name: null, email: "ivan@example.com" }, dmarc: true, id: 9 }]);
  });

  it("takes the verdict back when the letter says no", async () => {
    const s = new AppStore();
    serve([row(7, { dmarc: true })]);
    await s.selection.setView(inbox);
    s.list.verdict(7, false);
    expect(s.list.messages[0].dmarc).toBe(false);
  });
});

describe("read marks on retained rows", () => {
  it.each(["tail", "server search"] as const)("reads the current flag in the %s on mail-changed while STORE is pending", async (view) => {
    const cache = rows(1, RELOAD_CAP + 5);
    const id = cache.at(-1)!.id;
    const s = new AppStore();
    if (view === "tail") {
      serve(cache);
      await s.selection.setView(inbox);
      while (!s.list.exhausted) await s.list.loadMore();
    } else {
      api.search.mockResolvedValue([]);
      api.serverSearch.mockResolvedValue([row(id)]);
      await s.selection.setView({ kind: "search", text: "invoice" });
      await s.list.searchServer();
    }
    await listenMain(s);
    api.open.mockResolvedValue(opened(row(id)));
    const write = deferred<void>();
    api.setFlag.mockReturnValueOnce(write.promise);
    vi.useFakeTimers();
    await s.reader.open(id);
    await vi.advanceTimersByTimeAsync(1000);
    expect(api.setFlag).toHaveBeenCalledWith([id], { flag: "seen", value: true });
    for (const seen of [true, false]) {
      const current = row(id);
      current.flags.seen = seen;
      api.messagesById.mockResolvedValue([current]);
      const unread = seen ? 0 : 1;
      api.folders.mockResolvedValue([{ account_id: "a", name: "INBOX", display_name: "INBOX", role: "inbox", delimiter: "/", selectable: true, hidden: false, total: 1, unread }]);
      emit("mail-changed", { account_id: "a", folder: "INBOX" });
      await vi.advanceTimersByTimeAsync(450);
      expect(s.mailboxes.folder("a", "INBOX")?.unread).toBe(unread);
      if (view === "tail") expect(lastQuery().limit).toBe(RELOAD_CAP);
      expect(s.list.messages.find((m) => m.id === id)?.flags.seen).toBe(seen);
    }
    write.resolve();
  });
});

it("keeps a retained thread unread until the grouped list confirms every letter was read", async () => {
  const cache = rows(1, RELOAD_CAP + 5);
  const last = cache.length - 1;
  cache[last] = row(cache[last].id, { thread_count: 2 });
  const grouped = cache[last];
  api.messages.mockImplementation(async (q: ListQuery, groupIds?: number[]) => groupIds?.length
    ? cache.filter((m) => m.thread === grouped.thread)
    : cache.slice(q.offset ?? 0, (q.offset ?? 0) + (q.limit ?? 200)));
  const s = new AppStore();
  await s.selection.setView(inbox);
  while (!s.list.exhausted) await s.list.loadMore();
  s.list.mark(grouped.id, grouped);
  s.list.reading(grouped);
  const latest = row(grouped.id);
  latest.flags.seen = true;
  api.messagesById.mockResolvedValue([latest]);
  for (const [event, seen] of [false, true, true].entries()) {
    cache[last] = { ...grouped, flags: { ...grouped.flags, seen } };
    api.messages.mockClear();
    await s.list.reload(true);
    for (const [q] of api.messages.mock.calls) expect(q.limit).toBeLessThanOrEqual(RELOAD_CAP);
    if (event === 2) expect(api.messages).toHaveBeenCalledTimes(1);
    expect(api.loadOlder).not.toHaveBeenCalled();
    expect(s.list.messages.at(-1)?.flags.seen).toBe(seen);
  }
});

it.each(["insert", "remove"])("preserves grouped and individual flags when a boundary row changes (%s)", async (change) => {
  const edge = change === "insert" ? RELOAD_CAP - 1 : RELOAD_CAP;
  const cache = rows(1, RELOAD_CAP + 8);
  const summary = row(cache[edge].id, { thread_count: 3 });
  cache[edge] = summary;
  const s = new AppStore();
  const sub = row(9001, { thread: summary.thread });
  const next = row(sub.id, { thread: summary.thread, thread_count: 3 });
  api.thread.mockResolvedValue([summary, sub]);
  api.messages.mockImplementation(async (q: ListQuery, groupIds?: number[]) => groupIds?.length
    ? [next]
    : cache.slice(q.offset ?? 0, (q.offset ?? 0) + (q.limit ?? 200)));
  await s.selection.setView(inbox);
  while (!s.list.exhausted) await s.list.loadMore();
  await s.list.toggleThread(summary);
  s.list.mark(sub.id, sub);
  s.list.reading(sub);
  const individual = { ...sub, flags: { ...sub.flags, seen: true } };
  api.messagesById.mockResolvedValue([individual]);
  const reread = deferred<MessageRow[]>();
  api.thread.mockReturnValueOnce(reread.promise);
  cache[edge] = next;
  if (change === "insert") cache.unshift(row(9100));
  else cache.shift();
  api.messages.mockClear();
  const reload = s.list.reload(true);
  await flush();
  expect(api.messages).toHaveBeenCalledTimes(change === "insert" ? 2 : 1);
  if (change === "insert") expect(api.messages.mock.calls[1]).toEqual([{ ...api.messages.mock.calls[0][0], offset: 0, limit: 1 }, [sub.id]]);
  const kept = s.list.messages.filter((m) => m.thread === summary.thread);
  expect(kept.map((m) => [m.id, m.flags.seen])).toEqual([[next.id, false]]);
  expect(s.list.threadRow(sub.id)?.flags.seen).toBe(true);
  reread.resolve([summary, individual]);
  await reload;
  expect(s.list.threadRow(sub.id)).toBeUndefined();
});
