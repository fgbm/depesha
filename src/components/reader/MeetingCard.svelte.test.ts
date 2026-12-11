// @vitest-environment jsdom
// The card of a meeting invitation (0.8.13): an invitation, its update, its cancellation, an
// answer to it, a meeting of the whole day, several meetings in one file, and a file that did
// not read — each says what the decisions 1.1 А–8.1 А ask, in the reader's own language.
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The reader's own zone is part of what the card says: pinned, so the words are the same on any
// machine the test runs on (`process.env.TZ` is read at every use on Linux).
const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  process.env.TZ = TZ;
});


vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));
vi.mock("../../lib/theme", async (orig) => ({ ...(await orig<object>()), applyTheme: () => {} }));

import { readFileSync } from "node:fs";
import { flushSync, mount, tick, unmount } from "svelte";
import Bell from "@lucide/svelte/icons/bell";
import MeetingCard from "./MeetingCard.svelte";
import { registry } from "../../plugin-host/registry.svelte";
import calendar from "../../../plugins/calendar";
import type { Event, Span, Status, Wall as ExchangeWall } from "../../../plugins/calendar/events";
import type { MeetingAt, MeetingCardAt, PluginContext, PluralForms, Rendered } from "../../plugin-api";
import { i18n } from "../../lib/i18n.svelte";
import { settings, resetFakes } from "../../lib/testing";
import { app } from "../../lib/store.svelte";
import { listenWindow } from "../../lib/events";
import { api, emit, flush, row as letterRow } from "../../lib/testing";
import type { AccountView, AttachmentInfo, Meeting, Notice, Wall } from "../../lib/types";

const wall = (over: Partial<Wall> = {}): Wall => ({
  year: 2026,
  month: 11,
  day: 6,
  hour: 15,
  minute: 0,
  all_day: false,
  zone: "Europe/Moscow",
  offset: 3 * 3600,
  ...over,
});

const meeting = (over: Partial<Meeting> = {}): Meeting => ({
  uid: "u1@example.org",
  sequence: 0,
  title: "Планёрка по выпуску: сроки, заявки",
  cancelled: false,
  start: wall(),
  end: wall({ hour: 16 }),
  all_day: false,
  location: "Переговорная 2",
  link: null,
  organizer: { name: "Анна Соколова", email: "anna@example.org" },
  attendees: [
    { name: "Олег Тимофеев", email: "oleg@example.org", role: "required", status: "accepted" },
    { name: "Ирина Дьяченко", email: "irina@example.org", role: "optional", status: "needs_action" },
    { name: "Пётр Примеров", email: "petr@example.org", role: "required", status: "needs_action" },
  ],
  repeat: null,
  description: "К следующей встрече: разбор заявок на выпуск.\nВторой абзац.",
  ...over,
});

const notice = (over: Partial<Notice> = {}): Notice => ({
  method: "request",
  cancelled: false,
  sequence: 0,
  file: 0,
  problem: null,
  events: [meeting()],
  previous: null,
  answer: null,
  previous_answer: null,
  answerable: false,
  ...over,
});

const ics: AttachmentInfo = { index: 0, name: "invite.ics", mime: "text/calendar", size: 2600, content_id: null, inline: false };

let view: ReturnType<typeof mount> | null = null;
let asked: string[] = [];

let letter = letterRow(7);
let seq = 100;

/** Draws the card; `null` for a calendar that came as no file of the letter at all. */
function draw(n: Notice, attachment: AttachmentInfo | null = ics): HTMLElement {
  app.settingsCtl.settings = settings();
  asked = [];
  const target = document.createElement("div");
  document.body.append(target);
  view = mount(MeetingCard, {
    target,
    props: {
      notice: n,
      row: letter,
      attachment: attachment ?? undefined,
      onAdd: () => asked.push("add"),
      onSave: () => asked.push("save"),
      onOpenAsText: () => asked.push("text"),
    },
  });
  flushSync();
  return target;
}

/** The buttons of the card, by their label. */
function buttons(t: HTMLElement): string[] {
  return [...t.querySelectorAll<HTMLElement>(".cal-a .btn")].map((b) => b.getAttribute("aria-label") ?? b.textContent?.trim() ?? "");
}

function press(t: HTMLElement, label: string) {
  const button = [...t.querySelectorAll<HTMLElement>("button")].find((b) => (b.getAttribute("aria-label") ?? b.textContent)?.trim().includes(label));
  if (!button) throw new Error(`no button «${label}»`);
  button.click();
  flushSync();
}

/** A letter no earlier test told an answer for: the answers are kept by the Message-ID, across tests. */
function resetAnswers() {
  resetFakes();
  letter = letterRow(++seq);
}

beforeEach(() => {
  i18n.lang = "ru";
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  document.body.innerHTML = "";
});

