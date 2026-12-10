import type { KeyBinding, PluginContext } from "@depesha/plugin-api";
import { SHELL } from "./shell";

// What a grid shown gives the keys of the app: its root, and the menu «Calendars» to open.
interface Shown {
  root: HTMLElement;
  calendars: () => void;
}

// No call of the context tells which page is shown, so the grid counts itself in as it mounts and
// out as it goes. A list, not a flag: a grid that comes may mount before the one that goes is gone,
// and the keys act on the last one to come. It loads with the app, as the «Keys» page lists the
// page's keys before the page opens.
const grids: Shown[] = [];

export function gridShown(grid: Shown): () => void {
  grids.push(grid);
  return () => {
    const at = grids.indexOf(grid);
    if (at >= 0) grids.splice(at, 1);
  };
}

// Settings, the other windows of the app and its questions stand over the page in these, and an
// open menu of the core or of the page in `.pop` (Popover.svelte).
const OVERLAY = ".modal-backdrop, [aria-modal=true], .pop";

// The page's keys act only on the page in front: shown, with nothing over it. Behind Settings they
// would change it unseen. The focus may be anywhere in the window: WebKitGTK leaves it on the
// sidebar's button that opened the page. The core keeps a text field's letters from the keys.
export function pageInFront(): boolean {
  return grids.length > 0 && !document.querySelector(OVERLAY);
}

export const CALENDARS_KEY = "calendar.calendars";

// The menu «Calendars» of the page's bar (decision 1.1 А of 04-week-of-use.html).
export const calendarsKey = (ctx: PluginContext): KeyBinding => ({
  id: CALENDARS_KEY,
  title: () => ctx.t(SHELL.menuKey),
  key: "v",
  run: () => grids.at(-1)?.calendars(),
  when: pageInFront,
});
