import type { PluginContext } from "@depesha/plugin-api";

// What `mcp-keys` carries. Only the main window knows the commands, so the backend asks it and waits for `mcp_keys`.
export type KeysAsk = { ask: number; op: "list" } | { ask: number; op: "check"; command: string; keys: string[] };

async function answer(ctx: PluginContext, a: KeysAsk): Promise<void> {
  const answer = a.op === "list" ? ctx.keys.list() : ctx.keys.check(a.command, a.keys);
  await ctx.backend("mcp_keys", { ask: a.ask, answer });
}

// Main window only. A failure answers nothing: the backend stops waiting and tells the agent.
export function followKeys(ctx: PluginContext) {
  if (!ctx.mail.main()) return;
  ctx.onBackend("mcp-keys", (payload) => {
    void answer(ctx, payload as KeysAsk).catch((e: unknown) => ctx.fail(e));
  });
}
