import { beforeEach, describe, expect, it, vi } from "vitest";
import type { KeyCheck, KeyInfo, PluginContext } from "@depesha/plugin-api";
import { followKeys } from "./keys";

const ARCHIVE: KeyInfo = { id: "core.archive", title: "Архив", keys: ["e"], defaults: ["e"], scope: "main", group: "list", owner: "core", locked: false, changed: false };
const FREE: KeyCheck = { ok: { keys: ["g"], entry: ["g"], base: {} } };
const TAKEN: KeyCheck = { conflict: { key: "h", other: "snooze.open", otherTitle: "Отложить" } };

let handlers: Record<string, (p: unknown) => void> = {};
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => undefined);
const list = vi.fn((): KeyInfo[] => [ARCHIVE]);
const check = vi.fn((_id: string, _keys: string[]): KeyCheck => FREE);
const fail = vi.fn();
let main = true;

const ctxOf = () =>
  ({
    backend,
    fail,
    keys: { list, check },
    onBackend: (e: string, run: (p: unknown) => void) => (handlers[e] = run),
    mail: { main: () => main },
  }) as unknown as PluginContext;

beforeEach(() => {
  handlers = {};
  main = true;
  for (const m of [backend, list, check, fail]) m.mockClear();
});

describe("the keys an agent reads and changes", () => {
  it("answers the commands of the «Keys» page", async () => {
    followKeys(ctxOf());
    handlers["mcp-keys"]!({ ask: 3, op: "list" });
    await vi.waitFor(() => expect(backend).toHaveBeenCalledWith("mcp_keys", { ask: 3, answer: [ARCHIVE] }));
    expect(check).not.toHaveBeenCalled();
  });

  it("answers what giving a command the keys would do, as the window checks it", async () => {
    followKeys(ctxOf());
    handlers["mcp-keys"]!({ ask: 4, op: "check", command: "core.archive", keys: ["g"] });
    await vi.waitFor(() => expect(backend).toHaveBeenCalledWith("mcp_keys", { ask: 4, answer: FREE }));
    check.mockReturnValueOnce(TAKEN);
    handlers["mcp-keys"]!({ ask: 5, op: "check", command: "core.archive", keys: ["h"] });
    await vi.waitFor(() => expect(backend).toHaveBeenCalledWith("mcp_keys", { ask: 5, answer: TAKEN }));
    expect(check.mock.calls).toEqual([
      ["core.archive", ["g"]],
      ["core.archive", ["h"]],
    ]);
    expect(list).not.toHaveBeenCalled();
  });

  it("answers nothing when the window fails, and says so", async () => {
    const boom = new Error("no");
    list.mockImplementationOnce(() => {
      throw boom;
    });
    followKeys(ctxOf());
    handlers["mcp-keys"]!({ ask: 6, op: "list" });
    await vi.waitFor(() => expect(fail).toHaveBeenCalledWith(boom));
    expect(backend).not.toHaveBeenCalled();
  });

  it("is not made in the window of a letter", () => {
    main = false;
    followKeys(ctxOf());
    expect(handlers).toEqual({});
  });
});
