import type { Anchor, PluginStorage } from "@depesha/plugin-api";

/** Where the count was kept before `ctx.storage` (#162); taken over once, then removed. */
const OLD_KEY = "depesha.snooze.count";

const counted = (n: unknown): number => (typeof n === "number" && Number.isInteger(n) && n > 0 ? n : 0);

function oldCount(): number | null {
  try {
    const raw = localStorage.getItem(OLD_KEY);
    if (raw === null) return null;
    localStorage.removeItem(OLD_KEY);
    return Number(raw);
  } catch {
    // An unreadable old count is not taken over: the backend's count comes moments later.
    return null;
  }
}

/** `count`: letters snoozed; `menu`: the open «Snooze» menu — for which messages and where it hangs. */
export const snooze = $state({ count: 0, menu: null as { ids: number[]; anchor: Anchor } | null });

/**
 * The count the last run ended with. The sidebar's row waits for the count, and a count that comes
 * from the backend after the first frame pushes the folder tree down under the pointer (#158).
 */
export function startCount(storage: PluginStorage) {
  const old = oldCount();
  if (old !== null) storage.set("count", old);
  snooze.count = counted(old ?? storage.get("count", 0));
}

/** What the backend reports; kept for the next launch. */
export function setCount(storage: PluginStorage, n: number) {
  snooze.count = n;
  storage.set("count", n);
}

export function openSnooze(ids: number[], anchor: Anchor) {
  if (ids.length) snooze.menu = { ids, anchor };
}

export function closeSnooze() {
  snooze.menu = null;
}
