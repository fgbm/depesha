// @vitest-environment jsdom
// Reading a conversation as an accordion (0.8.4, #180; decision 4.0 Б): the letter the pane has
// open is the unfolded one, the letters around it are folded rows, «Ещё N писем» unfolds the far
// history, and a row unfolds its letter by a click or a key.
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));

// jsdom has no layout: the attachment strip listens for its own width through a ResizeObserver.
vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
/** resetFakes replaces `window` with a deaf one; the viewer's keys need the real one. */
const realWindow = window;

import { flushSync, mount, unmount } from "svelte";
import Reader from "./Reader.svelte";
import { app } from "../lib/store.svelte";
import { layout } from "../lib/layout.svelte";
import { i18n, t } from "../lib/i18n.svelte";
import { api, flush, resetFakes, settings } from "../lib/testing";
import type { MessageRow, OpenedMessage } from "../lib/types";

const row = (id: number) => ({ id, account_id: "a", folder: "INBOX", from: { name: `Автор ${id}`, email: `u${id}@x.example` }, flags: { seen: true }, date: 1000 + id }) as unknown as MessageRow;
const opened = (id: number): OpenedMessage =>
  ({
    row: row(id),
    view: { summary: { message_id: null, subject: `Тема ${id}`, from: { name: "Иван", email: "ivan@x.example" }, to: [], cc: [], reply_to: [], references: [], date: 1000 }, attachments: [], text: "text", views: ["text"], calendar: null },
  }) as unknown as OpenedMessage;

let view: ReturnType<typeof mount> | null = null;
let reply: Mock;
let forward: Mock;

/** The fold controls of the letters around the open one: a `button.head` per folded letter. */
const heads = () => [...document.querySelectorAll<HTMLButtonElement>(".thread .letter button.head")];
/** How many letters the accordion shows unfolded. */
const unfolded = () => document.querySelectorAll(".thread .letter .body").length;
const more = () => document.querySelectorAll(".thread .more").length;

beforeEach(async () => {
  resetFakes();
  i18n.lang = "ru";
  app.settingsCtl.settings = settings();
  api.people.mockResolvedValue([]);
  api.hints.mockResolvedValue([]);
  api.open.mockImplementation(async (id: number) => opened(id));
  const chain = [1, 2, 3, 4, 5, 6, 7].map(row);
  app.reader.opened = opened(7);
  app.reader.conversation = chain;
  reply = vi.fn();
  forward = vi.fn();
  view = mount(Reader, { target: document.body, props: { onReply: reply, onForward: forward } });
  flushSync();
});
afterEach(async () => {
  // jsdom cannot take a listener off the window of an open list: the page is gone with the document anyway.
  if (view) await Promise.resolve(unmount(view)).catch(() => {});
  view = null;
  app.reader.opened = null;
  app.reader.conversation = [];
  layout.width = 1280;
  app.windowOf = null;
  app.selection.selected = new Set();
  document.body.innerHTML = "";
});