describe("an invitation", () => {
  it("says the name, the time, the place, who holds it and who is coming", () => {
    const t = draw(notice());
    expect(t.querySelector(".cal-h")?.textContent).toContain("Приглашение");
    expect(t.querySelector(".cal-t")?.textContent).toBe("Планёрка по выпуску: сроки, заявки");
    expect(t.querySelector(".cr.strong")?.textContent).toContain("15:00–16:00");
    expect(t.textContent).toContain("Переговорная 2");
    expect(t.textContent).toContain("Организатор: Анна Соколова");
    expect(t.textContent).toContain("Участники: 3 · 1 принял, 2 ждут");
  });

  it("has the actions of its file: the calendar of the system and the file itself", () => {
    const t = draw(notice());
    expect(buttons(t).join("|")).toContain("Добавить в календарь");
    expect(buttons(t)).toContain("Сохранить .ics");
    press(t, "Добавить в календарь");
    expect(asked).toEqual(["add"]);
    press(t, "Сохранить .ics");
    expect(asked).toEqual(["add", "save"]);
  });

  it("copies the link of the meeting from its own button", async () => {
    const write = vi.fn(async () => {});
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText: write } });
    const t = draw(notice({ events: [meeting({ link: "https://meet.example.org/room-1" })] }));
    // The address itself is in the button's title: the link is pressed, not read.
    const join = [...t.querySelectorAll<HTMLElement>("button")].find((b) => b.textContent?.includes("Подключиться"));
    expect(join?.title).toBe("https://meet.example.org/room-1");
    press(t, "Скопировать ссылку встречи");
    await tick();
    expect(write).toHaveBeenCalledWith("https://meet.example.org/room-1");
    vi.unstubAllGlobals();
  });

  it("carries no action when the calendar is one of the letter's own forms: there is no file", () => {
    const t = draw(notice({ file: null }), null);
    expect(t.querySelector(".cal-t")?.textContent).toContain("Планёрка");
    expect(buttons(t)).toEqual([]);
  });

  it("opens the answers of the participants, with their role and answer", () => {
    const t = draw(notice());
    expect(t.querySelector(".people")).toBeNull();
    press(t, "Показать");
    const people = t.querySelector(".people")!;
    expect(people.textContent).toContain("Олег Тимофеев");
    expect(people.textContent).toContain("нужен");
    expect(people.textContent).toContain("Принято");
  });
});

describe("the description of a meeting", () => {
  const room = "https://meet.example.org/room-1";
  const described = (description: string) => notice({ events: [meeting({ description })] });

  it("makes a link in the text a link that opens through the app, which asks first", () => {
    const open = vi.spyOn(app.ui, "openLink").mockResolvedValue();
    const t = draw(described(`Повестка встречи.\nПрисоединиться: ${room}.`));
    const links = [...t.querySelectorAll<HTMLAnchorElement>(".cal-d p a")];
    expect(links.map((a) => [a.getAttribute("href"), a.textContent])).toEqual([[room, room]]);
    expect(t.querySelector(".cal-d p")?.textContent).toBe(`Повестка встречи.\nПрисоединиться: ${room}.`);
    const click = new MouseEvent("click", { bubbles: true, cancelable: true });
    links[0].dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
    expect(open).toHaveBeenCalledWith(room);
    open.mockRestore();
  });

  // A link of the text shows its own address: markup of the server cannot name it otherwise.
  it("keeps the markup of the text as text", () => {
    const t = draw(described("Повестка: <b>важно</b> <a href=\"https://evil.example\">сюда</a>"));
    const text = t.querySelector(".cal-d p")!;
    expect(text.querySelector("b")).toBeNull();
    expect([...text.querySelectorAll("a")].map((a) => [a.getAttribute("href"), a.textContent])).toEqual([["https://evil.example", "https://evil.example"]]);
    expect(text.textContent).toBe("Повестка: <b>важно</b> <a href=\"https://evil.example\">сюда</a>");
  });
});

// jsdom lays nothing out: the text of the description is `whole` px high, and its first three
// lines 54 px.
function heights(whole: number) {
  vi.spyOn(Element.prototype, "scrollHeight", "get").mockImplementation(function (this: Element) {
    return this.matches(".cal-d p") ? whole : 0;
  });
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    return this.matches(".cal-d p") ? Math.min(whole, 54) : 0;
  });
}

const more = (t: HTMLElement) => t.querySelector<HTMLButtonElement>(".cal-d .more");
const folded = (t: HTMLElement) => t.querySelector(".cal-d p")!.classList.contains("fade");

