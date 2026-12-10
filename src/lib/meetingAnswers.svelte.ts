// Answers to meeting invitations: the ones the backend has told about, the giving of an answer
// with its undo, and the menu of the key. The open letter, a letter unfolded in the conversation
// and a letter's own window all read the same map, so none of them re-reads the letter.

import { SvelteMap } from "svelte/reactivity";
import { api } from "./api";
import { t, type Key } from "./i18n.svelte";
import { app } from "./store.svelte";
import type { Anchor } from "./anchor";
import type { Answer, MessageRow, Notice } from "./types";

export type Invitation = Pick<MessageRow, "account_id" | "message_id">;

const keyOf = (r: Invitation) => `${r.account_id}\u0000${r.message_id ?? ""}`;

class MeetingAnswers {
  private told = new SvelteMap<string, Answer | null>();
  /** Withdraws the undo on offer for a letter: its next answer has an undo of its own. */
  private offers = new Map<string, () => void>();
  /** The menu of the key: where it hangs and the letter it answers; null when closed. */
  menu = $state<{ at: Anchor; row: Invitation } | null>(null);

  /** The answer that stands for the letter: the last one told, otherwise the one the letter was read with. */
  answerOf(row: Invitation, notice: Pick<Notice, "answer">): Answer | null {
    const k = keyOf(row);
    return this.told.has(k) ? (this.told.get(k) ?? null) : notice.answer;
  }

  /** The backend says the answer that stands may have changed. */
  heard(p: { account_id: string; message_id: string; answer: Answer | null }) {
    this.told.set(keyOf(p), p.answer);
  }

  async give(row: Invitation, answer: Answer) {
    const id = row.message_id;
    if (!id) return;
    try {
      const secs = await app.ui.track(api.meetingAnswer(row.account_id, id, answer));
      const text = t(`cal.done.${answer}` as Key);
      this.offers.get(keyOf(row))?.();
      if (secs > 0) this.offers.set(keyOf(row), app.actions.offer(text, () => api.meetingAnswerCancel(row.account_id, id), secs * 1000));
      else app.ui.toast(text);
    } catch (e) {
      app.ui.fail(e);
    }
  }

  /** The answers that did not go: the backend keeps them until this window is in front. */
  async tellUnsent() {
    // Not read now, they are told the next time the window comes to the front.
    const unsent = (await api.meetingAnswersUnsent().catch(() => null)) ?? [];
    for (const u of unsent) {
      const subject = u.subject || t("noSubject");
      const text = u.unsure ? t("cal.unsure", { subject }) : t("cal.notSent", { subject, error: u.error });
      app.ui.toast(text, true, u.retry ? { label: t("retry"), run: () => void this.give(u, u.answer) } : undefined);
    }
  }

  /** Opens the menu for the letter the pane shows now, when it is an invitation this mailbox can answer. */
  openMenu(at: Anchor) {
    const opened = app.reader.opened;
    if (!opened?.view.calendar?.answerable || !opened.row.message_id) return;
    // `opened` is the previous letter until the next one arrives, and a key may have moved the selection already.
    // A plugin's page stands in place of the pane, which may still hold a letter.
    if (!app.reader.showsLetter || app.list.view.kind === "page") return;
    const ids = app.selection.selectedIds();
    if (ids.length !== 1 || ids[0] !== opened.row.id) return;
    this.openFor(opened.row, at);
  }

  /** Opens the menu for a letter a plugin shows instead: the invitation of a meeting in the calendar. */
  openFor(row: Invitation, at: Anchor) {
    this.menu = { at, row };
  }

  close() {
    this.menu = null;
  }

  pick(answer: Answer) {
    const row = this.menu?.row;
    this.menu = null;
    if (row) void this.give(row, answer);
  }
}

export const meetingAnswers = new MeetingAnswers();
