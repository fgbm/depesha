import { describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { weekEvents, type Week } from "./events";

const week: Week = { events: [], failed: [{ account_id: "a", error: { kind: "network", message: "нет связи" } }] };
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => week);
const ctx = { backend } as unknown as PluginContext;

describe("the meetings of a week", () => {
  it("asks the backend for the window in unix seconds and hands back its answer", async () => {
    await expect(weekEvents(ctx, 1_796_590_800, 1_797_195_600)).resolves.toBe(week);
    expect(backend).toHaveBeenCalledTimes(1);
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: 1_796_590_800, to: 1_797_195_600 });
  });
});
