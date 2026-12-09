// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { pluginStorage } from "./storage";

beforeEach(() => localStorage.clear());

describe("the store of a plugin (#162)", () => {
  it("gives back what was set, as JSON, under the plugin's own name", () => {
    const store = pluginStorage("snooze");
    store.set("count", 3);
    store.set("counts", { count: 1, closed: 4 });
    expect(store.get("count", 0)).toBe(3);
    expect(store.get("counts", null)).toEqual({ count: 1, closed: 4 });
    expect(localStorage.getItem("depesha.plugin.snooze.count")).toBe("3");
  });

  it("keeps the keys of one plugin apart from another's", () => {
    pluginStorage("a").set("count", 1);
    pluginStorage("b").set("count", 2);
    expect(pluginStorage("a").get("count", 0)).toBe(1);
    expect(pluginStorage("b").get("count", 0)).toBe(2);
  });

  it("reads a missing or broken value as the fallback", () => {
    const store = pluginStorage("snooze");
    expect(store.get("count", 7)).toBe(7);
    localStorage.setItem("depesha.plugin.snooze.count", "{not json");
    expect(store.get("count", 7)).toBe(7);
  });

  it("forgets a key it is told to remove", () => {
    const store = pluginStorage("snooze");
    store.set("count", 3);
    store.remove("count");
    expect(store.get("count", 0)).toBe(0);
  });

  it("does not throw when the store refuses or is not there", () => {
    const refusing = {
      getItem: () => {
        throw new Error("denied");
      },
      setItem: () => {
        throw new Error("quota");
      },
      removeItem: () => {
        throw new Error("denied");
      },
    } as unknown as Storage;
    for (const store of [pluginStorage("snooze", () => refusing), pluginStorage("snooze", () => null)]) {
      expect(() => store.set("count", 3)).not.toThrow();
      expect(() => store.remove("count")).not.toThrow();
      expect(store.get("count", 5)).toBe(5);
    }
  });
});
