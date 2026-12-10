// Section "mcp" of the run (see e2e/shard.mjs for the split into parts).
//
// The run plays the agent program: it speaks MCP over HTTP to the app, as Claude Code does, and
// looks at what the person sees of it.
import { execFileSync, spawn } from "node:child_process";
import { app, d, env, helper, profile, screenshot, step, invoke, press, textOf, openFolder, openBySubject, composeClosed, closeSettings, section, stamp } from "../kit.mjs";
import { exited, killGroup } from "../procs.mjs";

// Not the app's own port: the developer's Depesha may hold it.
const PORT = 25243;
const VERSION = "2026-07-28";

function post(token, name, args) {
  return fetch(`http://127.0.0.1:${PORT}/mcp`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      authorization: `Bearer ${token}`,
      "mcp-protocol-version": VERSION,
      "mcp-method": "tools/call",
      "mcp-name": name,
    },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "tools/call",
      params: {
        name,
        arguments: args,
        _meta: {
          "io.modelcontextprotocol/protocolVersion": VERSION,
          "io.modelcontextprotocol/clientInfo": { name: "e2e", version: "1" },
          "io.modelcontextprotocol/clientCapabilities": {},
        },
      },
    }),
    signal: AbortSignal.timeout(90000),
  });
}

/** What a tool answered, and whether the tool refused the call (`isError`). */
async function call(token, name, args = {}) {
  const res = await post(token, name, args);
  const body = await res.text();
  if (!res.ok) throw new Error(`${name}: HTTP ${res.status} ${body.slice(0, 200)}`);
  const { result, error } = JSON.parse(body.slice(body.indexOf("{"), body.lastIndexOf("}") + 1));
  if (error) throw new Error(`${name}: ${error.message}`);
  return { text: result.content.map((c) => c.text ?? "").join("\n"), refused: !!result.isError };
}

/** What a tool answered; a call the app refused is an error of the step. */
async function tool(token, name, args = {}) {
  const { text, refused } = await call(token, name, args);
  if (refused) throw new Error(`${name}: ${text}`);
  return text;
}

/** The names of a raw letter's attachments: RFC 2231 pieces (`filename*0*=utf-8''…`) joined and decoded. */
function fileNames(raw) {
  const names = [];
  for (const [header] of raw.replace(/\r?\n[ \t]+/g, " ").matchAll(/^Content-Disposition:\s*attachment.*$/gim)) {
    const plain = /filename="([^"]*)"/i.exec(header);
    const pieces = [...header.matchAll(/filename\*(\d+)?\*?="?([^";]*)"?/gi)].sort((a, b) => Number(a[1] ?? 0) - Number(b[1] ?? 0));
    names.push(plain ? plain[1] : decodeURIComponent(pieces.map((p) => p[2]).join("").replace(/^utf-8''/i, "")));
  }
  return names;
}

const portClosed = () => post("", "list_mailboxes", {}).then(() => false, (e) => e.cause?.code === "ECONNREFUSED");

