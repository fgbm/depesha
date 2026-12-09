import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { followSends, type SendAsk } from "./sending";

let handlers: Record<string, (p: unknown) => void> = {};
let stored: Record<string, unknown> = {};
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => undefined);
const sendDraft = vi.fn();
const fail = vi.fn();
let main = true;

const ctx = {
  backend,
  fail,
  onBackend: (e: string, run: (p: unknown) => void) => (handlers[e] = run),
  settings: { get: <T>(key: string, fallback: T): T => (key in stored ? (stored[key] as T) : fallback), set: () => {} },
  mail: { main: () => main, sendDraft },
} as unknown as PluginContext;

const ALLOWED: SendAsk = { ask: 7, client: "Claude Code", account_id: "a", copy: { id: 9, message_id: "m9" } };

async function allowed(a: SendAsk = ALLOWED) {
  followSends(ctx);
  handlers["mcp-send"]!(a);
  await vi.waitFor(() => expect(backend).toHaveBeenCalled());
}

beforeEach(() => {
  handlers = {};
  stored = {};
  main = true;
  for (const m of [backend, sendDraft, fail]) m.mockReset();
  sendDraft.mockResolvedValue({ at: 1_700_000_060 });
});

describe("a letter the user allowed an agent to send", () => {
  it("is queued with the delay set and the agent's name, and the agent hears when it leaves", async () => {
    stored = { sendDelay: 90 };
    await allowed();
    expect(sendDraft).toHaveBeenCalledWith({ id: 9, message_id: "m9" }, { delaySecs: 90, by: "Claude Code" });
    expect(backend).toHaveBeenCalledWith("mcp_sent", { ask: 7, at: 1_700_000_060 });
    expect(fail).not.toHaveBeenCalled();
  });

  it("waits a minute at least, whatever is stored", async () => {
    stored = { sendDelay: 5 };
    await allowed();
    expect(sendDraft).toHaveBeenLastCalledWith(ALLOWED.copy, { delaySecs: 60, by: "Claude Code" });
    backend.mockClear();
    stored = { sendDelay: "soon" };
    await allowed();
    expect(sendDraft).toHaveBeenLastCalledWith(ALLOWED.copy, { delaySecs: 60, by: "Claude Code" });
  });

  it("tells the agent it did not go, and the user why", async () => {
    const why = { kind: "not-found", message: "Черновик открыт в окне" };
    sendDraft.mockRejectedValue(why);
    await allowed();
    expect(backend).toHaveBeenCalledWith("mcp_sent", { ask: 7, at: null });
    expect(fail).toHaveBeenCalledWith(why);
  });

  it("is not followed in a window of one letter", () => {
    main = false;
    followSends(ctx);
    expect(handlers["mcp-send"]).toBeUndefined();
  });
});
