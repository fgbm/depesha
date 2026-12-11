// The pictures of the calendar page: a week of an Exchange mailbox with its two calendars, the
// calendars of that mailbox in the settings, one day in a narrow window, the card of an invitation
// not answered yet, the letters in the grid and the list of a pill of several, the line of an
// overlap in an invitation in the reader, the reminders' settings, a mailbox that does not answer,
// the connecting of Yandex and Google calendars, the shades of two mailboxes' calendars, the
// answers to an invitation from the grid by a click and by a key, and the page while the only
// mailbox of a calendar waits for its Yandex password, in the light and the dark «Чернила». Of
// 0.9.1: the working time shaded and fitted by «Рабочие часы», the menu «Календари», the page's
// bar in narrow windows, the card of a meeting with a call and a description, and a cancelled
// meeting taken out of the calendar from the grid and from its letter.
// The stand has no Exchange: the meetings come from e2e/fake-ews.mjs. The stand's mailbox is added
// by the wizard, the Exchange one by the app's command in the first session.
//
//   SHOTS_OUT=… SHOTS_HTML=… DEPESHA_APP=… e2e/keyring.sh node e2e/calendar-shots.mjs
//
// Needs the stand seeded with `imap_helper.py demo-seed 0.8.0`, Xvfb and a debug build with
// `--features e2e` (e2e/README.md). SHOTS_HTML is one page with every frame inside and its caption
// under it (default <SHOTS_OUT>/calendar-frames.html). The letters stand on Thursday and Friday of
// the week, and after Thursday 09:10 their frames are left out. The invitation's meeting is on
// Friday at 16:00: run it before then. SHOTS_ONLY takes the frames named, without their theme and
// comma-separated (`calendar-card-call,calendar-removed-toast`); a part with none of them is skipped.

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ensureStandLock } from "./stand-lock.mjs";
import { createKit, root } from "./shot-kit.mjs";
import { startFakeEws } from "./fake-ews.mjs";
import { reloadWindow } from "./webdriver.mjs";

ensureStandLock();
const out = process.env.SHOTS_OUT ?? "/tmp/depesha-calendar-shots";
const htmlPath = process.env.SHOTS_HTML ?? join(out, "calendar-frames.html");
const kit = createKit({ out, tag: "depesha-cal-", v8: true });
const { d, sleep, shot, invoke, sidebarText, openFolder, openBySubject, press, textOf, closeSettings } = kit;

// The owner of the demo mail (`v8`) has a work mailbox on Exchange too.
const EXCHANGE = "a.krylova@corp.example-1";
const ME = { name: "Анна Крылова", email: "a.krylova@corp.example" };
const IRINA = { name: "Ирина Соколова", email: "i.sokolova@corp.example" };
const PETR = { name: "Пётр Волков", email: "p.volkov@corp.example" };
const HR = { name: "Отдел кадров", email: "hr@corp.example" };
const ASKED = "AAMkRetro";
const ASKED_UID = "retro-sprint@corp.example";
const CALL = "AAMkMockups";
const INTERVIEW = "AAMkInterview";
// The place has no link. Of the two in the description, only the Telemost one leads into the call.
const CALL_BODY = [
  "Смотрим макеты недели вместе с поддержкой: что пользователи спрашивают о календаре чаще всего и какие из этих вопросов макеты закрывают, а какие остаются на следующий выпуск.",
  "",
  "Повестка:",
  "1. Сетка недели и рабочее время.",
  "2. Меню календарей в полосе страницы.",
  "3. Карточка встречи и её описание.",
  "",
  "Макеты: https://wiki.example.org/design/calendar-week",
  "Подключиться из дома: https://telemost.yandex.ru/j/12345678901234",
].join("\r\n");

// The meetings of this week, Monday to Friday, in local time. One of each kind the grid draws
// apart: all day, an overlap, unanswered, declined (not drawn), cancelled, one's own.
const monday = (() => {
  const now = new Date();
  return new Date(now.getFullYear(), now.getMonth(), now.getDate() - ((now.getDay() + 6) % 7));
})();
const at = (day, h, m = 0) => new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + day, h, m);
const MEETINGS = [
  { subject: "Планёрка отдела", start: at(0, 10), end: at(0, 10, 30), location: "Переговорная 3", organizer: IRINA, response: "Accept" },
  { subject: "Разбор выпуска 0.9", start: at(0, 14), end: at(0, 15, 30), location: "Переговорная 2", organizer: PETR, response: "Accept" },
  { subject: "Звонок с поставщиком", start: at(1, 9, 30), end: at(1, 10, 30), location: "Teams", organizer: ME, response: "Organizer" },
  { id: CALL, subject: "Обзор макетов календаря", start: at(1, 11), end: at(1, 12), location: "Переговорная 1", organizer: IRINA, response: "Accept", body: CALL_BODY },
  { subject: "Согласование бюджета", start: at(1, 11, 30), end: at(1, 12, 30), location: "Переговорная 4", organizer: PETR, response: "Tentative" },
  { subject: "Планёрка отдела", start: at(2, 10), end: at(2, 10, 30), location: "Переговорная 3", organizer: IRINA, response: "Accept" },
  { subject: "Обед с партнёрами", start: at(2, 13), end: at(2, 14), location: "Ресторан «Север»", organizer: PETR, response: "Decline" },
  { id: ASKED, uid: ASKED_UID, subject: "Ретроспектива спринта", start: at(2, 15), end: at(2, 16), location: "Переговорная 2", organizer: IRINA, response: "NoResponseReceived" },
  { subject: "Выездная конференция", start: at(3, 0), end: at(4, 0), allDay: true, location: "Технопарк", organizer: PETR, response: "Accept" },
  { id: INTERVIEW, subject: "Собеседование: фронтенд", start: at(3, 16), end: at(3, 17), location: "Переговорная 1", organizer: HR, response: "Accept", cancelled: true },
  { subject: "Итоги недели", start: at(4, 10), end: at(4, 11, 30), location: "Переговорная 3", organizer: ME, response: "Organizer" },
  { subject: "Демо для заказчика", start: at(4, 16, 30), end: at(4, 17, 30), location: "Zoom", organizer: PETR, response: "Accept" },
];
// The mailbox's second calendar, in hours the first one and «Дом» below leave free; none near the
// invitation's meeting on Friday, so the line of the overlap stays the same.
const PROJECTS = {
  name: "Проекты",
  meetings: [
    { subject: "Планирование спринта", start: at(0, 16), end: at(0, 17), location: "Переговорная 1", organizer: IRINA, response: "Accept" },
    { subject: "Оценка задач", start: at(2, 11), end: at(2, 12), location: "Teams", organizer: PETR, response: "Accept" },
    { subject: "Риски проекта", start: at(3, 14), end: at(3, 15), location: "Переговорная 2", organizer: ME, response: "Organizer" },
  ],
};
const projectNames = PROJECTS.meetings.map((m) => m.subject).join(", ");

