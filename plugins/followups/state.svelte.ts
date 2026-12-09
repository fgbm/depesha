import type { PluginStorage } from "@depesha/plugin-api";

/** Where the counts were kept before `ctx.storage` (#162); taken over once, then removed. */
const OLD_KEY = "depesha.followups.counts";

type Counts = { count: number; closed: number };

function oldCounts(): unknown {
  try {
    const raw = localStorage.getItem(OLD_KEY);
    if (raw === null) return null;
    localStorage.removeItem(OLD_KEY);
    return JSON.parse(raw);
  } catch {
    // Unreadable old counts are not taken over: the backend's counts come moments later.
    return null;
  }
}

function counted(v: unknown): Counts {
  const ok = (n: unknown) => (typeof n === "number" && Number.isInteger(n) && n > 0 ? n : 0);
  const o = v && typeof v === "object" ? (v as Record<string, unknown>) : {};
  return { count: ok(o.count), closed: ok(o.closed) };
}

/**
 * The plugin's state shared by its parts. `count`: letters waiting; `closed`: waits kept
 * after they ended; `tab`: what the view shows; `repick`: the letter "Set a new date" or
 * "Wait for a reply again" was asked for, and how to show the new date on it.
 */
export const followups = $state<{
  count: number;
  closed: number;
  tab: "active" | "closed";
  repick: { id: number; set: (due: number) => void } | null;
}>({ count: 0, closed: 0, tab: "active", repick: null });

/**
 * The counts the last run ended with. The sidebar's row waits for them, and counts that come from
 * the backend after the first frame push the folder tree down under the pointer (#158).
 */
export function startCounts(storage: PluginStorage) {
  const old = oldCounts();
  if (old !== null) storage.set("counts", counted(old));
  Object.assign(followups, counted(old ?? storage.get("counts", null)));
}

/** What the backend reports; kept for the next launch. */
export function setCounts(storage: PluginStorage, count: number, closed: number) {
  followups.count = count;
  followups.closed = closed;
  storage.set("counts", { count, closed });
}
