import type { Plugin } from "@depesha/plugin-api";
import McpSettings from "./McpSettings.svelte";
import Question from "./Question.svelte";
import { followDrafts } from "./drafts";
import { followKeys } from "./keys";
import { followSends } from "./sending";
import { mcp, refresh, watch } from "./state.svelte";
import { S } from "./strings";
import { follow } from "./toasts";

export default {
  manifest: { id: "mcp", name: S.name, description: S.about, defaultOff: true },
  activate(ctx) {
    ctx.ui.settingsSection({ title: () => ctx.t(S.section), component: McpSettings, props: { ctx } });
    follow(ctx);
    followDrafts(ctx);
    followKeys(ctx);
    followSends(ctx);
    if (ctx.mail.main()) {
      ctx.ui.overlay({ component: Question, props: { ctx } });
      // The server starts with the app, before this window listens: a question may be waiting already.
      refresh(ctx).catch(() => {});
    }
    const stop = watch(ctx);
    return () => {
      stop();
      // A question left from before the switch-off must not show when the plugin is on again.
      mcp.view = null;
    };
  },
} satisfies Plugin;
