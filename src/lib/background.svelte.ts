// Work in the background (#4): the questions the main window asks for the backend —
// when it is closed (decisions, frames 1 and 3А) and when the app quits with letters
// waiting for their time (9А) — the tray menu's errands, and letters that missed
// their time (the toast of 9Б). The window itself only hides: its page keeps the
// mail rules and plugins running.

import type { ActionRunner } from "./actions.svelte";
import type { ComposeManager } from "./composes.svelte";
import type { SettingsController } from "./settings.svelte";
import type { UiController } from "./ui.svelte";
import type { SelectionController } from "./selection.svelte";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { t, tn } from "./i18n.svelte";
import { when } from "./later";
import { meetingAnswers } from "./meetingAnswers.svelte";
import { arrivals, type ArrivalsHost, type NotificationOpen } from "./arrivals.svelte";
import type { View } from "./list.svelte";

/** What the background needs from the app store. */
export interface BackgroundHost extends ArrivalsHost {
  readonly compose: Pick<ComposeManager, "newMessage" | "editDraft">;
  readonly settingsCtl: Pick<SettingsController, "patchSettings">;
  readonly ui: Pick<UiController, "choose" | "confirmation" | "fail" | "openSettings" | "settingsOpen" | "tasksOpen" | "toast">;
  readonly selection: Pick<SelectionController, "select" | "setView">;
}

/** Letters late are worth a longer look than the usual toast. */
const MISSED_MS = 15000;

/** A letter waiting for its time, as the backend names it when the app quits. */
interface Due {
  subject: string;
  at: number;
}

/** Subscribes the main window to what the backend asks of it; nothing said meanwhile is lost. */
export function listenBackground(host: BackgroundHost) {
  const subscribed = [
    listen<{ no_tray: boolean }>("close-asked", (e) => void askClose(host, e.payload.no_tray)),
    listen<{ letters: Due[]; answers: string[] }>("quit-asked", (e) => void askQuit(host, e.payload.letters, e.payload.answers)),
    listen<{ action: string; account_id?: string | null }>("tray-action", (e) => trayAction(host, e.payload.action, e.payload.account_id)),
    listen("outbox-missed", () => void tellMissed(host)),
    listen("meeting-answers-unsent", () => void meetingAnswers.tellUnsent()),
    listen<NotificationOpen>("notification-open", (e) => void arrivals.open(host, e.payload)),
  ];
  return subscribed;
}

/** Ctrl+Q: quits for real; the backend asks first when letters wait for their time. */
export function quitApp() {
  // Quitting is best effort: a failing request leaves the app running, which is visible.
  api.appQuit(false).catch(() => {});
}

/** Tells the backend whether a quit must ask this window first; the next change tells again. */
export function tellUnsaved(host: { readonly compose: Pick<ComposeManager, "unsaved">; readonly ui: Pick<UiController, "settingsTyping">; readonly actions: Pick<ActionRunner, "ending"> }) {
  // A lost call is mended by the next one. An offer to undo with work at its end counts: a quit that did not ask the window would drop that work.
  api.composeUnsaved(host.compose.unsaved || host.ui.settingsTyping || host.actions.ending).catch(() => {});
}

/** The close button: keep working in the background or quit, remembered unless untold. */
async function askClose(host: BackgroundHost, noTray: boolean) {
  const { answer, checked } = await host.ui.choose(
    noTray
      ? {
          title: t("bg.noTray.title"),
          text: t("bg.noTray.text"),
          check: { label: t("bg.noTray.dontAsk"), checked: false },
          okLabel: t("bg.noTray.ok"),
          cancelLabel: t("bg.quit"),
        }
      : {
          title: t("bg.close.title"),
          text: t("bg.close.text"),
          check: { label: t("bg.close.remember"), checked: true },
          note: t("bg.close.note"),
          okLabel: t("bg.close.ok"),
          cancelLabel: t("bg.quit"),
        },
  );
  // Esc or a click beside the dialog: the window stays as it is.
  if (answer === null) return;
  if (checked) {
    // A patch of the two fields, not the whole settings from memory: what the tray or
    // another window wrote meanwhile is not rolled back.
    const patch: Record<string, unknown> = { close_action: answer ? "background" : "quit" };
    if (answer && noTray) patch.background_without_tray = true;
    await host.settingsCtl.patchSettings(patch).catch((e) => host.ui.fail(e));
  }
  if (answer) await api.windowHide().catch((e) => host.ui.fail(e));
  else await api.appQuit(false).catch((e) => host.ui.fail(e));
}

/** Quitting would hold back letters due within a day and answers to invitations (their subjects): say which, quit or stay in the background. */
async function askQuit(host: BackgroundHost, letters: Due[], answers: string[]) {
  const why: string[] = [];
  if (letters.length) why.push(tn("bg.quitAsk.text", letters.length, { n: letters.length }));
  if (answers.length) why.push(tn("bg.quitAsk.answers", answers.length, { n: answers.length }));
  const { answer } = await host.ui.choose({
    title: t("bg.quitAsk.title"),
    text: why.join(" "),
    items: [
      ...letters.map((l) => t("bg.quitAsk.item", { subject: l.subject || t("noSubject"), when: when(l.at) })),
      ...answers.map((subject) => t("bg.quitAsk.answer", { subject: subject || t("noSubject") })),
    ],
    okLabel: t("bg.quit"),
    cancelLabel: t("bg.close.ok"),
  });
  if (answer === true) await api.appQuit(true).catch((e) => host.ui.fail(e));
  else if (answer === false) await api.windowHide().catch((e) => host.ui.fail(e));
}

/** An errand from the tray menu; the backend has brought the window forward already. */
function trayAction(host: BackgroundHost, action: string, accountId?: string | null) {
  if (action === "compose") host.compose.newMessage();
  else if (action === "unread") void host.selection.setView({ kind: "unified", role: "inbox", unread: true } satisfies View);
  else if (action === "account" && accountId) host.ui.openSettings(`account:${accountId}`);
}

/** A toast click while Depesha was closed: the backend kept the `depesha://` URL for the
 * window that just started. Asked once, as the missed letters are. */
export async function takePendingOpen(host: BackgroundHost) {
  // Asked once at start: a link that cannot be taken opens nothing, as if it was never clicked.
  const open = await api.deepLinkTake().catch(() => null);
  if (open) await arrivals.open(host, open);
}

/** The notice may be older than an attempt of one of the letters, after which it may have left. */
async function sendMissed(host: BackgroundHost, ids: number[]) {
  try {
    const unsure = (await api.outbox()).filter((x) => x.possibly_sent).map((x) => x.id);
    await Promise.all(ids.filter((id) => !unsure.includes(id)).map((id) => api.outboxRetry(id)));
  } catch (e) {
    host.ui.fail(e);
  }
}

/** Letters that missed their time wait in the outbox: one toast offers to send them now.
 * Asked again once the window started, in its language: held back before it listened. */
export async function tellMissed(host: BackgroundHost) {
  // Asked again once the window started; a failing outbox read offers nothing, the letters stay in the outbox.
  const ids = (await api.outboxMissed().catch(() => null)) ?? [];
  if (!ids.length) return;
  host.ui.toast(
    tn("bg.missed", ids.length, { n: ids.length }),
    false,
    {
      label: t("bg.sendNow"),
      run: () => void sendMissed(host, ids),
    },
    MISSED_MS,
  );
}
