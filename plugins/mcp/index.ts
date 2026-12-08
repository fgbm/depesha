import type { Plugin } from "@depesha/plugin-api";
import McpSettings from "./McpSettings.svelte";
import { followDrafts } from "./drafts";
import { watch } from "./state.svelte";
import { S } from "./strings";
import { follow } from "./toasts";

export default {
  manifest: { id: "mcp", name: S.name, description: S.about, defaultOff: true },
  activate(ctx) {
    ctx.ui.settingsSection({ title: () => ctx.t(S.section), component: McpSettings, props: { ctx } });
    follow(ctx);
    followDrafts(ctx);
    return watch(ctx);
  },
} satisfies Plugin;
