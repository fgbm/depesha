// @vitest-environment jsdom
// Undo and redo in the Markdown editor by the keys of any layout: WebKitGTK gives a Cyrillic press no key code to fall back on.
import { EditorView } from "@codemirror/view";
import { afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { createEditor } from "./markdownEditor";

// jsdom has no layout of text ranges, which the editor reads while it draws.
beforeAll(() => {
  Range.prototype.getClientRects = () => [] as unknown as DOMRectList;
  Range.prototype.getBoundingClientRect = () => new DOMRect();
});

let editor: ReturnType<typeof createEditor>;
let view: EditorView;

const none = () => {};

beforeEach(() => {
  editor = createEditor({ parent: document.body, value: "", label: "", placeholder: "", readonly: false, markup: false, onchange: none, onselection: none, onfocus: none, onpictures: none });
  view = EditorView.findFromDOM(document.querySelector<HTMLElement>(".cm-editor")!)!;
  // Two steps of the history.
  for (const insert of ["а", "б"]) view.dispatch({ changes: { from: view.state.doc.length, insert }, userEvent: "input.paste" });
});

afterEach(() => {
  editor.destroy();
  document.body.replaceChildren();
});

/** A press as WebKitGTK sends it: a Cyrillic letter has no key code. */
function press(key: string, code: string, init: KeyboardEventInit = {}): KeyboardEvent {
  const e = new KeyboardEvent("keydown", { key, code, ctrlKey: true, bubbles: true, cancelable: true, ...init });
  view.contentDOM.dispatchEvent(e);
  return e;
}

const text = () => view.state.doc.toString();

describe("Ctrl+Z in the Markdown editor (#207)", () => {
  it("undoes one step and redoes it on the Russian layout", () => {
    expect(press("я", "KeyZ").defaultPrevented).toBe(true);
    expect(text()).toBe("а");
    press("Я", "KeyZ", { shiftKey: true });
    expect(text()).toBe("аб");
    press("я", "KeyZ");
    press("н", "KeyY");
    expect(text()).toBe("аб");
  });

  it("undoes one step, not two, on the Latin layout", () => {
    press("z", "KeyZ");
    expect(text()).toBe("а");
    press("y", "KeyY");
    expect(text()).toBe("аб");
  });

  it("takes the key when there is nothing left to undo, so that the engine does not", () => {
    for (let i = 0; i < 3; i++) expect(press("я", "KeyZ").defaultPrevented).toBe(true);
    expect(text()).toBe("");
  });

  it("leaves the letter itself to typing", () => {
    expect(press("я", "KeyZ", { ctrlKey: false }).defaultPrevented).toBe(false);
    expect(press("я", "KeyZ", { altKey: true }).defaultPrevented).toBe(false);
    expect(text()).toBe("аб");
  });
});
