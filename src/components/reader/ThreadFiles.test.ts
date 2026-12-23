// @vitest-environment jsdom
// «Файлы цепочки» beside the subject (0.9.7, 2А): the files of every letter of the conversation,
// read on the first press, one of them shown in the pane's viewer.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));

// jsdom has no layout: the attachment strip listens for its own width through a ResizeObserver.
vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
/** resetFakes replaces `window` with a deaf one; the viewer's keys need the real one. */
const realWindow = window;

import { flushSync, mount, unmount } from "svelte";
import Reader from "../Reader.svelte";
import { app } from "../../lib/store.svelte";
import { layout } from "../../lib/layout.svelte";
import { bus } from "../../lib/bus";
import { coreCommands } from "../../lib/commands";
import { shortcuts } from "../../lib/shortcuts.svelte";
import { i18n, t } from "../../lib/i18n.svelte";
import { api, flush, resetFakes, settings } from "../../lib/testing";
import type { MessageRow, OpenedMessage } from "../../lib/types";

const row = (id: number, files = true) =>
  ({ id, account_id: "a", folder: "INBOX", from: { name: `Автор ${id}`, email: `u${id}@x.example` }, flags: { seen: false }, date: 1000 + id, has_attachments: files }) as unknown as MessageRow;
const file = (index: number, name: string, inline = false) => ({ index, name, size: 10, inline, content_id: inline ? "c@x" : null, mime: "text/plain" });
const NAMES: Record<number, ReturnType<typeof file>[]> = {
  1: [file(0, "договор.txt"), file(1, "logo.png", true), file(2, "смета.txt")],
  2: [file(0, "правки.txt")],
  3: [],
  4: [file(0, "новое.txt")],
};
const opened = (id: number): OpenedMessage =>
  ({
    row: row(id, NAMES[id].length > 0),
    view: { summary: { message_id: null, subject: `Тема ${id}`, from: { name: `Автор ${id}`, email: `u${id}@x.example` }, to: [], cc: [], reply_to: [], date: 1000 }, attachments: NAMES[id], text: "text", views: ["text"], calendar: null },
  }) as unknown as OpenedMessage;

let view: ReturnType<typeof mount> | null = null;

const button = () => document.querySelector<HTMLButtonElement>("[data-thread-files]");
const names = () => [...document.querySelectorAll("[data-att] .fname")].map((e) => e.textContent);
const hints = () => [...document.querySelectorAll("[data-att] .hint")].map((e) => e.textContent);
const menu = () => button()?.parentElement?.querySelector(".pop") ?? null;
const viewerName = () => document.querySelector(".viewer .name")?.textContent;
const frames = () => new Promise((r) => setTimeout(r, 40));
const asked = () => api.open.mock.calls.map((c) => c[0]).sort();

async function press() {
  button()!.click();
  await flush();
  flushSync();
}

async function start(chain: number[], open: number) {
  app.reader.opened = opened(open);
  app.reader.conversation = chain.map((id) => row(id, NAMES[id].length > 0));
  view = mount(Reader, { target: document.body, props: { onReply: vi.fn(), onForward: vi.fn() } });
  flushSync();
}

beforeEach(async () => {
  resetFakes();
  vi.stubGlobal("window", realWindow);
  i18n.lang = "ru";
  app.settingsCtl.settings = settings();
  api.people.mockResolvedValue([]);
  api.hints.mockResolvedValue([]);
  api.open.mockImplementation(async (id: number) => opened(id));
});
afterEach(async () => {
  // jsdom cannot take a listener off the window of an open list: the page goes with the document anyway.
  if (view) await Promise.resolve(unmount(view)).catch(() => {});
  view = null;
  app.reader.opened = null;
  app.reader.conversation = [];
  document.body.innerHTML = "";
});

describe("the button of the conversation's files (0.9.7, 2А)", () => {
  it("stands by the subject when another letter has files", async () => {
    await start([1, 3], 3);
    expect(button()!.textContent!.trim()).toBe(t("conv.files"));
    expect(button()!.getAttribute("aria-haspopup")).toBe("menu");
    expect(button()!.getAttribute("aria-expanded")).toBe("false");
  });

  it("is absent for a lone letter and when only the open letter has files", async () => {
    await start([2], 2);
    expect(button()).toBeNull();
    app.reader.conversation = [row(3, false), row(2)];
    flushSync();
    expect(button()).toBeNull();
    expect(coreCommands().some((c) => c.id === "core.thread-files")).toBe(false);
  });
});