export async function run() {
  section("mcp");
  const subj = `Договор ${stamp.replaceAll(":", "")}`;
  const page = ".prefs section[data-plugin='mcp']";
  const sw = ".prefs .plugins [data-plugin='mcp'] .sw";
  let token = "";
  let letter = "";

  const toast = (text) => `//div[contains(concat(' ', normalize-space(@class), ' '), ' toast ')][contains(., ${JSON.stringify(text)})]`;
  const toastButton = (text) => d.until(`toast «${text}»`, () => d.xpath(`${toast(text)}//button[contains(@class,'act')]`), 30000);
  const openPlugins = async () => {
    await press(",", { ctrlKey: true });
    await d.until("settings", async () => (await d.findAll(".prefs")).length === 1);
    await d.click(await d.find(".prefs .tab[data-page='plugins']"));
    await d.until("plugins page", async () => (await d.findAll(sw)).length === 1);
  };
  const openPage = async () => {
    await openPlugins();
    await d.click(await d.until("the plugin's entry", () => d.find(".prefs .tab[data-page='plugin:mcp']")));
    await d.until("the plugin's page", async () => (await d.findAll(page)).length === 1);
  };
  // Within the plugin's page: the letter open behind the settings has buttons of the same names.
  const pressOnPage = async (text) =>
    d.click(await d.until(`button «${text}»`, () => d.xpath(`//section[@data-plugin='mcp']//button[normalize-space(.)=${JSON.stringify(text)}]`)));
  const find = async (subject = subj) => JSON.parse(await tool(token, "search_letters", { query: `subject:"${subject}"` })).letters;
  const ask = ".modal.ask[role='alertdialog']";
  const asked = async () => (await d.findAll(ask)).length === 1;
  // A new question takes no press for its first 400 ms.
  const ready = () =>
    d.until("question takes a press", () => d.exec("const b = [...document.querySelectorAll(arguments[0])]; return b.length === 2 && b.every((x) => x.getAttribute('aria-disabled') === 'false')", `${ask} button`), 5000);
  const allow = async () => d.click(await d.until("«Разрешить»", () => d.xpath("//div[@role='alertdialog']//button[normalize-space(.)='Разрешить']")));
  const discardOpenDraft = async (subject) => {
    await d.exec("document.querySelectorAll('.toasts .toast .close').forEach((b) => b.click())");
    await d.click(await d.find(".compose [aria-label='Удалить черновик']"));
    const asked = await d.until("discard question or closed", async () => {
      if ((await d.findAll(".confirm")).length) return "question";
      return (await d.findAll(".compose")).length === 0 ? "closed" : null;
    });
    if (asked === "question") await d.click(await d.until("confirm", () => d.find(".modal.confirm .btn.primary").catch(() => null)));
    await composeClosed();
    await d.until("draft gone", async () => helper("count", "Drafts", subject) === "0", 20000);
  };

  await step("10.10", "«ИИ-агенты» выключены по умолчанию: порт закрыт, раздела нет", async () => {
    if (((await invoke("settings_get")).enabled_plugins ?? []).includes("mcp")) throw new Error("плагин включён на свежем профиле");
    await invoke("mcp_port", { port: PORT });
    if (!(await portClosed())) throw new Error("порт открыт при выключенном плагине");
    await openPlugins();
    if ((await d.findAll(".prefs .tab[data-page='plugin:mcp']")).length) throw new Error("у выключенного плагина есть страница");
    await closeSettings();
  });

  await step("10.10.2", "агент подключается: выбраны права и ящик, токен показан один раз", async () => {
    await openPlugins();
    await d.click(await d.find(sw));
    await openPage();
    await d.until("server runs", async () => (await textOf(page)).includes("Работает"));
    await pressOnPage("Подключить агента");
    await d.click(await d.until("form", () => d.find(`${page} button[role='switch'][value='order']`)));
    await d.click(await d.find(`${page} button[role='switch'][value='drafts']`));
    await d.click(await d.find(`${page} button[role='switch'][value='others_drafts']`));
    await d.click(await d.find(`${page} button[role='switch'][value='send']`));
    await d.click(await d.find(`${page} button[role='switch'][value='delete_forever']`));
    await d.click(await d.find(`${page} button[role='switch'][value='settings']`));
    await d.click(await d.find(`${page} button[role='switch'][value='mailboxes']`));
    await d.click(await d.find(`${page} input[name='mcp-box']`));
    await screenshot("mcp-connect");
    await d.click(await d.find(`${page} button[type=submit]`));
    token = await d.until("token", () => d.exec("return document.querySelector(\".prefs input[aria-label='Токен']\")?.value ?? ''"));
    await screenshot("mcp-token");
    await pressOnPage("Готово");
    await d.until("agent listed", async () => (await textOf(`${page} .ag`)).includes("Claude Code"));
    if ((await d.exec("return document.documentElement.outerHTML")).includes(token)) throw new Error("токен остался на странице");
    await closeSettings();
  });

  await step("10.10.3", "агент находит и читает письмо, а для человека оно остаётся непрочитанным", async () => {
    const stranger = await post("dpsh_wrong", "list_mailboxes", {});
    if (stranger.status !== 401) throw new Error(`чужой токен: HTTP ${stranger.status}`);
    helper("deliver", subj);
    const found = await d.until("letter found", async () => (await find())[0], 60000, 1000);
    letter = found.id;
    if (!found.unread) throw new Error(`письмо прочитано до чтения: ${JSON.stringify(found)}`);
    const text = await tool(token, "read_letter", { id: letter });
    for (const want of ["Новое письмо для правил.", "Sender check: NOT confirmed", subj]) {
      if (!text.includes(want)) throw new Error(`в письме нет «${want}»: ${text}`);
    }
    if (helper("flags", "INBOX", subj).includes("Seen")) throw new Error("чтение агентом пометило письмо прочитанным");
  });

  await step("10.10.4", "агент переносит письмо в архив, человек отменяет из тоста", async () => {
    const answer = await tool(token, "move_letters", { ids: [letter], to: "archive" });
    if (!/^Moved 1 letter\. .*undo with action \d+/.test(answer)) throw new Error(`ответ агенту: ${answer}`);
    const text = "Claude Code перенёс 1 письмо в «Архив»";
    const undo = await toastButton(text);
    if (helper("count", "Архив", subj) !== "1") throw new Error("письма нет в архиве на сервере");
    await screenshot("mcp-moved", { toasts: true });
    await d.click(undo);
    await d.until("back in the inbox", async () => helper("count", "INBOX", subj) === "1" && helper("count", "Архив", subj) === "0", 30000);
    if (helper("flags", "INBOX", subj).includes("Seen")) throw new Error("письмо вернулось прочитанным");
    await openPage();
    await d.click(await d.find(`${page} summary`));
    await d.until("undone in the journal", async () => (await textOf(`${page} table`)).includes("отменено"));
    await screenshot("mcp-journal");
    await closeSettings();
  });

  await step("10.10.5", "агент готовит ответ: черновик ждёт, окно открывает человек", async () => {
    const first = await tool(token, "write_draft", { reply_to: letter, text: "Добрый день!\n\nПравки посмотрел." });
    const id = /with replaces (\S+)\.(\n|$)/.exec(first)?.[1];
    if (!id) throw new Error(`ответ агенту: ${first}`);
    const text = `Claude Code подготовил ответ: «Re: ${subj}»`;
    await toastButton(text);
    await screenshot("mcp-draft", { toasts: true });
    if ((await d.findAll(".compose")).length) throw new Error("окно открылось само");
    await tool(token, "write_draft", { reply_to: letter, replaces: id, text: "Добрый день!\n\nВозражений нет." });
    const open = await toastButton("Claude Code поправил черновик");
    if (helper("count", "Drafts", subj) !== "1") throw new Error("черновиков не один");
    const plain = helper("plain", "Drafts", subj);
    for (const want of ["Возражений нет.", "Новое письмо для правил."]) if (!plain.includes(want)) throw new Error(`в черновике нет «${want}»: ${plain}`);
    if (plain.includes("Правки посмотрел.")) throw new Error("остался текст первого черновика");
    await d.click(open);
    await d.until("compose", async () => (await d.findAll(".compose")).length === 1);
    const subject = await d.exec("return document.querySelector('.compose .subject').value");
    if (subject !== `Re: ${subj}`) throw new Error(`тема: ${subject}`);
    await screenshot("mcp-draft-open");
    await discardOpenDraft(subj);
  });

  await step("10.10.5.2", "агент готовит пересылку с файлом: черновик с вложением, в тосте получатель, ссылка на черновик", async () => {
    const bill = `Счёт ${stamp.replaceAll(":", "")}`;
    const fwd = `Fwd: ${bill}`;
    helper("many-files", "INBOX", bill, "1");
    const id = (await d.until("letter found", async () => (await find(bill))[0], 60000, 1000)).id;
    const nobody = await call(token, "write_draft", { forward: id, text: "Посмотрите, пожалуйста." });
    if (!nobody.refused || !nobody.text.includes("give to")) throw new Error(`пересылка без получателя: ${JSON.stringify(nobody)}`);
    const answer = await tool(token, "write_draft", { forward: id, to: ["Анна <anna@example.org>"], text: "Посмотрите, пожалуйста." });
    // The link is the last line, nothing after it: a dot glued to its `sig` would break the check.
    const link = /\n(depesha:\/\/message\/\S+[?&]sig=[\w-]+)$/.exec(answer)?.[1];
    if (!link) throw new Error(`ответ агенту: ${answer}`);
    await toastButton("Claude Code подготовил пересылку для anna@example.org");
    await screenshot("mcp-forward", { toasts: true });
    if ((await d.findAll(".compose")).length) throw new Error("окно открылось само");
    if (helper("count", "Drafts", fwd) !== "1") throw new Error("черновиков не один");
    const raw = helper("raw", "Drafts", fwd);
    const to = /^To:.*$/im.exec(raw.replace(/\r?\n[ \t]+/g, " "))?.[0] ?? "";
    if (!to.includes("anna@example.org")) throw new Error(`кому: ${to}`);
    const files = fileNames(raw);
    if (files.length !== 1 || !files[0].startsWith("Скан договора поставки №1")) throw new Error(`файлы черновика: ${JSON.stringify(files)}`);
    const plain = helper("plain", "Drafts", fwd);
    for (const want of ["Посмотрите, пожалуйста.", "Строка 1 письма с акта сверки"]) if (!plain.includes(want)) throw new Error(`в черновике нет «${want}»: ${plain}`);
    await d.exec("document.querySelectorAll('.toasts .toast .close').forEach((b) => b.click())");
    if ((await d.findAll(".compose")).length) throw new Error("окно письма открыто до ссылки");
    const list = (await textOf(".list h2")).trim();
    // The desktop starts the app with the link; single-instance hands it to the running app over D-Bus and exits.
    const second = spawn(app, [link], { env, detached: true, stdio: ["ignore", "ignore", "pipe"] });
    let said = "";
    second.stderr.on("data", (b) => (said = (said + b).slice(-500)));
    let quit = false;
    try {
      quit = await Promise.race([exited(second).then(() => true), new Promise((r) => setTimeout(() => r(false), 10000))]);
      if (!quit) throw new Error(`второй процесс не вышел за 10 с: открылось второе окно. ${said}`);
      if (second.exitCode !== 0) throw new Error(`второй процесс вышел с ${second.exitCode ?? second.signalCode}: ${said}`);
    } finally {
      // A group that has exited may already carry another process's number.
      if (!quit) killGroup(second);
    }
    // The link opens the draft to edit, and the list behind stays where it was.
    await d.until("compose of the link", async () => {
      if ((await d.findAll(".compose")).length !== 1) return false;
      return (await d.exec("return document.querySelector('.compose .subject').value")) === fwd;
    }, 20000);
    await d.until("the file", async () => (await d.findAll(".compose .files .file")).length === 1, 15000);
    const after = (await textOf(".list h2")).trim();
    if (after !== list || after === "Черновики") throw new Error(`список сменился: «${list}» → «${after}»`);
    await screenshot("mcp-forward-link");
    await discardOpenDraft(fwd);
    helper("delete", "INBOX", bill);
  });

  await step("10.10.5.3", "агент удаляет черновики: свой — сразу с «Отменить», чужой — только после «Разрешить» в окне", async () => {
    const mark = stamp.replaceAll(":", "");
    const own = `Записка агента ${mark}`;
    const theirs = `Записка Кэрол ${mark}`;
    const deleted = "Claude Code удалил 1 черновик";
    const moved = /^Moved 1 draft to the Trash\. To take it back, call undo with action \d+\.$/;
    try {
      const wrote = await tool(token, "write_draft", { to: ["Анна <anna@example.org>"], subject: own, text: "Набросок агента." });
      const id = /with replaces (\S+)\.(\n|$)/.exec(wrote)?.[1];
      if (!id) throw new Error(`ответ агенту: ${wrote}`);
      // Not awaited at once: a question would hold the call until the 90 s timeout.
      let settled = false;
      const deleting = call(token, "delete_drafts", { ids: [id] });
      deleting.then(() => (settled = true), () => (settled = true));
      await d.until("answer or question", async () => settled || (await asked()), 30000);
      if (!settled) throw new Error("Депеша спросила о черновике, который агент написал сам");
      const answer = await deleting;
      if (answer.refused || !moved.test(answer.text)) throw new Error(`ответ агенту: ${answer.text}`);
      const undo = await toastButton(deleted);
      if ((await d.text(undo)).trim() !== "Отменить") throw new Error(`кнопка тоста: «${await d.text(undo)}»`);
      if (helper("count", "Drafts", own) !== "0" || helper("count", "Trash", own) !== "1") throw new Error("черновик агента не в «Корзине» на сервере");
      await screenshot("mcp-deleted", { toasts: true });
      await d.click(undo);
      await d.until("back in Drafts", async () => helper("count", "Drafts", own) === "1" && helper("count", "Trash", own) === "0", 30000);

      helper("draft", theirs);
      await invoke("sync_now", {});
      const search = async () => JSON.parse(await tool(token, "search_letters", { query: `in:drafts subject:"${theirs}"` })).letters[0];
      const other = (await d.until("draft found", search, 60000, 1000)).id;
      const question = `Claude Code хочет удалить ваш черновик «${theirs}»`;
      const focused = () => d.exec("return document.activeElement?.closest('.modal.ask') ? document.activeElement.innerText.trim() : ''");

      const declining = call(token, "delete_drafts", { ids: [other] });
      declining.catch(() => {});
      await d.until("question", asked, 15000);
      const title = (await textOf(`${ask} h3`)).trim();
      if (title !== question) throw new Error(`вопрос: «${title}»`);
      const focus = await d.until("focus in the question", focused, 5000);
      if (focus !== "Отклонить") throw new Error(`фокус на «${focus}», а не на «Отклонить»`);
      await ready();
      await screenshot("mcp-question");
      await d.pressKey("\uE007");
      const declined = await declining;
      if (!declined.refused || !declined.text.includes("The user declined. Nothing was deleted.")) throw new Error(`ответ агенту после отказа: ${JSON.stringify(declined)}`);
      await d.until("question closed", async () => !(await asked()), 5000);
      if (helper("count", "Drafts", theirs) !== "1" || helper("count", "Trash", theirs) !== "0") throw new Error("отклонённый черновик ушёл из «Черновиков» на сервере");
      await openPage();
      await d.click(await d.find(`${page} summary`));
      await d.until("declined in the journal", async () => (await textOf(`${page} table`)).includes("вы отклонили"));
      await closeSettings();

      // The toast of the agent's own draft has the same text: the next one must be a new toast.
      await d.exec("document.querySelectorAll('.toasts .toast .close').forEach((b) => b.click())");
      await d.until("toasts gone", async () => !(await textOf(".toasts")).includes(deleted), 10000);
      const allowing = call(token, "delete_drafts", { ids: [other] });
      allowing.catch(() => {});
      await d.until("question again", asked, 15000);
      await ready();
      await allow();
      const allowed = await allowing;
      if (allowed.refused || !moved.test(allowed.text)) throw new Error(`ответ агенту после «Разрешить»: ${allowed.text}`);
      await toastButton(deleted);
      if (helper("count", "Drafts", theirs) !== "0" || helper("count", "Trash", theirs) !== "1") throw new Error("разрешённый черновик не в «Корзине» на сервере");
    } finally {
      // «Очистить Корзину» of section second counts every letter in the Trash.
      for (const folder of ["Drafts", "Trash"]) for (const subject of [own, theirs]) helper("delete", folder, subject);
      await invoke("sync_now", {});
      const left = async () => {
        const rows = [...(await invoke("messages", { query: { role: "drafts", limit: 500 } })), ...(await invoke("messages", { query: { role: "trash", limit: 500 } }))];
        return !rows.some((r) => r.subject === own || r.subject === theirs);
      };
      await d.until("drafts gone from the cache", left, 30000, 1000);
    }
  });

  await step("10.10.5.4", "агент стирает письмо насовсем: только после «Разрешить», без возврата", async () => {
    const extra = `Лишнее письмо ${stamp.replaceAll(":", "")}`;
    const erased = "Claude Code удалил насовсем 1 письмо";
    try {
      helper("deliver", extra);
      const id = (await d.until("letter found", async () => (await find(extra))[0], 60000, 1000)).id;

      const declining = call(token, "delete_forever", { ids: [id] });
      declining.catch(() => {});
      await d.until("question", asked, 15000);
      const title = (await textOf(`${ask} h3`)).trim();
      if (title !== "Claude Code хочет удалить насовсем 1 письмо") throw new Error(`вопрос: «${title}»`);
      const kv = await d.exec("return [...document.querySelectorAll(arguments[0])].map((x) => x.innerText.trim())", `${ask} .kv dt, ${ask} .kv dd`);
      if (kv.length !== 4 || kv[0] !== "Ящик" || !kv[1].includes("carol@local.test") || kv[2] !== "Папка" || kv[3] !== "Входящие") throw new Error(`строки вопроса: ${JSON.stringify(kv)}`);
      const line = (await textOf(`${ask} .items li`)).trim();
      if (line !== `${extra} · Пётр Сидоров`) throw new Error(`письмо в вопросе: «${line}»`);
      const note = (await textOf(`${ask} .note`)).trim();
      if (note !== "Вернуть его будет нельзя. Claude Code ждёт ответа.") throw new Error(`строка под письмом: «${note}»`);
      await ready();
      await screenshot("mcp-erase-question");
      await d.pressKey("\uE007");
      const declined = await declining;
      if (!declined.refused || !declined.text.includes("The user declined. Nothing was deleted.")) throw new Error(`ответ агенту после отказа: ${JSON.stringify(declined)}`);
      await d.until("question closed", async () => !(await asked()), 5000);
      if (helper("count", "INBOX", extra) !== "1") throw new Error("отклонённое письмо пропало из «Входящих» на сервере");

      const allowing = call(token, "delete_forever", { ids: [id] });
      allowing.catch(() => {});
      await d.until("question again", asked, 15000);
      await ready();
      await allow();
      const allowed = await allowing;
      if (allowed.refused || allowed.text !== "Deleted 1 letter for good.") throw new Error(`ответ агенту после «Разрешить»: ${allowed.text}`);
      const acts = await d.until(`toast «${erased}»`, async () => {
        const found = await d.exec("return [...document.querySelectorAll('.toasts .toast')].filter((t) => t.innerText.includes(arguments[0])).map((t) => t.querySelectorAll('.act').length)", erased);
        return found.length ? found : null;
      }, 15000);
      if (acts[0] !== 0) throw new Error("у тоста стирания есть кнопка: вернуть письмо нельзя");
      if (helper("count", "INBOX", extra) !== "0") throw new Error("стёртое письмо осталось во «Входящих» на сервере");
      if (helper("count", "Trash", extra) !== "0") throw new Error("стёртое письмо попало в «Корзину» на сервере");
      await screenshot("mcp-erased", { toasts: true });
      await openPage();
      await d.click(await d.find(`${page} summary`));
      const rows = await d.until("erasing in the journal", async () => {
        const all = await d.exec("return [...document.querySelectorAll(arguments[0])].map((r) => r.innerText)", `${page} table tr`);
        return all.some((r) => r.includes("удалил насовсем 1 письмо") && r.includes("вы разрешили")) ? all : null;
      });
      if (!rows.some((r) => r.includes("хотел удалить насовсем 1 письмо") && r.includes("вы отклонили"))) throw new Error(`в журнале нет отклонённого стирания: ${JSON.stringify(rows)}`);
      await closeSettings();
    } finally {
      // «Очистить Корзину» of section second counts every letter in the Trash.
      for (const folder of ["INBOX", "Trash"]) helper("delete", folder, extra);
      await invoke("sync_now", {});
      const left = async () => {
        const rows = [...(await invoke("messages", { query: { role: "inbox", limit: 2000 } })), ...(await invoke("messages", { query: { role: "trash", limit: 500 } }))];
        return !rows.some((r) => r.subject === extra);
      };
      await d.until("letter gone from the cache", left, 30000, 1000);
    }
  });

  await step("10.10.5.5", "агент отправляет письмо: только после «Разрешить», письмо ждёт в «Исходящих» с именем агента", async () => {
    const theme = `Письмо агента ${stamp.replaceAll(":", "")}`;
    const inOutbox = async () => (await invoke("outbox")).filter((o) => o.draft?.subject === theme);
    // «Разрешить» waits for the letter; a letter that did not load shows its error instead.
    const letterShown = async () => {
      const shown = await d.until("the letter in the question", async () => {
        if ((await d.findAll(`${ask} #mcp-ask-letter .kv`)).length) return "letter";
        return (await d.findAll(`${ask} #mcp-ask-letter [role='alert']`)).length ? "error" : null;
      }, 15000);
      if (shown === "error") throw new Error(`письмо в вопросе не загрузилось: ${(await textOf(`${ask} #mcp-ask-letter`)).trim()}`);
    };
    try {
      // Not to the mailbox itself: its own address alone in «Кому» is the placeholder of a draft without recipients.
      const wrote = await tool(token, "write_draft", { to: ["alice@local.test"], cc: ["carol@local.test"], subject: theme, text: "Отправляю договор." });
      const id = /with replaces (\S+)\.(\n|$)/.exec(wrote)?.[1];
      if (!id) throw new Error(`ответ агенту: ${wrote}`);

      const declining = call(token, "send_draft", { id });
      declining.catch(() => {});
      await d.until("question", asked, 15000);
      const title = (await textOf(`${ask} h3`)).trim();
      if (title !== "Claude Code хочет отправить письмо") throw new Error(`вопрос: «${title}»`);
      await letterShown();
      const kv = await d.exec("return [...document.querySelectorAll(arguments[0])].map((x) => x.innerText.trim())", `${ask} .kv dt, ${ask} .kv dd`);
      if (kv.length !== 8 || kv[0] !== "От" || !kv[1].includes("carol@local.test") || kv[2] !== "Кому" || !kv[3].includes("alice@local.test") || kv[4] !== "Копия" || !kv[5].includes("carol@local.test") || kv[6] !== "Тема" || kv[7] !== theme) {
        throw new Error(`строки вопроса: ${JSON.stringify(kv)}`);
      }
      const body = await textOf(`${ask} #mcp-ask-letter .text`);
      if (!body.includes("Отправляю договор.")) throw new Error(`текст письма в вопросе: «${body}»`);
      const note = (await textOf(`${ask} .note`)).trim();
      if (note !== "Claude Code ждёт ответа. После «Разрешить» письмо уйдёт через 60 с, до этого его можно отменить.") throw new Error(`строка под письмом: «${note}»`);
      await ready();
      await screenshot("mcp-send-question");
      await d.pressKey("");
      const declined = await declining;
      if (!declined.refused || !declined.text.includes("The user declined. Nothing was sent.")) throw new Error(`ответ агенту после отказа: ${JSON.stringify(declined)}`);
      await d.until("question closed", async () => !(await asked()), 5000);
      if (helper("count", "Drafts", theme) !== "1") throw new Error("отклонённый черновик ушёл из «Черновиков» на сервере");
      if ((await inOutbox()).length) throw new Error("отклонённое письмо попало в «Исходящие»");

      const allowing = call(token, "send_draft", { id });
      allowing.catch(() => {});
      await d.until("question again", asked, 15000);
      await letterShown();
      await ready();
      await allow();
      const allowed = await allowing;
      if (allowed.refused || !allowed.text.startsWith("Queued.")) throw new Error(`ответ агенту после «Разрешить»: ${allowed.text}`);
      const cancel = await toastButton("Claude Code отправит письмо для alice@local.test и ещё 1 через");
      if ((await d.text(cancel)).trim() !== "Отменить") throw new Error(`кнопка тоста: «${await d.text(cancel)}»`);
      await screenshot("mcp-send-toast", { toasts: true });
      await d.until("draft left Drafts", async () => helper("count", "Drafts", theme) === "0", 30000, 1000);

      await d.button("Исходящие");
      const item = await d.until("the letter in the Outbox", () =>
        d.exec("return [...document.querySelectorAll('.outbox .item')].find((x) => x.innerText.includes(arguments[0]))?.innerText ?? ''", theme),
      );
      if (!item.includes("Запланировано: отправится") || !item.includes("· Claude Code")) throw new Error(`строка в «Исходящих»: ${item}`);
      await screenshot("mcp-send-outbox");
      await d.click(await d.xpath(`//div[contains(@class,'outbox')]//div[contains(@class,'item')][contains(., ${JSON.stringify(theme)})]//button[contains(., 'Отправить сейчас')]`));
      await d.until("delivered", async () => helper("count", "INBOX", theme) === "1", 60000, 1000);

      await openPage();
      await d.click(await d.find(`${page} summary`));
      const rows = await d.until("sending in the journal", async () => {
        const all = await d.exec("return [...document.querySelectorAll(arguments[0])].map((r) => r.innerText)", `${page} table tr`);
        return all.some((r) => r.includes("отправил письмо для alice@local.test и ещё 1") && r.includes("вы разрешили")) ? all : null;
      });
      if (!rows.some((r) => r.includes("хотел отправить письмо") && r.includes("вы отклонили"))) throw new Error(`в журнале нет отклонённой отправки: ${JSON.stringify(rows)}`);
      await closeSettings();
      // The steps after look for letters in the list, not in the Outbox.
      await openFolder("Входящие");
    } finally {
      // A letter left queued would still leave after the cleanup and land in INBOX.
      for (const o of await inOutbox()) await invoke("outbox_cancel", { id: o.id });
      for (const folder of ["INBOX", "Sent", "Drafts"]) helper("delete", folder, theme);
      await invoke("sync_now", {});
      const left = async () => {
        const rows = [...(await invoke("messages", { query: { role: "inbox", limit: 2000 } })), ...(await invoke("messages", { query: { role: "drafts", limit: 500 } }))];
        return !rows.some((r) => r.subject === theme);
      };
      await d.until("letter gone from the cache", left, 30000, 1000);
    }
  });

  await step("10.10.5.6", "агент меняет настройки, подпись и правило контакта; всё отменяется", async () => {
    const [box] = JSON.parse(await tool(token, "list_mailboxes"));
    const before = await invoke("settings_get");
    // The step turns «Типографика» the other way round and back, whatever an earlier section left.
    const typography = (s) => (s.enabled_plugins ?? []).includes("typography");
    const wasOn = typography(before);
    const read = await tool(token, "read_settings");
    if (!/^notify: /m.test(read) || !new RegExp(`^typography: ${wasOn ? "on" : "off"}$`, "m").test(read)) throw new Error(`настройки для агента: ${read}`);
    if (!read.slice(read.indexOf("Signatures")).includes(`\n${box.email}:\n`)) throw new Error(`в подписях нет ящика ${box.email}: ${read}`);
    if (read.includes("updates:") || read.includes("oauth")) throw new Error(`агент видит закрытые настройки: ${read}`);

    const closed = (s) => JSON.stringify([s.updates, s.enabled_plugins ?? []]);
    for (const [args, why] of [
      [{ settings: { updates: "off" } }, "updates is closed to agents."],
      [{ plugins: { mcp: false } }, "The plugin of agents is closed to agents."],
    ]) {
      const answer = await call(token, "change_settings", args);
      if (!answer.refused || !answer.text.includes(why) || !answer.text.endsWith(" Nothing was changed.")) throw new Error(`ответ на ${JSON.stringify(args)}: ${JSON.stringify(answer)}`);
    }
    if (closed(await invoke("settings_get")) !== closed(before)) throw new Error("отказ агенту изменил настройки");

    const changed = await tool(token, "change_settings", { settings: { notify: "none" }, plugins: { typography: !wasOn } });
    if (!/To take it back, call undo with action \d+\.$/.test(changed)) throw new Error(`ответ агенту: ${changed}`);
    const undoSet = await toastButton(`Claude Code изменил настройки: «Уведомления», плагин «Типографика» ${wasOn ? "выключен" : "включён"}`);
    const after = await invoke("settings_get");
    if (after.notify !== "none" || typography(after) === wasOn) throw new Error(`настройки после агента: notify ${after.notify}, плагины ${JSON.stringify(after.enabled_plugins)}`);
    await screenshot("mcp-settings", { toasts: true });
    await d.click(undoSet);
    await d.until("settings taken back", async () => {
      const s = await invoke("settings_get");
      return s.notify === before.notify && typography(s) === wasOn;
    }, 30000);

    const name = `Агент ${stamp.replaceAll(":", "")}`;
    const signed = async () => (await invoke("accounts")).find((a) => a.id === box.id)?.signatures?.some((s) => s.name === name) ?? false;
    const added = await tool(token, "write_signature", { name, text: "С уважением,\nагент" });
    const action = /To take it back, call undo with action (\d+)\./.exec(added)?.[1];
    if (!action || !added.startsWith(`Added the signature "${name}" to ${box.email}.`)) throw new Error(`ответ агенту: ${added}`);
    await toastButton(`Claude Code добавил подпись «${name}»`);
    if (!(await signed())) throw new Error(`у ящика нет подписи «${name}»`);
    await tool(token, "undo", { action: Number(action) });
    await d.until("signature taken back", async () => !(await signed()), 30000);

    const alice = "alice@local.test";
    const line = `изменил правило контакта ${alice}`;
    const format = async () => (await invoke("people", { query: alice })).find((p) => p.email === alice || p.emails?.some((e) => e.email === alice))?.send_format ?? "";
    const set = await tool(token, "set_contact_rule", { email: alice, format: "plain" });
    if (!set.startsWith(`Set the rule of ${alice}: format plain;`)) throw new Error(`ответ агенту: ${set}`);
    await toastButton(`Claude Code ${line}`);
    if ((await format()) !== "plain") throw new Error(`правило контакта: «${await format()}»`);
    await openPage();
    await d.click(await d.find(`${page} summary`));
    await d.until("the rule in the journal", async () => (await textOf(`${page} table`)).includes(line));
    await d.click(await d.until("«Отменить» of the rule", () => d.xpath(`//section[@data-plugin='mcp']//tr[contains(., ${JSON.stringify(line)})]//button[@data-undo]`)));
    const row = () => d.exec("return [...document.querySelectorAll(arguments[0])].find((r) => r.innerText.includes(arguments[1]))?.innerText ?? ''", `${page} table tr`, line);
    await d.until("rule taken back", async () => (await format()) === "" && (await row()).includes("отменено"), 30000);
    await closeSettings();
  });

  await step("10.10.5.7", "агент читает свой ящик без пароля, меняет название и цвет; «Отменить» в тосте их возвращает", async () => {
    const [box] = JSON.parse(await tool(token, "list_mailboxes"));
    // An empty label or colour is left out of the account.
    const own = async () => {
      const a = (await invoke("accounts")).find((x) => x.id === box.id);
      return [a.label ?? "", a.color ?? ""];
    };
    const [label, color] = await own();
    const read = await tool(token, "read_mailbox");
    if (!read.startsWith(`Mailbox ${box.email}.\n`) || !/^password: (saved|not saved)$/m.test(read)) throw new Error(`ящик для агента: ${read}`);
    if (read.includes("secret")) throw new Error(`агент видит пароль ящика: ${read}`);

    const changed = await tool(token, "change_mailbox", { label: "Работа", color: "#3f7cc4" });
    if (!changed.startsWith(`Changed ${box.email}: label, color. To take it back, call undo with action `)) throw new Error(`ответ агенту: ${changed}`);
    const undo = await toastButton(`Claude Code изменил ящик ${box.email}: «Название ящика», «Цвет»`);
    // By the mailbox's own row: «Работа» is also the name of one of its folders.
    const shown = () =>
      d.exec(
        "const b = document.querySelector(arguments[0]); return b ? [b.querySelector('.name').innerText.trim(), b.querySelector('.dot').style.getPropertyValue('--dot').trim()] : null",
        `nav.side .account-name[title='${box.email}']`,
      );
    const seen = await d.until("the new name in the sidebar", async () => {
      const now = await shown();
      return now?.[0] === "Работа" ? now : null;
    });
    if (seen[1] !== "#3f7cc4") throw new Error(`цвет ящика в панели: ${seen[1]}`);
    const after = await own();
    if (after.join(" ") !== "Работа #3f7cc4") throw new Error(`ящик после агента: ${JSON.stringify(after)}`);
    await screenshot("mcp-mailbox", { toasts: true });
    await d.click(undo);
    await d.until("name and colour taken back", async () => {
      const [l, c] = await own();
      return l === label && c === color && (await shown())?.[0] === (label.trim() || box.email);
    }, 30000);
  });

  await step("10.10.5.8", "агент меняет клавишу команды: занятая отклоняется, свободная сразу работает в списке, отмена её возвращает", async () => {
    const theme = `Клавиша агента ${stamp.replaceAll(":", "")}`;
    const custom = async () => (await invoke("settings_get")).keybindings.custom;
    try {
      const keys = await tool(token, "read_keys");
      if (!/^core\.archive — Готово: убрать в архив: e \(default: e\)$/m.test(keys)) throw new Error(`клавиши для агента: ${keys}`);
      const taken = await call(token, "change_keys", { command: "core.archive", keys: ["r"] });
      if (!taken.refused || taken.text !== "r is the key of Ответить (core.reply). Take it off that command first, or choose another key. Nothing was changed.") {
        throw new Error(`занятая клавиша: ${JSON.stringify(taken)}`);
      }
      if ((await custom())["core.archive"]) throw new Error("отказ изменил клавиши");

      const changed = await tool(token, "change_keys", { command: "core.archive", keys: ["Shift+e"] });
      const action = /^Готово: убрать в архив \(core\.archive\) now has Shift\+e\. To take it back, call undo with action (\d+)\.$/.exec(changed)?.[1];
      if (!action) throw new Error(`ответ агенту: ${changed}`);
      await toastButton("Claude Code изменил клавиши «Готово: убрать в архив»: Shift+E/У");
      await screenshot("mcp-keys", { toasts: true });
      const saved = (await custom())["core.archive"];
      if (JSON.stringify(saved) !== JSON.stringify(["Shift+e"])) throw new Error(`сохранено: ${JSON.stringify(saved)}`);

      helper("deliver", theme);
      await d.until("letter found", async () => (await find(theme))[0], 60000, 1000);
      await openFolder("Входящие");
      await openBySubject(theme);
      await press("E", { shiftKey: true, code: "KeyE" });
      await d.until("archived by the new key", async () => helper("count", "Архив", theme) === "1", 30000, 1000);

      await tool(token, "undo", { action: Number(action) });
      await d.until("keys taken back", async () => !(await custom())["core.archive"], 30000);
    } finally {
      // A key left by a failure would change what the keys of later sections do.
      const s = await invoke("settings_get");
      if (s.keybindings.custom["core.archive"]) {
        const rest = { ...s.keybindings.custom };
        delete rest["core.archive"];
        await invoke("settings_set", { settings: { ...s, keybindings: { ...s.keybindings, custom: rest } } });
      }
      for (const folder of ["INBOX", "Архив"]) helper("delete", folder, theme);
      await invoke("sync_now", {});
      const left = async () => {
        const rows = [...(await invoke("messages", { query: { role: "inbox", limit: 2000 } })), ...(await invoke("messages", { query: { role: "archive", limit: 2000 } }))];
        return !rows.some((r) => r.subject === theme);
      };
      await d.until("letter gone from the cache", left, 30000, 1000);
    }
  });

  await step("10.10.5.9", "агент добавляет ящик только с шифрованием; удаление ящика — после ответа в окне, ящик уходит из доступа агента", async () => {
    const bob = "bob@local.test";
    const [box] = JSON.parse(await tool(token, "list_mailboxes"));
    const accounts = () => invoke("accounts");
    const inSidebar = async () => (await d.findAll(`nav.side .account-name[title='${bob}']`)).length === 1;
    const server = (host, port, security) => ({ host, port, security });
    let second = null;
    try {
      const had = await accounts();
      if (had.some((a) => a.email === bob)) throw new Error(`${bob} в Депеше до шага`);
      const plain = await call(token, "add_mailbox", { email: bob, password: "secret", username: "bob", imap: server("127.0.0.1", 3143, "plain"), smtp: server("127.0.0.1", 3025, "plain") });
      if (!plain.refused || plain.text !== "Depesha connects without encryption only when the person allows it in the window.") throw new Error(`ящик без шифрования: ${JSON.stringify(plain)}`);
      // GreenMail's TLS ports carry a self-signed certificate: only the person can trust it, in the window.
      const tls = await call(token, "add_mailbox", { email: bob, password: "secret", username: "bob", imap: server("localhost", 3993, "tls"), smtp: server("localhost", 3465, "tls") });
      const untrusted = "The server's certificate is not trusted. Nothing was added. The person can add the mailbox in Depesha and decide whether to trust it.";
      if (!tls.refused || tls.text !== untrusted) throw new Error(`ящик с недоверенным сертификатом: ${JSON.stringify(tls)}`);
      if ((await accounts()).length !== had.length) throw new Error("после отказов агенту в Депеше новый ящик");

      // No server of the stand lets the agent add a mailbox: the person adds the second one, as the setup does.
      const added = await invoke("account_save", {
        account: { id: "", display_name: "Боб", email: bob, username: "bob", imap: server("127.0.0.1", 3143, "plain"), smtp: server("127.0.0.1", 3025, "plain") },
        password: "secret",
        grant: null,
      });
      // The mailbox page reloads the lists after `account_save` itself; the call above went around it.
      await invoke("plugin:event|emit", { event: "accounts-changed", payload: {} });
      await d.until("second mailbox in the sidebar", inSidebar, 20000);
      second = await invoke("mcp_connect", { name: "Codex", rights: ["mailboxes"], accounts: [box.id, added.id] });
      const listed = async () => JSON.parse(await tool(second.token, "list_mailboxes")).map((m) => m.email).sort().join(", ");
      if ((await listed()) !== [box.email, bob].sort().join(", ")) throw new Error(`ящики второго агента: ${await listed()}`);

      const declining = call(second.token, "remove_mailbox", { mailbox: bob });
      declining.catch(() => {});
      await d.until("question", asked, 15000);
      const title = (await textOf(`${ask} h3`)).trim();
      if (title !== `Codex хочет удалить ящик ${bob} из Депеши`) throw new Error(`вопрос: «${title}»`);
      const note = (await textOf(`${ask} .note`)).trim();
      if (note !== "Письма на сервере останутся. Codex ждёт ответа.") throw new Error(`строка под вопросом: «${note}»`);
      const yes = (await textOf(`${ask} .btn.primary`)).trim();
      if (yes !== "Удалить ящик") throw new Error(`главная кнопка: «${yes}»`);
      await ready();
      await screenshot("mcp-remove-question");
      await d.pressKey("\uE007");
      const declined = await declining;
      if (!declined.refused || declined.text !== `The user did not allow removing ${bob}. Nothing was removed.`) throw new Error(`ответ агенту после отказа: ${JSON.stringify(declined)}`);
      await d.until("question closed", async () => !(await asked()), 5000);
      if (!(await accounts()).some((a) => a.email === bob) || !(await inSidebar())) throw new Error("отклонённое удаление убрало ящик");

      const allowing = call(second.token, "remove_mailbox", { mailbox: bob });
      allowing.catch(() => {});
      await d.until("question again", asked, 15000);
      await ready();
      await d.click(await d.until("«Удалить ящик»", () => d.xpath("//div[@role='alertdialog']//button[normalize-space(.)='Удалить ящик']")));
      const allowed = await allowing;
      const removed = `Removed ${bob} from Depesha. The mail on its server stays. It cannot be undone with undo; add_mailbox can add it again.`;
      if (allowed.refused || allowed.text !== removed) throw new Error(`ответ агенту после «Удалить ящик»: ${allowed.text}`);
      await d.until(`toast «Codex удалил ящик ${bob}»`, async () => (await textOf(".toasts")).includes(`Codex удалил ящик ${bob}`), 15000);
      await d.until("mailbox gone from the sidebar", async () => !(await inSidebar()), 15000);
      if ((await accounts()).some((a) => a.email === bob)) throw new Error("ящик остался в Депеше");
      if ((await listed()) !== box.email) throw new Error(`удалённый ящик остался в доступе агента: ${await listed()}`);

      await openPage();
      await d.click(await d.find(`${page} summary`));
      const rows = await d.until("removal in the journal", async () => {
        const all = await d.exec("return [...document.querySelectorAll(arguments[0])].map((r) => r.innerText)", `${page} table tr`);
        return all.some((r) => r.includes(`удалил ящик ${bob}`) && r.includes("вы разрешили")) ? all : null;
      });
      if (!rows.some((r) => r.includes("хотел удалить ящик") && r.includes("вы отклонили"))) throw new Error(`в журнале нет отклонённого удаления: ${JSON.stringify(rows)}`);
      await closeSettings();
    } finally {
      // Section «second» adds this mailbox through the wizard, and 10.10.6 expects one agent.
      const left = (await accounts()).find((a) => a.email === bob);
      if (left) await invoke("account_remove", { id: left.id });
      if (second) await invoke("mcp_revoke", { id: second.id });
    }
  });

  await step("10.10.5.10", "агент меняет сервер ящика: без пароля и с недоверенным сертификатом — отказ до вопроса, вход прежний", async () => {
    const [box] = JSON.parse(await tool(token, "list_mailboxes"));
    const signIn = async () => {
      const a = (await invoke("accounts")).find((x) => x.id === box.id);
      return JSON.stringify([a.username, a.imap, a.smtp]);
    };
    const before = await signIn();
    // GreenMail's IMAPS: a server the mailbox has never used, with a certificate nobody trusted.
    const imap = { host: "localhost", port: 3993, security: "tls" };
    const bare = await call(token, "change_mailbox_sign_in", { imap });
    if (!bare.refused || bare.text !== "Give password: a new server gets the password from you, not the saved one. Nothing was changed.") throw new Error(`новый сервер без пароля: ${JSON.stringify(bare)}`);

    // Not awaited at once: a question would hold the call until the 90 s timeout.
    let settled = false;
    const changing = call(token, "change_mailbox_sign_in", { imap, password: "secret" });
    changing.then(() => (settled = true), () => (settled = true));
    await d.until("answer or question", async () => settled || (await asked()), 30000);
    if (!settled) throw new Error("Депеша спросила о сервере, вход на который не прошёл проверку");
    const checked = await changing;
    const untrusted = "The server's certificate is not trusted. Nothing was changed. The person can open the mailbox in Depesha and decide whether to trust it.";
    if (!checked.refused || checked.text !== untrusted) throw new Error(`новый сервер с недоверенным сертификатом: ${JSON.stringify(checked)}`);
    if ((await signIn()) !== before) throw new Error(`вход ящика изменился: ${await signIn()}`);

    let found = "";
    try {
      // grep exits 1 when nothing matches: that is the good outcome.
      found = execFileSync("grep", ["-rlaF", "--", "secret", profile], { encoding: "utf-8" });
    } catch {}
    if (found.trim()) throw new Error(`пароль, который вводил агент, найден в файлах: ${found}`);
  });

  await step("10.10.6", "отозванный агент получает отказ, выключенный плагин закрывает порт", async () => {
    await openPage();
    await pressOnPage("Отозвать");
    await d.until("no agents", async () => (await textOf(page)).includes("Агентов пока нет."));
    const refused = await post(token, "list_mailboxes", {});
    if (refused.status !== 401) throw new Error(`отозванный токен: HTTP ${refused.status}`);
    await d.click(await d.find(".prefs .tab[data-page='plugins']"));
    await d.click(await d.until("switch", () => d.find(sw)));
    await d.until("port closed", portClosed);
    await closeSettings();
    helper("delete", "INBOX", subj);
  });
}
