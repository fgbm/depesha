import type { KeyBinding, PluginContext } from "@depesha/plugin-api";
import { SHELL } from "./shell";

// What a grid shown does for the keys of the app.
interface Shown {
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

export const pageShown = () => grids.length > 0;

export const CALENDARS_KEY = "calendar.calendars";

// The menu «Calendars» of the page's bar (decision 1.1 А of 04-week-of-use.html).
export const calendarsKey = (ctx: PluginContext): KeyBinding => ({
  id: CALENDARS_KEY,
  title: () => ctx.t(SHELL.menu),
  key: "v",
  run: () => grids.at(-1)?.calendars(),
  when: pageShown,
});
