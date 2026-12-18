// @vitest-environment jsdom
// A composition window answers the quit's "keep every draft" through the channel (#71, #139).
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));

import { readFileSync } from "node:fs";
import { flushSync, mount, tick, unmount } from "svelte";
import Compose from "./Compose.svelte";
import { app } from "../lib/store.svelte";
import { bus } from "../lib/bus";
import { peopleBook } from "../lib/peopleBook.svelte";
import { emptyDraft } from "../lib/compose";
import { i18n } from "../lib/i18n.svelte";
import { api, settings } from "../lib/testing";
import { registry } from "../plugin-host/registry.svelte";
import type { Addr } from "../lib/types";
import { TABLE } from "../../plugins/typography/table";

(globalThis as { CSS?: unknown }).CSS ??= { escape: (s: string) => s };
// jsdom has no layout observers; the window watches its size and its editor.
(globalThis as { ResizeObserver?: unknown }).ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

let view: ReturnType<typeof mount> | null = null;

beforeEach(() => {
  i18n.lang = "ru";
  Object.defineProperty(document, "queryCommandEnabled", { configurable: true, value: () => false });
  for (const m of Object.values(api)) m.mockReset();
  api.draftSave.mockResolvedValue({ id: 7, message_id: "<m@x>" });
  app.settingsCtl.settings = settings();
});

afterEach(() => {
  if (view) unmount(view);
  view = null;
  registry.removeOwner("typography");
  Reflect.deleteProperty(document, "queryCommandEnabled");
  Reflect.deleteProperty(document, "execCommand");
  document.body.innerHTML = "";
});

describe("the composition window on the channel", () => {
  it("keeps its draft when the quit asks every window, and answers no more once closed", async () => {
    const draft = emptyDraft({ name: "Me", email: "me@example.com" });
    draft.subject = "Не потерять";
    const id = app.compose.open({ account_id: "a", draft, draft_id: null, unsaved: true });
    const win = app.compose.windows.find((w) => w.id === id)!;
    const target = document.createElement("div");
    document.body.append(target);
    view = mount(Compose, { target, props: { c: win } });
    flushSync();
    await tick();
    expect(bus.count("compose.save-all")).toBe(1);

    await app.compose.saveAll(1000);
    expect(api.draftSave).toHaveBeenCalledTimes(1);
    expect(api.draftSave.mock.calls[0][1]).toMatchObject({ subject: "Не потерять" });

    unmount(view);
    view = null;
    expect(bus.count("compose.save-all")).toBe(0);
  });
});

const QUOTE = "Иван писал(а):\n> Пришлите акт сверки.";

beforeEach(() => {
  api.people.mockResolvedValue([]);
  api.hints.mockResolvedValue([]);
  peopleBook.list = [];
});

const SIGNED = "\n\n-- \nКэрол, отдел ИТ";

function open(reply: boolean, signed = false, bcc: Addr[] = []) {
  const draft = emptyDraft({ name: "Me", email: "me@example.com" });
  draft.bcc = bcc;
  draft.to = [{ name: "Иван", email: "ivan@example.com" }];
  draft.subject = "Re: Акт";
  draft.text = `${signed ? SIGNED : ""}${reply ? `\n\n${QUOTE}` : ""}`;
  const id = app.compose.open({ account_id: "a", draft, draft_id: null, unsaved: true });
  const win = app.compose.windows.find((w) => w.id === id)!;
  const target = document.createElement("div");
  document.body.append(target);
  view = mount(Compose, { target, props: { c: win } });
  flushSync();
  return { win, target };
}

const dots = (t: HTMLElement) => t.querySelector<HTMLButtonElement>("button.dots");
const sig = (t: HTMLElement) => t.querySelector<HTMLElement>(".sig-plain");
const quote = (t: HTMLElement) => t.querySelector<HTMLTextAreaElement>("textarea.quote-text");
const labels = (t: HTMLElement) => [...t.querySelectorAll(".fields .label")].map((l) => l.textContent);
const links = (t: HTMLElement) => [...t.querySelectorAll<HTMLButtonElement>(".fields .lnk")];
const focused = () => document.activeElement?.closest(".row")?.querySelector(".label")?.textContent;
const altKey = (t: HTMLElement, k: string) => {
  t.querySelector(".compose")!.dispatchEvent(new KeyboardEvent("keydown", { key: k, code: `Key${k.toUpperCase()}`, altKey: true, bubbles: true, cancelable: true }));
  flushSync();
};