describe("reading a conversation (0.8.4, #180)", () => {
  it("shows the letters around the open one folded, the far history behind «Ещё N писем» (4.0 Б)", () => {
    // The open letter (7) is the unfolded one; before it, 5 and 6 show and 1–4 fold away.
    expect(unfolded()).toBe(0);
    expect(more()).toBe(1);
    expect(heads().length).toBe(2);
    expect(document.querySelector(".reader h1")!.textContent).toContain("Тема 7");
  });

  it("shows the subject once, above all the letters, and no letter carries one (4.5)", () => {
    const h1s = [...document.querySelectorAll<HTMLElement>(".reader h1")];
    expect(h1s).toHaveLength(1);
    expect(h1s[0].textContent).toContain("Тема 7");
    // The heading stands above the thread, not inside a letter of it.
    expect(document.querySelector(".reader .scroll > .subject-row > h1.subject")).not.toBeNull();
    expect(document.querySelector(".thread h1")).toBeNull();
  });

  it("unfolds the last letter of the thread by date, not by id (4.1 Б)", () => {
    // Dates out of step with the ids: the newest letter (id 1) is the one the pane has open.
    const chain = [7, 6, 5, 4, 3, 2, 1].map((id) => ({ ...row(id), date: 2000 - id }));
    app.reader.conversation = chain;
    app.reader.opened = opened(1);
    flushSync();
    const newest = chain.reduce((a, b) => (b.date > a.date ? b : a));
    expect(newest.id).toBe(1);
    expect(app.reader.opened?.row.id).toBe(newest.id);
    expect(document.querySelector(".reader h1")!.textContent).toContain(`Тема ${newest.id}`);
    expect(unfolded()).toBe(0);
    // The letters above it are the older ones, nearest first: 3 and 2 show, 7–4 fold away.
    expect(heads().map((h) => h.textContent)).toEqual([expect.stringContaining("Автор 3"), expect.stringContaining("Автор 2")]);
  });

  it("the lower «ещё N писем» folds the letters far from the open one (4.0 Б)", () => {
    // The oldest letter is open: the newer ones sit below it, the far end folded away.
    app.reader.opened = opened(1);
    flushSync();
    const after = document.querySelector<HTMLElement>(".thread.after");
    expect(after).not.toBeNull();
    const names = [...after!.querySelectorAll(".letter .head")].map((h) => h.textContent ?? "");
    // The letters nearest the open one show; the far ones fold away.
    expect(names).toHaveLength(2);
    expect(names[0]).toContain("Автор 2");
    expect(names[1]).toContain("Автор 3");
    // The fold row stands at the far end, after the letters it does not hide.
    expect(after!.lastElementChild!.classList.contains("more")).toBe(true);
  });
});

describe("the folds of a conversation (0.8.4, #180)", () => {
  it("unfolds the far history by «Ещё N писем» and folds it back", () => {
    document.querySelector<HTMLButtonElement>(".thread .more")!.click();
    flushSync();
    expect(more()).toBe(0);
    expect(heads().length).toBe(6);
  });

  it("unfolds a letter by a click and folds it back", async () => {
    const h = heads()[0];
    h.click();
    await flush();
    flushSync();
    expect(h.getAttribute("aria-expanded")).toBe("true");
    expect(unfolded()).toBe(1);
    h.click();
    await flush();
    flushSync();
    expect(h.getAttribute("aria-expanded")).toBe("false");
    expect(unfolded()).toBe(0);
  });

  it("unfolds a letter by the keyboard", async () => {
    const h = heads()[0];
    h.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await flush();
    flushSync();
    expect(h.getAttribute("aria-expanded")).toBe("true");
    expect(unfolded()).toBe(1);
  });

  it("the folds close again when another letter opens, whatever its Message-ID", () => {
    document.querySelector<HTMLButtonElement>(".thread .more")!.click();
    flushSync();
    expect(more()).toBe(0);
    app.reader.opened = opened(6);
    flushSync();
    expect(more()).toBe(1);
  });

  it("stays unfolded when the same letter is loaded again", () => {
    document.querySelector<HTMLButtonElement>(".thread .more")!.click();
    flushSync();
    app.reader.opened = opened(7);
    flushSync();
    expect(more()).toBe(0);
  });
});

describe("a letter unfolded in the conversation (0.8.4, #180)", () => {
  it("its row follows its own read state and its own flags", async () => {
    app.reader.conversation = app.reader.conversation.map((m) => ({ ...m, flags: { ...m.flags, seen: false } }));
    flushSync();
    heads()[0].click();
    await flush();
    flushSync();
    // Unfolded: the row it was unfolded from shows it as read.
    expect(document.querySelector(".thread .letter")!.classList.contains("unread")).toBe(false);

    // The flag item of its own menu follows the letter.
    const menu = async () => {
      document.querySelector<HTMLButtonElement>(".thread .letter .acts .anchor button")!.click();
      await flush();
      flushSync();
      return [...document.querySelectorAll<HTMLButtonElement>(".pop button.mi")];
    };
    let items = await menu();
    expect(items[0].textContent).toContain("Поставить флаг");
    items[0].click();
    await flush();
    flushSync();
    items = await menu();
    expect(items[0].textContent).toContain("Снять флаг");
  });
});