/** The declarations of a rule of the card's own style, as written. */
function cardRule(selector: string): string {
  const css = /<style>([\s\S]*)<\/style>/.exec(readFileSync("src/components/reader/MeetingCard.svelte", "utf8"))![1];
  return new RegExp(`\\n  ${selector.replace(/[.*]/g, "\\$&")} \\{([^}]*)\\}`).exec(css)?.[1] ?? "";
}

describe("the fold of the description", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("offers no «Ещё» for a text its first three lines hold", () => {
    heights(54);
    const t = draw(notice(), null);
    expect([folded(t), more(t)]).toEqual([true, null]);
  });

  it("shows the first lines of a longer text and the rest by «Ещё»", () => {
    heights(90);
    const t = draw(notice(), null);
    expect([folded(t), more(t)?.textContent?.trim(), more(t)?.getAttribute("aria-expanded")]).toEqual([true, "Ещё", "false"]);
    more(t)!.click();
    flushSync();
    expect([folded(t), more(t)?.textContent?.trim(), more(t)?.getAttribute("aria-expanded")]).toEqual([false, "Свернуть", "true"]);
  });

  it("unfolds when the focus comes to a link of the text, as Tab brings it there", () => {
    heights(90);
    const t = draw(notice({ events: [meeting({ description: "Повестка.\nВторое.\nТретье.\nПрисоединиться: https://meet.example.org/room-1" })] }), null);
    t.querySelector<HTMLAnchorElement>(".cal-d p a")!.focus();
    flushSync();
    expect([folded(t), more(t)?.textContent?.trim()]).toEqual([false, "Свернуть"]);
  });

  it("measures the folded text again when its size changes", () => {
    const heard: ResizeObserverCallback[] = [];
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(run: ResizeObserverCallback) {
          heard.push(run);
        }
        observe() {}
        disconnect() {}
      },
    );
    heights(54);
    const t = draw(notice(), null);
    expect(more(t)).toBeNull();
    heights(90);
    for (const run of heard) run([], {} as ResizeObserver);
    flushSync();
    expect(more(t)?.textContent?.trim()).toBe("Ещё");
  });

  it("breaks a long line of the text anywhere, a link's or not, so it does not widen the card", () => {
    expect([cardRule(".cal-d p"), cardRule(".cal-d a")].map((r) => r.includes("overflow-wrap: anywhere"))).toEqual([true, false]);
  });
});

// A line clamp in WebKitGTK draws a link from the end of the text right after its «…».
describe("the fold of the description by its height", () => {
  const faded = (t: HTMLElement) => t.querySelector(".cal-d p")!.matches(".fade.cut");
  afterEach(() => vi.restoreAllMocks());

  it("keeps three lines of the text's own height, with no line clamp", () => {
    const fold = cardRule(".cal-d p.fade");
    expect([fold.includes("max-height: 3lh"), fold.includes("overflow: hidden"), fold.includes("line-clamp")]).toEqual([true, true, false]);
  });

  it("fades out at the bottom a text the fold cuts, while folded", () => {
    expect(cardRule(".cal-d p.fade.cut")).toContain("mask-image: linear-gradient(currentColor 62%, transparent)");
    heights(90);
    const t = draw(notice(), null);
    expect(faded(t)).toBe(true);
    more(t)!.click();
    flushSync();
    expect(faded(t)).toBe(false);
  });

  it("leaves whole a text its three lines hold", () => {
    heights(54);
    expect(faded(draw(notice(), null))).toBe(false);
  });
});

describe("the fold of the description of another meeting in the same card", () => {
  afterEach(() => vi.restoreAllMocks());

  it("starts folded and is measured anew, as the grid gives its card another meeting", () => {
    app.settingsCtl.settings = settings();
    heights(90);
    const t = document.body.appendChild(document.createElement("div"));
    const props = $state({ notice: notice(), row: letter });
    view = mount(MeetingCard, { target: t, props });
    flushSync();
    more(t)!.click();
    flushSync();
    expect([folded(t), more(t)?.textContent?.trim()]).toEqual([false, "Свернуть"]);
    heights(54);
    props.notice = notice({ events: [meeting({ description: "Коротко." })] });
    flushSync();
    expect([folded(t), more(t)]).toEqual([true, null]);
    heights(90);
    props.notice = notice({ events: [meeting({ description: "Длинно.\nВторое.\nТретье.\nЧетвёртое." })] });
    flushSync();
    expect([folded(t), more(t)?.textContent?.trim()]).toEqual([true, "Ещё"]);
  });
});