describe("the quote of a reply", () => {
  it("folds the quote of a reply behind the dots, which open it by click, Alt+Q and as a button", async () => {
    const { target } = open(true);
    expect(dots(target)).not.toBeNull();
    expect(dots(target)!.textContent?.trim()).toBe("•••");
    expect(dots(target)!.getAttribute("aria-expanded")).toBe("false");
    expect(quote(target)).toBeNull();
    dots(target)!.click();
    flushSync();
    expect(quote(target)?.value).toContain("> Пришлите акт сверки.");
    expect(dots(target)!.getAttribute("aria-expanded")).toBe("true");
    dots(target)!.click();
    flushSync();
    expect(quote(target)).toBeNull();
    altKey(target, "q");
    expect(quote(target)).not.toBeNull();
    altKey(target, "q");
    expect(quote(target)).toBeNull();
    expect(dots(target)!.tagName).toBe("BUTTON");
  });

  it("draws no dots in a new letter", () => {
    const { target } = open(false);
    expect(dots(target)).toBeNull();
    expect(target.querySelector(".quote-chip")).toBeNull();
  });

});

describe("the fields of the letter", () => {
  it("opens Cc and Bcc by the words and by the keys, and the caret goes into the new field", async () => {
    const { target } = open(false);
    expect(links(target).map((b) => b.textContent?.trim())).toEqual(["Копия", "Скрытая копия"]);
    links(target)[0].click();
    await tick();
    expect(labels(target)).toEqual(["Кому:", "Копия:", "Тема:"]);
    await vi.waitFor(() => expect(focused()).toBe("Копия:"));
    altKey(target, "b");
    await tick();
    expect(labels(target)).toEqual(["Кому:", "Копия:", "Скрытая копия:", "Тема:"]);
    await vi.waitFor(() => expect(focused()).toBe("Скрытая копия:"));
    expect(links(target)).toHaveLength(0);
  });

  it("shows the hidden recipients of a draft at once", () => {
    const { target } = open(false, false, [{ name: "Анна", email: "anna@example.com" }]);
    expect(labels(target)).toEqual(["Кому:", "Скрытая копия:", "Тема:"]);
    expect(target.querySelector(".fields")!.textContent).toContain("Анна");
  });

  it("names the fields in full", () => {
    const { target } = open(false);
    expect(labels(target)).toEqual(["Кому:", "Тема:"]);
  });

  it("puts every label in one column and every value in the next, so the values start on one vertical", async () => {
    const { target } = open(false);
    links(target)[0].click();
    await tick();
    links(target)[0].click();
    await tick();
    const rows = [...target.querySelectorAll<HTMLElement>(".fields > .field-row")];
    expect(rows).toHaveLength(4);
    for (const row of rows) {
      expect(row.firstElementChild?.classList.contains("field-label")).toBe(true);
      expect(row.children[1].classList.contains("field-value")).toBe(true);
    }
    expect(target.querySelectorAll(".fields .field-label")).toHaveLength(4);
    expect(target.querySelector(".fields")!.classList.contains("field-grid")).toBe(true);
  });

  it("keeps Cc and Bcc on the line of the first row of the To field", () => {
    const { target } = open(false);
    const first = links(target)[0];
    expect(first.closest(".field-row")).toBe(target.querySelector(".fields > .field-row"));
    expect(first.parentElement!.classList.contains("field-trailing")).toBe(true);
  });

});

describe("the focus as the window opens", () => {
  const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));

  /** A list row holds the focus, as a menu gives it back there before the window it opened shows. */
  function openFromRow(to: Addr[]) {
    const row = document.createElement("button");
    document.body.append(row);
    row.focus();
    const draft = emptyDraft({ name: "Me", email: "me@example.com" });
    draft.to = to;
    const id = app.compose.open({ account_id: "a", draft, draft_id: null });
    const target = document.createElement("div");
    document.body.append(target);
    view = mount(Compose, { target, props: { c: app.compose.windows.find((w) => w.id === id)! } });
    flushSync();
    return row;
  }

  it("puts it into an empty «To» a frame after the window shows, wherever it is", async () => {
    openFromRow([]);
    await tick();
    await frame();
    expect(focused()).toBe("Кому:");
  });

  it("leaves «To» alone when it is filled", async () => {
    openFromRow([{ name: "Иван", email: "ivan@example.com" }]);
    await tick();
    await frame();
    expect(focused()).not.toBe("Кому:");
  });
});