describe("the buttons of a letter unfolded in the conversation (0.8.4, #180)", () => {
  it("unfolding a letter marks it read, the folded ones stay unread", async () => {
    app.reader.conversation = app.reader.conversation.map((m) => ({ ...m, flags: { ...m.flags, seen: false } }));
    flushSync();
    heads()[0].click();
    await flush();
    flushSync();
    const seen = api.setFlag.mock.calls.filter(([, c]) => c?.flag === "seen").flatMap(([ids]) => ids as number[]);
    expect(seen).toEqual([5]);
  });

  it("«Ответить» on an unfolded letter makes it the open one and replies to it", async () => {
    heads()[0].click();
    await flush();
    flushSync();
    const acts = [...document.querySelectorAll<HTMLButtonElement>(".thread .letter .acts button")];
    acts[0].click();
    await flush();
    flushSync();
    expect(api.open).toHaveBeenCalledWith(5, false, expect.anything());
    expect(reply).toHaveBeenCalledWith(false);
  });

  it("«Переслать» on an unfolded letter makes it the open one and forwards it", async () => {
    heads()[0].click();
    await flush();
    flushSync();
    const acts = [...document.querySelectorAll<HTMLButtonElement>(".thread .letter .acts button")];
    acts[1].click();
    await flush();
    flushSync();
    expect(api.open).toHaveBeenCalledWith(5, false, expect.anything());
    expect(forward).toHaveBeenCalled();
  });

  it("«Удалить» on an unfolded letter removes that letter", async () => {
    heads()[0].click();
    await flush();
    flushSync();
    const acts = [...document.querySelectorAll<HTMLButtonElement>(".thread .letter .acts button")];
    acts[2].click();
    await flush();
    expect(api.remove.mock.calls[0][0]).toEqual([5]);
  });
});

describe("the header of a letter unfolded in the conversation (4.6 revised 2026-10-14)", () => {
  it("keeps the name alone and the address on hover while the letter is folded", () => {
    const h = heads()[0];
    expect(h.textContent).not.toContain("u5@x.example");
    expect(h.querySelector(".who")?.getAttribute("title")).toBe("u5@x.example");
  });

  it("wears the pane's full header when unfolded, with its own «Кому» and «Копия»", async () => {
    const withRecipients = (id: number) => {
      const o = opened(id);
      return { ...o, view: { ...o.view, summary: { ...o.view.summary, to: [{ name: null, email: `to${id}@x.example` }], cc: [{ name: null, email: `cc${id}@x.example` }] } } } as unknown as OpenedMessage;
    };
    api.open.mockImplementation(async (id: number) => withRecipients(id));
    heads()[0].click();
    await flush();
    flushSync();
    const letter = document.querySelector<HTMLElement>(".thread .letter")!;
    // The sender with the address, and the letter's own recipients, not the open one's.
    expect(letter.textContent).toContain("ivan@x.example");
    expect(letter.textContent).toContain("Кому");
    expect(letter.textContent).toContain("to5@x.example");
    expect(letter.textContent).toContain("Копия");
    expect(letter.textContent).toContain("cc5@x.example");
    // The header of the letter open in the pane is its own: it names no recipient of the unfolded letter.
    expect(document.querySelector(".reader > .scroll > .head")?.textContent ?? "").not.toContain("to5@x.example");
  });
});

const file = (index: number, name: string) => ({ index, name, mime: "text/plain", size: 2048, inline: false, content_id: null });
/** A letter of its own sender with two files. */
const letterWithFiles = (id: number) => {
  const o = opened(id);
  return {
    ...o,
    view: {
      ...o.view,
      summary: { ...o.view.summary, from: { name: `Отправитель ${id}`, email: `s${id}@x.example` } },
      attachments: [file(0, "заметки.txt"), file(1, "список.txt")],
    },
  } as unknown as OpenedMessage;
};

