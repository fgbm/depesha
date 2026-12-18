// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { pluginStorage } from "../../src/lib/testing";
import { setCount, snooze, startCount } from "./state.svelte";

const storage = () => pluginStorage("snooze");

describe("the snoozed count at launch (#158, #162)", () => {
  beforeEach(() => localStorage.clear());

  it("starts from the count of the last run, so the sidebar row is there at once", () => {
    storage().set("count", 3);
    startCount(storage());
    expect(snooze.count).toBe(3);
  });

  it("starts from nothing without a stored count or with a broken one", () => {
    for (const stored of [undefined, "many", -2, 1.5]) {
      localStorage.clear();
      if (stored !== undefined) storage().set("count", stored);
      startCount(storage());
      expect(snooze.count, String(stored)).toBe(0);
    }
  });

  it("keeps the count it is given for the next launch", () => {
    setCount(storage(), 4);
    expect(snooze.count).toBe(4);
    expect(storage().get("count", null)).toBe(4);
  });

  it("takes over the count kept before ctx.storage, and leaves no old key behind", () => {
    localStorage.setItem("depesha.snooze.count", "3");
    startCount(storage());
    expect(snooze.count).toBe(3);
    expect(storage().get("count", null)).toBe(3);
    expect(localStorage.getItem("depesha.snooze.count")).toBeNull();
  });
});
