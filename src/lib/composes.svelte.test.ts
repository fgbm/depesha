// Keeping the drafts of a window when it goes (#71): every composition saves through the
// manager (each waited for at most a moment), and the drafts kept locally when the app last
// stopped open again as compositions.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./api", async (orig) => ({ ...(await orig<object>()), api: (await import("./testing")).api }));

import { ComposeManager, type ComposeHost } from "./composes.svelte";
import { bus } from "./bus";
import { emptyDraft } from "./compose";
import { i18n, t } from "./i18n.svelte";
import { registry } from "../plugin-host/registry.svelte";
import { api } from "./testing";
import type { CachedDraft, ComposeDraft, OpenedMessage } from "./types";

/** A manager with nothing but what these methods read. */
function manager(): ComposeManager {
  return new ComposeManager({ windowOf: null } as unknown as ComposeHost);
}

describe("keeping the drafts of a window", () => {
  it("saves every registered composition", async () => {
    const mgr = manager();
    const saved: number[] = [];
    const offs = [
      bus.on("compose.save-all", (all) => all.add((saved.push(1), Promise.resolve(true)))),
      bus.on("compose.save-all", (all) => all.add((saved.push(2), Promise.resolve(true)))),
    ];
    try {
      await mgr.saveAll(1000);
      expect(saved.sort()).toEqual([1, 2]);
      // A closed composition is no longer saved.
      offs[0]();
      saved.length = 0;
      await mgr.saveAll(1000);
      expect(saved).toEqual([2]);
    } finally {
      offs.forEach((off) => off());
    }
  });

  it("does not wait for a save past the limit", async () => {
    const mgr = manager();
    const off = bus.on("compose.save-all", (all) => all.add(new Promise(() => {})));
    try {
      const started = Date.now();
      await mgr.saveAll(30);
      expect(Date.now() - started).toBeLessThan(1000);
    } finally {
      off();
    }
  });

  it("opens the drafts kept locally when the app last stopped", async () => {
    const mgr = manager();
    api.draftCacheDrop.mockResolvedValue(undefined);
    const drafts: CachedDraft[] = [
      { key: "k1", account_id: "a", draft: emptyDraft({ name: "Me", email: "me@example.com" }), updated: 1 },
      { key: "k2", account_id: "a", draft: emptyDraft({ name: "Me", email: "me@example.com" }), updated: 2 },
    ];
    await mgr.restoreLocal(drafts);
    expect(mgr.windows).toHaveLength(2);
    // Each restored draft's local copy goes: it is a window now, not a file.
    expect(api.draftCacheDrop).toHaveBeenCalledWith("k1");
    expect(api.draftCacheDrop).toHaveBeenCalledWith("k2");
  });

  it("keeps the server copy of a restored draft, so a save replaces it", async () => {
    const mgr = manager();
    api.draftCacheDrop.mockResolvedValue(undefined);
    const draft = emptyDraft({ name: "Me", email: "me@example.com" });
    await mgr.restoreLocal([{ key: "k1", account_id: "a", draft, draft_id: 42, draft_message_id: "m42@depesha.local", updated: 1 }]);
    expect(mgr.windows[0].draft_id).toBe(42);
    // The number alone may name another draft by now: the Message-ID goes with it (#92).
    expect(mgr.windows[0].draft_message_id).toBe("m42@depesha.local");
  });

  it("restores a copy written before the Message-ID was kept", async () => {
    const mgr = manager();
    api.draftCacheDrop.mockResolvedValue(undefined);
    const draft = emptyDraft({ name: "Me", email: "me@example.com" });
    await mgr.restoreLocal([{ key: "k1", account_id: "a", draft, draft_id: 42, updated: 1 }]);
    expect(mgr.windows[0].draft_id).toBe(42);
    expect(mgr.windows[0].draft_message_id).toBeNull();
  });
});

