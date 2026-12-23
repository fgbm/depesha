// The attachment viewer of the reading pane (#23): the shown file, its place among the
// letter's files and the way back to the letter. The state, the effects and the order are
// the component's of old; AttachmentViewer.svelte brings the markup and the wording of its
// buttons and toasts, so every `t("…")` of this view stays in a component.

import { api, asError } from "../../lib/api";
import { app } from "../../lib/store.svelte";
import type { AttachmentInfo, OpenedMessage } from "../../lib/types";

/** What the viewer needs from the pane that shows it: the wording of its toasts. */
export interface AttachmentViewerHost {
  /** A file went into the folder from the settings: the toast names it. */
  savedTo(name: string, dir: string): void;
  /** The folder is gone or closed to writing: the toast says so and offers another. */
  saveInFailed(message: string, again: () => void): void;
  /** A file went where the user picked: the toast names it. */
  saved(name: string): void;
  /** Every file of the letter went into a folder: the toast counts them and opens the folder. */
  savedAll(n: number, dir: string): void;
  /** The title of the dialog that picks where a file goes. */
  saveTitle(): string;
  /** The title of the dialog that picks the folder for every file. */
  saveAllTitle(): string;
}

/** The letter's files, minus the pictures drawn in its text. */
const filesOf = (msg: OpenedMessage) => msg.view.attachments.filter((a) => !(a.inline && a.content_id));

export class AttachmentViewerState {
  readonly msg = $derived(app.reader.opened);
  private readonly openId = $derived(this.msg?.row.id ?? null);
  /** The letter the viewer belongs to: null while the letter's text is shown. */
  viewingId = $derived.by<number | null>(() => {
    // Another letter opened: the viewer of the previous one closes. The id is read through
    // its own derived: the same letter loaded again is another object, but not another letter.
    void this.openId;
    return null;
  });
  /** Another letter of the conversation, whose file is shown; forgotten like `viewingId`. */
  private guest = $derived.by<OpenedMessage | null>(() => {
    void this.openId;
    return null;
  });
  /** The letter whose files the viewer shows: that guest, otherwise the open one. */
  readonly letter = $derived(this.viewingId !== null && this.guest?.row.id === this.viewingId ? this.guest : this.msg);
  readonly files = $derived(this.letter ? filesOf(this.letter) : []);
  readonly account = $derived(this.letter ? app.mailboxes.account(this.letter.row.account_id) : undefined);
  readonly saveDir = $derived(this.letter ? this.saveDirOf(this.letter) : "");
  /** The shown attachment's place among the files; the attachments row highlights it. */
  at = $state(0);
  /** The letter's place in the pane while an attachment is shown: it comes back as it was. */
  scrollBox = $state<HTMLElement | null>(null);
  private scrollBefore = 0;
  private host: AttachmentViewerHost;

  /** The viewer is open on this letter; the attachments row and the pane read it. */
  readonly viewing = $derived(this.viewingId !== null);

  constructor(host: AttachmentViewerHost) {
    this.host = host;
  }

  /** The folder attachments go to without asking: the mailbox's own, else the settings'. */
  saveDirOf(msg: OpenedMessage): string {
    return app.mailboxes.account(msg.row.account_id)?.attachments_dir?.trim() || app.settingsCtl.settings.attachments_dir?.trim() || "";
  }

  /** The row works as a switch: the shown attachment again takes back to the letter.
   *  `from` is a letter of the conversation; without it the open one. `place` is where to come
   *  back to, when the caller scrolled the pane on the way here. */
  viewAttachment(a: AttachmentInfo, from = this.msg, place?: number) {
    if (!this.msg || !from) return;
    const at = Math.max(0, filesOf(from).indexOf(a));
    if (this.viewingId === from.row.id && this.at === at) return this.closeViewer();
    if (this.viewingId === null) this.scrollBefore = place ?? this.scrollBox?.scrollTop ?? 0;
    this.guest = from.row.id === this.msg.row.id ? null : from;
    this.viewingId = from.row.id;
    this.at = at;
    if (this.scrollBox) this.scrollBox.scrollTop = 0;
  }

  closeViewer() {
    const id = this.viewingId;
    const index = this.files[this.at]?.index;
    this.viewingId = null;
    this.guest = null;
    queueMicrotask(() => {
      if (this.scrollBox) this.scrollBox.scrollTop = this.scrollBefore;
      // Focus goes back to the attachment the viewer ended on, in its own letter's strip;
      // a folded one, to «+N more»; with neither on screen, to the list of the thread's files.
      const strip = this.scrollBox?.querySelector<HTMLElement>(`[data-letter-files="${id}"]`);
      // A meeting's `.ics` has no chip in its strip: its card stands for it.
      const target =
        strip?.querySelector<HTMLElement>(`[data-file="${index}"] .file-name`) ??
        strip?.querySelector<HTMLElement>(".more") ??
        this.scrollBox?.querySelector<HTMLElement>("[data-thread-files]");
      target?.focus({ preventScroll: true });
    });
  }

  async openAttachment(a: AttachmentInfo, from = this.msg) {
    if (!from) return;
    try {
      await app.ui.track(api.attachmentOpen(from.row.id, a.index));
    } catch (e) {
      app.ui.fail(e);
    }
  }

  async saveAttachment(a: AttachmentInfo, from = this.msg) {
    if (!from) return;
    const dir = this.saveDirOf(from);
    if (!dir) return this.saveAttachmentAs(a, from);
    try {
      const path = await app.ui.track(api.attachmentSaveIn(from.row.id, a.index));
      this.host.savedTo(path.split(/[\\/]/).pop() ?? a.name, dir);
    } catch (e) {
      // The folder is gone or closed to writing: the error says so, the file goes elsewhere.
      this.host.saveInFailed(asError(e).message, () => this.saveAttachmentAs(a, from));
    }
  }

  async saveAttachmentAs(a: AttachmentInfo, from = this.msg) {
    if (!from) return;
    try {
      const path = await api.pickSaveFile(this.host.saveTitle(), a.name);
      if (!path) return;
      await app.ui.track(api.attachmentSave(from.row.id, a.index, path));
      this.host.saved(a.name);
    } catch (e) {
      app.ui.fail(e);
    }
  }

  async saveAll(from = this.msg) {
    if (!from) return;
    const saveDir = this.saveDirOf(from);
    try {
      // The folder from the settings is the backend's to find; another one is picked now.
      const dir = saveDir ? null : await api.pickFolder("save", this.host.saveAllTitle());
      if (!saveDir && !dir) return;
      const result = await app.ui.track(api.attachmentsSaveAll(from.row.id, dir));
      this.host.savedAll(result.saved, result.dir);
    } catch (e) {
      app.ui.fail(e);
    }
  }
}

/** The attachment viewer of the reading pane: the shown file, its place and the way back. */
export function useAttachmentViewer(host: AttachmentViewerHost): AttachmentViewerState {
  const viewer = new AttachmentViewerState(host);
  $effect(() => {
    app.reader.viewed = viewer.letter === viewer.msg ? null : viewer.letter;
    return () => (app.reader.viewed = null);
  });
  return viewer;
}
