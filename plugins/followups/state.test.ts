// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { pluginStorage } from "../../src/lib/testing";
import { followups, setCounts, startCounts } from "./state.svelte";

const storage = () => pluginStorage("followups");

describe("the waits' counts at launch (#158, #162)", () => {
  beforeEach(() => localStorage.clear());

  it("start from the counts of the last run, so the sidebar row is there at once", () => {
    storage().set("counts", { count: 2, closed: 5 });
    startCounts(storage());
    expect([followups.count, followups.closed]).toEqual([2, 5]);
  });

  it("start from nothing without stored counts or with broken ones", () => {
    for (const stored of [undefined, "x", { count: "x", closed: -1 }]) {
      localStorage.clear();
      if (stored !== undefined) storage().set("counts", stored);
      startCounts(storage());
      expect([followups.count, followups.closed], JSON.stringify(stored)).toEqual([0, 0]);
    }
  });

  it("keep the counts they are given for the next launch", () => {
    setCounts(storage(), 1, 4);
    expect([followups.count, followups.closed]).toEqual([1, 4]);
    expect(storage().get("counts", null)).toEqual({ count: 1, closed: 4 });
  });

  it("take over the counts kept before ctx.storage, and leave no old key behind", () => {
    localStorage.setItem("depesha.followups.counts", JSON.stringify({ count: 2, closed: 5 }));
    startCounts(storage());
    expect([followups.count, followups.closed]).toEqual([2, 5]);
    expect(storage().get("counts", null)).toEqual({ count: 2, closed: 5 });
    expect(localStorage.getItem("depesha.followups.counts")).toBeNull();
  });
});