describe("the drafts the backend spares when Drafts are cleared (#74)", () => {
  it("reports a window opened on a server draft, and takes it back when the window closes", () => {
    const mgr = manager();
    api.draftOpen.mockClear();
    const draft = emptyDraft({ name: "Me", email: "me@example.com" });
    const id = mgr.open({ account_id: "a", draft, draft_id: 42 });
    const local = mgr.windows[0].local_id;
    expect(api.draftOpen).toHaveBeenCalledWith(local, 42, null);
    mgr.close(id);
    expect(api.draftOpen).toHaveBeenLastCalledWith(local, null);
  });

  it("gives the Message-ID of the draft it opens on, by which the backend finds it again", () => {
    const mgr = manager();
    api.draftOpen.mockClear();
    mgr.open({ account_id: "a", draft: emptyDraft({ name: "Me", email: "me@example.com" }), draft_id: 42, draft_message_id: "<x@depesha.local>" });
    expect(api.draftOpen).toHaveBeenCalledWith(mgr.windows[0].local_id, 42, "<x@depesha.local>");
  });

  it("tells the backend to forget the drafts of an earlier page when a page loads", () => {
    api.draftOpenReset.mockClear();
    manager();
    expect(api.draftOpenReset).toHaveBeenCalledTimes(1);
  });

  it("tells the backend a window without a server draft closed too, so a save on its way registers nothing", () => {
    const mgr = manager();
    api.draftOpen.mockClear();
    const id = mgr.open({ account_id: "a", draft: emptyDraft({ name: "Me", email: "me@example.com" }), draft_id: null });
    const local = mgr.windows[0].local_id;
    mgr.close(id);
    expect(api.draftOpen).toHaveBeenCalledTimes(1);
    expect(api.draftOpen).toHaveBeenCalledWith(local, null);
  });
});

