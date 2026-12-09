import { describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { eventsBetween, type Span } from "./events";

const span: Span = { events: [], failed: [{ account_id: "a", error: { kind: "network", message: "нет связи" } }] };
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => span);
const ctx = { backend } as unknown as PluginContext;

describe("the meetings of a span of time", () => {
  it("asks the backend for the window in unix seconds and hands back its answer", async () => {
    await expect(eventsBetween(ctx, 1_796_590_800, 1_797_195_600)).resolves.toBe(span);
    expect(backend).toHaveBeenCalledTimes(1);
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: 1_796_590_800, to: 1_797_195_600 });
  });
});
