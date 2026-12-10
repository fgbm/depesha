// The last input of a window, keys or a pointer, as `data-input` on its root element. WebKitGTK
// gives a script's focus() no :focus-visible after any click, also when a key opened the menu
// that takes the focus, so the cursor of a menu keys on this mark too (Popover.svelte).

// Held alone for a click (Ctrl or Shift to choose several rows), they are no turn to the keyboard.
const MODIFIERS = new Set(["Shift", "Control", "Alt", "AltGraph", "Meta"]);

// Installed once for each window; returns what stops it.
export function trackInput(win: Window = window): () => void {
  const root = win.document.documentElement;
  const key = (e: KeyboardEvent) => {
    if (!MODIFIERS.has(e.key)) root.dataset.input = "keyboard";
  };
  const press = () => {
    root.dataset.input = "pointer";
  };
  // Capture on the window: a key that a handler stops still counts.
  win.addEventListener("keydown", key, true);
  win.addEventListener("pointerdown", press, true);
  return () => {
    win.removeEventListener("keydown", key, true);
    win.removeEventListener("pointerdown", press, true);
  };
}
