import type { KeyBinding, PluginContext } from "@depesha/plugin-api";
import { SHELL } from "./shell";

// The toggle «Working hours» (decision 2.1 Б of 04-week-of-use.html): on, the grid fits the working
// day into its window. Kept in the plugin's settings, off at first. It loads with the app, as the
// «Keys» page lists its key before the page opens.
const SETTING = "workHours";

export const WORK_HOURS_KEY = "calendar.work-hours";

export const workHoursOn = (ctx: PluginContext) => ctx.settings.get(SETTING, false);

export const toggleWorkHours = (ctx: PluginContext) => ctx.settings.set(SETTING, !workHoursOn(ctx));

// No call of the context tells which page is shown, so the grid counts itself in as it mounts and
// out as it goes. A count, not a flag: a grid that comes may mount before the one that goes is gone.
let grids = 0;

export function gridShown(): () => void {
  grids++;
  return () => {
    grids--;
  };
}

export const workHoursKey = (ctx: PluginContext): KeyBinding => ({
  id: WORK_HOURS_KEY,
  title: () => ctx.t(SHELL.workHours),
  key: "Mod+0",
  run: () => toggleWorkHours(ctx),
  when: () => grids > 0,
});