// A snooze or a deadline gone by is not drawn: the letters come back and the reminder goes off. The
// three of the group come back at one minute; the single one stands over «Итоги недели», aside of it.
const GROUP = ["Отчёт за сентябрь", "Счёт на оплату", "Договор на подпись"];
const SINGLE = "Реквизиты для оплаты";
const WAIT = "Сверка остатков по складу";
const BACK_GROUP = at(3, 9, 10);
const BACK_SINGLE = at(4, 10, 15);
const DEADLINE = at(3, 13);
const unix = (date) => Math.floor(date.getTime() / 1000);

// The stand's invitation (imap_helper.py `deliver-invite`) is of 6 November, and a meeting that is over
// gets no line: the same letter goes in with its meeting half an hour before «Демо для заказчика».
// Its clock is Moscow's, +03:00. It goes in read, so the counters of the other frames stay.
const INVITE = "Приглашение: планёрка по выпуску";
const DEMO = MEETINGS.find((m) => m.subject === "Демо для заказчика");
function deliverInvite() {
  const msk = new Date(DEMO.start.getTime() + 3 * 3600 * 1000);
  const day = msk.toISOString().slice(0, 10).replaceAll("-", "");
  const py = [
    "import sys",
    "sys.path.insert(0, sys.argv[1])",
    "import imap_helper as h",
    "subject, day, hour = sys.argv[2], sys.argv[3], int(sys.argv[4])",
    "ics = h.invitation(hour=hour).replace('20261106', day)",
    "c = h.conn()",
    "h.append(c, 'INBOX', h.invite_letter(subject, h.invite_mid(subject), ics), r'(\\Seen)')",
    "c.logout()",
  ].join("\n");
  execFileSync("python3", ["-c", py, join(root, "e2e"), INVITE, day, String(msk.getUTCHours())]);
}

// The cancellation of a meeting of next Monday in the stand's mailbox, with its own UID, as a
// Russian Exchange titles it. It goes in read too.
const CANCEL = { subject: "Отменено: Разбор заявок поддержки", uid: "support-review@corp.example", start: at(7, 11), end: at(7, 12) };
function deliverCancel() {
  const msk = new Date(CANCEL.start.getTime() + 3 * 3600 * 1000);
  const day = msk.toISOString().slice(0, 10).replaceAll("-", "");
  const py = [
    "import sys",
    "sys.path.insert(0, sys.argv[1])",
    "import imap_helper as h",
    "subject, uid, day, hour = sys.argv[2], sys.argv[3], sys.argv[4], int(sys.argv[5])",
    "ics = h.invitation(hour=hour, method='CANCEL', status='CANCELLED').replace('20261106', day)",
    "title = 'Canceled: Планёрка по выпуску: сроки, заявки'",
    "assert title in ics and h.INVITE_UID in ics",
    "ics = ics.replace(title, subject).replace(h.INVITE_UID, uid)",
    "c = h.conn()",
    "h.append(c, 'INBOX', h.invite_letter(subject, h.invite_mid(subject), ics), r'(\\Seen)')",
    "c.logout()",
  ].join("\n");
  execFileSync("python3", ["-c", py, join(root, "e2e"), CANCEL.subject, CANCEL.uid, day, String(msk.getUTCHours())]);
}

const only = process.env.SHOTS_ONLY?.split(",").map((s) => s.trim()).filter(Boolean) ?? null;
const wants = (...names) => !only || names.some((n) => only.includes(n));
const baseName = (name) => name.replace(/-(light|dark)$/, "");

const frames = [];
async function take(name, caption, opts) {
  if (!wants(baseName(name))) return;
  await shot(name, opts);
  frames.push({ name, caption });
}

async function theme(scheme) {
  await invoke("settings_set", { settings: { ...(await invoke("settings_get")), theme: scheme, look: "ink" } });
  await d.exec("document.documentElement.dataset.theme = arguments[0]", `ink-${scheme}`);
  await sleep(500);
}

// Saved by the app's own command, as the page of a mailbox saves it: the account into accounts.json,
// its password into the keyring. The next session starts with both mailboxes.
async function addExchange(url) {
  const account = {
    id: EXCHANGE,
    label: "Работа",
    display_name: ME.name,
    email: ME.email,
    username: "a.krylova",
    imap: { host: "", port: 993, security: "tls" },
    smtp: { host: "", port: 465, security: "tls" },
    save_sent_copy: false,
    ews: { url },
  };
  await invoke("account_save", { account, password: "secret" });
}

const title = () => d.exec("return document.querySelector('.week .bar h2')?.innerText ?? ''");
const meetingCount = () => d.exec("return document.querySelectorAll('.week .ec-event').length");

/** Waits for the grid to show meetings of a range whose title passes `ok`. */
async function settled(what, ok) {
  await d.until(what, async () => ok(await title()) && (await meetingCount()) > 0, 20000);
  await sleep(800);
}

async function openCalendar() {
  await d.until("calendar entry", async () => (await sidebarText()).includes("Календарь"), 30000);
  await openFolder("Календарь");
  await settled("the week", (t) => t.includes("—"));
}

const cardShown = () => d.until("card", () => d.exec("const c = document.querySelector('.week .card'); return !!c && c.style.visibility === 'visible'"), 10000);

async function openCard(id = ASKED) {
  const el = await d.find(`.week .ec-event[data-id="${EXCHANGE}:${id}"]`);
  await d.click(el);
  await cardShown();
  await sleep(600);
}

// By Enter on the meeting: a click in its middle may land on a meeting shifted over it.
async function openCardByKey(id) {
  await d.exec("[...document.querySelectorAll('.week .ec-event')].find((e) => e.dataset.id === arguments[0]).focus()", `${EXCHANGE}:${id}`);
  await d.pressKey("");
  await cardShown();
  await sleep(600);
}

async function closeCard() {
  await d.exec("document.querySelector('.week .card')?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))");
  await d.until("card closed", async () => (await d.findAll(".week .card")).length === 0, 5000);
}

const pillCount = () => d.exec("return document.querySelectorAll('.week .mailp').length");