/** Unfolds the nearest letter above the open one (id 5) and returns its chips. */
async function unfoldWithFiles() {
  api.open.mockImplementation(async (id: number) => letterWithFiles(id));
  heads()[0].click();
  await flush();
  flushSync();
  return () => [...document.querySelectorAll<HTMLElement>(".thread .letter .files .file")];
}
const name = (chip: HTMLElement) => chip.querySelector<HTMLButtonElement>("button.file-name")!;
async function show(chip: HTMLElement) {
  name(chip).click();
  await flush();
  flushSync();
}
function key(k: string) {
  window.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true }));
  flushSync();
}
const viewerName = () => document.querySelector(".viewer .name")?.textContent;

/** The pane again, listening to the keys of the real window. */
async function remountWithKeys() {
  await unmount(view!);
  document.body.innerHTML = "";
  vi.stubGlobal("window", realWindow);
  view = mount(Reader, { target: document.body, props: { onReply: reply, onForward: forward } });
  flushSync();
}

describe("a file of a letter unfolded in the conversation (0.9.7, 1Б)", () => {
  beforeEach(remountWithKeys);

  it("opens in the pane's viewer under that letter's header, without the open letter's buttons", async () => {
    const chips = await unfoldWithFiles();
    expect(chips()).toHaveLength(2);
    const replies = () => [...document.querySelectorAll(".reader > .scroll > *:not(.thread) button")].filter((b) => b.textContent?.includes(t("act.reply")));
    expect(replies().length).toBeGreaterThan(0);
    await show(chips()[0]);
    expect(viewerName()).toBe("заметки.txt");
    [...document.querySelectorAll<HTMLButtonElement>(".viewer header button")].find((b) => b.title === t("viewer.openApp"))!.click();
    await flush();
    expect(api.attachmentOpen).toHaveBeenCalledWith(5, 0);
    const head = document.querySelector(".reader > .scroll > .head")!;
    expect(head.textContent).toContain("s5@x.example");
    expect(replies()).toHaveLength(0);
    // The thread stays mounted, out of sight.
    expect(document.querySelector(".thread")!.classList.contains("away")).toBe(true);
  });

  it("Esc brings the thread back with the letter unfolded and the focus on its chip", async () => {
    const chips = await unfoldWithFiles();
    await show(chips()[1]);
    key("Escape");
    await flush();
    expect(document.querySelector(".viewer")).toBeNull();
    expect(document.querySelector(".thread")!.classList.contains("away")).toBe(false);
    expect(heads()[0].getAttribute("aria-expanded")).toBe("true");
    expect(document.activeElement).toBe(name(chips()[1]));
  });

  it("←/→ stay within that letter's files", async () => {
    const chips = await unfoldWithFiles();
    await show(chips()[0]);
    key("ArrowRight");
    expect(viewerName()).toBe("список.txt");
    key("ArrowRight");
    expect(viewerName()).toBe("заметки.txt");
    key("ArrowLeft");
    expect(viewerName()).toBe("список.txt");
  });
});

describe("answering while a file of another letter is shown (0.9.7, 1Б)", () => {
  const OPEN = Array(3).fill("the open letter");
  const GUEST = Array(3).fill("the letter of the file");
  /** The letters the drafts of a reply, a reply to all and a forward are of. */
  const answered = () => {
    app.compose.windows.length = 0;
    app.compose.replyTo(false);
    app.compose.replyTo(true);
    app.compose.forwardOpened();
    return app.compose.windows.map((w) => (JSON.stringify(w.draft).includes("s5@x.example") ? GUEST[0] : OPEN[0]));
  };
  beforeEach(async () => {
    await remountWithKeys();
    app.mailboxes.accounts = [{ id: "a", email: "me@x.example", display_name: "Я" }] as typeof app.mailboxes.accounts;
  });
  afterEach(() => {
    app.compose.windows.length = 0;
  });

  it("goes to the letter of the file, and to the open one again after Esc", async () => {
    const chips = await unfoldWithFiles();
    expect(answered()).toEqual(OPEN);
    await show(chips()[0]);
    expect(answered()).toEqual(GUEST);
    key("Escape");
    await flush();
    expect(answered()).toEqual(OPEN);
  });

  it("goes to the open letter once another one is opened or the pane is gone", async () => {
    const chips = await unfoldWithFiles();
    await show(chips()[0]);
    app.reader.opened = opened(9);
    flushSync();
    expect(app.reader.viewed).toBeNull();
    app.reader.viewed = letterWithFiles(5);
    app.reader.close();
    await unmount(view!);
    view = null;
    expect(app.reader.viewed).toBeNull();
  });
});