describe("the text area of a letter with dots", () => {
  it("is as tall as its text: the dots follow it at once, and it has no least height of its own", () => {
    const { target } = open(false, true);
    const area = target.querySelector<HTMLElement>(".body-area")!;
    const field = area.querySelector<HTMLTextAreaElement>("textarea")!;
    expect(field.rows).toBe(1);
    expect(field.style.minHeight).toBe("");
    // jsdom draws no layout, so the rules of the area are read as written: no least height of the field or the editor under the dots.
    const css = readFileSync("src/components/Compose.svelte", "utf8");
    for (const rule of css.matchAll(/(\.body-area\.signed[^{,]*(?:textarea|md-editor)[^{,]*)\{([^}]*)\}/g)) expect(rule[2], rule[1]).not.toContain("min-height");
    expect(field.nextElementSibling).toBe(dots(target)!.parentElement);
    expect(field.nextElementSibling!.classList.contains("dots-line")).toBe(true);
  });

  it("puts the caret at the end of the text by a click on the empty place below it", () => {
    const { win, target } = open(false, true);
    win.draft.text = `Первая строка.${SIGNED}`;
    flushSync();
    const field = target.querySelector<HTMLTextAreaElement>(".body-area textarea")!;
    expect(field.value).toBe("Первая строка.");
    field.blur();
    field.setSelectionRange(0, 0);
    target.querySelector<HTMLElement>(".body-area")!.click();
    expect(document.activeElement).toBe(field);
    expect(field.selectionStart).toBe(field.value.length);
    expect(field.selectionEnd).toBe(field.value.length);
  });

  it("does not take the click on the dots for the empty place", () => {
    const { target } = open(false, true);
    (document.activeElement as HTMLElement | null)?.blur();
    dots(target)!.click();
    flushSync();
    expect(document.activeElement).not.toBe(target.querySelector(".body-area textarea"));
  });
});

describe("the letter with a folded quote", () => {
  it("sends the quote with the letter when it is folded", async () => {
    const send = vi.spyOn(app.compose, "send").mockResolvedValue(undefined as never);
    const { win, target } = open(true);
    expect(quote(target)).toBeNull();
    win.draft.text = `Ответ.\n\n${QUOTE}`;
    target.querySelector<HTMLButtonElement>("footer .btn.primary")!.click();
    await vi.waitFor(() => expect(send).toHaveBeenCalled());
    expect(send.mock.calls[0][1].text).toContain("> Пришлите акт сверки.");
    send.mockRestore();
  });
});

describe("the dots under the text of the letter", () => {
  it("stand inside the body area and fold the signature and the quote together", () => {
    const { target } = open(true, true);
    expect(dots(target)!.closest(".body-area")).not.toBeNull();
    expect(sig(target)).toBeNull();
    expect(quote(target)).toBeNull();
    dots(target)!.click();
    flushSync();
    expect(sig(target)?.textContent).toContain("Кэрол, отдел ИТ");
    expect(quote(target)?.value).toContain("> Пришлите акт сверки.");
    altKey(target, "q");
    expect(sig(target)).toBeNull();
    expect(quote(target)).toBeNull();
  });

  it("fold the signature of a new letter, and are not there without a signature and a quote", () => {
    const { target } = open(false, true);
    expect(dots(target)!.closest(".body-area")).not.toBeNull();
    expect(sig(target)).toBeNull();
    altKey(target, "q");
    expect(sig(target)).not.toBeNull();
    expect(quote(target)).toBeNull();
    unmount(view!);
    view = null;
    document.body.innerHTML = "";
    expect(dots(open(false).target)).toBeNull();
  });

  it("send the folded signature with the letter", async () => {
    const send = vi.spyOn(app.compose, "send").mockResolvedValue(undefined as never);
    const { win, target } = open(false, true);
    expect(sig(target)).toBeNull();
    win.draft.text = `Ответ.${SIGNED}`;
    target.querySelector<HTMLButtonElement>("footer .btn.primary")!.click();
    await vi.waitFor(() => expect(send).toHaveBeenCalled());
    expect(send.mock.calls[0][1].text).toContain("Кэрол, отдел ИТ");
    send.mockRestore();
  });
});

describe("the opened quote of a plain reply (А27)", () => {
  it("starts with its first line, as tall as its text, and keeps the letter's text when edited", () => {
    const { win, target } = open(true, true);
    dots(target)!.click();
    flushSync();
    const field = quote(target)!;
    expect(field.value).toBe(QUOTE);
    expect(field.rows).toBe(2);
    field.value = "Иван писал(а):\n> Пришлите акт.";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    expect(win.draft.text.endsWith("\n\nИван писал(а):\n> Пришлите акт.")).toBe(true);
  });

  it("has no scroll of its own: it is as tall as its text, and a long one scrolls the whole letter", () => {
    const tall = vi.spyOn(HTMLTextAreaElement.prototype, "scrollHeight", "get").mockReturnValue(130);
    try {
      const { target } = open(true, true);
      dots(target)!.click();
      flushSync();
      expect(quote(target)!.style.height).toBe("130px");
    } finally {
      tall.mockRestore();
    }
    const css = readFileSync("src/components/Compose.svelte", "utf8");
    const rule = /\n {2}\.quote-text \{([^}]*)\}/.exec(css)![1];
    expect(rule).toContain("overflow: hidden");
    expect(rule).not.toMatch(/max-height/);
  });

  it("is of the size and colour of the text, told apart by the grey line alone", () => {
    const css = readFileSync("src/components/Compose.svelte", "utf8");
    const rule = /\n {2}\.quote-text \{([^}]*)\}/.exec(css)![1];
    expect(rule).not.toMatch(/font-size|color:|(^|\s)height:|background/);
    expect(rule).toContain("border-left: 3px solid var(--line)");
    expect(rule).toMatch(/margin: 8px/);
  });
});