// The reader reads the letter again a second after it opens (`checkSender`): the card gets a new meeting with the same text.
describe("the fold of the description across a refresh of the same meeting", () => {
  afterEach(() => vi.restoreAllMocks());

  it("stays unfolded for the same text, and folds for another", () => {
    app.settingsCtl.settings = settings();
    heights(90);
    const t = document.body.appendChild(document.createElement("div"));
    const props = $state({ notice: notice(), row: letter });
    view = mount(MeetingCard, { target: t, props });
    flushSync();
    more(t)!.click();
    flushSync();
    props.notice = notice();
    flushSync();
    expect([folded(t), more(t)?.textContent?.trim()]).toEqual([false, "Свернуть"]);
    props.notice = notice({ events: [meeting({ description: "Другая повестка.\nВторое.\nТретье.\nЧетвёртое." })] });
    flushSync();
    expect([folded(t), more(t)?.textContent?.trim()]).toEqual([true, "Ещё"]);
  });
});

describe("a cancelled meeting", () => {
  it("is framed in red with the time struck through, and offers no visit to the calendar", () => {
    const cancelled = meeting({ cancelled: true });
    const t = draw(notice({ method: "cancel", cancelled: true, events: [cancelled] }));
    expect(t.querySelector(".cal")!.classList.contains("off")).toBe(true);
    expect(t.querySelector(".cal-h .pill.bad")?.textContent).toBe("Отменена");
    expect(t.querySelector(".cr.strong")!.classList.contains("struck")).toBe(true);
    expect(t.textContent).toContain("Отменена организатором, Анна Соколова");
    // Депеша календаря не ведёт: о месте в нём и о напоминаниях карточка молчит.
    expect(t.textContent).not.toContain("календаре освободилось");
    expect(t.textContent).not.toContain("Напоминаний");
    expect(buttons(t).join("|")).not.toContain("Добавить в календарь");
    expect(buttons(t)).toContain("Сохранить .ics");
    // The description of a cancelled meeting is not the point of the card any more.
    expect(t.querySelector(".cal-d")).toBeNull();
  });

  it("is red also when only the meeting itself says so", () => {
    const t = draw(notice({ events: [meeting({ cancelled: true })] }));
    expect(t.querySelector(".cal")!.classList.contains("off")).toBe(true);
  });
});

describe("an update", () => {
  const was = meeting({ start: wall({ day: 4, hour: 15 }), end: wall({ day: 4, hour: 16 }), location: "Переговорная 2" });
  const now = meeting({ sequence: 2, start: wall({ day: 6, hour: 15 }), end: wall({ day: 6, hour: 16 }), location: "Переговорная 4" });

  it("shows what it was against what it is", () => {
    const t = draw(notice({ sequence: 2, previous: was, events: [now] }));
    expect(t.querySelector(".cal-h .pill.warn")?.textContent).toBe("Изменено");
    const struck = t.querySelector(".cr.sub .struck")?.textContent ?? "";
    expect(struck).toContain("4 ноября");
    expect(t.querySelector(".cr.strong")?.textContent).toContain("6 ноября");
    expect(t.textContent).toContain("Переговорная 4");
    expect(t.textContent).toContain("было: Переговорная 2");
    // Что именно изменилось, видно по строкам карточки: пояснения к макету в письме не место.
    expect(t.querySelector(".note")).toBeNull();
  });

  it("says only that it changed when the earlier letter is not in the case", () => {
    const t = draw(notice({ sequence: 2, previous: null, events: [now] }));
    expect(t.querySelector(".cal-h .pill.warn")?.textContent).toBe("Изменено");
    expect(t.querySelector(".cr.sub")).toBeNull();
    expect(t.textContent).not.toContain("было:");
    expect(t.querySelector(".note")).toBeNull();
  });
});

describe("the name of the card for a reader of the screen", () => {
  it("is the word of its header: an invitation, a meeting of one's own, an answer", () => {
    const named = (n: Notice) => {
      const t = draw(n);
      const name = [t.querySelector(".cal")!.getAttribute("aria-label"), t.querySelector(".cal-h span")!.textContent];
      unmount(view!);
      view = null;
      return name;
    };
    expect(named(notice())).toEqual(["Приглашение", "Приглашение"]);
    expect(named(notice({ method: "publish" }))).toEqual(["Встреча", "Встреча"]);
    expect(named(notice({ method: "reply" }))).toEqual(["Ответ участника", "Ответ участника"]);
  });
});

describe("an answer to the invitation", () => {
  const answered = meeting({
    attendees: [
      { name: "Олег Тимофеев", email: "oleg@example.org", role: "required", status: "accepted" },
      { name: "Ирина Дьяченко", email: "irina@example.org", role: "optional", status: "needs_action" },
    ],
  });

  it("is quiet, names the answer and adds nothing to the calendar", () => {
    const t = draw(notice({ method: "reply", events: [answered] }));
    expect(t.querySelector(".cal")!.classList.contains("quiet")).toBe(true);
    expect(t.querySelector(".cal-h")?.textContent).toContain("Ответ участника");
    expect(t.querySelector(".cal-h .pill.ok")?.textContent).toBe("Принято");
    // Заголовок «Ответ участника» и пометка уже сказали это: строки под карточкой нет.
    expect(t.querySelector(".note")).toBeNull();
    expect(buttons(t).join("|")).not.toContain("Добавить в календарь");
  });
});

