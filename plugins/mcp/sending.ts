import type { PluginContext } from "@depesha/plugin-api";
import { sendDelay } from "./state.svelte";

// What `mcp-send` carries: the user allowed question `ask`.
export interface SendAsk {
  ask: number;
  client: string;
  account_id: string;
  copy: { id: number; message_id: string };
}

async function send(ctx: PluginContext, a: SendAsk): Promise<void> {
  let at: number | null = null;
  try {
    ({ at } = await ctx.mail.sendDraft(a.copy, { delaySecs: sendDelay(ctx), by: a.client }));
  } catch (e) {
    // The user has just allowed it, so they hear why it did not go.
    ctx.fail(e);
  }
  await ctx.backend("mcp_sent", { ask: a.ask, at });
}

/** Queues the letters the user allowed an agent to send. Main window only. */
export function followSends(ctx: PluginContext) {
  if (!ctx.mail.main()) return;
  ctx.onBackend("mcp-send", (payload) => {
    void send(ctx, payload as SendAsk).catch((e: unknown) => ctx.fail(e));
  });
}