describe("the «Sending…» toast", () => {
  it("counts the seconds down while it stays on the screen (#75)", async () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date(1_000_000_000));
      const now = Date.now() / 1000;
      api.send.mockResolvedValue({ id: 1, at: now + 10 });
      const texts: string[] = [];
      const host = {
        windowOf: null,
        ui: {
          toast: (text: string) => (texts.push(text), 7),
          retext: (_id: number, text: string) => (texts.push(text), true),
        },
      } as unknown as ComposeHost;
      await new ComposeManager(host).send("a", emptyDraft({ name: "Me", email: "me@example.com" }), null, null, null, null);
      expect(texts[0]).toMatch(/10 seconds/);
      await vi.advanceTimersByTimeAsync(3000);
      expect(texts.at(-1)).toMatch(/7 seconds/);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("a local copy that cannot be dropped (#147)", () => {
  it("does not open a copy it cannot take out of the cache, so the copy does not multiply under a new key", async () => {
    const boom = new Error("disk locked");
    api.draftCacheDrop.mockRejectedValue(boom);
    const fail = vi.fn();
    const mgr = new ComposeManager({ windowOf: null, ui: { fail } } as unknown as ComposeHost);
    const draft = emptyDraft({ name: "Me", email: "me@example.com" });
    const copy = { key: "k1", account_id: "a", draft, draft_id: null, updated: 1 };
    await mgr.restoreLocal([copy]);
    await mgr.restoreLocal([copy]);
    expect(mgr.windows).toHaveLength(0);
    expect(api.draftCacheDrop).toHaveBeenCalledTimes(2);
    expect(fail).toHaveBeenCalledWith(boom, expect.any(String));
  });

  it("takes the copy out of the cache before the window opens", async () => {
    const mgr = manager();
    const seen: number[] = [];
    api.draftCacheDrop.mockImplementation(async () => void seen.push(mgr.windows.length));
    const draft = emptyDraft({ name: "Me", email: "me@example.com" });
    await mgr.restoreLocal([{ key: "k1", account_id: "a", draft, draft_id: null, updated: 1 }]);
    expect(seen).toEqual([0]);
    expect(mgr.windows).toHaveLength(1);
  });
});

describe("a letter taken back from the outbox", () => {
  const host = (fail = vi.fn()) => ({ windowOf: null, mailboxes: { outbox: [], account: () => undefined }, ui: { fail, toast: vi.fn() } }) as unknown as ComposeHost;
  const queued = {
    from: { name: "Me", email: "me@example.com" },
    to: [{ name: null, email: "you@example.com" }],
    cc: [],
    bcc: [],
    subject: "Отчёт",
    text: "Текст",
    html: "<p>Текст</p>",
    signature: "<div>Я</div>",
    format: "markdown" as const,
    in_reply_to: "<1@x>",
    references: ["<1@x>"],
    acts_on: { account_id: "a", message_id: "<1@x>", kind: "reply" },
    importance: "high" as const,
  };

  it("loses no field of its draft", async () => {
    const mgr = new ComposeManager(host());
    api.outboxCancel.mockResolvedValue({ account_id: "a", draft: { ...queued, attachments: [] }, files: [] } as never);
    await mgr.reopenOutbox(7);
    expect(mgr.windows.at(-1)).toMatchObject({ account_id: "a", unsaved: true, draft: queued });
  });

  it("attaches the files the backend wrote, two of one name included", async () => {
    const mgr = new ComposeManager(host());
    const files = [
      { path: "/cache/compose/1-0/a.txt", name: "a.txt", size: 3 },
      { path: "/cache/compose/1-1/a.txt", name: "a.txt", size: 4 },
    ];
    api.outboxCancel.mockResolvedValue({ account_id: "a", draft: { ...queued, attachments: [] }, files } as never);
    await mgr.reopenOutbox(7);
    expect(mgr.windows.at(-1)?.draft.attachments).toEqual(files.map((f) => ({ kind: "file", ...f })));
  });

  it("stays where it was when its files could not be written: the error is told, no window opens", async () => {
    const fail = vi.fn();
    const mgr = new ComposeManager(host(fail));
    const full = { kind: "io", message: "no space left" };
    api.outboxCancel.mockRejectedValue(full);
    await mgr.reopenOutbox(7);
    expect(fail).toHaveBeenCalledWith(full);
    expect(mgr.windows).toHaveLength(0);
  });
});

const me = { name: "Me", email: "me@example.com" };
const acc = { id: "a", email: me.email, display_name: me.name, signatures: [], default_signature: null };
const sigAcc = {
  ...acc,
  signatures: [
    { id: "d", name: "d", html: "<div>Default</div>", text: "Default" },
    { id: "r", name: "r", html: "<div>Reply</div>", text: "Reply" },
  ],
  default_signature: "d",
  reply_signature: "r",
};
const saw = vi.fn();

function mgr(account: unknown = acc): ComposeManager {
  return new ComposeManager({
    windowOf: null,
    mailboxes: { account: (id: string) => (id === "a" ? account : undefined) },
    settingsCtl: { settings: {} },
    reader: { saw },
  } as unknown as ComposeHost);
}

function letter(over: Record<string, unknown> = {}): OpenedMessage {
  return {
    row: { id: 7, account_id: "a", message_id: "m2@example.org" },
    view: {
      summary: { message_id: "m2@example.org", in_reply_to: null, references: [], subject: "Счёт", from: { name: "Ivan", email: "ivan@example.org" }, to: [me], cc: [{ name: null, email: "boss@example.org" }], reply_to: [], date: 1790000000 },
      text: "Hello", html: null, attachments: [], format: null, acts_on: null, send_at: null,
    },
    ...over,
  } as unknown as OpenedMessage;
}

beforeEach(() => {
  vi.clearAllMocks();
  api.draftSave.mockResolvedValue({ id: 5, message_id: "m5@depesha.local" });
});

describe("a letter kept without a window", () => {
  it("answers a letter as «Reply» does, the text over the quote and the signature", async () => {
    api.open.mockResolvedValue(letter());
    const out = await mgr(sigAcc).saveDraft({ account_id: "a", reply_to: 7, text: "Thanks" });
    expect(api.open).toHaveBeenCalledWith(7, false, undefined, true);
    const [accountId, draft, replace, replaceId, local] = api.draftSave.mock.calls[0] as [string, ComposeDraft, unknown, unknown, unknown];
    expect(accountId).toBe("a");
    expect(draft.to).toEqual([{ name: "Ivan", email: "ivan@example.org" }]);
    expect(draft.cc).toEqual([]);
    expect(draft.subject).toBe("Re: Счёт");
    expect(draft.in_reply_to).toBe("m2@example.org");
    expect(draft.text.startsWith("Thanks")).toBe(true);
    expect(draft.text.indexOf("Reply")).toBeGreaterThan(draft.text.indexOf("Thanks"));
    expect(draft.text.indexOf("Hello")).toBeGreaterThan(draft.text.indexOf("Reply"));
    expect([replace, replaceId, local]).toEqual([null, null, undefined]);
    expect(out).toEqual({ copy: { id: 5, message_id: "m5@depesha.local" }, subject: "Re: Счёт" });
  });

  it("answers everyone with `all`", async () => {
    api.open.mockResolvedValue(letter());
    await mgr().saveDraft({ account_id: "a", reply_to: 7, all: true, text: "x" });
    expect((api.draftSave.mock.calls[0][1] as ComposeDraft).cc).toEqual([{ name: null, email: "boss@example.org" }]);
  });

  it("writes a new letter with the usual signature", async () => {
    const to = [{ name: null, email: "x@example.org" }];
    await mgr(sigAcc).saveDraft({ account_id: "a", to, cc: [], subject: "Hi", text: "Body", replace: { id: 3, message_id: "m3" } });
    expect(api.open).not.toHaveBeenCalled();
    const [, draft, replace, replaceId] = api.draftSave.mock.calls[0] as [string, ComposeDraft, unknown, unknown];
    expect([draft.to, draft.subject]).toEqual([to, "Hi"]);
    expect(draft.text).toContain("Default");
    expect(draft.text).not.toContain("Reply");
    expect(draft.text.startsWith("Body")).toBe(true);
    expect([replace, replaceId]).toEqual([3, "m3"]);
  });

  it("opens no window and does not mark the letter read", async () => {
    api.open.mockResolvedValue(letter());
    const m = mgr();
    await m.saveDraft({ account_id: "a", reply_to: 7, text: "x" });
    expect(m.windows).toEqual([]);
    expect(saw).not.toHaveBeenCalled();
  });

  it("refuses a letter of another mailbox and an unknown mailbox", async () => {
    api.open.mockResolvedValue(letter({ row: { id: 7, account_id: "b", message_id: "m" } }));
    await expect(mgr().saveDraft({ account_id: "a", reply_to: 7, text: "x" })).rejects.toMatchObject({ kind: "not-found" });
    await expect(mgr().saveDraft({ account_id: "zz", text: "x" })).rejects.toMatchObject({ kind: "not-found" });
    expect(api.draftSave).not.toHaveBeenCalled();
  });

});

describe("a forward kept without a window", () => {
  const file = { index: 1, name: "act.pdf", size: 10, mime: "application/pdf", inline: false, content_id: null };
  const withFile = () => {
    const l = letter();
    l.view.attachments = [file] as OpenedMessage["view"]["attachments"];
    return l;
  };
  const to = [{ name: "Ann", email: "ann@example.org" }];
  const cc = [{ name: null, email: "bob@example.org" }];

  it("forwards a letter as «Forward» does, to whom it is told, the text over the signature and the letter", async () => {
    api.open.mockResolvedValue(withFile());
    const m = mgr(sigAcc);
    const out = await m.saveDraft({ account_id: "a", forward: 7, to, cc, text: "FYI" });
    expect(api.open).toHaveBeenCalledWith(7, false, undefined, true);
    const draft = api.draftSave.mock.calls[0][1] as ComposeDraft;
    expect([draft.to, draft.cc, draft.subject, draft.in_reply_to]).toEqual([to, cc, "Fwd: Счёт", "m2@example.org"]);
    expect(draft.acts_on?.act).toBe("forward");
    expect(draft.attachments).toEqual([{ kind: "message", id: 7, index: 1, name: "act.pdf", size: 10 }]);
    expect(draft.text.startsWith("FYI")).toBe(true);
    expect(draft.text.indexOf("Reply")).toBeGreaterThan(draft.text.indexOf("FYI"));
    expect(draft.text.indexOf(t("compose.fwd.header"))).toBeGreaterThan(draft.text.indexOf("Reply"));
    expect(draft.text.indexOf("Hello")).toBeGreaterThan(draft.text.indexOf(t("compose.fwd.header")));
    expect(draft.text).not.toContain("Default");
    expect(out.subject).toBe("Fwd: Счёт");
    expect(m.windows).toEqual([]);
    expect(saw).not.toHaveBeenCalled();
  });

  it("puts the text over the forwarded letter in an HTML mailbox", async () => {
    api.open.mockResolvedValue(letter());
    await mgr({ ...sigAcc, compose_format: "html" }).saveDraft({ account_id: "a", forward: 7, to, text: "FYI" });
    const draft = api.draftSave.mock.calls[0][1] as ComposeDraft;
    const html = draft.html ?? "";
    expect(draft.format).toBe("html");
    expect(html.indexOf("FYI")).toBeGreaterThan(-1);
    expect(html.indexOf("Reply")).toBeGreaterThan(html.indexOf("FYI"));
    expect(html.indexOf("depesha-quote")).toBeGreaterThan(html.indexOf("Reply"));
    expect(html.indexOf("Hello")).toBeGreaterThan(html.indexOf("depesha-quote"));
    expect(draft.text.startsWith("FYI")).toBe(true);
    expect(draft.cc).toEqual([]);
  });

  it("refuses a letter of another mailbox, and an answer that also forwards", async () => {
    api.open.mockResolvedValue(letter({ row: { id: 7, account_id: "b", message_id: "m" } }));
    await expect(mgr().saveDraft({ account_id: "a", forward: 7, to, text: "x" })).rejects.toMatchObject({ kind: "not-found" });
    api.open.mockClear();
    await expect(mgr().saveDraft({ account_id: "a", reply_to: 7, forward: 7, to, text: "x" })).rejects.toMatchObject({
      message: t("compose.replyOrForward"),
    });
    expect(api.open).not.toHaveBeenCalled();
    expect(api.draftSave).not.toHaveBeenCalled();
  });
});

describe("a forward with no text of its own kept without a window", () => {
  const to = [{ name: "Ann", email: "ann@example.org" }];

  it("keeps a forward with no text of its own as «Forward» makes it", async () => {
    api.open.mockResolvedValue(letter());
    const saved = async (format: string, text: string) => {
      api.draftSave.mockClear();
      await mgr({ ...sigAcc, compose_format: format }).saveDraft({ account_id: "a", forward: 7, to, text });
      return api.draftSave.mock.calls[0][1] as ComposeDraft;
    };
    const [plain, plainFyi] = [await saved("plain", ""), await saved("plain", "FYI")];
    expect(plain.text).toContain("Hello");
    expect(plainFyi.text).toBe(`FYI${plain.text}`);
    const [html, htmlFyi] = [await saved("html", ""), await saved("html", "FYI")];
    expect(html.html).toContain("Hello");
    expect(htmlFyi.html).toBe(`<p>FYI</p>${html.html}`);
  });
});

describe("a draft kept without a window, opened again", () => {
  it("gives no copy when the server named none", async () => {
    api.draftSave.mockResolvedValue(null);
    expect((await mgr().saveDraft({ account_id: "a", subject: "S", text: "x" })).copy).toBeNull();
    api.draftSave.mockResolvedValue({ id: 5, message_id: null });
    expect((await mgr().saveDraft({ account_id: "a", text: "x" })).copy).toBeNull();
  });

  it("opens a saved draft in a window, and an open one without loading it", async () => {
    api.open.mockResolvedValue(letter({ row: { id: 5, account_id: "a", message_id: "m5" } }));
    const m = mgr();
    await m.editDraft({ id: 5, message_id: "m5" });
    expect(m.windows).toHaveLength(1);
    expect([m.windows[0].draft_id, m.windows[0].draft_message_id]).toEqual([5, "m5"]);
    api.open.mockClear();
    await m.editDraft({ id: 5, message_id: "m5" });
    expect(api.open).not.toHaveBeenCalled();
    expect(m.windows).toHaveLength(1);
  });

  it("does not open a draft whose number now names another letter", async () => {
    api.open.mockResolvedValue(letter({ row: { id: 5, account_id: "a", message_id: "other" } }));
    const m = mgr();
    await expect(m.editDraft({ id: 5, message_id: "m5" })).rejects.toMatchObject({ kind: "not-found" });
    expect(m.windows).toEqual([]);
  });
});

/** A saved draft to three people, as `api.open` reads it. */
function savedDraft(message_id = "m5"): OpenedMessage {
  const l = letter({ row: { id: 5, account_id: "a", message_id } });
  l.view.summary.to = [{ name: "Ann", email: "ann@example.org" }, { name: null, email: "bob@example.org" }];
  l.view.summary.cc = [{ name: null, email: "carl@example.org" }];
  return l;
}

describe("a saved draft a plugin reads before sending it", () => {
  afterEach(() => registry.removeOwner("careful"));

  it("gives the letter as it would leave and what the checks before sending say", async () => {
    api.open.mockResolvedValue(savedDraft());
    registry.add("sendChecks", "careful", (_draft, email) => [`no attachment (${email})`]);
    const out = await mgr().draftToSend({ id: 5, message_id: "m5" });
    expect(api.open).toHaveBeenCalledWith(5, false);
    expect(out.account_id).toBe("a");
    expect(out.draft.to.map((a) => a.email)).toEqual(["ann@example.org", "bob@example.org"]);
    expect(out.draft.subject).toBe("Счёт");
    expect(out.warnings).toEqual(["no attachment (me@example.com)"]);
  });

  it("refuses a draft whose number now names another letter, and one open in a window", async () => {
    api.open.mockResolvedValue(savedDraft("other"));
    await expect(mgr().draftToSend({ id: 5, message_id: "m5" })).rejects.toMatchObject({ message: t("compose.draftGone") });
    api.open.mockResolvedValue(savedDraft());
    const m = mgr();
    m.open({ account_id: "a", draft: emptyDraft(me), draft_id: 5, draft_message_id: "m5" });
    await expect(m.draftToSend({ id: 5, message_id: "m5" })).rejects.toMatchObject({ message: t("compose.draftOpen") });
  });
});

const toast = vi.fn((_text: string, _error: boolean, _action?: { run: () => void }, _ms?: number) => 7);
/** A manager's host that keeps the toasts. */
const toasting = () =>
  ({
    windowOf: null,
    mailboxes: { account: (id: string) => (id === "a" ? acc : undefined), outbox: [] },
    settingsCtl: { settings: {} },
    ui: { toast, retext: () => true, fail: vi.fn() },
  }) as unknown as ComposeHost;

describe("a saved draft a plugin sends", () => {
  it("queues it to leave after the delay, with a toast that names who sends it and whom to, and undo", async () => {
    vi.useFakeTimers();
    const lang = i18n.lang;
    try {
      // Half a second past a whole one: the delay counts from the whole second.
      vi.setSystemTime(new Date(1_000_000_500));
      i18n.lang = "ru";
      api.open.mockResolvedValue(savedDraft());
      api.send.mockImplementation(async (...args: unknown[]) => ({ id: 9, at: args[4] as number }));
      const out = await new ComposeManager(toasting()).sendDraft({ id: 5, message_id: "m5" }, { delaySecs: 60, by: "Claude" });
      expect(api.send).toHaveBeenCalledWith("a", expect.anything(), 5, "m5", 1_000_060, null, null, "Claude");
      expect(out).toEqual({ at: 1_000_060, to: ["ann@example.org", "bob@example.org", "carl@example.org"] });
      expect(toast).toHaveBeenCalledTimes(1);
      expect(toast.mock.calls[0].slice(0, 2)).toEqual(["Claude отправит письмо для ann@example.org и ещё 2 через 60 с", false]);
      expect(toast.mock.calls[0][3]).toBe(10000);
      toast.mock.calls[0][2]?.run();
      expect(api.outboxCancel).toHaveBeenCalledWith(9);
    } finally {
      i18n.lang = lang;
      vi.useRealTimers();
    }
  });

  it("keeps its toast still: it does not count down", async () => {
    vi.useFakeTimers();
    try {
      const retext = vi.fn(() => true);
      const host = toasting();
      host.ui.retext = retext;
      api.open.mockResolvedValue(savedDraft());
      api.send.mockImplementation(async (...args: unknown[]) => ({ id: 9, at: args[4] as number }));
      await new ComposeManager(host).sendDraft({ id: 5, message_id: "m5" }, { delaySecs: 60, by: "Claude" });
      vi.advanceTimersByTime(5000);
      expect(retext).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("refuses a draft open in a window and does not send it", async () => {
    api.open.mockResolvedValue(savedDraft());
    const m = new ComposeManager(toasting());
    m.open({ account_id: "a", draft: emptyDraft(me), draft_id: 5, draft_message_id: "m5" });
    await expect(m.sendDraft({ id: 5, message_id: "m5" }, { delaySecs: 60, by: "Claude" })).rejects.toMatchObject({ message: t("compose.draftOpen") });
    expect(api.send).not.toHaveBeenCalled();
    expect(toast).not.toHaveBeenCalled();
  });
});

describe("the delay a plugin sends a draft after", () => {
  it("is refused when it is not a number of seconds, before anything is read or sent", async () => {
    for (const delaySecs of [NaN, -1, Infinity]) {
      await expect(new ComposeManager(toasting()).sendDraft({ id: 5, message_id: "m5" }, { delaySecs, by: "Claude" })).rejects.toThrow("delaySecs must be a finite number of seconds");
    }
    expect(api.open).not.toHaveBeenCalled();
    expect(api.send).not.toHaveBeenCalled();
    expect(toast).not.toHaveBeenCalled();
  });
});
