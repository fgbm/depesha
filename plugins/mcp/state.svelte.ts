import type { PluginContext, Text } from "@depesha/plugin-api";
import type { Entry } from "./journal";
import { S } from "./strings";

export type Right = "read" | "order" | "drafts";

// The order of the form; the backend lists a client's rights in the same order.
export const RIGHTS: { id: Right; name: Text; note: Text }[] = [
  { id: "read", name: S.rightRead, note: S.rightReadNote },
  { id: "order", name: S.rightOrder, note: S.rightOrderNote },
  { id: "drafts", name: S.rightDrafts, note: S.rightDraftsNote },
];

// Only the first letter goes down: a group name may hold a proper noun.
export function rightsLine(ctx: PluginContext, rights: readonly Right[]): string {
  return RIGHTS.filter((g) => rights.includes(g.id))
    .map((g, i) => {
      const name = ctx.t(g.name);
      return i === 0 ? name : name.charAt(0).toLocaleLowerCase(ctx.lang()) + name.slice(1);
    })
    .join(", ");
}

export interface Client {
  id: string;
  name: string;
  rights: Right[];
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
