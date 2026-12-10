// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import FormatBar from "./FormatBar.svelte";
import { i18n } from "../lib/i18n.svelte";
import { trackInput } from "../lib/inputMode";

const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));

let view: ReturnType<typeof mount> | null = null;
let stopTracking = () => {};
beforeEach(() => {
  i18n.lang = "ru";
  stopTracking = trackInput();
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  stopTracking();
  delete document.documentElement.dataset.input;
  document.body.innerHTML = "";
});

/** A narrow bar, so that «⋯» holds the rarer buttons, and the letter's text with the caret in it. */
function draw() {
  const editor = document.createElement("textarea");
  editor.value = "Добрый день";
  document.body.append(editor);
  const target = document.createElement("div");
  document.body.append(target);
  view = mount(FormatBar, { target, props: { format: "html", width: 300, rich: null, field: null, onpicturefile: () => {}, onpictureclipboard: () => {} } });
  flushSync();
  editor.focus();
  editor.setSelectionRange(0, 6);
  return { editor, more: target.querySelector<HTMLButtonElement>("[aria-label='Ещё оформление']")! };
}

/** A click as the engine gives it: the button's own mousedown keeps the focus where it is. */
function click(el: HTMLElement) {
  el.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
  el.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
  el.click();
  flushSync();
}

describe("«⋯» of the format bar opened by a click", () => {
  it("leaves the caret and the selection in the letter, and a second click too", async () => {
    const { editor, more } = draw();
    click(more);
    await frame();
    expect(document.querySelector(".pop button.mi")).not.toBeNull();
    expect(document.activeElement).toBe(editor);
    expect([editor.selectionStart, editor.selectionEnd]).toEqual([0, 6]);
    click(more);
    await frame();
    expect(document.querySelector(".pop")).toBeNull();
    expect(document.activeElement).toBe(editor);
  });
});