// Four letters of the inbox snoozed, three of them to one minute, and a letter sent with a wait for an
// answer, as the compose window sends it with a date: the wait begins once the letter has gone.
async function lettersInTheWeek() {
  const account = (await invoke("accounts")).find((a) => a.id !== EXCHANGE);
  const stand = account.id;
  const inbox = await invoke("messages", { query: { account_id: stand, role: "inbox", threads: false, limit: 500 } });
  const idOf = (subject) => {
    const row = inbox.find((m) => m.subject === subject);
    if (!row) throw new Error(`нет письма «${subject}» во входящих`);
    return row.id;
  };
  await invoke("snooze", { ids: GROUP.map(idOf), until: unix(BACK_GROUP) });
  await invoke("snooze", { ids: [idOf(SINGLE)], until: unix(BACK_SINGLE) });
  const draft = {
    from: { name: account.display_name, email: account.email },
    to: [{ name: "Пётр Сидоров", email: "petr@example.com" }],
    cc: [],
    bcc: [],
    subject: WAIT,
    text: "Пётр, пришлите, пожалуйста, сверку остатков по складу.",
    in_reply_to: null,
    references: [],
    attachments: [],
  };
  const deadline = unix(DEADLINE);
  await invoke("send", {
    accountId: stand,
    draft,
    discardDraft: null,
    discardMessageId: null,
    at: null,
    followupSecs: deadline - unix(new Date()),
    followup: { due_at: deadline, deadline_at: deadline, kind: "до четверга" },
  });
  await d.until(
    "the wait",
    async () => (await invoke("messages", { query: { followups_only: true, followup_status: "active", threads: false, limit: 50 } })).some((m) => m.subject === WAIT),
    90000,
    1000,
  );
  // The group of three, the letter aside of «Итоги недели» and the deadline, heard by the open page.
  await d.until("three pills", async () => (await pillCount()) === 3, 30000);
  await sleep(800);
}

async function openGroup() {
  await d.exec("document.querySelector(`.week .mailp[data-id='mail:${arguments[0]}']`).focus()", BACK_GROUP.getTime());
  await d.pressKey("\uE007");
  await d.until("the list of the pill", () => d.exec("const c = document.querySelector('.week .card'); return !!c && c.style.visibility === 'visible' && c.querySelectorAll('.letter').length === 3"), 10000);
  await sleep(600);
}

async function lettersFrames() {
  await lettersInTheWeek();
  for (const scheme of ["light", "dark"]) {
    const dark = scheme === "dark";
    await theme(scheme);
    await take(
      `calendar-letters-${scheme}`,
      `письма в сетке, ${dark ? "тёмные «Чернила»" : "светлая тема"}: в четверг в 9:10 три отложенных письма одной пилюлей «3 письма», в 13:00 — срок ответа «Ответ нужен: ${WAIT}»; в пятницу в 10:15 «Вернётся: ${SINGLE}» стоит сбоку от встречи «Итоги недели».`,
    );
    await openGroup();
    await take(`calendar-group-${scheme}`, `Enter на пилюле «3 письма»: карточка со списком её писем, у каждого своё время; ${dark ? "тёмные «Чернила»" : "светлая тема"}.`);
    await closeCard();
  }
}

const settingsOf = async (calendar) => {
  const settings = await invoke("settings_get");
  await invoke("settings_set", { settings: { ...settings, plugin_settings: { ...settings.plugin_settings, calendar } } });
};

async function calendarSettings() {
  await press(",", { ctrlKey: true });
  await d.until("settings", async () => (await d.findAll(".prefs")).length === 1);
  await d.click(await d.find(".prefs .tab[data-page='plugins']"));
  await d.click(await d.until("calendar's entry", () => d.find(".prefs .tab[data-page='plugin:calendar']").catch(() => null)));
}

async function reminderSettings() {
  await calendarSettings();
  await d.until(
    "reminders on",
    () => d.exec("return [...document.querySelectorAll('.prefs .pane label')].find((l) => l.innerText.includes('Напоминать о встречах'))?.querySelector('input')?.checked === true"),
    10000,
  );
  await sleep(500);
}

// The calendars of the Exchange mailbox as «title on|off», in the order of the settings.
const exchangeTicks = () =>
  d.exec("return [...document.querySelectorAll(`.prefs .boxes .rw[aria-label='Работа'] .tick`)].map((l) => `${l.innerText.trim()} ${l.querySelector('input').checked ? 'on' : 'off'}`).join(', ')");

async function exchangeCalendarsFrames() {
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await calendarSettings();
    await d.until("the calendars of «Работа»", async () => (await exchangeTicks()) === `Календарь on, ${PROJECTS.name} on`, 15000);
    await sleep(500);
    await take(
      `calendar-settings-exchange-${scheme}`,
      `Настройки → Плагины → Календарь, «Календари ящиков»: ящик «Работа» (Exchange) подключён, у него два календаря поддельного сервера, оба с галочкой — «Календарь» с точкой цвета ящика и «${PROJECTS.name}» с точкой его оттенка; ящика стенда без календаря в группе нет; «Напоминать о встречах» выключено, как во всём профиле кадров; ${scheme === "dark" ? "тёмные «Чернила»" : "светлая тема"}.`,
    );
    await closeSettings();
  }
}

// The connecting of the calendars. Two more mailboxes of the stand stand for Yandex and Google, and
// the stand's own one, named «Дом», for a Yandex mailbox connected, with three calendars. The stand
// has no Yandex, Google or CalDAV, and the fake Exchange has no letters: the page's asks of
// `calendar_status`, `calendar_list`, `calendar_events` and `meeting_letter` are answered by
// `answerHere`, every other command goes to the backend. `calendar_saved` answers that nothing is
// saved: the saved meetings lack the scripted ones, and a frame must not catch them before the answer.
const YANDEX = { id: "krylova@example.com-1", label: "Яндекс", email: "krylova@example.com", username: "alice" };
const GMAIL = { id: "anna.krylova@example.com-1", label: "Gmail", email: "anna.krylova@example.com", username: "bob" };
const HOME = "Дом";
const CALENDARS = [
  { href: "/calendars/anna/events-default/", name: "Мои события" },
  { href: "/calendars/anna/family/", name: "Семья" },
  { href: "/calendars/anna/holidays/", name: "Праздники" },
];
// In the hours the Exchange mailbox leaves free, of the first two calendars: the third is unticked.
const OWN = [
  { title: "Тренировка", start: at(0, 12), end: at(0, 13), location: "Фитнес-клуб", calendar: 0 },
  { title: "Стоматолог", start: at(1, 15), end: at(1, 16), location: "Клиника на Садовой", calendar: 0 },
  { title: "Родительское собрание", start: at(2, 17), end: at(2, 18), location: "Школа № 12", calendar: 1 },
  { title: "Обед с мамой", start: at(3, 12, 30), end: at(3, 13, 30), location: null, calendar: 1 },
  { title: "Йога", start: at(4, 12), end: at(4, 13), location: "Студия на Лесной", calendar: 0 },
];

// A floating time, read by the reader's clock, as a CalDAV event without a zone is.
const wall = (t) => ({ year: t.getFullYear(), month: t.getMonth() + 1, day: t.getDate(), hour: t.getHours(), minute: t.getMinutes(), all_day: false, zone: null, offset: null });

