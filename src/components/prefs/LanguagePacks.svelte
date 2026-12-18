<script lang="ts">
  // The installed language packs (#3) under the choice of the language: each with its share of
  // translated strings and «Remove», and «Install language pack…» from a file the user picks.
  import { t } from "../../lib/i18n.svelte";
  import { accept, languagePacks } from "../../lib/langpacks.svelte";
  import { app } from "../../lib/store.svelte";
  import { api } from "../../lib/api";
  import type { LanguagePackInfo } from "../../lib/generated/types";

  let busy = $state(false);
  let shares = $state<Record<string, number>>({});

  async function load() {
    try {
      await languagePacks.refresh();
      const read = await Promise.all(languagePacks.list.filter((p) => !p.problem).map((p) => api.languagePack(p.id)));
      const share = (a: { translated: number; total: number }) => Math.floor((a.translated / a.total) * 100);
      shares = Object.fromEntries(read.flatMap((p) => (p ? [[p.id, share(accept(p))]] : [])));
    } catch (e) {
      app.ui.fail(e);
    }
  }

  load();

  async function run(work: () => Promise<string | null>, done: string) {
    busy = true;
    try {
      const name = await work();
      if (name === null) return;
      await load();
      app.ui.toast(t(done === "installed" ? "toast.languagePackInstalled" : "toast.languagePackRemoved", { name }));
    } catch (e) {
      app.ui.fail(e);
    } finally {
      busy = false;
    }
  }

  const install = () =>
    run(async () => {
      const path = await api.pickLanguagePack(t("settings.languagePackPick"));
      return path ? (await api.languagePackInstall(path)).name : null;
    }, "installed");

  const remove = (pack: LanguagePackInfo) =>
    run(async () => {
      await api.languagePackRemove(pack.id);
      return pack.name;
    }, "removed");

  const details = (pack: LanguagePackInfo) =>
    pack.problem ??
    [pack.version, pack.author, pack.id in shares ? t("settings.languagePackShare", { percent: shares[pack.id] }) : null]
      .filter(Boolean)
      .join(" · ");
</script>

{#if languagePacks.list.length}
  <div class="list">
    {#each languagePacks.list as pack (pack.id)}
      <div class="row">
        <span lang={pack.locale}>{pack.name}</span>
        <span class:muted={!pack.problem} class:problem={pack.problem}>{details(pack)}</span>
        <button type="button" class="btn ghost small" disabled={busy} onclick={() => remove(pack)}>{t("settings.languagePackRemove")}</button>
      </div>
    {/each}
  </div>
{:else}
  <p class="muted note">{t("settings.languagePacksNone")}</p>
{/if}
<button type="button" class="btn ghost small" disabled={busy} onclick={install}>{t("settings.languagePackInstall")}</button>

<style>
  /* The row lays out its controls as a wrapping flex line; the full width puts the button below. */
  .note,
  .list {
    width: 100%;
  }

  .note {
    margin: 0 0 8px;
    font-size: 12px;
  }

  .list {
    margin: 0 0 10px;
  }

  .problem {
    color: var(--bad);
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.5fr) auto;
    gap: 12px;
    align-items: center;
    padding: 5px 0;
    border-bottom: 1px solid var(--line);
  }
</style>
