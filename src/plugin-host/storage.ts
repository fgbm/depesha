// The store behind `ctx.storage` (#162): the window's localStorage, each plugin under its own
// prefix. A WebView can refuse it (a full disk, a locked profile); the plugin then reads its
// fallback and starts from nothing, which is all a store for the first frame has to give.

import type { PluginStorage } from "../plugin-api";

const local = (): Storage | null => (typeof localStorage === "undefined" ? null : localStorage);

export function pluginStorage(id: string, store: () => Storage | null = local): PluginStorage {
  const name = (key: string) => `depesha.plugin.${id}.${key}`;
  return {
    get<T>(key: string, fallback: T): T {
      try {
        const raw = store()?.getItem(name(key));
        return raw == null ? fallback : (JSON.parse(raw) as T);
      } catch {
        // A broken value or a refusing store reads as the fallback: that is the contract.
        return fallback;
      }
    },
    set(key, value) {
      try {
        store()?.setItem(name(key), JSON.stringify(value));
      } catch (e) {
        console.warn(`plugin ${id}: storage refused ${key}:`, e);
      }
    },
    remove(key) {
      try {
        store()?.removeItem(name(key));
      } catch (e) {
        console.warn(`plugin ${id}: storage refused to remove ${key}:`, e);
      }
    },
  };
}