function connectPlan(home) {
  const calendars = CALENDARS.map((c) => ({ account_id: home, ...c }));
  return {
    status: [
      { account_id: home, kind: "yandex", state: "ready" },
      { account_id: YANDEX.id, kind: "yandex", state: "needs_password" },
      { account_id: GMAIL.id, kind: "google", state: "needs_access" },
    ],
    lists: { [home]: calendars },
    calendars,
    events: OWN.map((m, i) => ({
      from: unix(m.start),
      to: unix(m.end),
      event: {
        account_id: home,
        id: `own-${i + 1}`,
        change_key: null,
        uid: `own-${i + 1}@example.org`,
        title: m.title,
        start: wall(m.start),
        end: wall(m.end),
        all_day: false,
        location: m.location,
        organizer: null,
        mine: "organizer",
        cancelled: false,
        calendar: CALENDARS[m.calendar].href,
      },
    })),
    letter: { uid: ASKED_UID, answer: { message_id: "invite-retro-sprint@corp.example", answerable: true, answer: null } },
  };
}

// Tauri's `invoke` cannot be replaced (kit.mjs `pickFolder`): the request is caught under it, at
// `fetch("ipc://localhost/<command>")`. A list and the meetings are added to the backend's own
// answer, and an error of the backend goes as it is.
const answerHere = (plan) =>
  d.exec(
    `const plan = arguments[0];
    const fetch = window.fetch;
    const ok = (v) => new Response(JSON.stringify(v), { headers: { "Content-Type": "application/json", "Tauri-Response": "ok" } });
    const plus = async (url, init, add) => {
      const r = await fetch(url, init);
      return r.headers.get("Tauri-Response") === "ok" ? ok(add(await r.json())) : r;
    };
    window.fetch = (url, init) => {
      const cmd = decodeURIComponent(String(url)).split("/").pop();
      const args = typeof init?.body === "string" ? JSON.parse(init.body) : {};
      if (cmd === "calendar_status") return plus(url, init, (all) => [...all, ...plan.status]);
      if (cmd === "calendar_list" && plan.lists[args.accountId]) return Promise.resolve(ok(plan.lists[args.accountId]));
      if (cmd === "calendar_saved") return Promise.resolve(ok(null));
      if (cmd === "calendar_events") {
        const own = plan.events.filter((e) => e.from < args.to && e.to > args.from).map((e) => e.event);
        return plus(url, init, (span) => ({ ...span, events: [...span.events, ...own], calendars: [...span.calendars, ...plan.calendars] }));
      }
      if (cmd === "meeting_letter" && args.uid === plan.letter.uid) return Promise.resolve(ok(plan.letter.answer));
      return fetch(url, init);
    };`,
    plan,
  );

async function addStandBox({ id, label, email, username }) {
  const server = (port) => ({ host: "127.0.0.1", port, security: "plain" });
  const account = { id, label, display_name: ME.name, email, username, imap: server(3143), smtp: server(3025), save_sent_copy: true };
  await invoke("account_save", { account, password: "secret" });
}

// The page reads the mailboxes at its start: the ones added come with a new session, as in kit.boot.
async function restart() {
  await d.quit();
  await sleep(1500);
  await d.start(process.env.DEPESHA_APP ?? join(root, "target/debug/depesha"));
  await d.until("the new mailboxes", async () => (await sidebarText().catch(() => "")).includes(GMAIL.label), 60000);
  await d.button("Входящие");
  await d.setRect(1280, 860);
  await sleep(1500);
}

// The fake Exchange above is stopped by now: this one has the same calendars under another port.
async function connectFrames() {
  const exchange = await startFakeEws({ meetings: MEETINGS, calendars: [PROJECTS] });
  try {
    await addExchange(exchange.url);
    for (const box of [YANDEX, GMAIL]) await addStandBox(box);
    const home = (await invoke("accounts")).find((a) => ![EXCHANGE, YANDEX.id, GMAIL.id].includes(a.id)).id;
    await invoke("account_patch_own", { id: home, patch: { label: HOME } });
    const settings = await invoke("settings_get");
    const calendar = { ...settings.plugin_settings.calendar, hidden: { [home]: [CALENDARS[2].href] } };
    await invoke("settings_set", { settings: { ...settings, plugin_settings: { ...settings.plugin_settings, calendar } } });
    await restart();
    await theme("light");
    await answerHere(connectPlan(home));
    // The plugin asked for the calendars at its start, before the answers above; it asks again on this word of the backend.
    await invoke("plugin:event|emit", { event: "calendar-changed", payload: {} });
    await openCalendar();
    await d.until("the quiet line and the meetings of «Дом»", async () => (await d.findAll(".week .quiet")).length === 1 && (await d.findAll(`.week .ec-event[data-id^="${home}:"]`)).length > 0, 20000);
    await sleep(800);
    await connectShots();
    await waitingFrames();
  } finally {
    await exchange.stop();
  }
}

// The Exchange mailbox goes, and «Яндекс» alone may have a calendar, waiting for its password. With
// no calendar connected the quiet line has no «×» and shows though «×» was pressed before. A new
// page drops the answers of `answerHere` for «Дом» and «Gmail».
async function waitingFrames() {
  await invoke("account_remove", { id: EXCHANGE });
  await reloadWindow(d);
  await answerHere({ status: [{ account_id: YANDEX.id, kind: "yandex", state: "needs_password" }], lists: {}, calendars: [], events: [], letter: { uid: null } });
  await invoke("plugin:event|emit", { event: "calendar-changed", payload: {} });
  await d.until("calendar entry", async () => (await sidebarText()).includes("Календарь"), 30000);
  await openFolder("Календарь");
  await d.until(
    "the quiet line over an empty week",
    async () =>
      (await title()).includes("—") &&
      (await d.findAll(".week .quiet .connect")).length === 1 &&
      (await d.findAll(".week .quiet .hide")).length === 0 &&
      (await meetingCount()) === 0,
    20000,
  );
  await sleep(800);
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await take(
      `calendar-waiting-${scheme}`,
      `ящик Exchange убран командой приложения; календарь может быть только у ящика «Яндекс», и он ждёт пароль приложения: пункт «Календарь» в боковой панели есть, над пустой неделей тихая строка с «Подключить» и без «×» — «×» нажат в кадрах выше, но без подключённого календаря строку не скрыть; ${scheme === "dark" ? "тёмные «Чернила»" : "светлая тема"}. Состояние «Яндекса» (calendar_status) ${scripted}; «Дом» и «Gmail» здесь — ящики без календаря.`,
    );
  }
}

const scripted = "подставляет сценарий: у стенда нет Яндекса, Google и CalDAV";

