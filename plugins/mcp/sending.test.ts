import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { followSends, type SendAsk } from "./sending";
import { say } from "./fixtures";

let handlers: Record<string, (p: unknown) => void> = {};
let stored: Record<string, unknown> = {};
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => undefined);
const sendDraft = vi.fn();
const fail = vi.fn();
const toast = vi.fn();
let main = true;

const ctx = {
  ...say,
  backend,
  fail,
  toast,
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
  for (const m of [backend, sendDraft, fail, toast]) m.mockReset();
  sendDraft.mockResolvedValue({ at: 1_700_000_060, to: ["anna@example.org", "petr@example.com"] });
});

describe("a letter the user allowed an agent to send", () => {
  it("is queued with the delay set and the agent's name, and the agent hears when it leaves", async () => {
    stored = { sendDelay: 90 };
    await allowed();
    expect(sendDraft).toHaveBeenCalledWith({ id: 9, message_id: "m9" }, { delaySecs: 90, by: "Claude Code" });
    expect(backend).toHaveBeenCalledWith("mcp_sent", { ask: 7, at: 1_700_000_060, to: ["anna@example.org", "petr@example.com"] });
    expect(fail).not.toHaveBeenCalled();
  });

  it("waits a minute at least and a day at most, whatever is stored", async () => {
    for (const [kept, secs] of [[5, 60], ["soon", 60], [1e12, 86400]] as const) {
      stored = { sendDelay: kept };
      backend.mockClear();
      await allowed();
      expect(sendDraft).toHaveBeenLastCalledWith(ALLOWED.copy, { delaySecs: secs, by: "Claude Code" });
    }
  });

  it("tells the agent it did not go, and the user why", async () => {
    const why = { kind: "not-found", message: "Черновик открыт в окне" };
    sendDraft.mockRejectedValue(why);
    await allowed();
    expect(backend).toHaveBeenCalledWith("mcp_sent", { ask: 7, at: null, to: null });
    expect(fail).toHaveBeenCalledWith(why);
  });

  it("is not followed in a window of one letter", () => {
    main = false;
    followSends(ctx);
    expect(handlers["mcp-send"]).toBeUndefined();
    expect(handlers["mcp-unmade"]).toBeUndefined();
  });
});

describe("a yes that came to nothing", () => {
  it("tells the user the letter did not go, or nothing was deleted, because it changed meanwhile", () => {
    followSends(ctx);
    for (const kind of ["send_draft", "delete_drafts", "delete_forever"]) handlers["mcp-unmade"]!({ client: "Codex", kind });
    expect(toast.mock.calls).toEqual([
      ["Письмо Codex не отправлено: черновик изменился, пока вы решали"],
      ["Codex ничего не удалил: письма изменились, пока вы решали"],
      ["Codex ничего не удалил: письма изменились, пока вы решали"],
    ]);
    expect(backend).not.toHaveBeenCalled();
  });
});

describe("a yes about a mailbox that came to nothing", () => {
  it("tells the user the agent did nothing because the mailbox changed meanwhile", () => {
    followSends(ctx);
    for (const kind of ["remove_mailbox", "change_sign_in"]) handlers["mcp-unmade"]!({ client: "Codex", kind, email: "ivan@example.com" });
    expect(toast.mock.calls).toEqual([
      ["Codex ничего не сделал: ящик ivan@example.com изменился, пока вы решали"],
      ["Codex ничего не сделал: ящик ivan@example.com изменился, пока вы решали"],
    ]);
  });
});
