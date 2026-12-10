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
const key = (key: string) => {
  const e = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  (document.activeElement ?? document.body).dispatchEvent(e);
  return e;
};
const press = (on: Element = document.body) => on.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));

let view: ReturnType<typeof mount> | null = null;
function draw() {
  view = mount(Popover, { target: document.body, props: { open: true, children } });
  flushSync();
}

/** The control the menu opens from, holding the focus; `open` of the returned props closes the menu. */
function drawFrom() {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  trigger.focus();
  const props = $state({ open: true, align: "right" as "left" | "right", at: null as { x: number; y: number } | null, children });
  view = mount(Popover, { target: document.body, props });
  flushSync();
  return { trigger, props };
}

/** A menu a key opened, with the focus on its first item. */
async function byKey() {
  key("F10");
  const drawn = drawFrom();
  await frame();
  expect(document.activeElement).toBe(items()[0]);
  return drawn;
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

  it("is not on the item a click's menu focuses itself, and is on the item a key moves to", async () => {
    press();
    draw();
    await frame();
    const [first, second] = items();
    first.focus();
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
  it("stays where it was when the pointer opens the menu, and a key does not move it into the menu", async () => {
    const trigger = document.createElement("button");
    document.body.append(trigger);
    trigger.focus();
    press(trigger);
    draw();
    await frame();
    expect(document.activeElement).toBe(trigger);
    const down = key("ArrowDown");
    expect(document.activeElement).toBe(trigger);
    expect(down.defaultPrevented).toBe(false);
  });

  it("goes to the first item in the frame after a key opens the menu, once the menu is shown", async () => {
    key("y");
    draw();
    expect(document.activeElement).toBe(document.body);
    await frame();
    expect(document.querySelector<HTMLElement>(".pop")!.style.visibility).toBe("visible");
    expect(document.activeElement).toBe(items()[0]);
  });

  it("goes nowhere when the menu closes or goes before that frame", async () => {
    key("y");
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
    key("y");
    draw();
    items()[2].focus();
    await frame();
    expect(document.activeElement).toBe(items()[2]);
  });
});

describe("the focus of a menu that closes", () => {
  it("goes back where it was when Esc closes the menu", async () => {
    const { trigger, props } = await byKey();
    key("Escape");
    flushSync();
    expect(props.open).toBe(false);
    expect(document.activeElement).toBe(trigger);
  });

  it("goes back where it was when a pick takes the menu away", async () => {
    const { trigger, props } = await byKey();
    props.open = false;
    flushSync();
    expect(document.activeElement).toBe(trigger);
  });

  it("goes back where it was when the picked item went first and dropped it to the body", async () => {
    const { trigger, props } = await byKey();
    items()[0].remove();
    expect(document.activeElement).toBe(document.body);
    props.open = false;
    flushSync();
    expect(document.activeElement).toBe(trigger);
  });

  it("stays on another control the focus was put on", async () => {
    const { props } = await byKey();
    const other = document.createElement("input");
    document.body.append(other);
    other.focus();
    props.open = false;
    flushSync();
    expect(document.activeElement).toBe(other);
  });

  it("is given to nothing when the place it came from is gone", async () => {
    const { trigger, props } = await byKey();
    trigger.remove();
    const focused = vi.fn();
    document.addEventListener("focus", focused, true);
    props.open = false;
    flushSync();
    document.removeEventListener("focus", focused, true);
    expect(focused).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(document.body);
  });

  it("is left alone by a menu the pointer opened", async () => {
    const trigger = document.createElement("button");
    document.body.append(trigger);
    trigger.focus();
    press(trigger);
    const props = $state({ open: true, children });
    view = mount(Popover, { target: document.body, props });
    flushSync();
    await frame();
    props.open = false;
    flushSync();
    expect(document.activeElement).toBe(trigger);
  });
});

describe("the focus of a menu placed again while open", () => {
  it("stays on its item, and nothing is focused, when its `align` or `at` changes", async () => {
    const { props } = await byKey();
    key("ArrowDown");
    const [, second] = items();
    expect(document.activeElement).toBe(second);
    const focused = vi.fn();
    document.addEventListener("focus", focused, true);
    props.align = "left";
    flushSync();
    await frame();
    props.at = { x: 40, y: 40 };
    flushSync();
    await frame();
    document.removeEventListener("focus", focused, true);
    expect(focused).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(second);
  });
});

describe("a menu inside another one", () => {
  const inner = createRawSnippet(() => ({
    render: () => `<div><button class="mi">Переименовать</button><button class="mi">Цвет</button><button class="mi">Удалить</button></div>`,
  }));

  /** The menu of a label opened by a key over the labels' list, as LabelMenu over LabelPicker. */
  async function nest() {
    const { props: outer } = await byKey();
    const [, second] = items();
    second.focus();
    const host = document.querySelector<HTMLElement>(".pop")!;
    const props = $state({ open: true, at: { x: 40, y: 40 }, children: inner });
    const nested = mount(Popover, { target: host, props });
    flushSync();
    await frame();
    const own = [...host.querySelectorAll<HTMLElement>(".pop .pop button.mi")];
    expect(document.activeElement).toBe(own[0]);
    return { outer, props, nested, own, second };
  }

  it("moves one step for each arrow", async () => {
    const { nested, own } = await nest();
    key("ArrowDown");
    expect(document.activeElement).toBe(own[1]);
    key("ArrowUp");
    expect(document.activeElement).toBe(own[0]);
    unmount(nested);
  });

  it("is the only one Esc closes, and the focus goes back to the item it opened from", async () => {
    const { outer, props, nested, second } = await nest();
    key("Escape");
    flushSync();
    expect(props.open).toBe(false);
    expect(outer.open).toBe(true);
    expect(document.activeElement).toBe(second);
    unmount(nested);
  });

  it("leaves the focus alone when the item it opened from went and the outer menu stays", async () => {
    const { props, nested, second } = await nest();
    second.remove();
    key("Escape");
    flushSync();
    expect(props.open).toBe(false);
    expect(document.activeElement).toBe(document.body);
    unmount(nested);
  });
});

describe("the next step in place of a menu", () => {
  const inner = createRawSnippet(() => ({ render: () => `<div><button class="mi">Переименовать</button></div>` }));

  it("gives the focus back where the menu came from, on Esc", async () => {
    // RowMenu and FolderMenu: the step opens from an item as the menu closes. The menu gives the
    // focus back before the step reads where it came from.
    const { trigger, props } = await byKey();
    items()[1].focus();
    const step = $state({ open: false, at: { x: 40, y: 40 }, children: inner });
    const next = mount(Popover, { target: document.body, props: step });
    flushSync();
    props.open = false;
    step.open = true;
    flushSync();
    await frame();
    expect(document.activeElement?.textContent).toBe("Переименовать");
    key("Escape");
    flushSync();
    expect(step.open).toBe(false);
    expect(document.activeElement).toBe(trigger);
    unmount(next);
  });
});
