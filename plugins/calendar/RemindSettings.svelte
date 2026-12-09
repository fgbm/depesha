<script lang="ts">
  import { Select, type PluginContext } from "@depesha/plugin-api";
  import { LEAD, LEADS } from "./remind";
  import { REMIND } from "./strings";

  let { ctx }: { ctx: PluginContext } = $props();

  const on = $derived(ctx.settings.get<boolean>("remind", true));
  const lead = $derived(ctx.settings.get<number>("lead", LEAD));
  const options = $derived(LEADS.map((n) => ({ value: n, label: ctx.plural(n, REMIND.minutes) })));
</script>

<label class="line">
  <input type="checkbox" checked={on} onchange={(e) => ctx.settings.set("remind", e.currentTarget.checked)} />
  <span>{ctx.t(REMIND.on)}</span>
</label>
<div class="line">
  <span>{ctx.t(REMIND.lead)}</span>
  <Select value={lead} {options} label={ctx.t(REMIND.lead)} disabled={!on} onchange={(n: number) => ctx.settings.set("lead", n)} />
</div>

<style>
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 8px 0;
    font-size: 13px;
  }
</style>
