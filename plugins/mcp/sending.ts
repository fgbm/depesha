import type { PluginContext } from "@depesha/plugin-api";
import { sendDelay } from "./state.svelte";
import { S } from "./strings";

// What `mcp-send` carries: the user allowed question `ask`.
export interface SendAsk {
  ask: number;
  client: string;
  account_id: string;
  copy: { id: number; message_id: string };
}

// What `mcp-unmade` carries: the user allowed it, but the letters changed meanwhile and nothing was done.
export interface Unmade {
  client: string;
  kind: "send_draft" | "delete_drafts" | "delete_forever";
}

async function send(ctx: PluginContext, a: SendAsk): Promise<void> {
  let at: number | null = null;
  let to: string[] | null = null;
  try {
    ({ at, to } = await ctx.mail.sendDraft(a.copy, { delaySecs: sendDelay(ctx), by: a.client }));
  } catch (e) {
    // The user has just allowed it, so they hear why it did not go.
    ctx.fail(e);
  }
  await ctx.backend("mcp_sent", { ask: a.ask, at, to });
}

/** Queues the letters the user allowed an agent to send, and says when a yes came to nothing. Main window only. */
export function followSends(ctx: PluginContext) {
  if (!ctx.mail.main()) return;
  ctx.onBackend("mcp-send", (payload) => {
    void send(ctx, payload as SendAsk).catch((e: unknown) => ctx.fail(e));
  });
  ctx.onBackend("mcp-unmade", (payload) => {
    const u = payload as Unmade;
    ctx.toast(ctx.t(u.kind === "send_draft" ? S.unmadeSend : S.unmadeDelete, { client: u.client }));
  });
}