describe("loading the conversation's files (0.9.7, 2А)", () => {
  it("asks nothing before the press, then every other letter once, and marks nothing read", async () => {
    await start([1, 2, 3, 4], 4);
    expect(api.open).not.toHaveBeenCalled();
    const saw = vi.spyOn(app.reader, "saw");
    await press();
    expect(asked()).toEqual([1, 2]);
    // No `seq`: the open letter stays. `peek`: nobody has read these.
    expect(api.open).toHaveBeenCalledWith(1, false, undefined, true);
    expect(saw).not.toHaveBeenCalled();
    expect(api.setFlag).not.toHaveBeenCalled();
    expect(button()!.textContent!.trim()).toBe(t("conv.filesCount", { n: 4 }));
    await press();
    await press();
    expect(asked()).toEqual([1, 2]);
    saw.mockRestore();
  });

  it("asks at most four at a time", async () => {
    const waiting: (() => void)[] = [];
    api.open.mockImplementation((id: number) => new Promise((done) => waiting.push(() => done(opened(1 + (id % 2))))));
    app.reader.opened = opened(4);
    app.reader.conversation = [11, 12, 13, 14, 15, 16].map((id) => row(id)).concat(row(4));
    view = mount(Reader, { target: document.body, props: { onReply: vi.fn(), onForward: vi.fn() } });
    flushSync();
    await press();
    expect(api.open).toHaveBeenCalledTimes(4);
    waiting[0]();
    await flush();
    expect(api.open).toHaveBeenCalledTimes(5);
  });

  it("asks only for a letter the conversation gained", async () => {
    await start([1, 3], 3);
    await press();
    await press();
    app.reader.conversation = [row(1), row(2), row(3, false)];
    flushSync();
    await press();
    expect(asked()).toEqual([1, 2]);
  });

  it("drops an answer that came after another letter was opened", async () => {
    let answer!: (o: OpenedMessage) => void;
    api.open.mockImplementation(() => new Promise((done) => (answer = done)));
    await start([1, 3], 3);
    await press();
    app.reader.opened = opened(4);
    app.reader.conversation = [row(2), row(4)];
    flushSync();
    answer(opened(1));
    await flush();
    flushSync();
    expect(menu()).toBeNull();
    expect(button()!.textContent!.trim()).toBe(t("conv.files"));
  });
});

describe("the list of the conversation's files (0.9.7, 2А)", () => {
  it("is newest first, without drawn pictures, with the sender and the date", async () => {
    app.mailboxes.accounts = [{ id: "a", email: "u2@x.example" }] as never;
    await start([1, 2, 3], 3);
    await press();
    expect(names()).toEqual(["правки.txt", "договор.txt", "смета.txt"]);
    expect(hints()[0]).toContain(`${t("list.me")} · `);
    expect(hints()[1]).toContain("Автор 1 · ");
    await frames();
    expect(document.activeElement).toBe(document.querySelector('[data-att="0"]'));
    app.mailboxes.accounts = [];
  });

  it("says loading while the letters come", async () => {
    api.open.mockImplementation(() => new Promise(() => {}));
    await start([1, 4], 4);
    await press();
    expect(names()).toEqual(["новое.txt"]);
    expect(menu()!.textContent).toContain(t("loading"));
  });

  it("says there is no file when the letters hold only drawn pictures", async () => {
    api.open.mockImplementation(async () => ({ ...opened(3), row: row(1) }));
    await start([1, 3], 3);
    await press();
    expect(names()).toEqual([]);
    expect(menu()!.textContent).toContain(t("conv.filesNone"));
  });

  it("names the letters that did not read and asks only for them again", async () => {
    api.open.mockImplementation(async (id: number) => {
      if (id === 2) throw new Error("нет связи");
      return opened(id);
    });
    await start([1, 2, 3], 3);
    await press();
    expect(names()).toEqual(["договор.txt", "смета.txt"]);
    expect(menu()!.textContent).toContain("Не удалось прочитать писем: 1");
    api.open.mockClear();
    api.open.mockImplementation(async (id: number) => opened(id));
    [...menu()!.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent!.trim() === t("retry"))!.click();
    await flush();
    flushSync();
    expect(asked()).toEqual([2]);
    expect(names()).toEqual(["правки.txt", "договор.txt", "смета.txt"]);
  });
});

describe("picking a file of the conversation (0.9.7, 2А)", () => {
  async function pick(i: number) {
    document.querySelector<HTMLButtonElement>(`[data-att="${i}"]`)!.click();
    await flush();
    flushSync();
  }

  it("shows it in the viewer under that letter's header, and Esc comes back to the button", async () => {
    await start([1, 2, 3], 3);
    await press();
    await pick(2);
    expect(menu()).toBeNull();
    expect(viewerName()).toBe("смета.txt");
    expect(document.querySelector(".reader > .scroll > .head")!.textContent).toContain("u1@x.example");
    expect(document.activeElement).toBe(document.querySelector(".viewer"));
    // The shown file again keeps it, and the list starts on it.
    await press();
    await frames();
    expect(document.activeElement).toBe(document.querySelector('[data-att="2"]'));
    await pick(2);
    expect(viewerName()).toBe("смета.txt");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await flush();
    flushSync();
    expect(document.querySelector(".viewer")).toBeNull();
    expect(document.activeElement).toBe(button());
  });

  it("row buttons act on the letter of the file", async () => {
    const forward = vi.spyOn(app.compose, "forwardAttachmentsOpened").mockImplementation(() => {});
    app.settingsCtl.settings = { ...settings(), attachments_dir: "/tmp/att" };
    api.attachmentSaveIn.mockResolvedValue("/tmp/att/правки.txt");
    await start([1, 2, 3], 3);
    await press();
    menu()!.querySelector<HTMLButtonElement>(`[aria-label="${t("file.save")}: правки.txt"]`)!.click();
    await flush();
    expect(api.attachmentSaveIn).toHaveBeenCalledWith(2, 0);
    expect(menu()!.querySelector(`[aria-label="${t("file.saveAs")}: правки.txt"]`)).not.toBeNull();
    menu()!.querySelector<HTMLButtonElement>(`[aria-label="${t("file.forward")}: смета.txt"]`)!.click();
    expect(forward).toHaveBeenCalledWith(expect.objectContaining({ index: 2 }), expect.objectContaining({ row: expect.objectContaining({ id: 1 }) }));
    forward.mockRestore();
  });
});

