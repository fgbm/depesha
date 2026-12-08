<script lang="ts">
  // The order of the mailbox's favourites in the sidebar (#199): the arrows and the Alt+↑/↓ of the
  // list of mailboxes. With one favourite there is nothing to move, and no row.
  import { tick } from "svelte";
  import { t } from "../../lib/i18n.svelte";
  import { app } from "../../lib/store.svelte";
  import { favourites, splitPath, type Favourite } from "../../lib/favourites.svelte";
  import { roleLabel } from "../../lib/format";
  import { groupFolders } from "../../lib/labels";
  import { labels } from "../../lib/labels.svelte";
  import { rooms } from "../../lib/room.svelte";
  import type { AccountView } from "../../lib/types";
  import SettingsRow from "../prefs/SettingsRow.svelte";
  import OrderArrows from "../OrderArrows.svelte";
  import { roleIcon, sidebarUi } from "../sidebar/sidebar.svelte";

  let { account }: { account: AccountView } = $props();

  let box = $state<HTMLElement>();
  const list = $derived(favourites.kept(account.id));
  /** The folders of the tree from top to bottom, the folded ones too. */
  const tree = $derived.by(() => {
    const g = groupFolders(sidebarUi.foldersOf(account), rooms.infos[account.id]?.namespaces ?? null);
    return [...g.mine, ...g.shared, ...g.others.flatMap((o) => o.folders)].map((f) => f.name);
  });
  const ordered = $derived(favourites.inTreeOrder(account.id, tree));

  function look(fav: Favourite) {
    if (fav.kind === "label") return { name: fav.name, path: "", gone: false, color: labels.of(account.id).find((l) => l.name === fav.name)?.color || "var(--muted)" };
    const folder = app.mailboxes.folder(account.id, fav.name);
    const { leaf, path } = splitPath(folder?.display_name ?? fav.display, folder?.delimiter ?? fav.delimiter);
    return { name: folder?.role ? roleLabel(folder.role) : leaf, path, gone: sidebarUi.listed(account) && !folder?.selectable, icon: roleIcon(folder?.role ?? null) };
  }

  /** The element keeps the focus as its row moves; an arrow that has come to the end gives it to the row. */
  async function move(fav: Favourite, by: -1 | 1, from: HTMLElement) {
    favourites.move(account.id, fav, by);
    await tick();
    (from.matches(":disabled") ? from.closest(".fav")?.querySelector<HTMLElement>(".row") : from)?.focus();
  }

  function onRowKey(e: KeyboardEvent & { currentTarget: HTMLElement }, fav: Favourite) {
    if (!e.altKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
    e.preventDefault();
    void move(fav, e.key === "ArrowUp" ? -1 : 1, e.currentTarget);
  }

  async function byTree() {
    const id = account.id;
    const before = list;
    const name = t("favourites.title");
    const undo = () => {
      favourites.reorder(id, before);
      app.ui.toast(t("settings.undone", { name }));
    };
    favourites.arrange(id, ordered);
    app.ui.toast(t("account.autosaved", { names: name }), false, { label: t("settings.undo"), run: undo });
    await tick();
    box?.querySelector<HTMLElement>(".row")?.focus();
  }
</script>

{#if list.length > 1}
  <SettingsRow id="acc-favourites" kind="field" label={t("favourites.title")} hint={t("favourites.orderHint")}>
    <div class="favourites" bind:this={box}>
      {#each list as fav, i (`${fav.kind}:${fav.name}`)}
        {@const it = look(fav)}
        <div class="fav">
          <OrderArrows name={it.name} first={i === 0} last={i === list.length - 1} move={(by, pressed) => move(fav, by, pressed)} />
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
          <div class="row" class:gone={it.gone} role="group" aria-label={it.name} tabindex="0" title={it.gone ? t("favourites.gone", { name: fav.display }) : undefined} onkeydown={(e) => onRowKey(e, fav)}>
            <span class="icon">{#if it.icon}<it.icon size={16} />{:else}<span class="swatch" style:background={it.color}></span>{/if}</span>
            <span class="name">{it.name}</span>
            {#if it.path}<span class="muted path">{it.path}</span>{/if}
          </div>
        </div>
      {/each}
      <button class="btn add" disabled={ordered.every((f, i) => f === list[i])} onclick={byTree}>{t("favourites.byTree")}</button>
    </div>
  </SettingsRow>
{/if}

<style>
  .favourites {
    flex: 1;
    min-width: 0;
  }

  .fav {
    display: flex;
    align-items: center;
    gap: 4px;
  }

  /* As a row of the list of mailboxes. */
  .row {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 10px;
    border-radius: 6px;
  }

  .row:hover,
  .row:focus-visible {
    background: var(--hover);
    outline: none;
  }

  .icon {
    flex: none;
    display: grid;
    place-items: center;
    width: 16px;
    color: var(--muted);
  }

  .swatch {
    width: 12px;
    height: 12px;
    border-radius: 3px;
  }

  .name,
  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .path {
    font-size: 12px;
  }

  .gone .name {
    color: var(--muted);
    text-decoration: line-through;
  }

  .add {
    margin-top: 10px;
  }
</style>
