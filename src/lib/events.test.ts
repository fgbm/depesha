// A quit that was called off (#71): the main window says again that it holds drafts, so the
// next quit asks it to save them once more.
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("./testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("./testing").then((m) => m.windowModule));
vi.mock("./api", async (orig) => ({ ...(await orig<object>()), api: (await import("./testing")).api }));

vi.mock("./theme", () => ({ applyTheme: () => {} }));

import { listenMain, listenWindow } from "./events";
import { MailboxController } from "./mailboxes.svelte";
import { api, deferred, emit, flush, resetFakes, settings } from "./testing";
import type { AppStore } from "./store.svelte";
import type { View } from "./list.svelte";
import type { AccountView } from "./types";

// No offer to undo holds back its end.
const IDLE = { ending: false, flush: async () => {} };

describe("a quit while an offer to undo holds back its end", () => {
  const holding = (flushOffers: (ms: number) => Promise<void>) =>
    ({ compose: { unsaved: false, saveAll: vi.fn(async () => {}) }, ui: {}, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: { ending: true, flush: vi.fn(flushOffers) } }) as unknown as AppStore;

  it("ends the offers at once and says the window is through only once their ends are done", async () => {
    let ended = () => {};
    const app = holding(() => new Promise<void>((r) => (ended = r)));
    api.composeSaved.mockReset();
    await listenMain(app);
    emit("save-drafts");
    await flush();
    expect(app.actions.flush).toHaveBeenCalledWith(4000);
    expect(api.composeSaved).not.toHaveBeenCalled();
    ended();
    await flush();
    expect(api.composeSaved).toHaveBeenCalledTimes(1);
  });

  it("is reported as holding something, so that a quit asks this window first", async () => {
    const app = holding(async () => {});
    api.composeUnsaved.mockReset();
    await listenMain(app);
    emit("quit-cancelled");
    await flush();
    expect(api.composeUnsaved).toHaveBeenCalledWith(true);
  });
});

describe("quit, cancel, quit", () => {
  it("saves the drafts both times and reports them again after the cancel", async () => {
    const saveComposes = vi.fn(async () => {});
    const app = { compose: { unsaved: true, saveAll: saveComposes }, ui: {}, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: IDLE } as unknown as AppStore;
    await listenMain(app);

    emit("save-drafts");
    await flush();
    emit("quit-cancelled");
    await flush();
    // Saving told the backend this window is through; the cancel puts it back on the list.
    expect(api.composeUnsaved).toHaveBeenCalledWith(true);
    emit("save-drafts");
    await flush();
    expect(saveComposes).toHaveBeenCalledTimes(2);
  });
});

describe("a quit while a text is typed in a mailbox's page (#120, 3)", () => {
  it("writes the text with the drafts before it says the window is through", async () => {
    const order: string[] = [];
    const saveComposes = vi.fn(async () => void order.push("drafts"));
    const settingsSettle = vi.fn(async () => void order.push("settings"));
    const app = { compose: { unsaved: false, saveAll: saveComposes }, ui: { settingsSettle, settingsTyping: true }, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: IDLE } as unknown as AppStore;
    api.composeSaved.mockReset();
    api.composeSaved.mockImplementation(async () => void order.push("through"));
    await listenMain(app);

    emit("save-drafts");
    await flush();
    expect(order.at(-1)).toBe("through");
    expect(order).toContain("settings");
  });

  it("is still reported as unsaved after a cancel while the text is not left", async () => {
    const app = { compose: { unsaved: false, saveAll: vi.fn(async () => {}) }, ui: { settingsTyping: true }, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: IDLE } as unknown as AppStore;
    api.composeUnsaved.mockReset();
    await listenMain(app);
    emit("quit-cancelled");
    await flush();
    expect(api.composeUnsaved).toHaveBeenCalledWith(true);
  });
});

describe("a quit called off while the drafts are being saved (#91)", () => {
  it("does not report the window as through after the cancel", async () => {
    let finish = () => {};
    const saveComposes = vi.fn(() => new Promise<void>((r) => (finish = r)));
    const app = { compose: { unsaved: true, saveAll: saveComposes }, ui: {}, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: IDLE } as unknown as AppStore;
    api.composeSaved.mockReset();
    api.composeUnsaved.mockReset();
    await listenMain(app);

    emit("save-drafts");
    await flush();
    emit("quit-cancelled");
    await flush();
    finish();
    await flush();
    expect(api.composeUnsaved).toHaveBeenCalledWith(true);
    expect(api.composeSaved).not.toHaveBeenCalled();
  });
});

describe("settings read again after a save made here (#91)", () => {
  it("does not roll the memory back with an answer asked before the save", async () => {
    resetFakes();
    const { SettingsController } = await import("./settings.svelte");
    const store = new SettingsController({ ui: { fail: () => {}, toast: () => {} }, selection: { reload: () => {} } } as never);
    const old = settings();
    let answer: (s: typeof old) => void = () => {};
    api.settings.mockReturnValueOnce(new Promise((r) => (answer = r)));
    api.settingsPatch.mockResolvedValue(undefined);
    api.language.mockResolvedValue("en");
    const reading = store.loadSettings();
    await store.patchSettings({ threads: !old.threads });
    answer(old);
    await reading;
    expect(store.settings.threads).toBe(!old.threads);
  });
});

describe("toasts after an answer that archives its letter (#106)", () => {
  const moved = { account_id: "a", from: "INBOX", to: "Archive", message_ids: ["m"] };
  let app: { actions: { lastUndo: unknown } };
  let toast: ReturnType<typeof vi.fn>;
  beforeEach(async () => {
    resetFakes();
    api.undo.mockClear();
    toast = vi.fn();
    app = { compose: { windows: [] }, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: { lastUndo: null }, ui: { toast, fail: vi.fn() }, selection: { reload: vi.fn() } } as never;
    await listenMain(app as unknown as AppStore);
  });

  it("says «sent» at once, and the move adds a toast of its own with «Undo»", async () => {
    emit("sent", { id: 1, subject: "Привет", parking: false });
    await flush();
    expect(toast).toHaveBeenCalledTimes(1);
    expect(toast.mock.calls[0][0]).toContain("Привет");
    emit("archived-after-send", { subject: "Привет", moved });
    await flush();
    expect(toast).toHaveBeenCalledTimes(2);
    expect(toast.mock.calls[1][0]).toContain("archive");
    expect(toast.mock.calls[1][2].label).toBeTruthy();
  });

  it("stays silent on a parking «sent»: the move says it", async () => {
    emit("sent", { id: 1, subject: "x", parking: true });
    await flush();
    expect(toast).not.toHaveBeenCalled();
  });

  it("does not undo the move a second time after «z»", async () => {
    emit("archived-after-send", { subject: "x", moved });
    await flush();
    const action = toast.mock.calls[0][2];
    const mine = app.actions.lastUndo as { undone?: boolean };
    mine.undone = true; // «z» has taken the move back
    app.actions.lastUndo = null;
    action.run();
    await flush();
    expect(api.undo).not.toHaveBeenCalled();
  });

  it("undoes once from the toast, however many times it is pressed", async () => {
    emit("archived-after-send", { subject: "y", moved });
    await flush();
    const action = toast.mock.calls[0][2];
    action.run();
    action.run();
    await flush();
    expect(api.undo).toHaveBeenCalledTimes(1);
    expect(api.undo).toHaveBeenCalledWith([moved]);
    expect(app.actions.lastUndo).toBeNull();
  });

  it("undoes its own move even when another action has come since, and leaves that one alone", async () => {
    emit("archived-after-send", { subject: "y", moved });
    await flush();
    const other = { moved: [], text: "другое" };
    app.actions.lastUndo = other;
    toast.mock.calls[0][2].run();
    await flush();
    expect(api.undo).toHaveBeenCalledTimes(1);
    expect(app.actions.lastUndo).toBe(other);
  });
});

describe("toasts after an answer that puts the invitation away", () => {
  const moved = { account_id: "a", from: "INBOX", to: "Archive", message_ids: ["m"] };
  let toast: ReturnType<typeof vi.fn>;
  beforeEach(async () => {
    resetFakes();
    api.undo.mockClear();
    toast = vi.fn();
    const app = { compose: { windows: [] }, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: { lastUndo: null }, ui: { toast, fail: vi.fn() }, selection: { reload: vi.fn() } };
    await listenMain(app as never);
  });

  it("puts the invitation away with a toast of its own and the same undo", async () => {
    emit("meeting-put-away", { to: "archive", moved });
    emit("meeting-put-away", { to: "trash", moved });
    await flush();
    expect(toast.mock.calls[0][0]).toBe("The invitation is in the archive");
    expect(toast.mock.calls[1][0]).toBe("The invitation is in the trash");
    toast.mock.calls[0][2].run();
    await flush();
    expect(api.undo).toHaveBeenCalledWith([moved]);
  });
});

describe("toasts after an answer that parks its letter (#106)", () => {
  let app: { actions: { lastUndo: unknown } };
  let toast: ReturnType<typeof vi.fn>;
  beforeEach(async () => {
    resetFakes();
    api.undo.mockClear();
    toast = vi.fn();
    app = { compose: { windows: [] }, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: { lastUndo: null }, ui: { toast, fail: vi.fn() }, selection: { reload: vi.fn() } } as never;
    await listenMain(app as unknown as AppStore);
  });

  it("the «parked» toast keeps the letter in the inbox once only", async () => {
    emit("parked", { account_id: "a", key: "k", subject: "x" });
    await flush();
    const action = toast.mock.calls[0][2];
    action.run();
    action.run();
    await flush();
    expect(api.followupUnpark).toHaveBeenCalledTimes(1);
  });

  it("the «parked» toast does not repeat «z», and works after another action", async () => {
    emit("parked", { account_id: "a", key: "k", subject: "x" });
    emit("parked", { account_id: "a", key: "k2", subject: "y" });
    await flush();
    const first = toast.mock.calls[0][2];
    first.run(); // another action (the second park) came since
    await flush();
    expect(api.followupUnpark).toHaveBeenCalledWith("a", "k");
    const second = app.actions.lastUndo as { undone?: boolean };
    second.undone = true; // «z»
    toast.mock.calls[1][2].run();
    await flush();
    expect(api.followupUnpark).toHaveBeenCalledTimes(1);
  });
});

describe("snoozed letters that did not all come back (#101)", () => {
  it("warns that some stayed in Snoozed", async () => {
    const toast = vi.fn();
    const app = { compose: { windows: [] }, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, ui: { toast } } as unknown as AppStore;
    await listenMain(app);

    emit("unsnooze-partial");
    await flush();
    expect(toast).toHaveBeenCalledWith(expect.stringContaining("Snoozed"), true);
  });
});

describe("a quit while a text is being written (#120, ревью 1 и 2)", () => {
  const typing = (settle: () => Promise<void>) =>
    ({ compose: { unsaved: false, saveAll: vi.fn(async () => {}) }, ui: { settingsSettle: settle, settingsTyping: true }, settingsCtl: { settings: {} }, mailboxes: { accounts: [] }, actions: IDLE }) as unknown as AppStore;

  it("does not say the window is free while the write is under way", async () => {
    let done = () => {};
    const app = typing(() => new Promise<void>((r) => (done = r)));
    api.composeSaved.mockReset();
    api.composeUnsaved.mockReset();
    await listenMain(app);
    emit("save-drafts");
    await flush();
    expect(api.composeUnsaved).not.toHaveBeenCalledWith(false);
    expect(api.composeSaved).not.toHaveBeenCalled();
    done();
    await flush();
    expect(api.composeSaved).toHaveBeenCalledTimes(1);
  });

  it("still lets the quit go when the write is refused", async () => {
    const app = typing(async () => {
      throw new Error("refused");
    });
    api.composeSaved.mockReset();
    await listenMain(app);
    emit("save-drafts");
    await flush();
    expect(api.composeSaved).toHaveBeenCalledTimes(1);
  });

  it("does not wait for a write longer than four seconds", async () => {
    vi.useFakeTimers();
    try {
      const app = typing(() => new Promise<void>(() => {}));
      api.composeSaved.mockReset();
      await listenMain(app);
      emit("save-drafts");
      await vi.advanceTimersByTimeAsync(3900);
      expect(api.composeSaved).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(200);
      expect(api.composeSaved).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("settings and mailboxes changed outside the window", () => {
  const outside = async (fresh: { threads: boolean }, listen: (app: AppStore) => Promise<unknown> = listenMain) => {
    resetFakes();
    let current = settings();
    const settingsCtl = {
      get settings() {
        return current;
      },
      loadSettings: vi.fn(async () => void (current = { ...current, ...fresh })),
      loadLanguage: vi.fn(async () => {}),
    };
    const app = {
      windowOf: listen === listenWindow ? 7 : null,
      compose: { windows: [] },
      settingsCtl,
      mailboxes: { accounts: [], loadAccounts: vi.fn(async () => {}), reload: vi.fn(async () => []) },
      ui: { toast: vi.fn(), fail: vi.fn() },
      selection: { reload: vi.fn(async () => {}) },
    };
    await listen(app as unknown as AppStore);
    return app;
  };

  it("reloads the list when the conversations were switched, and only then", async () => {
    vi.useFakeTimers();
    try {
      for (const threads of [false, true]) {
        const app = await outside({ threads });
        emit("settings-changed");
        await vi.advanceTimersByTimeAsync(300);
        expect(app.settingsCtl.loadSettings).toHaveBeenCalledTimes(1);
        expect(app.selection.reload).toHaveBeenCalledTimes(threads ? 0 : 1);
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    ["the main window", listenMain, "reload"],
    ["a letter's window", listenWindow, "loadAccounts"],
  ] as const)("reads the mailboxes again in %s when one of them changed", async (_, listen, read) => {
    const app = await outside({ threads: true }, listen);
    emit("accounts-changed", {});
    await flush();
    expect(app.mailboxes[read]).toHaveBeenCalledTimes(1);
    expect(app.ui.fail).not.toHaveBeenCalled();
  });

  it.each([
    ["the main window", listenMain, 1],
    ["a letter's window", listenWindow, 0],
  ] as const)("reads the language again in %s when a language pack was installed or removed (#3)", async (_, listen, lists) => {
    const app = await outside({ threads: true }, listen);
    emit("languages-changed", { id: "de" });
    await flush();
    expect(app.settingsCtl.loadLanguage).toHaveBeenCalledWith(true);
    // A letter's window may not list the packs: it only shows the language.
    expect(api.languagePacks).toHaveBeenCalledTimes(lists);
  });
});

describe("a mailbox reconnecting while its account list is being read", () => {
  const failed = () => ({ id: "a", status: { state: "error", error: { kind: "network", message: "BYE" } } } as AccountView);
  const online = () => emit("account-status", { account_id: "a", status: { state: "online", error: null } });
  let mailboxes: MailboxController;
  beforeEach(async () => {
    resetFakes();
    mailboxes = new MailboxController({ ui: { fail: vi.fn() } });
    await listenMain({ mailboxes, windowOf: null } as AppStore);
  });

  it("keeps the online event while the first account list waits for settings", async () => {
    const first = deferred<void>();
    api.accounts.mockResolvedValueOnce([failed()]);
    const reading = mailboxes.loadAccounts(first.promise);
    await flush();
    expect(mailboxes.accounts).toEqual([]);
    online();
    first.resolve();
    await reading;
    expect(mailboxes.account("a")?.status?.state).toBe("online");
  });

  it("keeps the online event when an older list arrives after it during reload", async () => {
    api.accounts.mockResolvedValueOnce([failed()]);
    await mailboxes.loadAccounts();
    expect(mailboxes.account("a")?.status?.state).toBe("error");
    const answer = deferred<AccountView[]>();
    api.accounts.mockReturnValueOnce(answer.promise);
    const reading = mailboxes.reload();
    online();
    expect(mailboxes.account("a")?.status?.state).toBe("online");
    answer.resolve([failed()]);
    await reading;
    expect(mailboxes.account("a")?.status?.state).toBe("online");
  });

  it("keeps the latest list and its events across overlapping reads, then trusts a fresh snapshot", async () => {
    const first = deferred<void>();
    const stale = deferred<AccountView[]>();
    api.accounts.mockReturnValueOnce(stale.promise).mockResolvedValueOnce([failed()]);
    const reading = mailboxes.loadAccounts(first.promise);
    const newer = mailboxes.reload();
    await flush();
    expect(mailboxes.accounts).toEqual([]);
    online();
    first.resolve();
    await newer;
    stale.resolve([failed(), { id: "removed" } as AccountView]);
    await reading;
    expect(mailboxes.account("a")?.status?.state).toBe("online");
    expect(mailboxes.account("removed")).toBeUndefined();
    api.accounts.mockResolvedValueOnce([failed()]);
    await mailboxes.loadAccounts();
    expect(mailboxes.account("a")?.status?.state).toBe("error");
  });
});

describe("overlapping account requests during startup", () => {
  beforeEach(resetFakes);

  it("reports a failed reload to startup even when the earlier snapshot is still waiting for settings", async () => {
    const boxes = new MailboxController({ ui: { fail: vi.fn() } });
    const first = deferred<void>();
    const error = new Error("accounts unavailable");
    api.accounts.mockResolvedValueOnce([{ id: "a" } as AccountView]).mockRejectedValueOnce(error);
    const startup = boxes.loadAccounts(first.promise);
    await flush();
    const newer = expect(boxes.reload()).rejects.toBe(error);
    await flush();
    first.resolve();
    await newer;
    await expect(startup).rejects.toBe(error);
    expect(boxes.accounts).toEqual([]);
  });

  it("uses a successful reload when the original request fails late", async () => {
    const boxes = new MailboxController({ ui: { fail: vi.fn() } });
    const stale = deferred<AccountView[]>();
    api.accounts.mockReturnValueOnce(stale.promise).mockResolvedValueOnce([{ id: "a" } as AccountView]);
    const startup = boxes.loadAccounts();
    await boxes.reload();
    stale.reject(new Error("old error"));
    await expect(startup).resolves.toBeUndefined();
    expect(boxes.account("a")).toBeDefined();
  });
});

describe("a mailbox removed outside its page (#57)", () => {
  const HOME = { kind: "unified", role: "inbox" };
  const mainWith = async (view: View, opened: string | null = null, gone = ["b"]) => {
    resetFakes();
    const app = {
      windowOf: null,
      compose: { windows: [] },
      settingsCtl: { settings: settings() },
      list: { view },
      reader: { opened: opened ? { row: { account_id: opened } } : null },
      mailboxes: { accounts: [], reload: vi.fn(async () => gone), home: () => HOME },
      ui: { toast: vi.fn(), fail: vi.fn() },
      selection: { setView: vi.fn(async () => {}), scheduleReload: vi.fn() },
    };
    await listenMain(app as unknown as AppStore);
    emit("accounts-changed", {});
    await flush();
    return app;
  };

  it("takes the main window home from a folder of the mailbox gone", async () => {
    const app = await mainWith({ kind: "folder", account_id: "b", folder: "INBOX" });
    expect(app.selection.setView).toHaveBeenCalledWith(HOME);
  });

  it("takes it home from a letter of that mailbox in a shared list", async () => {
    const app = await mainWith({ kind: "unified", role: "inbox" }, "b");
    expect(app.selection.setView).toHaveBeenCalledWith(HOME);
  });

  it("leaves another mailbox's folder and only reads its list again", async () => {
    const app = await mainWith({ kind: "folder", account_id: "a", folder: "INBOX" }, "a");
    expect(app.selection.setView).not.toHaveBeenCalled();
    expect(app.selection.scheduleReload).toHaveBeenCalledTimes(1);
  });

  it("does nothing more when no mailbox is gone", async () => {
    const app = await mainWith({ kind: "folder", account_id: "a", folder: "INBOX" }, null, []);
    expect(app.selection.setView).not.toHaveBeenCalled();
    expect(app.selection.scheduleReload).not.toHaveBeenCalled();
  });
});

describe("keys an agent saved through the backend (#57)", () => {
  it("are in force at once: «settings-changed» reads them, and the shortcuts follow without a restart", async () => {
    vi.useFakeTimers();
    try {
      resetFakes();
      const { SettingsController } = await import("./settings.svelte");
      const { shortcuts } = await import("./shortcuts.svelte");
      const settingsCtl = new SettingsController({ ui: { fail: vi.fn(), toast: vi.fn() }, selection: { reload: vi.fn() } } as never);
      await settingsCtl.loadSettings();
      expect(shortcuts.keys("core.archive")).toEqual(["e"]);
      const app = { windowOf: null, compose: { windows: [] }, settingsCtl, mailboxes: { accounts: [] }, ui: { toast: vi.fn(), fail: vi.fn() }, selection: { reload: vi.fn() } };
      await listenMain(app as unknown as AppStore);
      api.settings.mockResolvedValue({ ...settings(), keybindings: { custom: { "core.archive": ["Mod+e"] }, dismissed: [] } });
      emit("settings-changed");
      await vi.advanceTimersByTimeAsync(300);
      expect(shortcuts.keys("core.archive")).toEqual(["Mod+e"]);
    } finally {
      vi.useRealTimers();
    }
  });
});