const EM_DASH = "\u2014";
const ELLIPSIS = "\u2026";

/** One key of a letter's text, with the insertion the browser would make when no handler stops it. */
function press(field: HTMLTextAreaElement, k: string) {
  const e = new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true });
  field.dispatchEvent(e);
  flushSync();
  if (e.defaultPrevented) return;
  field.setRangeText(k, field.selectionStart, field.selectionEnd, "end");
  field.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
}

function type(field: HTMLTextAreaElement, keys: string) {
  for (const k of keys) press(field, k);
}

const body = (t: HTMLElement) => t.querySelector<HTMLTextAreaElement>(".body-area > textarea");

const undo = (t: HTMLElement) => t.querySelector<HTMLButtonElement>('footer [data-history="undo"]')!;
const redo = (t: HTMLElement) => t.querySelector<HTMLButtonElement>('footer [data-history="redo"]')!;

function nativeHistory() {
  let undone = false;
  const execute = vi.fn((cmd: string) => {
    undone = cmd === "undo";
    document.activeElement?.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: undone ? "historyUndo" : "historyRedo" }));
    return true;
  });
  Object.defineProperty(document, "queryCommandEnabled", { configurable: true, value: (cmd: string) => cmd === (undone ? "redo" : "undo") });
  Object.defineProperty(document, "execCommand", { configurable: true, value: execute });
  return execute;
}