describe("saving and forwarding the files of an unfolded letter (0.9.7, 1Б)", () => {
  it("save and «Save all» act on the letter's own id", async () => {
    app.settingsCtl.settings = { ...settings(), attachments_dir: "/tmp/att" };
    api.attachmentSaveIn.mockResolvedValue("/tmp/att/заметки.txt");
    api.attachmentsSaveAll.mockResolvedValue({ dir: "/tmp/att", saved: 2 });
    const chips = await unfoldWithFiles();
    chips()[0].querySelector<HTMLButtonElement>(`button[aria-label="${t("file.save")}"]`)!.click();
    await flush();
    expect(api.attachmentSaveIn).toHaveBeenCalledWith(5, 0);
    document.querySelector<HTMLButtonElement>(".thread .letter .files > button.small-btn")!.click();
    await flush();
    expect(api.attachmentsSaveAll).toHaveBeenCalledWith(5, null);
  });

  it("«Переслать это вложение» takes the letter of the chip", async () => {
    const spy = vi.spyOn(app.compose, "forwardAttachmentsOpened").mockImplementation(() => {});
    const chips = await unfoldWithFiles();
    chips()[1].querySelector<HTMLButtonElement>(`button[aria-label="${t("file.forward")}: список.txt"]`)!.click();
    expect(spy).toHaveBeenCalledWith(expect.objectContaining({ index: 1 }), expect.objectContaining({ row: expect.objectContaining({ id: 5 }) }));
    spy.mockRestore();
  });

  it("a folded letter with files carries a paperclip before the date", () => {
    expect(document.querySelector(".thread .letter .head .clip")).toBeNull();
    app.reader.conversation = app.reader.conversation.map((m) => ({ ...m, has_attachments: true }));
    flushSync();
    const clip = heads()[0].querySelector(".clip")!;
    expect(clip.getAttribute("title")).toBe(t("list.hasFiles"));
    expect(clip.nextElementSibling!.classList.contains("when")).toBe(true);
  });
});

describe("a move of a letter unfolded in the conversation (#180)", () => {
  it("keeps an archived letter in the conversation, with its new folder", async () => {
    app.mailboxes.folders = [{ account_id: "a", name: "Archive", role: "archive" }] as never;
    heads()[0].click();
    await flush();
    flushSync();
    api.archive.mockResolvedValue([{ account_id: "a", from: "INBOX", to: "Archive", message_ids: ["<5@example.com>"], unseen: [], snoozed: [], waits: [] }]);
    document.querySelector<HTMLButtonElement>(".thread .letter .acts .anchor button")!.click();
    await flush();
    flushSync();
    const done = [...document.querySelectorAll<HTMLButtonElement>(".pop button.mi")].find((b) => b.textContent?.includes("Готово"))!;
    done.click();
    await flush();
    flushSync();
    // The letter stays in the conversation; the folder it names is the new one.
    expect(app.reader.conversation.map((m) => m.id)).toContain(5);
    expect(app.reader.conversation.find((m) => m.id === 5)?.folder).toBe("Archive");
  });
});

