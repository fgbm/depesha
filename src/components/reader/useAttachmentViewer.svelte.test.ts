// @vitest-environment jsdom
// The viewer of an attachment belongs to the letter it was opened on: another letter opened
// closes it, and the first letter opened again shows its text, not the old attachment.
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));

import { flushSync } from "svelte";
import { app } from "../../lib/store.svelte";
import { api, settings } from "../../lib/testing";
import type { OpenedMessage } from "../../lib/types";
import { AttachmentViewerState, type AttachmentViewerHost } from "./useAttachmentViewer.svelte";

const letter = (id: number) => ({ row: { id, account_id: "a" }, view: { attachments: [] } }) as unknown as OpenedMessage;

let stop = () => {};
afterEach(() => {
  stop();
  app.reader.opened = null;
});

describe("the attachment viewer", () => {
  it("closes when another letter opens, and stays closed when the first one comes back", () => {
    app.reader.opened = letter(1);
    let state!: AttachmentViewerState;
    stop = $effect.root(() => {
      state = new AttachmentViewerState({} as AttachmentViewerHost);
    });
    state.viewingId = 1;
    flushSync();
    expect(state.viewing).toBe(true);
    app.reader.opened = letter(2);
    flushSync();
    expect(state.viewing).toBe(false);
    app.reader.opened = letter(1);
    flushSync();
    expect(state.viewing).toBe(false);
  });

  it("stays open while the same letter is read again", () => {
    app.reader.opened = letter(1);
    let state!: AttachmentViewerState;
    stop = $effect.root(() => {
      state = new AttachmentViewerState({} as AttachmentViewerHost);
    });
    state.viewingId = 1;
    app.reader.opened = letter(1);
    flushSync();
    expect(state.viewing).toBe(true);
  });

  it("keeps what was written while nothing read it, for the reader that comes later", () => {
    app.reader.opened = letter(1);
    let state!: AttachmentViewerState;
    const seen: boolean[] = [];
    let drop = () => {};
    stop = $effect.root(() => {
      state = new AttachmentViewerState({} as AttachmentViewerHost);
      drop = $effect.root(() => {
        $effect(() => void seen.push(state.viewing));
      });
    });
    flushSync();
    drop();
    state.viewingId = 1;
    flushSync();
    const late = $effect.root(() => {
      $effect(() => void seen.push(state.viewing));
    });
    flushSync();
    late();
    expect(seen).toEqual([false, true]);
    expect(state.viewing).toBe(true);
  });
});

describe("saving every file of a letter (4.5, #111)", () => {
  const withFiles = (id: number) =>
    ({
      row: { id, account_id: "a" },
      view: {
        attachments: [
          { index: 0, name: "счёт.pdf", size: 2048, inline: false, content_id: null },
          { index: 1, name: "акт.pdf", size: 1024, inline: false, content_id: null },
        ],
      },
    }) as unknown as OpenedMessage;

  it("tells the toast which folder the files went to, not only how many there are", async () => {
    app.settingsCtl.settings = { ...settings(), attachments_dir: "/tmp/Мои вложения" };
    app.reader.opened = withFiles(1);
    api.attachmentsSaveAll.mockResolvedValue({ dir: "/tmp/Мои вложения", saved: 2 });
    const said: [number, string][] = [];
    const state = new AttachmentViewerState({
      savedAll: (n: number, dir: string) => void said.push([n, dir]),
    } as unknown as AttachmentViewerHost);
    await state.saveAll();
    // The folder from the settings goes without a dialog, and the answer names it.
    expect(api.pickFolder).not.toHaveBeenCalled();
    expect(api.attachmentsSaveAll).toHaveBeenCalledWith(1, null);
    expect(said).toEqual([[2, "/tmp/Мои вложения"]]);
  });
});