describe("the whole day, several meetings and a file that did not read", () => {
  it("says a meeting of the whole day in a word", () => {
    const t = draw(
      notice({
        events: [meeting({ all_day: true, start: wall({ hour: 0, minute: 0, all_day: true }), end: wall({ day: 7, hour: 0, minute: 0, all_day: true }) })],
      }),
    );
    expect(t.querySelector(".cr.strong")?.textContent).toContain("весь день");
    expect(t.querySelector(".cal-h")?.textContent).toContain("Весь день");
  });

  it("shows the first meeting of a file of several and counts the rest", () => {
    const second = meeting({ uid: "u2@example.org", title: "Вторая", start: wall({ day: 16 }) });
    const third = meeting({ uid: "u3@example.org", title: "Третья", start: wall({ day: 23 }) });
    const t = draw(notice({ events: [meeting(), second, third] }));
    expect(t.querySelector(".cal-h")?.textContent).toContain("Приглашение · 3 события");
    expect(t.querySelector(".cal-t")?.textContent).toContain("Планёрка");
    expect(t.textContent).toContain("Ещё 2 события");
    expect(t.textContent).toContain("16 ноября");
  });

  it("keeps a file that did not read as an attachment and says why", () => {
    const t = draw(notice({ problem: "not_calendar", events: [], file: 0 }));
    expect(t.querySelector(".cal")!.classList.contains("quiet")).toBe(true);
    expect(t.querySelector(".cal-h")?.textContent).toContain("Вложение");
    expect(t.textContent).toContain("Приглашение не прочитано");
    expect(t.textContent).toContain("Файл не похож на приглашение");
    expect(buttons(t)).toEqual(["Сохранить .ics", "Открыть как текст"]);
    press(t, "Открыть как текст");
    expect(asked).toEqual(["text"]);
  });
});

/** «⋯» of the answer row; «Ещё» alone would be the card's description first. */
function openMore(t: HTMLElement) {
  t.querySelector<HTMLElement>(".cal-a button[aria-label='Ещё']")!.click();
  flushSync();
}

describe("an invitation to answer", () => {
  const answerable = (over: Partial<Notice> = {}) => notice({ answerable: true, ...over });
  const labels = (t: HTMLElement) => buttons(t);

  beforeEach(async () => {
    resetAnswers();
    await listenWindow(app);
  });

  it("offers the three answers, and the file's actions go into «⋯»", () => {
    const t = draw(answerable(), ics);
    expect(labels(t)).toEqual(["Принять", "Под вопросом", "Отклонить", "Ещё"]);
    expect(t.querySelector(".cal-a")!.hasAttribute("data-meeting-answers")).toBe(true);
    openMore(t);
    const items = [...t.querySelectorAll(".mi")].map((b) => b.textContent);
    expect(items).toEqual(["Добавить в календарь", "Сохранить .ics", "Открыть как текст"]);
  });

  it("gives the answer with the letter's account and Message-ID", () => {
    api.meetingAnswer.mockResolvedValue(0);
    const t = draw(answerable());
    press(t, "Принять");
    expect(api.meetingAnswer).toHaveBeenCalledWith("a", `<${seq}@example.com>`, "accepted");
  });

  it("says the answer once the backend tells it, and «Изменить» brings the buttons back", async () => {
    const t = draw(answerable());
    emit("meeting-answered", { account_id: "a", message_id: `<${seq}@example.com>`, answer: "accepted" });
    await flush();
    flushSync();
    expect(t.querySelector(".you")?.textContent).toContain("Вы приняли");
    expect(labels(t)).toEqual(["Ещё"]);
    press(t, "Изменить");
    await tick();
    expect(labels(t)).toEqual(["Принять", "Под вопросом", "Отклонить", "Ещё"]);
    expect(document.activeElement?.textContent).toBe("Принять");
  });

  it("follows an answer that stands when the letter was read", () => {
    const t = draw(answerable({ answer: "declined" }));
    expect(t.querySelector(".you")?.textContent).toContain("Вы отклонили");
  });

  it("does not leave the next letter in the state of «Изменить»", async () => {
    const t = document.body.appendChild(document.createElement("div"));
    // The reader keeps one card and gives it another letter.
    const props = $state({ notice: answerable({ answer: "accepted" }), row: letterRow(++seq), attachment: ics, onAdd: () => {}, onSave: () => {} });
    view = mount(MeetingCard, { target: t, props });
    flushSync();
    press(t, "Изменить");
    await tick();
    expect(labels(t)).toContain("Принять");
    props.row = letterRow(++seq);
    flushSync();
    expect(t.querySelector(".you")?.textContent).toContain("Вы приняли");
  });

});