describe("undo and redo of a letter", () => {
  it("shows both shortcuts, keeps the caret on mouse down and restores focus after keyboard activation", () => {
    const execute = nativeHistory();
    const { target } = open(false);
    const field = body(target)!;
    field.focus();
    flushSync();
    expect(undo(target).disabled).toBe(true);
    expect(redo(target).disabled).toBe(true);
    expect(undo(target).title).toContain("Ctrl+Z");
    expect(redo(target).title).toContain("Ctrl+Y");
    expect(redo(target).title).toContain("Ctrl+Shift+Z");
    type(field, "а");
    expect(undo(target).disabled).toBe(false);
    const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
    undo(target).dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
    undo(target).click();
    flushSync();
    expect(execute).toHaveBeenLastCalledWith("undo");
    expect(undo(target).disabled).toBe(true);
    expect(redo(target).disabled).toBe(false);
    redo(target).focus();
    redo(target).click();
    flushSync();
    expect(execute).toHaveBeenLastCalledWith("redo");
    expect(document.activeElement).toBe(field);
    expect(redo(target).disabled).toBe(true);
  });

  it("does not undo another field's typing when WebKit still reports an available command", () => {
    const execute = nativeHistory();
    const { target } = open(false);
    const field = body(target)!;
    field.focus();
    type(field, "а");
    const subject = target.querySelector<HTMLInputElement>(".subject")!;
    subject.focus();
    flushSync();
    expect(undo(target).disabled).toBe(true);
    subject.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText" }));
    flushSync();
    expect(undo(target).disabled).toBe(false);
    field.focus();
    flushSync();
    undo(target).click();
    expect(execute).not.toHaveBeenCalled();
    subject.focus();
    flushSync();
    undo(target).focus();
    undo(target).click();
    expect(execute).toHaveBeenCalledWith("undo");
    expect(document.activeElement).toBe(subject);
  });
});

describe("the limits of a letter's history", () => {
  beforeEach(() => {
    Object.defineProperty(document, "queryCommandEnabled", { configurable: true, value: () => true });
  });

  it("stops at the first edit since the subject changed, even if the document has more history", () => {
    const { target } = open(false);
    const subject = target.querySelector<HTMLInputElement>(".subject")!;
    subject.focus();
    subject.dispatchEvent(new Event("input", { bubbles: true }));
    const field = body(target)!;
    field.focus();
    type(field, "а");
    field.value = "";
    field.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "historyUndo" }));
    flushSync();
    expect(undo(target).disabled).toBe(true);
    expect(redo(target).disabled).toBe(false);
    field.value = "а";
    field.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "historyRedo" }));
    flushSync();
    expect(undo(target).disabled).toBe(false);
  });

  it("leaves typing elsewhere in the document alone", () => {
    const { target } = open(false);
    const field = body(target)!;
    field.focus();
    type(field, "а");
    const other = document.body.appendChild(document.createElement("textarea"));
    other.focus();
    type(other, "б");
    field.focus();
    flushSync();
    expect(undo(target).disabled).toBe(true);
    expect(redo(target).disabled).toBe(true);
  });

  it("disables the action when the edited quote is folded away", () => {
    const { target } = open(true);
    dots(target)!.click();
    flushSync();
    const field = quote(target)!;
    field.focus();
    type(field, "а");
    expect(undo(target).disabled).toBe(false);
    dots(target)!.click();
    flushSync();
    expect(undo(target).disabled).toBe(true);
  });
});

describe("the history buttons alongside other controls", () => {
  it("keeps a checkbox change out of the editor's undo stack", () => {
    const execute = nativeHistory();
    const { target } = open(false);
    const field = body(target)!;
    field.focus();
    type(field, "а");
    const checkbox = target.querySelector(".compose")!.appendChild(document.createElement("input"));
    checkbox.type = "checkbox";
    checkbox.focus();
    checkbox.click();
    flushSync();
    expect(undo(target).disabled).toBe(false);
    undo(target).click();
    expect(execute).toHaveBeenCalledWith("undo");
    expect(document.activeElement).toBe(field);
  });

  it("only hints at the shortcuts that the user left to the editor", () => {
    const { target } = open(false);
    app.settingsCtl.settings.keybindings = { custom: { "compose.send": ["Mod+z", "Mod+y"] }, dismissed: [] };
    flushSync();
    expect(undo(target).title).toBe("Отменить");
    expect(redo(target).title).toBe("Повторить (Ctrl+Shift+Z)");
    app.settingsCtl.settings.keybindings = { custom: { "core.sync": ["Mod+z"], "compose.save": ["Mod+y", "Mod+Shift+z"] }, dismissed: [] };
    flushSync();
    expect(undo(target).title).toBe("Отменить (Ctrl+Z)");
    expect(redo(target).title).toBe("Повторить");
  });
});