describe("a file of another letter of the conversation (0.9.7, 1Б)", () => {
  const file = (index: number, name: string) => ({ index, name, size: 1, inline: false, content_id: null, mime: "text/plain" });
  const withFiles = (id: number, ...names: string[]) =>
    ({ row: { id, account_id: "a" }, view: { attachments: names.map((n, i) => file(i, n)) } }) as unknown as OpenedMessage;
  const make = () => {
    let state!: AttachmentViewerState;
    stop = $effect.root(() => {
      state = new AttachmentViewerState({} as AttachmentViewerHost);
    });
    return state;
  };

  it("shows that letter's files, and forgets it when another letter opens in the pane", () => {
    app.reader.opened = withFiles(1, "open.txt");
    const state = make();
    const guest = withFiles(2, "a.txt", "b.txt");
    state.viewAttachment(guest.view.attachments[1], guest);
    expect(state.viewingId).toBe(2);
    expect(state.at).toBe(1);
    expect(state.letter).toBe(guest);
    expect(state.files.map((f) => f.name)).toEqual(["a.txt", "b.txt"]);
    app.reader.opened = withFiles(1, "open.txt");
    flushSync();
    expect(state.letter?.row.id).toBe(2);
    app.reader.opened = withFiles(3, "c.txt");
    flushSync();
    expect(state.viewing).toBe(false);
    expect(state.letter?.row.id).toBe(3);
    expect(state.files.map((f) => f.name)).toEqual(["c.txt"]);
  });

  it("the shown file again closes; a file of another letter switches to it", () => {
    app.reader.opened = withFiles(1, "open.txt");
    const state = make();
    const guest = withFiles(2, "a.txt");
    state.viewAttachment(guest.view.attachments[0], guest);
    state.viewAttachment(app.reader.opened.view.attachments[0]);
    expect(state.viewingId).toBe(1);
    expect(state.files.map((f) => f.name)).toEqual(["open.txt"]);
    state.viewAttachment(guest.view.attachments[0], guest);
    state.viewAttachment(guest.view.attachments[0], guest);
    expect(state.viewing).toBe(false);
    expect(state.letter?.row.id).toBe(1);
  });

  it("saves into the folder of that letter's mailbox, by its id", async () => {
    app.settingsCtl.settings = { ...settings(), attachments_dir: "" };
    app.mailboxes.accounts = [{ id: "b", email: "b@x.example", attachments_dir: "/tmp/b" }] as never;
    app.reader.opened = withFiles(1, "open.txt");
    const guest = withFiles(2, "a.txt");
    (guest.row as { account_id: string }).account_id = "b";
    api.attachmentSaveIn.mockResolvedValue("/tmp/b/a.txt");
    const state = new AttachmentViewerState({ savedTo() {} } as unknown as AttachmentViewerHost);
    await state.saveAttachment(guest.view.attachments[0], guest);
    expect(api.attachmentSaveIn).toHaveBeenCalledWith(2, 0);
    app.mailboxes.accounts = [];
  });
});

describe("the focus after the viewer closes (0.9.7, 2А)", () => {
  it("goes to the thread's files when the strip has neither the chip nor «+N»", async () => {
    const ics = { index: 3, name: "invite.ics", size: 1, inline: false, content_id: null, mime: "text/calendar" };
    app.reader.opened = { row: { id: 1, account_id: "a" }, view: { attachments: [ics] } } as unknown as OpenedMessage;
    let state!: AttachmentViewerState;
    stop = $effect.root(() => {
      state = new AttachmentViewerState({} as AttachmentViewerHost);
    });
    const box = document.createElement("div");
    box.innerHTML = '<button data-thread-files></button><div data-letter-files="1"><button data-file="0" class="file-name"></button></div>';
    document.body.append(box);
    state.scrollBox = box;
    state.viewAttachment(ics);
    state.closeViewer();
    await Promise.resolve();
    expect(document.activeElement).toBe(box.querySelector("[data-thread-files]"));
    box.remove();
  });
});