describe("the row of an invitation to answer, by what the letter holds", () => {
  const answerable = (over: Partial<Notice> = {}) => notice({ answerable: true, ...over });
  const labels = (t: HTMLElement) => buttons(t);

  beforeEach(() => resetAnswers());

  it("has no «⋯» when there is neither a file nor a link", () => {
    const t = draw(answerable(), null);
    expect(labels(t)).toEqual(["Принять", "Под вопросом", "Отклонить"]);
  });

  it("offers the answers without a file: the letter's own form is enough", () => {
    const t = draw(answerable({ file: null as unknown as number }), null);
    expect(labels(t)).toContain("Принять");
  });

  it("keeps the copy of the link in «⋯» when there is a link", () => {
    const t = draw(answerable({ events: [meeting({ link: "https://meet.example.org/x" })] }), null);
    openMore(t);
    expect([...t.querySelectorAll(".mi")].map((b) => b.textContent)).toEqual(["Скопировать ссылку встречи"]);
  });

  it("asks again about a meeting moved after the answer, and says what was answered before", () => {
    const was = meeting();
    const now = meeting({ start: wall({ hour: 17 }), end: wall({ hour: 18 }) });
    const t = draw(answerable({ sequence: 2, previous: was, previous_answer: "accepted", events: [now] }));
    expect(t.textContent).toContain("Прежнее время вы приняли");
    expect(labels(t)).toContain("Принять");
  });

  it("is the old card in a mailbox that cannot answer", () => {
    const t = draw(notice());
    expect(labels(t)).toEqual(["Добавить в календарь", "Сохранить .ics", "Ещё"]);
  });
});

describe("a meeting called off in an Exchange mailbox", () => {
  it("has no answers and keeps the file's actions in «⋯»", () => {
    app.mailboxes.accounts = [{ id: "a", ews: {} } as unknown as AccountView];
    try {
      const t = draw(notice({ method: "cancel", cancelled: true, events: [meeting({ cancelled: true })] }));
      expect(buttons(t)).toEqual(["Ещё"]);
      openMore(t);
      expect([...t.querySelectorAll(".mi")].map((b) => b.textContent)).toEqual(["Сохранить .ics", "Открыть как текст"]);
    } finally {
      app.mailboxes.accounts = [];
    }
  });
});

describe("a card a plugin draws with the props of its contract alone", () => {
  const link = { events: [meeting({ link: "https://meet.example.org/x" })] };

  function drawBare(n: Notice): HTMLElement {
    app.settingsCtl.settings = settings();
    const target = document.createElement("div");
    document.body.append(target);
    view = mount(MeetingCard, { target, props: { notice: n, row: letter } });
    flushSync();
    return target;
  }

  beforeEach(() => resetAnswers());

  it("offers the answers and the copy of the link, and nothing of a file", () => {
    const t = drawBare(notice({ answerable: true, ...link }));
    expect(buttons(t)).toEqual(["Принять", "Под вопросом", "Отклонить", "Ещё"]);
    openMore(t);
    expect([...t.querySelectorAll(".mi")].map((b) => b.textContent)).toEqual(["Скопировать ссылку встречи"]);
  });

  it("offers only the copy of the link in a mailbox that cannot answer", () => {
    expect(buttons(drawBare(notice(link)))).toEqual(["Скопировать ссылку встречи"]);
  });

  it("keeps no empty row of actions when there is neither a file nor a link", () => {
    const t = drawBare(notice());
    expect(t.querySelector(".cal-t")).not.toBeNull();
    expect(t.querySelector(".cal-a")).toBeNull();
  });
});