async function connectShots() {
  for (const scheme of ["light", "dark"]) {
    const look = scheme === "dark" ? "тёмные «Чернила»" : "светлая тема";
    await theme(scheme);
    await take(
      `calendar-connect-quiet-${scheme}`,
      `страница календаря, пока календари двух ящиков не подключены: тихая строка над сеткой с «Подключить» и «×»; ${look}. Ящики «Яндекс» и «Gmail» — ящики стенда, их состояния (calendar_status) ${scripted}; встречи ящика «Дом» (calendar_events) — тоже.`,
    );
    await d.click(await d.find(".week .quiet .connect"));
    await d.until("the mailboxes' rows", () => d.exec("return document.querySelectorAll('.prefs .boxes .rw').length === 4 && document.querySelectorAll('.prefs .boxes .tick').length === 5"), 10000);
    await sleep(1500);
    await take(
      `calendar-connect-settings-${scheme}`,
      `«Подключить» в тихой строке открыл Настройки → Плагины → Календарь, «Календари ящиков»: «Работа» (Exchange) подключён, два его календаря от поддельного сервера — «Календарь» и «${PROJECTS.name}»; «Дом» (Яндекс) подключён, три календаря, «Праздники» без галочки; «Яндекс» ждёт пароль приложения; «Gmail» ждёт доступ к календарю; «Напоминать о встречах» выключено, как во всём профиле кадров; ${look}. Состояния ящиков (calendar_status) и список календарей «Дом» (calendar_list) ${scripted}.`,
    );
    await closeSettings();
  }

  await d.click(await d.find(".week .quiet .hide"));
  await d.until("the quiet line hidden", async () => (await d.findAll(".week .quiet")).length === 0, 5000);
  for (const scheme of ["light", "dark"]) {
    const dark = scheme === "dark";
    await theme(scheme);
    await take(
      `calendar-week-shades-${scheme}`,
      `неделя после «×» в тихой строке: у каждого из двух ящиков два календаря двумя оттенками его цвета; «Работа» (Exchange) — «Календарь» цветом ящика, «${PROJECTS.name}» (${projectNames}) ${dark ? "светлее" : "темнее"}; «Дом» — «Мои события» (Тренировка, Стоматолог, Йога) цветом ящика, «Семья» (Родительское собрание, Обед с мамой) ${dark ? "светлее" : "темнее"}; ${dark ? "тёмные «Чернила»" : "светлая тема"}. Встречи «Дом» (calendar_events) ${scripted}; встречи Exchange — от поддельного сервера.`,
    );
  }

  for (const scheme of ["light", "dark"]) {
    const look = scheme === "dark" ? "тёмные «Чернила»" : "светлая тема";
    await theme(scheme);
    await openCard();
    await d.until("the answers", () => d.exec("return [...document.querySelectorAll('.week .card button')].some((b) => b.innerText.includes('Принять'))"), 10000);
    await sleep(600);
    await take(
      `calendar-grid-answers-${scheme}`,
      `карточка приглашения без ответа («Ретроспектива спринта»), открыта щелчком в сетке: «Принять», «Под вопросом», «Отклонить»; ${look}. Письмо-приглашение этой встречи (meeting_letter) подставлено сценарием: у поддельного Exchange нет писем.`,
    );
    // A real Esc, not closeCard(): the focus goes back to the meeting as it does for the keyboard.
    await d.pressKey("\uE00C");
    await d.until("the focus on the meeting", () => d.exec("return !document.querySelector('.week .card') && document.activeElement?.dataset.id === arguments[0]", `${EXCHANGE}:${ASKED}`), 5000);
    await d.pressKey("y");
    await d.until("the answers' menu", async () => (await d.findAll(".pop .mi")).length === 3, 10000);
    // A key's menu holds the focus on its first answer; ↓ moves it on, so the background is the cursor, not a hover.
    await d.pressKey("");
    await d.until(
      "the cursor on «Под вопросом»",
      () => d.exec("const f = document.activeElement; return document.documentElement.dataset.input === 'keyboard' && !!f?.closest('.pop') && f.innerText.includes('Под вопросом')"),
      5000,
    );
    await sleep(600);
    await take(
      `calendar-grid-key-menu-${scheme}`,
      `Esc закрыл карточку, фокус вернулся на «Ретроспективу спринта» в сетке, нажаты «y» и ↓: меню ответов ядра под встречей, «Принять» 1, «Под вопросом» 2, «Отклонить» 3; курсор клавиатуры (фон выбора) — на «Под вопросом»; ${look}. Письмо-приглашение (meeting_letter) подставлено сценарием.`,
    );
    await d.pressKey("\uE00C");
    await d.until("the menu closed", async () => (await d.findAll(".pop .mi")).length === 0, 5000);
  }
}

// The frames of 0.9.1, by name without the theme.
const NEW = [
  "calendar-work-time",
  "calendar-work-hours-on",
  "calendar-bar-650",
  "calendar-calendars-menu",
  "calendar-bar-narrowest",
  "calendar-card-call",
  "calendar-card-call-open",
  "calendar-cancelled-card",
  "calendar-removed-toast",
  "calendar-letter-removed",
];
const isNew = (name) => NEW.includes(baseName(name));
const lookOf = (scheme) => (scheme === "dark" ? "тёмные «Чернила»" : "светлая тема");
const [DOWN, ESC] = ["", ""];

const workPressed = () => d.exec("return [...document.querySelectorAll('.week .bar .btn')].find((b) => b.innerText.trim() === 'Рабочие часы')?.getAttribute('aria-pressed') ?? null");

// A setting's «09:00» as «9:00», `shift` hours later.
function clockOf(text, shift = 0) {
  const [h, m = "00"] = text.split(":");
  return `${Number(h) + shift}:${m}`;
}

async function workTimeFrames() {
  const { day_start: from, evening_start: to } = await invoke("settings_get");
  const span = `${clockOf(from)}–${clockOf(to)}`;
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await take(
      `calendar-work-time-${scheme}`,
      `рабочее время в сетке недели, «Рабочие часы» выключено: на рабочих днях затенены часы до и после рабочего дня профиля (${span}, Настройки → «Отложить и ожидание»), суббота и воскресенье затенены целиком; сетка открыта с часа до начала рабочего дня; ${lookOf(scheme)}.`,
    );
  }
  await d.chord([""], "0");
  await d.until("«Рабочие часы» on", async () => (await workPressed()) === "true", 5000);
  await sleep(1000);
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await take(
      `calendar-work-hours-on-${scheme}`,
      `Ctrl+0 включил «Рабочие часы» (кнопка нажата): рабочий день с часом до и после, ${clockOf(from, -1)}–${clockOf(to, 1)}, вписан в высоту окна, часы стали выше; ${lookOf(scheme)}.`,
    );
  }
  await d.chord([""], "0");
  await d.until("«Рабочие часы» off", async () => (await workPressed()) === "false", 5000);
  await sleep(800);
}

