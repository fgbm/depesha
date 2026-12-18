// @vitest-environment jsdom
// Undo and redo in the Markdown editor by the keys of any layout: WebKitGTK gives a Cyrillic press no key code to fall back on.
import { EditorView } from "@codemirror/view";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createEditor } from "./markdownEditor";

// jsdom has no layout of text ranges, which the editor reads while it draws.
beforeAll(() => {
  Range.prototype.getClientRects = () => [] as unknown as DOMRectList;
  Range.prototype.getBoundingClientRect = () => new DOMRect();
});

let editor: ReturnType<typeof createEditor>;
let view: EditorView;

const none = () => {};
const onselection = vi.fn();

beforeEach(() => {
  editor = createEditor({ parent: document.body, value: "", label: "", placeholder: "", readonly: false, markup: false, onchange: none, onselection, onfocus: none, onpictures: none });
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

describe("Markdown history buttons", () => {
  it("shares the keyboard history and restores focus", () => {
    const { field } = editor;
    expect(field.canHistory("undo")).toBe(true);
    expect(field.canHistory("redo")).toBe(false);
    field.runHistory("undo");
    expect(text()).toBe("а");
    expect(view.hasFocus).toBe(true);
    press("я", "KeyZ");
    expect(field.canHistory("undo")).toBe(false);
    expect(field.canHistory("redo")).toBe(true);
    field.runHistory("redo");
    expect(text()).toBe("а");
    press("y", "KeyY");
    expect(text()).toBe("аб");
    expect(field.canHistory("redo")).toBe(false);
  });

  it("leaves a read-only editor unchanged", () => {
    editor.field.runHistory("undo");
    editor.setReadonly(true);
    for (const command of ["undo", "redo"] as const) {
      expect(editor.field.canHistory(command)).toBe(false);
      editor.field.runHistory(command);
      expect(text()).toBe("а");
    }
  });

  it("refreshes the toolbar when the text changes without moving the caret", () => {
    onselection.mockClear();
    editor.setValue("абв");
    expect(onselection).toHaveBeenCalled();
  });
});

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