describe("undo across fields by keyboard and button", () => {
  it("only redoes the steps the keyboard undid in this field", () => {
    const { target } = open(false);
    const field = body(target)!;
    const subject = target.querySelector<HTMLInputElement>(".subject")!;
    Object.defineProperty(document, "queryCommandEnabled", { configurable: true, value: () => true });
    field.focus();
    type(field, "аб");
    subject.focus();
    subject.dispatchEvent(new Event("input", { bubbles: true }));
    subject.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "historyUndo" }));
    field.focus();
    for (const value of ["а", ""]) {
      field.value = value;
      field.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "historyUndo" }));
      flushSync();
      expect(undo(target).disabled).toBe(true);
      expect(redo(target).disabled).toBe(false);
    }
    for (const value of ["а", "аб"]) {
      field.value = value;
      field.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "historyRedo" }));
      flushSync();
      expect(redo(target).disabled).toBe(value === "аб");
    }
  });

  it("forgets the subject after CodeMirror typing reached the document stack", () => {
    nativeHistory();
    const { target } = open(false);
    const subject = target.querySelector<HTMLInputElement>(".subject")!;
    subject.focus();
    subject.dispatchEvent(new Event("input", { bubbles: true }));
    const cm = target.querySelector(".body-area")!.appendChild(document.createElement("div"));
    cm.className = "cm-content";
    cm.setAttribute("contenteditable", "true");
    cm.focus();
    cm.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText" }));
    subject.focus();
    flushSync();
    expect(undo(target).disabled).toBe(true);
  });
});

describe("the typography of a plain letter", () => {
  it("turns the second hyphen into an em dash and the third dot into an ellipsis, the caret right after", () => {
    registry.add("composeReplacements", "typography", TABLE);
    const { win, target } = open(false);
    const field = body(target)!;
    expect(field.value).toBe("");

    type(field, "-");
    expect(field.value).toBe("-");
    type(field, "-");
    expect(field.value).toBe(EM_DASH);
    expect(field.selectionStart).toBe(1);
    expect(field.selectionStart).toBe(field.selectionEnd);
    expect(win.draft.text).toBe(EM_DASH);

    type(field, "a...");
    expect(field.value).toBe(`${EM_DASH}a${ELLIPSIS}`);
    expect(win.draft.text).toBe(`${EM_DASH}a${ELLIPSIS}`);
    expect(field.selectionStart).toBe(field.value.length);
  });

  it("leaves the hyphens as typed while the typography plugin is off", () => {
    const { win, target } = open(false);
    const field = body(target)!;
    type(field, "--...");
    expect(field.value).toBe("--...");
    expect(win.draft.text).toBe("--...");
  });

  it("turns the separators typed into the text alone, and keeps the signature separator of the draft", () => {
    registry.add("composeReplacements", "typography", TABLE);
    const { win, target } = open(false, true);
    expect(win.draft.text).toContain("\n\n-- \nКэрол, отдел ИТ");
    const field = body(target)!;
    type(field, "--");
    expect(field.value).toBe(EM_DASH);
    expect(win.draft.text).toContain(`${EM_DASH}\n\n-- \nКэрол, отдел ИТ`);
    expect(win.draft.to).toEqual([{ name: "Иван", email: "ivan@example.com" }]);
    expect(win.draft.subject).toBe("Re: Акт");
  });

  it("takes the table of the plugins as they are now: switched on while the letter is open it starts at once, switched off it stops", () => {
    const { target } = open(false);
    const field = body(target)!;

    type(field, "--");
    expect(field.value).toBe("--");

    registry.add("composeReplacements", "typography", TABLE);
    flushSync();
    type(field, "-");
    expect(field.value).toBe(`-${EM_DASH}`);

    registry.removeOwner("typography");
    flushSync();
    type(field, "--");
    expect(field.value).toBe(`-${EM_DASH}--`);
  });
});

describe("the table of replacements of an open letter", () => {
  it("does not rewrite a double hyphen that came into the field whole", () => {
    registry.add("composeReplacements", "typography", TABLE);
    const { win, target } = open(false);
    const field = body(target)!;
    win.draft.text = "Ставка -- 5%...";
    flushSync();
    expect(field.value).toBe("Ставка -- 5%...");
    type(field, "x");
    expect(field.value).toBe("Ставка -- 5%...x");
    expect(win.draft.text).toBe("Ставка -- 5%...x");
  });
});
