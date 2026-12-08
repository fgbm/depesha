// Section "mcp" of the run (see e2e/shard.mjs for the split into parts).
//
// The run plays the agent program: it speaks MCP over HTTP to the app, as Claude Code does, and
// looks at what the person sees of it.
import { d, helper, screenshot, step, invoke, press, textOf, composeClosed, closeSettings, section, stamp } from "../kit.mjs";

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

/** What a tool answered; a call the app refused is an error of the step. */
async function tool(token, name, args = {}) {
  const res = await post(token, name, args);
  const body = await res.text();
  if (!res.ok) throw new Error(`${name}: HTTP ${res.status} ${body.slice(0, 200)}`);
  const { result, error } = JSON.parse(body.slice(body.indexOf("{"), body.lastIndexOf("}") + 1));
  if (error) throw new Error(`${name}: ${error.message}`);
  const text = result.content.map((c) => c.text ?? "").join("\n");
  if (result.isError) throw new Error(`${name}: ${text}`);
  return text;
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
  const find = async () => JSON.parse(await tool(token, "search_letters", { query: `subject:"${subj}"` })).letters;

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
    await d.click(await d.until("form", () => d.find(`${page} input[name='mcp-level'][value='write']`)));
    await d.click(await d.find(`${page} input[type=checkbox]`));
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
    const id = /with replaces (\S+)\.$/.exec(first)?.[1];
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
    await d.exec("document.querySelectorAll('.toasts .toast .close').forEach((b) => b.click())");
    await d.click(await d.find(".compose [aria-label='Удалить черновик']"));
    const asked = await d.until("discard question or closed", async () => {
      if ((await d.findAll(".confirm")).length) return "question";
      return (await d.findAll(".compose")).length === 0 ? "closed" : null;
    });
    if (asked === "question") await d.click(await d.until("confirm", () => d.find(".modal.confirm .btn.primary").catch(() => null)));
    await composeClosed();
    await d.until("draft gone", async () => helper("count", "Drafts", subj) === "0", 20000);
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