const menuAt = () =>
  d.exec("const a = document.activeElement; return a?.getAttribute('role') === 'menuitemcheckbox' ? `${a.innerText.trim()} ${a.getAttribute('aria-checked')}` : null");
const menuButton = () => textOf(".week .bar .cals");
const projectsShown = () => d.exec("return [...document.querySelectorAll('.week .ec-event')].some((e) => arguments[0].some((s) => e.innerText.includes(s)))", PROJECTS.meetings.map((m) => m.subject));

// The rows of the page's bar, top to bottom: the texts of its title and buttons, by the middles of their boxes.
const barRows = () =>
  d.exec(
    `const items = [...document.querySelector('.week .bar').children].map((c) => { const r = c.getBoundingClientRect(); return { y: (r.top + r.bottom) / 2, x: r.left, text: c.innerText.trim().replace(/\\s+/g, ' ') }; }).sort((a, b) => a.y - b.y);
    const rows = [];
    for (const it of items) { const last = rows.at(-1); if (last && it.y - last.y <= 8) last.items.push(it); else rows.push({ y: it.y, items: [it] }); }
    return rows.map((r) => r.items.sort((a, b) => a.x - b.x).map((i) => i.text));`,
  );
const ROWS = ["", "одну строку", "две строки", "три строки", "четыре строки"];
const CONSENT = "вид полосы в узком окне — на согласие оператора";

// Today may have no meetings: the bar is waited for by its title alone.
async function narrowBar(width, name, what) {
  await d.setRect(width, 860);
  await d.until("one day", async () => !(await title()).includes("—"), 20000);
  await sleep(1500);
  const [rows, inner] = [await barRows(), await d.exec("return window.innerWidth")];
  const shape = rows.map((r) => r.map((t) => `«${t}»`).join(" ")).join(" / ");
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await take(`${name}-${scheme}`, `окно ${inner}×860, один день: полоса страницы в ${ROWS[rows.length] ?? `${rows.length} строк`} (${shape}), ${what}; ${CONSENT}; ${lookOf(scheme)}.`);
  }
}

// The menu opened by «v» from the grid; ↓ and a space hide «Проекты», and the menu stays open.
async function calendarsMenuFrames() {
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await d.exec("document.querySelector('.week .grid').focus()");
    await d.pressKey("v");
    await d.until("the menu on «Календарь»", async () => (await menuAt()) === "Календарь true", 5000);
    await d.pressKey(DOWN);
    await d.until(`«${PROJECTS.name}»`, async () => (await menuAt())?.startsWith(PROJECTS.name), 5000);
    if ((await menuAt()) === `${PROJECTS.name} true`) await d.pressKey(" ");
    await d.until(
      `«${PROJECTS.name}» hidden`,
      async () => (await menuAt()) === `${PROJECTS.name} false` && (await menuButton()).includes("скрыт 1") && !(await projectsShown()),
      10000,
    );
    await sleep(600);
    await take(
      `calendar-calendars-menu-${scheme}`,
      `v открыл меню «Календари» у кнопки в полосе страницы, ↓ и пробел сняли галочку с «${PROJECTS.name}»: меню осталось открытым, курсор клавиатуры (фон выбора) — на «${PROJECTS.name}», у «Календарь» галочка; кнопка — «${(await menuButton()).trim()}», встреч «${PROJECTS.name}» (${projectNames}) в сетке нет; ${lookOf(scheme)}.`,
    );
    await d.pressKey(ESC);
    await d.until("the menu closed", async () => (await d.findAll(".week [role='menu']")).length === 0, 5000);
  }
}

async function barFrames() {
  await narrowBar(650, "calendar-bar-650", "все календари показаны");
  await d.setRect(1280, 860);
  await settled("the week", (t) => t.includes("—"));
  await calendarsMenuFrames();
  await narrowBar(520, "calendar-bar-narrowest", `самое узкое окно приложения (minWidth 520), календарь «${PROJECTS.name}» скрыт, у кнопки «Календари» число скрытых`);
  const { hidden, ...calendar } = (await invoke("settings_get")).plugin_settings.calendar;
  await settingsOf({ ...calendar, hidden: { ...hidden, [EXCHANGE]: [] } });
  await d.setRect(1280, 860);
  await settled("the week", (t) => t.includes("—"));
  await d.until(`«${PROJECTS.name}» back`, projectsShown, 20000);
}

async function callCardFrames() {
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await openCardByKey(CALL);
    await d.until("«Ещё» under the description", async () => (await d.findAll(".week .card .cal-d .more")).length === 1, 10000);
    await sleep(400);
    await take(
      `calendar-card-call-${scheme}`,
      `карточка встречи «Обзор макетов календаря» (Enter на встрече в сетке): «Подключиться» своей строкой под местом «Переговорная 1» — ссылка Телемоста из описания встречи; описание с поддельного Exchange (GetItem, item:Body) свёрнуто до трёх строк, под ним «Ещё»; ${lookOf(scheme)}.`,
    );
    await d.exec("document.querySelector('.week .card .cal-d .more').click()");
    await d.until("the description unfolded", () => d.exec("return document.querySelector('.week .card .cal-d .more')?.getAttribute('aria-expanded') === 'true'"), 5000);
    await sleep(400);
    await take(
      `calendar-card-call-open-${scheme}`,
      `та же карточка после «Ещё»: описание целиком — повестка и две ссылки, на вики с макетами и на Телемост; ссылки — ссылки, «Ещё» стало «Свернуть»; ${lookOf(scheme)}.`,
    );
    await closeCard();
  }
}

const shownIn = (id) => d.exec("return [...document.querySelectorAll('.week .ec-event')].some((e) => e.dataset.id === arguments[0])", `${EXCHANGE}:${id}`);
const pressIn = (css, text) => d.exec("const b = [...document.querySelectorAll(arguments[0])].find((x) => x.innerText.includes(arguments[1])); b?.click(); return !!b", css, text);
const DONE = "Встреча удалена из календаря";
const toastShown = () => d.exec("return [...document.querySelectorAll('.toasts .toast')].some((t) => t.innerText.includes(arguments[0]))", DONE);
const undoRemoval = () => d.exec("[...document.querySelectorAll('.toasts .toast')].find((t) => t.innerText.includes(arguments[0]))?.querySelector('.act')?.click()", DONE);

// The toast «Отменено» of an undo before would stand in the next frame.
const noToasts = () => d.until("the toasts gone", () => d.exec("return document.querySelectorAll('.toasts .toast').length === 0"), 30000);