describe("a line a plugin adds to the card", () => {
  const probe = (cls: string): Rendered => ({ component: Bell, props: { class: cls } });

  afterEach(() => registry.removeOwner("test"));

  it("stands last of the rows, before the description, in the order of registration, and is told the meeting's instants", () => {
    const told: MeetingAt[] = [];
    registry.add("meetingNotes", "test", (at) => {
      told.push(at);
      return probe("first");
    });
    registry.add("meetingNotes", "test", () => probe("second"));
    const t = draw(notice());
    const second = t.querySelector(".cal-d")!.previousElementSibling!;
    expect(second.classList.contains("second")).toBe(true);
    expect(second.previousElementSibling!.classList.contains("first")).toBe(true);
    expect(second.previousElementSibling!.previousElementSibling!.textContent).toContain("Участники: 3");
    // 15:00–16:00 in Moscow, UTC+3.
    expect(told.at(-1)).toEqual({ meeting: notice().events[0], start: Date.UTC(2026, 10, 6, 12) / 1000, end: Date.UTC(2026, 10, 6, 13) / 1000, account_id: letter.account_id });
  });

  it("is left out when its plugin throws, and the card stays", () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    registry.add("meetingNotes", "test", () => {
      throw new Error("boom");
    });
    registry.add("meetingNotes", "test", () => probe("second"));
    const t = draw(notice());
    expect(t.querySelector(".cal-t")?.textContent).toBe("Планёрка по выпуску: сроки, заявки");
    expect(t.querySelector(".cal-d")!.previousElementSibling!.classList.contains("second")).toBe(true);
    expect(logged).toHaveBeenCalledWith("plugin test:", expect.any(Error));
    logged.mockRestore();
  });

  it("is not asked for a cancelled meeting or for an answer to an invitation", () => {
    const asked = vi.fn(() => probe("first"));
    registry.add("meetingNotes", "test", asked);
    expect(draw(notice({ method: "cancel", cancelled: true, events: [meeting({ cancelled: true })] })).querySelector(".first")).toBeNull();
    expect(draw(notice({ method: "reply" })).querySelector(".first")).toBeNull();
    expect(asked).not.toHaveBeenCalled();
  });

  it("leaves the card as it was when no plugin adds one", () => {
    const t = draw(notice());
    expect(t.querySelector(".cal-d")!.previousElementSibling!.textContent).toContain("Участники: 3");
  });
});

const act: Rendered = { component: Bell, props: { class: "act" } };
const off = () => notice({ method: "cancel", cancelled: true, events: [meeting({ cancelled: true })] });

/** The children of the card's row by what they are: the plugin's action, «⋯», or a button's label. */
const actionRow = (t: HTMLElement) =>
  [...t.querySelector(".cal-a")!.children].map((e) => (e.classList.contains("act") ? "act" : e.classList.contains("anchor") ? "⋯" : (e.getAttribute("aria-label") ?? e.textContent?.trim())));

/** The card as a calendar's grid draws it: the props of the contract, the letter unknown. */
function drawGridCard(n: Notice): HTMLElement {
  app.settingsCtl.settings = settings();
  const target = document.createElement("div");
  document.body.append(target);
  view = mount(MeetingCard, { target, props: { notice: n, row: { account_id: "a", message_id: "" } } });
  flushSync();
  return target;
}

function inExchange(run: () => void) {
  app.mailboxes.accounts = [{ id: "a", ews: {} } as unknown as AccountView];
  try {
    run();
  } finally {
    app.mailboxes.accounts = [];
  }
}

describe("an action a plugin adds to the row of a card in a letter", () => {
  beforeEach(() => resetAnswers());
  afterEach(() => registry.removeOwner("test"));

  it("stands at the end of the row of a cancelled meeting, and is told the notice and the letter", () => {
    const told = vi.fn((_: MeetingCardAt) => act);
    registry.add("meetingActions", "test", told);
    const n = off();
    const t = draw(n);
    expect(actionRow(t)).toEqual(["Сохранить .ics", "Открыть как текст", "⋯", "act"]);
    expect(told).toHaveBeenCalledWith({ notice: n, row: { account_id: letter.account_id, message_id: letter.message_id } });
  });

  it("stands before «⋯» of a meeting called off in Exchange, and «⋯» goes to the end", () => {
    registry.add("meetingActions", "test", () => act);
    inExchange(() => {
      const t = draw(off());
      expect(actionRow(t)).toEqual(["act", "⋯"]);
      expect(t.querySelector(".cal-a .anchor")!.classList.contains("end")).toBe(true);
    });
  });

  it("stands before «⋯» of an invitation to answer, and at the end of the row of one that is not", () => {
    registry.add("meetingActions", "test", () => act);
    expect(actionRow(draw(notice({ answerable: true })))).toEqual(["Принять", "Под вопросом", "Отклонить", "act", "⋯"]);
    unmount(view!);
    expect(actionRow(draw(notice()))).toEqual(["Добавить в календарь", "Сохранить .ics", "⋯", "act"]);
  });

  it("adds nothing when the plugin has nothing to add", () => {
    registry.add("meetingActions", "test", () => null);
    expect(actionRow(draw(notice({ answerable: true })))).toEqual(["Принять", "Под вопросом", "Отклонить", "⋯"]);
  });
});

