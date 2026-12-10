// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { trackInput } from "./inputMode";

const mode = () => document.documentElement.dataset.input;
const key = (key: string, on: EventTarget = document.body) => on.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
const press = (on: EventTarget = document.body) => on.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));

let stop = () => {};
beforeEach(() => (stop = trackInput()));
afterEach(() => {
  stop();
  delete document.documentElement.dataset.input;
});

describe("the last input of the window", () => {
  it("is the keyboard after a letter or an arrow, and the pointer after a press", () => {
    expect(mode()).toBeUndefined();
    key("y");
    expect(mode()).toBe("keyboard");
    press();
    expect(mode()).toBe("pointer");
    key("ArrowDown");
    expect(mode()).toBe("keyboard");
  });

  it("stays the pointer after a lone Shift, Ctrl or Alt: they are held for a click", () => {
    press();
    for (const k of ["Shift", "Control", "Alt"]) key(k);
    expect(mode()).toBe("pointer");
  });

  it("hears a key that a handler of the page stops", () => {
    press();
    const field = document.createElement("input");
    document.body.append(field);
    field.addEventListener("keydown", (e) => e.stopPropagation());
    key("Escape", field);
    field.remove();
    expect(mode()).toBe("keyboard");
  });

  it("is no longer marked once stopped", () => {
    stop();
    key("y");
    expect(mode()).toBeUndefined();
  });
});