// Each removal is undone before its toast runs out: the fake Exchange keeps the meeting.
async function cancelledFrames() {
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await openCardByKey(INTERVIEW);
    await d.until("«Удалить из календаря»", () => d.exec("return [...document.querySelectorAll('.week .card button')].some((b) => b.innerText.includes('Удалить из календаря'))"), 10000);
    await sleep(400);
    await take(
      `calendar-cancelled-card-${scheme}`,
      `карточка отменённой встречи «Собеседование: фронтенд» (Enter на встрече в сетке): пометка «Отменена», время и место зачёркнуты, строка об отмене организатором, внизу «Удалить из календаря»; ${lookOf(scheme)}.`,
    );
    await noToasts();
    await pressIn(".week .card button", "Удалить из календаря");
    await d.until("the meeting gone and the toast", async () => !(await shownIn(INTERVIEW)) && (await toastShown()), 5000);
    await sleep(300);
    await take(
      `calendar-removed-toast-${scheme}`,
      `сразу после «Удалить из календаря»: карточка закрылась, встречи в четверг в 16:00 в сетке нет, внизу тост «${DONE}» с «Отменить»; сервер спрашивается, только когда тост уйдёт, — здесь нажато «Отменить», и встреча вернулась; ${lookOf(scheme)}.`,
      { toasts: true },
    );
    await undoRemoval();
    await d.until("the meeting back", () => shownIn(INTERVIEW), 20000);
  }
  if (ews.removed.length) throw new Error(`Exchange удалил встречу до конца тоста: ${ews.removed}`);
}

const letterButton = (text) => d.exec("return [...document.querySelectorAll('.reader .cal button')].some((b) => b.innerText.includes(arguments[0]))", text);

// The fake Exchange has no letters: the stand's mailbox stands for a Yandex one with the cancelled
// meeting in its calendar, by `answerHere`. The page is reloaded after, which drops those answers.
async function letterRemovedFrames() {
  const stand = (await invoke("accounts")).find((a) => a.id !== EXCHANGE).id;
  await d.button("Входящие");
  await d.until("the page closed", async () => (await d.findAll(".week")).length === 0, 10000);
  const event = {
    account_id: stand,
    id: "support-review",
    change_key: null,
    uid: CANCEL.uid,
    title: "Разбор заявок поддержки",
    start: wall(CANCEL.start),
    end: wall(CANCEL.end),
    all_day: false,
    location: "Переговорная 2",
    link: null,
    description: null,
    organizer: null,
    mine: "accepted",
    cancelled: true,
    calendar: CALENDARS[0].href,
  };
  await answerHere({
    status: [{ account_id: stand, kind: "yandex", state: "ready" }],
    lists: {},
    calendars: [],
    events: [{ from: unix(CANCEL.start), to: unix(CANCEL.end), event }],
    letter: { uid: null },
  });
  await invoke("plugin:event|emit", { event: "calendar-changed", payload: {} });
  await openBySubject(CANCEL.subject);
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await d.until("«Удалить из календаря» in the letter", () => letterButton("Удалить из календаря"), 20000);
    await noToasts();
    await pressIn(".reader .cal button", "Удалить из календаря");
    await d.until("the line in the card and the toast", async () => (await textOf(".reader .cal")).includes("Удалена из календаря") && (await toastShown()), 5000);
    await sleep(300);
    await take(
      `calendar-letter-removed-${scheme}`,
      `письмо об отмене встречи в ящике стенда, нажато «Удалить из календаря» в карточке письма: карточка осталась открытой, на месте кнопки — строка «Удалена из календаря», внизу тост «${DONE}» с «Отменить» (нажато после кадра); ${lookOf(scheme)}. Календарь ящика стенда и отменённая встреча в нём (calendar_status, calendar_events) ${scripted}, у поддельного Exchange нет писем.`,
      { toasts: true },
    );
    await undoRemoval();
    await d.until("the button back", () => letterButton("Удалить из календаря"), 10000);
  }
  await reloadWindow(d);
  await d.until("calendar entry", async () => (await sidebarText()).includes("Календарь"), 30000);
}

const escHtml = (s) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

function writeHtml() {
  const figures = frames
    .map(({ name, caption }) => {
      const png = readFileSync(join(out, `${name}.png`)).toString("base64");
      return `<figure><img alt="${escHtml(name)}" src="data:image/png;base64,${png}"><figcaption><b>${escHtml(name)}</b> — ${escHtml(caption)}</figcaption></figure>`;
    })
    .join("\n");
  const style =
    "body{font:15px/1.45 system-ui,sans-serif;max-width:1320px;margin:24px auto;padding:0 16px;background:#f3f1ec;color:#222}" +
    "figure{margin:0 0 40px}img{max-width:100%;border:1px solid #c9c5bd;border-radius:6px}figcaption{margin-top:8px}";
  const onlyNew = frames.every((f) => isNew(f.name));
  const head = `<!doctype html><html lang="ru"><head><meta charset="utf-8"><title>Календарь${onlyNew ? " 0.9.1" : ""}: кадры</title><style>${style}</style></head><body>`;
  const intro = [
    `<h1>Календарь${onlyNew ? " 0.9.1" : ""}: кадры из настоящего приложения</h1><p>Ящик «Работа» — поддельный Exchange (e2e/fake-ews.mjs) с двумя календарями, «Календарь» и «${PROJECTS.name}», неделя с ${monday.toLocaleDateString("ru-RU")}. Второй ящик — стенд GreenMail.`,
    onlyNew
      ? ""
      : ` Письма в сетке отложены и отправлены командами приложения, приглашение — письмо стенда deliver-invite с датой этой недели. Напоминания о встречах в профиле кадров выключены, кроме кадров настроек. В кадрах подключения ящики «Дом» (первый ящик стенда, переименованный командой приложения), «Яндекс» и «Gmail» — ящики стенда; что за них ответил сценарий, сказано под каждым кадром. В последних кадрах ящик «Работа» убран командой приложения.`,
    "</p>",
    frames.some((f) => isNew(f.name))
      ? "<p>Не снято: напоминание на рабочем столе с «Подключиться» — это уведомление системы, а не окно приложения; профиль кадров запускается без уведомлений (DEPESHA_NO_NOTIFICATIONS=1), и снимок окна его не видит.</p>"
      : "",
  ].join("");
  writeFileSync(htmlPath, `${head}${intro}\n${figures}\n</body></html>\n`);
  console.log(`HTML: ${htmlPath}`);
}

