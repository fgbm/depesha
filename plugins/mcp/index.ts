import type { Plugin } from "@depesha/plugin-api";
import McpSettings from "./McpSettings.svelte";
import { watch } from "./state.svelte";
import { S } from "./strings";

export default {
  manifest: { id: "mcp", name: S.name, description: S.about, defaultOff: true },
  activate(ctx) {
    ctx.ui.settingsSection({ title: () => ctx.t(S.section), component: McpSettings, props: { ctx } });
    return watch(ctx);
  },
} satisfies Plugin;