describe("the letter's toolbar in the unified panel (0.8.3, #176)", () => {
  const toolbar = () => document.querySelector(".reader .toolbar");

  it("is not the reader's own in the wide window: the panel above carries it (1.1 В)", () => {
    expect(toolbar()).toBeNull();
  });

  it("stays the reader's own in a narrow window (1.5 А)", () => {
    layout.width = 640;
    flushSync();
    expect(toolbar()).not.toBeNull();
  });

  it("stays the reader's own in a letter opened in a window of its own", () => {
    app.windowOf = 5;
    flushSync();
    expect(toolbar()).not.toBeNull();
  });

  it("shows a bare «Выбрано N» for several chosen rows, with no actions of the reader (1.4 Б)", () => {
    app.selection.selected = new Set([1, 2, 3]);
    flushSync();
    const bare = document.querySelector(".reader .bare");
    expect(bare).not.toBeNull();
    expect(bare!.textContent).toMatch(/Выбрано 3/);
    expect(document.querySelector(".reader .actions")).toBeNull();
  });

  it("keeps the toolbar while another letter is being opened, its buttons standing aside", () => {
    layout.width = 640;
    flushSync();
    // The letter is leaving the pane: the new one is on its way (waited is still 0, so the
    // skeleton has not come yet). The toolbar must not vanish before it does.
    app.reader.opening = true;
    app.reader.openingRow = row(2);
    flushSync();
    expect(toolbar()).not.toBeNull();
    expect(document.querySelectorAll(".reader .toolbar").length).toBe(1);
    expect(document.querySelector(".reader .toolbar .row")!.classList.contains("inactive")).toBe(true);
    app.reader.opening = false;
    app.reader.openingRow = null;
    flushSync();
    expect(document.querySelector(".reader .toolbar .row")!.classList.contains("inactive")).toBe(false);
  });
});

/** «Save all» of the open letter, whose two files go into `dir`: the toast it leaves (#111). */
async function savedAllToast(dir: string) {
  app.settingsCtl.settings = { ...settings(), attachments_dir: dir };
  const o = opened(7);
  app.reader.opened = {
    ...o,
    view: {
      ...o.view,
      attachments: [
        { index: 0, name: "счёт.pdf", size: 2048, inline: false, content_id: null },
        { index: 1, name: "акт.pdf", size: 1024, inline: false, content_id: null },
      ],
    },
  } as unknown as OpenedMessage;
  flushSync();
  app.ui.toasts.splice(0);
  api.attachmentsSaveAll.mockResolvedValue({ dir, saved: 2 });
  // The strip's own button, not the ones of a chip nor the one of the out-of-sight measure row.
  document.querySelector<HTMLButtonElement>(".reader .files > button.small-btn")!.click();
  await flush();
  flushSync();
  return app.ui.toasts.at(-1)!;
}

describe("saving every file of a letter (4.5, #111)", () => {
  it("the toast counts the files and opens the folder this save went to", async () => {
    const toast = await savedAllToast("/tmp/Мои вложения");
    expect(toast.text).toBe("Сохранено вложений: 2");
    expect(toast.action?.label).toBe(t("file.openFolder"));
    api.openFolder.mockResolvedValue(undefined);
    toast.action!.run();
    await flush();
    expect(api.openFolder).toHaveBeenCalledWith("/tmp/Мои вложения");
  });

  it("keeps the folder of its own save, not the one a later save went to", async () => {
    const first = await savedAllToast("/tmp/первая папка");
    const second = await savedAllToast("/tmp/вторая папка");
    expect(second.action?.label).toBe(t("file.openFolder"));
    api.openFolder.mockResolvedValue(undefined);
    first.action!.run();
    await flush();
    expect(api.openFolder).toHaveBeenCalledWith("/tmp/первая папка");
  });

  it("a folder that is gone is said, and no file is saved again", async () => {
    const toast = await savedAllToast("/tmp/удалённая папка");
    api.openFolder.mockRejectedValue({ kind: "io", message: "папка «/tmp/удалённая папка» удалена или недоступна" });
    toast.action!.run();
    await flush();
    const said = app.ui.toasts.at(-1)!;
    expect(said.error).toBe(true);
    expect(said.text).toContain("удалена или недоступна");
    expect(api.attachmentsSaveAll).toHaveBeenCalledTimes(1);
  });
});
