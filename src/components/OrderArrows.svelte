<script lang="ts">
  // The two arrows that move a row of a list: the mailboxes, the favourites of a mailbox.
  import ArrowUp from "@lucide/svelte/icons/arrow-up";
  import ArrowDown from "@lucide/svelte/icons/arrow-down";
  import { t } from "../lib/i18n.svelte";

  let { name, first, last, move }: { name: string; first: boolean; last: boolean; move: (by: -1 | 1, pressed: HTMLElement) => void } = $props();
</script>

<div class="order">
  <button class="arrow" disabled={first} onclick={(e) => move(-1, e.currentTarget)} title={t("accounts.up")} aria-label={`${t("accounts.up")}: ${name}`}><ArrowUp size={12} /></button>
  <button class="arrow" disabled={last} onclick={(e) => move(1, e.currentTarget)} title={t("accounts.down")} aria-label={`${t("accounts.down")}: ${name}`}><ArrowDown size={12} /></button>
</div>

<style>
  .order {
    display: flex;
    flex-direction: column;
  }

  .arrow {
    display: grid;
    place-items: center;
    padding: 0 2px;
    border: none;
    border-radius: 4px;
    background: none;
    color: var(--muted);
    cursor: pointer;
  }

  .arrow:hover:not(:disabled) {
    background: var(--hover);
    color: var(--ink);
  }

  .arrow:disabled {
    opacity: 0.35;
    cursor: default;
  }
</style>
