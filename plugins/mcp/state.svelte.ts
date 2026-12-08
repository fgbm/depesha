import type { PluginContext } from "@depesha/plugin-api";
import type { Entry } from "./journal";

export interface Client {
  id: string;
  name: string;
  level: "read" | "write";
  accounts: string[];
  created_at: number;
  seen_at: number | null;
}

export interface McpView {
  status: "off" | "running" | "busy" | "failed";
  error: string | null;
  port: number;
  url: string;
  clients: Client[];
  journal: Entry[];
}

/** The server as the backend last reported it; null until the first answer. */
export const mcp = $state<{ view: McpView | null }>({ view: null });

export async function refresh(ctx: PluginContext) {
  mcp.view = await ctx.backend<McpView>("mcp_state");
}

/** Follows `mcp-changed`; a burst of events costs one read. Returns what stops it. */
export function watch(ctx: PluginContext): () => void {
  // `listen` hears the events sent to other windows too.
  if (!ctx.mail.main()) return () => {};
  let timer: ReturnType<typeof setTimeout> | null = null;
  ctx.onBackend("mcp-changed", () => {
    if (timer) return;
    timer = setTimeout(() => {
      timer = null;
      // The next event or the next time the page opens reads it again.
      refresh(ctx).catch(() => {});
    }, 300);
  });
  return () => {
    if (timer) clearTimeout(timer);
    timer = null;
  };
}