describe("the key of the conversation's files (0.9.7, 2А)", () => {
  it("«o» opens the list with the focus in it, and is in the palette while the button shows", async () => {
    await start([1, 3], 3);
    expect(shortcuts.find(new KeyboardEvent("keydown", { key: "o" }), "main")).toBe("core.thread-files");
    expect(coreCommands().some((c) => c.id === "core.thread-files")).toBe(true);
    coreCommands().find((c) => c.id === "core.thread-files")!.run();
    await frames();
    flushSync();
    expect(button()!.getAttribute("aria-expanded")).toBe("true");
    await frames();
    expect(document.activeElement).toBe(document.querySelector('[data-att="0"]'));
  });

  it("does nothing while the pane is away", async () => {
    await start([1, 3], 3);
    document.body.classList.add("away");
    bus.emit("reader.thread-files");
    await frames();
    flushSync();
    expect(menu()).toBeNull();
    expect(api.open).not.toHaveBeenCalled();
    document.body.classList.remove("away");
  });
});

describe("the reading place around the list of files (0.9.7, 2А)", () => {
  const pane = () => document.querySelector<HTMLElement>(".reader > .scroll")!;
  const esc = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));

  /** Scrolled to 300, so the key has to bring the button back to the top. */
  async function openedByKeyFromBelow() {
    await start([1, 3], 3);
    Object.defineProperty(pane(), "scrollTop", { value: 300, writable: true, configurable: true });
    button()!.scrollIntoView = () => void (pane().scrollTop = 0);
    bus.emit("reader.thread-files");
    await frames();
    flushSync();
    await frames();
    expect(pane().scrollTop).toBe(0);
  }

  it("comes back when the list is closed without a pick", async () => {
    await openedByKeyFromBelow();
    esc();
    flushSync();
    expect(menu()).toBeNull();
    expect(pane().scrollTop).toBe(300);
  });

  it("comes back after Esc in the viewer of a picked file", async () => {
    await openedByKeyFromBelow();
    document.querySelector<HTMLButtonElement>('[data-att="0"]')!.click();
    await flush();
    flushSync();
    expect(pane().scrollTop).toBe(0);
    esc();
    await flush();
    expect(document.querySelector(".viewer")).toBeNull();
    expect(pane().scrollTop).toBe(300);
  });

  it("is left alone once the user scrolled", async () => {
    await openedByKeyFromBelow();
    pane().scrollTop = 40;
    button()!.click();
    flushSync();
    expect(menu()).toBeNull();
    expect(pane().scrollTop).toBe(40);
  });
});

describe("the cursor and the count while letters come (0.9.7, 2А)", () => {
  it("stays on its file when a newer one arrives above", async () => {
    let answer!: () => void;
    api.open.mockImplementation((id: number) => new Promise((done) => (answer = () => done(opened(id)))));
    await start([2, 4], 2);
    await press();
    await frames();
    const own = document.activeElement!;
    expect(own.textContent).toContain("правки.txt");
    answer();
    await flush();
    flushSync();
    await frames();
    expect(names()).toEqual(["новое.txt", "правки.txt"]);
    expect(document.activeElement).toBe(own);
  });

  it("shows no count while a letter did not read or is not read yet", async () => {
    api.open.mockImplementation(async (id: number) => {
      if (id === 2) throw new Error("нет связи");
      return opened(id);
    });
    await start([1, 2, 3], 3);
    await press();
    expect(button()!.textContent!.trim()).toBe(t("conv.files"));
    api.open.mockImplementation(async (id: number) => opened(id));
    await press();
    await press();
    expect(button()!.textContent!.trim()).toBe(t("conv.filesCount", { n: 3 }));
    app.reader.conversation = [row(1), row(2), row(3, false), row(4)];
    flushSync();
    expect(button()!.textContent!.trim()).toBe(t("conv.files"));
  });
});

describe("the palette command of the conversation's files (0.9.7, 2А)", () => {
  const offered = () => coreCommands().some((c) => c.id === "core.thread-files");
  afterEach(() => {
    layout.width = 1280;
    layout.showList();
    app.windowOf = null;
  });

  it("is absent while a narrow window shows the list", async () => {
    await start([1, 3], 3);
    layout.width = 500;
    layout.showList();
    expect(offered()).toBe(false);
    layout.showLetter();
    expect(offered()).toBe(true);
    layout.showList();
    app.windowOf = 3;
    expect(offered()).toBe(true);
  });
});
