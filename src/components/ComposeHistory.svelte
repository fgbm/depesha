<script lang="ts">
  import Undo from "@lucide/svelte/icons/undo-2";
  import Redo from "@lucide/svelte/icons/redo-2";
  import { TYPED } from "../lib/engine";
  import { i18n, t } from "../lib/i18n.svelte";
  import { findCommand, keyText } from "../lib/keymap";
  import type { MarkdownField } from "../lib/markdown/types";
  import { isMac } from "../lib/platform";
  import { shortcuts } from "../lib/shortcuts.svelte";

  let { field, disabled }: { field: HTMLTextAreaElement | MarkdownField | null; disabled: boolean } = $props();
  const resolved = $derived(shortcuts.resolved());
  const commands = $derived(shortcuts.commands());
  const redoKeys = isMac() ? ["Mod+Shift+z"] : ["Mod+y", "Mod+Shift+z"];
  let canUndo = $state(false);
  let canRedo = $state(false);
  let target: HTMLElement | null = null;
  let initial = "";
  // WebKit's undo stack spans the document. Stop at the first edit since another field changed.
  let native: { owner: HTMLElement; start: string; atStart: boolean; undone: number } | null = null;

  function title(label: string, keys: string[]) {
    const hint = keys
      .filter((key) => !findCommand(resolved, commands, [key], ["compose", "all"]))
      .map((key) => keyText(key, i18n.lang))
      .join(" / ");
    return hint ? `${label} (${hint})` : label;
  }

  function content(el: HTMLElement): string {
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) return el.value;
    const html = el.innerHTML;
    return html === "<br>" ? "" : html;
  }

  function markdown() {
    return target?.matches(".cm-content") && field && "canHistory" in field ? field : null;
  }

  export function track(el: EventTarget | null) {
    if (!(el instanceof HTMLElement) || !el.matches(TYPED)) return;
    target = el.matches("input.subject, .body-area textarea, .rich, .cm-content, .md-table-cell-text") ? el : null;
    if (target && target !== native?.owner && !markdown()) initial = content(target);
    refresh();
  }

  function changed(e: Event) {
    const el = e.target;
    if (!(el instanceof HTMLElement) || !el.matches(TYPED)) return;
    if (el !== target || el.matches(".cm-content")) {
      if (!native) return;
      native = null;
    } else {
      if (native?.owner !== el) native = { owner: el, start: initial, atStart: true, undone: 0 };
      const type = e instanceof InputEvent ? e.inputType : "";
      if (type === "historyUndo") {
        const value = content(el);
        // A keyboard undo can reach an earlier field. Only that step is known to belong to it.
        if (native.atStart) native.start = value;
        native.atStart = value === native.start;
        native.undone++;
      } else {
        native.atStart = false;
        native.undone = type === "historyRedo" ? Math.max(0, native.undone - 1) : 0;
      }
    }
    refresh();
  }

  export function refresh() {
    if (!target?.isConnected) target = null;
    if (!native?.owner.isConnected) native = null;
    const md = markdown();
    const owns = native?.owner === target;
    canUndo = md ? md.canHistory("undo") : owns && !native?.atStart && document.queryCommandEnabled("undo");
    canRedo = md ? md.canHistory("redo") : owns && !!native?.undone && document.queryCommandEnabled("redo");
  }

  function run(command: "undo" | "redo") {
    if (!target?.isConnected || disabled) return;
    const md = markdown();
    if (md) md.runHistory(command);
    else if (target === native?.owner) {
      target.focus();
      if (document.activeElement === target && document.queryCommandEnabled(command)) document.execCommand(command);
    }
    refresh();
  }
</script>

<svelte:document oninputcapture={changed} />

<span class="history">
  <button class="btn ghost icon" data-history="undo" aria-label={t("undo")} title={title(t("undo"), ["Mod+z"])}
    disabled={disabled || !canUndo} onmousedown={(e) => e.preventDefault()} onclick={() => run("undo")}><Undo size={15} /></button>
  <button class="btn ghost icon" data-history="redo" aria-label={t("redo")} title={title(t("redo"), redoKeys)}
    disabled={disabled || !canRedo} onmousedown={(e) => e.preventDefault()} onclick={() => run("redo")}><Redo size={15} /></button>
</span>

<style>
  .history {
    display: inline-flex;
  }

  .icon {
    padding: 5px 7px;
  }
</style>
