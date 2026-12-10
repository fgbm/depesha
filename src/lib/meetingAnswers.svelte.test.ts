// @vitest-environment jsdom
// The answers to invitations: what the backend told, the undo of an answer, and when the key's menu opens.
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("./testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("./testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("./testing").then((m) => m.appModule));
vi.mock("./api", async (orig) => ({ ...(await orig<object>()), api: (await import("./testing")).api }));
vi.mock("./theme", () => ({ applyTheme: () => {} }));

import { meetingAnswers } from "./meetingAnswers.svelte";
import { app } from "./store.svelte";
import { t } from "./i18n.svelte";
import { api, flush, opened, resetFakes, row } from "./testing";
import type { Notice } from "./types";

const notice = (over: Partial<Notice> = {}) => ({ answer: null, ...over }) as Notice;

/** The open letter, an invitation this mailbox can answer unless said otherwise. */
function invite(answerable = true) {
  const msg = opened(row(7));
  msg.view.calendar = { answerable } as Notice;
  app.reader.opened = msg;
  app.reader.opening = false;
  app.reader.openingRow = null;
  app.reader.openError = null;
  return msg;
}

beforeEach(() => {
  resetFakes();
  meetingAnswers.close();
  app.ui.toasts = [];
  app.actions.lastUndo = null;
  app.reader.opened = null;
  app.selection.selected = new Set();
});

describe("the answer that stands", () => {
  it("is the one told, else the one the letter came with", () => {
    const r = row(1);
    expect(meetingAnswers.answerOf(r, notice({ answer: "declined" }))).toBe("declined");
    meetingAnswers.heard({ account_id: "a", message_id: "<1@example.com>", answer: "accepted" });
    expect(meetingAnswers.answerOf(r, notice({ answer: "declined" }))).toBe("accepted");
    meetingAnswers.heard({ account_id: "a", message_id: "<1@example.com>", answer: null });
    expect(meetingAnswers.answerOf(r, notice({ answer: "declined" }))).toBeNull();
  });
});

describe("answers that did not go", () => {
  const unsent = (over = {}) => ({ account_id: "a", message_id: "m1@x", subject: "Планёрка", answer: "accepted" as const, error: "нет связи", unsure: false, retry: true, ...over });

  it("says which and why, and the button gives the same answer again", async () => {
    api.meetingAnswersUnsent.mockResolvedValue([unsent()]);
    api.meetingAnswer.mockResolvedValue(0);
    await meetingAnswers.tellUnsent();
    const toast = app.ui.toasts.at(-1)!;
    expect(toast.text).toBe(t("cal.notSent", { subject: "Планёрка", error: "нет связи" }));
    expect(toast.error).toBe(true);
    toast.action!.run();
    await flush();
    expect(api.meetingAnswer).toHaveBeenCalledWith("a", "m1@x", "accepted");
  });

  it("says that one may have gone, and offers no other try where it ends the same", async () => {
    api.meetingAnswersUnsent.mockResolvedValue([unsent({ unsure: true }), unsent({ retry: false })]);
    await meetingAnswers.tellUnsent();
    const [first, second] = app.ui.toasts.slice(-2);
    expect(first.text).toBe(t("cal.unsure", { subject: "Планёрка" }));
    expect(first.action?.label).toBe(t("retry"));
    expect(second.action).toBeUndefined();
  });
});

describe("giving an answer", () => {
  it("offers to take it back for the delay, and the offer cancels that very answer", async () => {
    api.meetingAnswer.mockResolvedValue(10);
    await meetingAnswers.give(row(1), "accepted");
    expect(api.meetingAnswer).toHaveBeenCalledWith("a", "<1@example.com>", "accepted");
    const toast = app.ui.toasts.at(-1)!;
    expect(toast.text).toBe(t("cal.done.accepted"));
    toast.action!.run();
    await flush();
    expect(api.meetingAnswerCancel).toHaveBeenCalledWith("a", "<1@example.com>");
  });

  it("leaves one undo on the screen: an answer changed or taken back drops the toast before it", async () => {
    api.meetingAnswer.mockResolvedValue(10);
    const texts = () => app.ui.toasts.map((x) => x.text);
    await meetingAnswers.give(row(1), "accepted");
    await meetingAnswers.give(row(1), "declined");
    expect(texts()).toEqual([t("cal.done.declined")]);
    await meetingAnswers.give(row(2), "accepted");
    expect(texts()).toEqual([t("cal.done.declined"), t("cal.done.accepted")]);
    await app.actions.undo();
    expect(api.meetingAnswerCancel).toHaveBeenLastCalledWith("a", "<2@example.com>");
    expect(texts()).toEqual([t("cal.done.declined"), t("done.undone")]);
  });

  it("is a plain toast when there is no delay", async () => {
    api.meetingAnswer.mockResolvedValue(0);
    await meetingAnswers.give(row(1), "declined");
    const toast = app.ui.toasts.at(-1)!;
    expect(toast.text).toBe(t("cal.done.declined"));
    expect(toast.action).toBeUndefined();
    expect(app.actions.lastUndo).toBeNull();
  });

  it("says why when the answer was refused, and does nothing for a letter without a Message-ID", async () => {
    api.meetingAnswer.mockRejectedValue({ kind: "other", message: "нет связи" });
    await meetingAnswers.give(row(1), "tentative");
    expect(app.ui.toasts.at(-1)?.error).toBe(true);
    api.meetingAnswer.mockClear();
    await meetingAnswers.give(row(2, { message_id: null }), "accepted");
    expect(api.meetingAnswer).not.toHaveBeenCalled();
  });
});

describe("the menu of the key", () => {
  const at = { x: 1, y: 2 };

  it("opens for the invitation the pane shows", () => {
    const msg = invite();
    meetingAnswers.openMenu(at);
    expect(meetingAnswers.menu?.row).toEqual(msg.row);
  });

  it("does nothing for a letter that cannot be answered, or no letter", () => {
    invite(false);
    meetingAnswers.openMenu(at);
    expect(meetingAnswers.menu).toBeNull();
    app.reader.opened = null;
    meetingAnswers.openMenu(at);
    expect(meetingAnswers.menu).toBeNull();
  });

  it("does nothing while another letter is being opened, or with several rows chosen", () => {
    const msg = invite();
    app.reader.opening = true;
    app.reader.openingRow = row(8);
    meetingAnswers.openMenu(at);
    expect(meetingAnswers.menu).toBeNull();
    app.reader.opening = false;
    app.reader.openingRow = null;
    app.selection.selected = new Set([msg.row.id, 9]);
    meetingAnswers.openMenu(at);
    expect(meetingAnswers.menu).toBeNull();
    // The selection moved on to another letter that is not open yet.
    app.selection.selected = new Set([9]);
    meetingAnswers.openMenu(at);
    expect(meetingAnswers.menu).toBeNull();
  });
});

describe("the menu a plugin opens", () => {
  it("sends the answer picked even when the opener fails to take the focus back", async () => {
    api.meetingAnswer.mockResolvedValue(0);
    meetingAnswers.openFor({ account_id: "a", message_id: "m1@x" }, { x: 1, y: 2 }, () => {
      throw new Error("the page is gone");
    });
    expect(() => meetingAnswers.pick("accepted")).toThrow("the page is gone");
    await flush();
    expect(api.meetingAnswer).toHaveBeenCalledWith("a", "m1@x", "accepted");
  });
});
