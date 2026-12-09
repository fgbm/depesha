// The pictures of the calendar page: a week of an Exchange mailbox, one day in a narrow window, the
// card of an invitation not answered yet and a mailbox that does not answer, in the light and the
// dark «Чернила». The stand has no Exchange: the meetings come from e2e/fake-ews.mjs. The stand's
// mailbox is added by the wizard, the Exchange one by the app's command in the first session.
//
//   SHOTS_OUT=… SHOTS_HTML=… DEPESHA_APP=… e2e/keyring.sh node e2e/calendar-shots.mjs
//
// Needs the stand seeded with `imap_helper.py demo-seed 0.8.0`, Xvfb and a debug build with
// `--features e2e` (e2e/README.md). SHOTS_HTML is one page with every frame inside and its caption
// under it (default <SHOTS_OUT>/calendar-frames.html).

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ensureStandLock } from "./stand-lock.mjs";
import { createKit } from "./shot-kit.mjs";
import { startFakeEws } from "./fake-ews.mjs";

ensureStandLock();
const out = process.env.SHOTS_OUT ?? "/tmp/depesha-calendar-shots";
const htmlPath = process.env.SHOTS_HTML ?? join(out, "calendar-frames.html");
const kit = createKit({ out, tag: "depesha-cal-", v8: true });
const { d, sleep, shot, invoke, sidebarText, openFolder } = kit;

// The owner of the demo mail (`v8`) has a work mailbox on Exchange too.
const EXCHANGE = "a.krylova@corp.example-1";
const ME = { name: "Анна Крылова", email: "a.krylova@corp.example" };
const IRINA = { name: "Ирина Соколова", email: "i.sokolova@corp.example" };
const PETR = { name: "Пётр Волков", email: "p.volkov@corp.example" };
const HR = { name: "Отдел кадров", email: "hr@corp.example" };
const ASKED = "AAMkRetro";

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
  { subject: "Обзор макетов календаря", start: at(1, 11), end: at(1, 12), location: "Переговорная 1", organizer: IRINA, response: "Accept" },
  { subject: "Согласование бюджета", start: at(1, 11, 30), end: at(1, 12, 30), location: "Переговорная 4", organizer: PETR, response: "Tentative" },
  { subject: "Планёрка отдела", start: at(2, 10), end: at(2, 10, 30), location: "Переговорная 3", organizer: IRINA, response: "Accept" },
  { subject: "Обед с партнёрами", start: at(2, 13), end: at(2, 14), location: "Ресторан «Север»", organizer: PETR, response: "Decline" },
  { id: ASKED, subject: "Ретроспектива спринта", start: at(2, 15), end: at(2, 16), location: "Переговорная 2", organizer: IRINA, response: "NoResponseReceived" },
  { subject: "Выездная конференция", start: at(3, 0), end: at(4, 0), allDay: true, location: "Технопарк", organizer: PETR, response: "Accept" },
  { subject: "Собеседование: фронтенд", start: at(3, 16), end: at(3, 17), location: "Переговорная 1", organizer: HR, response: "Accept", cancelled: true },
  { subject: "Итоги недели", start: at(4, 10), end: at(4, 11, 30), location: "Переговорная 3", organizer: ME, response: "Organizer" },
  { subject: "Демо для заказчика", start: at(4, 16, 30), end: at(4, 17, 30), location: "Zoom", organizer: PETR, response: "Accept" },
];

const frames = [];
async function take(name, caption) {
  await shot(name);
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

async function openCard() {
  const el = await d.find(`.week .ec-event[data-id="${EXCHANGE}:${ASKED}"]`);
  await d.click(el);
  await d.until("card", () => d.exec("const c = document.querySelector('.week .card'); return !!c && c.style.visibility === 'visible'"), 10000);
  await sleep(600);
}

async function closeCard() {
  await d.exec("document.querySelector('.week .card')?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))");
  await d.until("card closed", async () => (await d.findAll(".week .card")).length === 0, 5000);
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
  const head = `<!doctype html><html lang="ru"><head><meta charset="utf-8"><title>Календарь: кадры</title><style>${style}</style></head><body>`;
  const intro = `<h1>Календарь: кадры из настоящего приложения</h1><p>Ящик «Работа» — поддельный Exchange (e2e/fake-ews.mjs), неделя с ${monday.toLocaleDateString("ru-RU")}. Второй ящик — стенд GreenMail.</p>`;
  writeFileSync(htmlPath, `${head}${intro}\n${figures}\n</body></html>\n`);
  console.log(`HTML: ${htmlPath}`);
}

const ews = await startFakeEws({ meetings: MEETINGS });
try {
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

  await openCalendar();
  for (const scheme of ["light", "dark"]) {
    const dark = scheme === "dark";
    await theme(scheme);
    await take(
      `calendar-week-${scheme}`,
      `неделя, ${dark ? "тёмные «Чернила»" : "светлая тема"}: встречи ящика Exchange с понедельника по пятницу; «Выездная конференция» — на весь день в четверг; во вторник накладка; пунктир — «Ретроспектива спринта» без ответа; «Собеседование» в четверг отменено; отклонённого «Обеда с партнёрами» в среду нет.`,
    );
    await openCard();
    await take(`calendar-card-${scheme}`, `карточка встречи без ответа («Ретроспектива спринта»), открыта щелчком, ${dark ? "тёмные «Чернила»" : "светлая тема"}.`);
    await closeCard();
  }

  // The page under 700 px shows one day: today.
  await d.setRect(600, 860);
  await settled("one day", (t) => !t.includes("—"));
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await take(`calendar-day-narrow-${scheme}`, `узкое окно 600×860: один день, сегодня; ${scheme === "dark" ? "тёмные «Чернила»" : "светлая тема"}.`);
  }

  // The mailbox stops answering, and the page opened again asks it first thing.
  await d.setRect(1280, 860);
  await theme("light");
  await settled("the week again", (t) => t.includes("—"));
  await ews.stop();
  await d.button("Входящие");
  await d.until("the page closed", async () => (await d.findAll(".week")).length === 0, 10000);
  await openFolder("Календарь");
  await d.until("failed line", async () => (await title()).includes("—") && (await d.findAll(".week .lines p")).length > 0, 30000);
  await sleep(1500);
  for (const scheme of ["light", "dark"]) {
    await theme(scheme);
    await take(`calendar-failed-${scheme}`, `ящик Exchange не отвечает (поддельный сервер остановлен), страница открыта заново: строка об ошибке над сеткой; ${scheme === "dark" ? "тёмные «Чернила»" : "светлая тема"}.`);
  }
} finally {
  if (frames.length) writeHtml();
  console.log(`EWS: ${[...new Set(ews.ops)].join(", ")}`);
  await ews.stop();
  await kit.finish();
}