describe("an action a plugin adds to a card without its letter, as in a calendar's grid", () => {
  beforeEach(() => resetAnswers());
  afterEach(() => registry.removeOwner("test"));

  it("makes the row of a card that has nothing else to offer, and is told an empty Message-ID", () => {
    const told = vi.fn((_: MeetingCardAt) => act);
    registry.add("meetingActions", "test", told);
    const n = off();
    expect(actionRow(drawGridCard(n))).toEqual(["act"]);
    expect(told).toHaveBeenCalledWith({ notice: n, row: { account_id: "a", message_id: "" } });
    unmount(view!);
    inExchange(() => expect(actionRow(drawGridCard(off()))).toEqual(["act"]));
  });

  it("draws no empty row when the plugin has nothing to add", () => {
    registry.add("meetingActions", "test", () => null);
    expect(drawGridCard(off()).querySelector(".cal-a")).toBeNull();
  });

  it("is left out when its plugin throws, and the card and the other actions stay", () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    registry.add("meetingActions", "test", () => {
      throw new Error("boom");
    });
    registry.add("meetingActions", "test", () => act);
    const t = drawGridCard(off());
    expect(t.querySelector(".cal-t")?.textContent).toBe("Планёрка по выпуску: сроки, заявки");
    expect(actionRow(t)).toEqual(["act"]);
    expect(logged).toHaveBeenCalledWith("plugin test:", expect.any(Error));
    logged.mockRestore();
  });

  it("follows what its provider reads", () => {
    const shown = $state({ on: false });
    registry.add("meetingActions", "test", () => (shown.on ? act : null));
    const t = drawGridCard(off());
    expect(t.querySelector(".cal-a")).toBeNull();
    shown.on = true;
    flushSync();
    expect(actionRow(t)).toEqual(["act"]);
  });
});

// The calendar of an Exchange mailbox, connected, holds one meeting.
const utc = (hour: number, minute: number): ExchangeWall => ({ year: 2030, month: 11, day: 6, hour, minute, all_day: false, zone: "UTC", offset: 0 });
const report: Event = {
  account_id: "a", id: "r", change_key: null, uid: null, title: "Отчёт по складу", start: utc(11, 30), end: utc(12, 30), all_day: false,
  location: null, organizer: null, mine: "accepted", cancelled: false, calendar: null, link: null, description: null,
};
const backend = vi.fn(async (): Promise<Span> => ({ events: [report], failed: [], calendars: [] }));
const ready: Status[] = [{ account_id: "a", kind: "exchange", state: "ready" }];
let stop: (() => void) | void;

describe("the calendar's line about another meeting at that time", () => {
  // 15:00–16:00 in Moscow, still to come by the pinned clock: the calendar says nothing about a meeting that is over.
  const coming = () => notice({ events: [meeting({ start: wall({ year: 2030 }), end: wall({ year: 2030, hour: 16 }) })] });

  function switchOn() {
    const ctx = {
      lang: () => i18n.lang,
      t: (text: { ru: string; en: string }) => (i18n.lang === "ru" ? text.ru : text.en),
      plural: (n: number, forms: { ru: PluralForms; en: PluralForms }) => {
        const set = i18n.lang === "ru" ? forms.ru : forms.en;
        return (set[new Intl.PluralRules(i18n.lang).select(n) as keyof PluralForms] ?? set.other).replace("{n}", String(n));
      },
      mail: { accounts: () => [{ id: "a" }] },
      backend: (command: string) => (command === "calendar_status" ? Promise.resolve(ready) : backend()),
      onBackend: () => {},
      ui: { page: () => {}, settingsSection: () => {}, keybinding: () => {}, meetingAction: () => {}, meetingNote: (p: (m: MeetingAt) => Rendered | null) => registry.add("meetingNotes", "calendar", p) },
    } as unknown as PluginContext;
    stop = calendar.activate(ctx);
  }

  const line = (t: HTMLElement) => t.querySelector(".clash")?.textContent?.replace(/\s+/g, " ").trim() ?? null;

  async function settle() {
    for (let i = 0; i < 3; i++) {
      await vi.dynamicImportSettled();
      await tick();
      flushSync();
    }
  }

  beforeEach(() => {
    backend.mockClear();
    vi.setSystemTime(new Date("2030-11-01T00:00:00Z"));
  });
  afterEach(() => {
    stop?.();
    vi.useRealTimers();
    registry.removeOwner("calendar");
    registry.removeOwner("test");
  });

  it("asks the calendar once and keeps the line while the card redraws", async () => {
    switchOn();
    const t = draw(coming());
    await settle();
    expect(line(t)).toBe("В это время: Отчёт по складу, 14:30–15:30");
    registry.add("rowTags", "test", () => null);
    await settle();
    expect(backend).toHaveBeenCalledTimes(1);
    expect(line(t)).toBe("В это время: Отчёт по складу, 14:30–15:30");
  });

  it("goes from the open card when the calendar is switched off", async () => {
    switchOn();
    const t = draw(coming());
    await settle();
    expect(line(t)).not.toBeNull();
    registry.removeOwner("calendar");
    flushSync();
    expect(line(t)).toBeNull();
    expect(t.querySelector(".cal-t")).not.toBeNull();
  });
});
