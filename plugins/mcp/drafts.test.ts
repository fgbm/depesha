import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { sayIn } from "./fixtures";
import { followDrafts, type DraftAsk } from "./drafts";

let handlers: Record<string, (p: unknown) => void> = {};
const backend = vi.fn(
  async (_command: string, _args?: unknown): Promise<unknown> => undefined,
);
const saveDraft = vi.fn();
const editDraft = vi.fn(async (_copy: unknown): Promise<void> => undefined);
const toast = vi.fn();
const fail = vi.fn();
let main = true;

const ctxOf = (lang: "ru" | "en" = "ru") =>
  ({
    ...sayIn(lang),
    backend,
    toast,
    fail,
    onBackend: (e: string, run: (p: unknown) => void) => (handlers[e] = run),
    mail: { main: () => main, saveDraft, editDraft },
  }) as unknown as PluginContext;

const COPY = { id: 9, message_id: "m9" };
const answer: DraftAsk = {
  ask: 4,
  client: "Claude Code",
  account_id: "a",
  reply_to: 7,
  reply_all: false,
  to: [],
  cc: [],
  subject: "",
  text: "Thanks",
  replace: null,
};
const letter: DraftAsk = {
  ...answer,
  reply_to: null,
  to: [{ name: "Ann", email: "ann@x.org" }],
  cc: [],
  subject: "Plans",
};

async function ask(a: DraftAsk, lang: "ru" | "en" = "ru") {
  followDrafts(ctxOf(lang));
  handlers["mcp-draft"]!(a);
  await vi.waitFor(() => expect(backend).toHaveBeenCalled());
  await new Promise((done) => setTimeout(done, 0));
}

beforeEach(() => {
  handlers = {};
  main = true;
  for (const m of [backend, saveDraft, editDraft, toast, fail]) m.mockClear();
  saveDraft.mockResolvedValue({ copy: COPY, subject: "Re: Договор" });
});

describe("a draft an agent asks for", () => {
  it("answers a letter, tells the window and the user", async () => {
    await ask(answer);
    expect(saveDraft).toHaveBeenCalledWith({
      account_id: "a",
      text: "Thanks",
      reply_to: 7,
      all: false,
    });
    expect(backend).toHaveBeenCalledWith("mcp_drafted", {
      ask: 4,
      saved: true,
      copy: COPY,
    });
    expect(toast.mock.calls[0]![0]).toBe(
      "Claude Code подготовил ответ: «Re: Договор»",
    );
  });

  it("writes a new letter with its recipients and subject", async () => {
    saveDraft.mockResolvedValue({ copy: COPY, subject: "Plans" });
    await ask(letter, "en");
    expect(saveDraft).toHaveBeenCalledWith({
      account_id: "a",
      text: "Thanks",
      to: letter.to,
      cc: [],
      subject: "Plans",
    });
    expect(toast.mock.calls[0]![0]).toBe(
      "Claude Code prepared a letter: “Plans”",
    );
  });

  it("revises a draft in the place of the old one", async () => {
    saveDraft.mockResolvedValue({ copy: COPY, subject: "Plans" });
    await ask({ ...letter, replace: { id: 3, message_id: "m3" } });
    expect(saveDraft.mock.calls[0]![0].replace).toEqual({
      id: 3,
      message_id: "m3",
    });
    expect(toast.mock.calls[0]![0]).toBe(
      "Claude Code поправил черновик: «Plans»",
    );
  });

  it("leaves out the subject when there is none and cuts a long one", async () => {
    saveDraft.mockResolvedValue({ copy: COPY, subject: "" });
    await ask(letter);
    expect(toast.mock.calls[0]![0]).toBe("Claude Code подготовил письмо");
    toast.mockClear();
    backend.mockClear();
    saveDraft.mockResolvedValue({ copy: COPY, subject: "я".repeat(80) });
    await ask(letter);
    expect(toast.mock.calls[0]![0]).toBe(
      `Claude Code подготовил письмо: «${"я".repeat(60)}…»`,
    );
  });

});

describe("what the user is told of a draft", () => {
  it("opens the draft from the toast, and reports a failure to open", async () => {
    await ask(answer);
    toast.mock.calls[0]![1].action.run();
    expect(editDraft).toHaveBeenCalledWith(COPY);
    const boom = new Error("gone");
    editDraft.mockRejectedValueOnce(boom);
    toast.mock.calls[0]![1].action.run();
    await vi.waitFor(() => expect(fail).toHaveBeenCalledWith(boom));
  });

  it("offers no button when the server does not show the copy", async () => {
    saveDraft.mockResolvedValue({ copy: null, subject: "Plans" });
    await ask(answer);
    expect(backend).toHaveBeenCalledWith("mcp_drafted", {
      ask: 4,
      saved: true,
      copy: null,
    });
    expect(toast.mock.calls[0]![1]).toBeUndefined();
  });

  it("says it was not saved and does not trouble the user", async () => {
    saveDraft.mockRejectedValue(new Error("no"));
    await ask(answer);
    expect(backend).toHaveBeenCalledWith("mcp_drafted", {
      ask: 4,
      saved: false,
      copy: null,
    });
    expect(toast).not.toHaveBeenCalled();
    expect(fail).not.toHaveBeenCalled();
  });

  it("is not listened for in the window of a letter", () => {
    main = false;
    followDrafts(ctxOf());
    expect(handlers).toEqual({});
  });
});