// Snoozed past their time, the letters would be back in the inbox at once, and the grid would have none.
const lettersFit = Date.now() < BACK_GROUP.getTime();
const ews = await startFakeEws({ meetings: MEETINGS, calendars: [PROJECTS] });
try {
  if (wants("calendar-overlap")) deliverInvite();
  if (wants("calendar-letter-removed")) deliverCancel();
  await kit.boot({
    prepare: async () => {
      const settings = await invoke("settings_get");
      // The meetings of the fake Exchange are this week's: a reminder's toast must not land in a frame.
      const plugins = { ...settings.plugin_settings, calendar: { ...settings.plugin_settings?.calendar, remind: false } };
      await invoke("settings_set", { settings: { ...settings, theme: "light", look: "ink", language: "ru", plugin_settings: plugins } });
      await addExchange(ews.url);
    },
  });
  await d.until("both mailboxes", async () => (await sidebarText()).includes("Работа"), 60000);
  await d.setRect(1280, 860);
  await sleep(1500);

  if (wants("calendar-week", "calendar-card")) {
    await openCalendar();
    for (const scheme of ["light", "dark"]) {
      const dark = scheme === "dark";
      await theme(scheme);
      await take(
        `calendar-week-${scheme}`,
        `неделя, ${dark ? "тёмные «Чернила»" : "светлая тема"}: встречи ящика Exchange с понедельника по пятницу из двух его календарей — «Календарь» цветом ящика, «${PROJECTS.name}» (${projectNames}) оттенком этого цвета, ${dark ? "светлее" : "темнее"}; «Выездная конференция» — на весь день в четверг; во вторник накладка; пунктир — «Ретроспектива спринта» без ответа; «Собеседование» в четверг отменено; отклонённого «Обеда с партнёрами» в среду нет.`,
      );
      await openCard();
      await take(`calendar-card-${scheme}`, `карточка встречи без ответа («Ретроспектива спринта»), открыта щелчком, ${dark ? "тёмные «Чернила»" : "светлая тема"}.`);
      await closeCard();
    }
  }
  if (wants("calendar-settings-exchange")) await exchangeCalendarsFrames();

  if (wants("calendar-letters", "calendar-group")) {
    await theme("light");
    if (lettersFit) {
      await openCalendar();
      await lettersFrames();
    } else console.log("Письма в сетке не сняты: четверг 09:10 этой недели прошёл.");
  }

  // The page under 700 px shows one day: today.
  if (wants("calendar-day-narrow")) {
    await openCalendar();
    await d.setRect(600, 860);
    await settled("one day", (t) => !t.includes("—"));
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      await take(`calendar-day-narrow-${scheme}`, `узкое окно 600×860: один день, сегодня; ${scheme === "dark" ? "тёмные «Чернила»" : "светлая тема"}.`);
    }
    await d.setRect(1280, 860);
  }

  // The invitation in the reader: its meeting overlaps one of the Exchange mailbox.
  if (wants("calendar-overlap")) {
    await theme("light");
    await d.button("Входящие");
    await d.until("the page closed", async () => (await d.findAll(".week")).length === 0, 10000);
    await openBySubject(INVITE);
    await d.until("overlap line", async () => (await textOf(".reader .cal")).includes("В это время"), 20000);
    await sleep(600);
    const clash = (await textOf(".reader .clash")).trim();
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      await take(
        `calendar-overlap-${scheme}`,
        `приглашение в ящике стенда (письмо deliver-invite, его встреча перенесена на пятницу этой недели): строка «${clash}» о встрече ящика Exchange; ${scheme === "dark" ? "тёмные «Чернила»" : "светлая тема"}.`,
      );
    }
  }

  // The shots keep the reminders off; the section is shown as a new user has it.
  if (wants("calendar-reminders")) {
    const { remind: off, ...calendar } = (await invoke("settings_get")).plugin_settings.calendar;
    await settingsOf(calendar);
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      await reminderSettings();
      await take(
        `calendar-reminders-${scheme}`,
        `Настройки → Плагины → Календарь: раздел «Напоминания о встречах» как по умолчанию — «Напоминать о встречах» включено, «За сколько минут» — 10 минут; ${scheme === "dark" ? "тёмные «Чернила»" : "светлая тема"}.`,
      );
      await closeSettings();
    }
    await settingsOf({ ...calendar, remind: off });
  }

  if (wants(...NEW)) {
    await theme("light");
    await openCalendar();
    // The pointer and the focus the start left on the sidebar's «Входящие» show its star.
    await d.moveTo(await d.find(".week .bar h2"));
    await d.exec("document.querySelector('.week .grid').focus()");
    if (wants("calendar-work-time", "calendar-work-hours-on")) await workTimeFrames();
    if (wants("calendar-bar-650", "calendar-calendars-menu", "calendar-bar-narrowest")) await barFrames();
    if (wants("calendar-card-call", "calendar-card-call-open")) await callCardFrames();
    if (wants("calendar-cancelled-card", "calendar-removed-toast")) await cancelledFrames();
    if (wants("calendar-letter-removed")) await letterRemovedFrames();
  }

  // The mailbox stops answering, and the page opened again asks it first thing.
  if (wants("calendar-failed", "calendar-failed-open")) {
    const fails = ".week .bar .fails";
    const list = `${fails} ~ [role=menu]`;
    await theme("light");
    await openCalendar();
    await ews.stop();
    await d.button("Входящие");
    await d.until("the page closed", async () => (await d.findAll(".week")).length === 0, 10000);
    await openFolder("Календарь");
    await d.until("the button of the failures", async () => (await title()).includes("—") && (await d.findAll(fails)).length > 0, 30000);
    await sleep(1500);
    const label = await d.exec("return document.querySelector(arguments[0]).getAttribute('aria-label')", fails);
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      await take(
        `calendar-failed-${scheme}`,
        `ящик Exchange не отвечает (поддельный сервер остановлен), страница открыта заново: в полосе страницы перед «Календари» кнопка «⚠ 1» (её имя — «${label}»), над сеткой строки об ошибке нет${lettersFit ? ", письма в сетке остались" : ""}; ${lookOf(scheme)}.`,
      );
    }
    // After the closed frames: the focus Esc gives back to the button would ring it in them.
    for (const scheme of wants("calendar-failed-open") ? ["light", "dark"] : []) {
      await theme(scheme);
      await d.click(await d.find(fails));
      await d.until("the list of the failures", () => d.exec("return document.querySelector(arguments[0])?.style.visibility === 'visible'", list), 5000);
      await sleep(400);
      const row = await d.exec("return document.querySelector(arguments[0] + ' .row').innerText.trim().replace(/\\s*\\n\\s*/g, ' — ')", list);
      await take(`calendar-failed-open-${scheme}`, `нажата кнопка «⚠ 1»: под ней список ошибок — точка цвета ящика, «${row}» (имя ящика и слова сервера), внизу «Повторить»; ${lookOf(scheme)}.`);
      await d.pressKey(ESC);
      await d.until("the list closed", async () => (await d.findAll(list)).length === 0, 5000);
    }
  }

  if (wants("calendar-connect-quiet", "calendar-connect-settings", "calendar-week-shades", "calendar-grid-answers", "calendar-grid-key-menu", "calendar-waiting")) await connectFrames();
} finally {
  if (frames.length) writeHtml();
  console.log(`EWS: ${[...new Set(ews.ops)].join(", ")}`);
  await ews.stop();
  await kit.finish();
}
