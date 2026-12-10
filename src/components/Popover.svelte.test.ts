// @vitest-environment jsdom
// jsdom draws nothing, and its :focus-visible is any focus: the cursor of a menu is asked of the
// rule that the window's last input turns on, whether the focused item matches it.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRawSnippet, flushSync, mount, unmount } from "svelte";
import Popover from "./Popover.svelte";
import { rulesFor, useStyles } from "../lib/cssTesting";
import { trackInput } from "../lib/inputMode";

const children = createRawSnippet(() => ({
  render: () => `<div><button class="mi">Принять</button><button class="mi">Под вопросом</button><button class="mi">Отклонить</button></div>`,
}));

const items = () => [...document.querySelectorAll<HTMLButtonElement>(".pop button.mi")];
const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));
const key = (key: string) => (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
const press = () => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));

let view: ReturnType<typeof mount> | null = null;
function draw() {
  view = mount(Popover, { target: document.body, props: { open: true, children } });
  flushSync();
}

let unstyle = () => {};
let stopTracking = () => {};
beforeEach(() => {
  unstyle = useStyles(import.meta.url, "./Popover.svelte");
  stopTracking = trackInput();
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  unstyle();
  stopTracking();
  delete document.documentElement.dataset.input;
  document.body.innerHTML = "";
});

describe("the cursor of a menu", () => {
  const CURSOR = ':root[data-input="keyboard"] .pop button.mi:focus';
  const cursorOn = (el: Element) => {
    const [rule] = rulesFor(CURSOR);
    return !!rule && rule.style.getPropertyValue("background") === "var(--hover)" && el.matches(rule.selectorText);
  };

  it("is not on the item a click's menu focuses, and is on the item a key moves to", async () => {
    press();
    draw();
    await frame();
    const [first, second] = items();
    expect(document.activeElement).toBe(first);
    expect(cursorOn(first)).toBe(false);
    key("ArrowDown");
    expect(document.activeElement).toBe(second);
    expect(cursorOn(second)).toBe(true);
  });

  it("is on the first item of a menu a key opens after a click", async () => {
    press();
    key("y");
    draw();
    await frame();
    expect(document.activeElement).toBe(items()[0]);
    expect(cursorOn(items()[0])).toBe(true);
  });

  it("is drawn with the ground of the pointer, without a ring", () => {
    const [rule] = rulesFor(CURSOR);
    expect(rule.style.getPropertyValue("outline")).toBe("none");
    expect(rule.style.getPropertyValue("box-shadow")).toBe("");
    expect(rule.style.getPropertyValue("border")).toBe("");
  });
});

describe("the focus of a menu that opens", () => {
  it("goes to the first item in the frame after it opens, once the menu is shown", async () => {
    draw();
    expect(document.activeElement).toBe(document.body);
    await frame();
    expect(document.querySelector<HTMLElement>(".pop")!.style.visibility).toBe("visible");
    expect(document.activeElement).toBe(items()[0]);
  });

  it("goes nowhere when the menu closes or goes before that frame", async () => {
    const focused = vi.fn();
    document.addEventListener("focus", focused, true);
    const props = $state({ open: true, children });
    view = mount(Popover, { target: document.body, props });
    flushSync();
    props.open = false;
    flushSync();
    await frame();
    props.open = true;
    flushSync();
    unmount(view);
    view = null;
    await frame();
    document.removeEventListener("focus", focused, true);
    expect(focused).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(document.body);
  });

  it("stays on the item a menu put it on itself before that frame", async () => {
    draw();
    items()[2].focus();
    await frame();
    expect(document.activeElement).toBe(items()[2]);
  });
});
