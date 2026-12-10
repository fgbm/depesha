<script lang="ts">
  // The menu of the key «y»: the three answers to the invitation of the letter, picked with the
  // arrows and Enter, or with 1, 2, 3. A plugin opens it for a letter it shows (`openAnswerMenu`).
  import { untrack } from "svelte";
  import Check from "@lucide/svelte/icons/check";
  import CircleQuestionMark from "@lucide/svelte/icons/circle-question-mark";
  import X from "@lucide/svelte/icons/x";
  import Popover from "./Popover.svelte";
  import { meetingAnswers } from "../lib/meetingAnswers.svelte";
  import { t } from "../lib/i18n.svelte";
  import type { Answer } from "../lib/types";

  const ANSWERS: Answer[] = ["accepted", "tentative", "declined"];

  let first = $state<HTMLButtonElement | null>(null);

  // The menu's element goes with every way of closing: the focus left in it goes back where it was.
  const close = () => meetingAnswers.close(first?.parentElement);
  const pick = (answer: Answer) => meetingAnswers.pick(answer, first?.parentElement);

  // The menu is placed and shown a frame after it opens, and a hidden button takes no focus.
  $effect(() => {
    const button = first;
    if (!button) return;
    const frame = requestAnimationFrame(() => button.focus({ preventScroll: true }));
    return () => cancelAnimationFrame(frame);
  });

  /** The keys the menu and its buttons answer themselves. */
  const OWN = ["ArrowDown", "ArrowUp", "Home", "End", "Enter", " ", "Escape", "Tab", "Shift"];

  // The menu takes the keyboard: a key of the list would change the letter under it, and a digit
  // typed into a field opened over it would send an answer.
  function onKey(e: KeyboardEvent) {
    if (!meetingAnswers.menu || OWN.includes(e.key)) return;
    if (e.ctrlKey || e.metaKey || e.altKey) return close();
    e.preventDefault();
    e.stopPropagation();
    const answer = ANSWERS[["1", "2", "3"].indexOf(e.key)];
    if (answer) pick(answer);
  }
</script>

<svelte:window onkeydowncapture={onKey} />

{#if meetingAnswers.menu}
  <!-- Read once: the menu goes away when it is closed, and its anchor with it. -->
  {@const at = untrack(() => meetingAnswers.menu!.at)}
  <Popover bind:open={() => meetingAnswers.menu !== null, (v) => !v && close()} {at}>
    <button class="mi" bind:this={first} onclick={() => pick("accepted")}><Check size={15} /> {t("cal.accept")}<span class="hint">1</span></button>
    <button class="mi" onclick={() => pick("tentative")}><CircleQuestionMark size={15} /> {t("cal.tentative")}<span class="hint">2</span></button>
    <button class="mi" onclick={() => pick("declined")}><X size={15} /> {t("cal.decline")}<span class="hint">3</span></button>
  </Popover>
{/if}
