# Plugins

Depesha is built like Obsidian: the core does mail — accounts, sync, the list, the reader, compose, search, the outbox, settings. Everything beyond that is a plugin. Snooze, "Waiting for reply", newsletters, templates, the check before sending, send later, the command palette and the calendar are plugins too. They are switched on and off on the **Plugins** page of the settings. Open it by the gear at the bottom of the sidebar, `Ctrl+,`, or "Plugins" in the palette.

All plugins live in this repository for now. Once the contract settles, they move to repositories of their own. Where the contract ends — its version, the manifests, the limits and what an error of a plugin leaves behind — is in [`CONTRACT.md`](CONTRACT.md).

## Two kinds

| | Built-in | Community |
| --- | --- | --- |
| Where | `plugins/<id>/` | `plugins/community/<id>/`, or any folder installed from the Plugins page of the settings |
| Language | TypeScript and Svelte, bundled with the app | plain JavaScript, one script (`main`, `main.js` by default) up to 512 KB |
| Runs | in the window, trusted | in a Web Worker inside a sandboxed frame (`ext://`), no access to the app or IPC |
| Sees | `@depesha/plugin-api` | the `depesha` object and the data its permissions allow |
| Can add | buttons, menus, banners, list views, pages, list tabs, row labels, compose controls, typography tables, send checks, settings sections, keys, overlays, attachment formats | banners, commands, send warnings, actions on new mail |

## Built-in plugins

A plugin is a folder with an `index.ts` that exports a `Plugin`, and an entry in `plugins/index.ts`:

```ts
import AlarmClock from "@lucide/svelte/icons/alarm-clock";
import type { Plugin } from "@depesha/plugin-api";

export default {
  manifest: {
    id: "hello",
    name: { en: "Hello", ru: "Привет" },
    description: { en: "Says hello.", ru: "Здоровается." },
  },
  activate(ctx) {
    ctx.ui.command({ id: "hello.say", title: () => ctx.t({ en: "Say hello", ru: "Поздороваться" }), run: () => ctx.toast("Hello") });
    ctx.ui.banner((msg) => (msg.row.flags.flagged ? { icon: AlarmClock, text: "Flagged" } : null));
  },
} satisfies Plugin;
```

Rules:

- **Import only `@depesha/plugin-api`**, `svelte`, `@lucide/svelte/icons/*` and files of your own folder. A plugin may also import the libraries listed for it in [`libraries.json`](libraries.json), with their subpaths. The file maps a plugin folder to its packages, e.g. `calendar` to `@event-calendar/core`. These libraries move out with the plugin, and no other plugin may import them. `src/plugin-api/boundary.test.ts` and the eslint rules `no-restricted-imports` and `no-restricted-syntax` (`import()`) fail on anything else, a neighbouring plugin’s files and `../` included. That is what lets a plugin move out of the repository later. (A plugin’s test may also take the core’s test helpers `src/lib/testing`, `i18n.svelte` and `keymap`, because it tests the plugin together with the core.)
- **The API is a snapshot.** `docs/plugin-api.snapshot.d.ts` lists every export of `@depesha/plugin-api` with its signature and the types it uses. CI fails when the API differs from it; after a deliberate change run `npm run plugin-api:update` and note it in [`CHANGELOG.md`](CHANGELOG.md).
- **Carry your own strings** as `{ en, ru }` objects and translate them with `ctx.t` and `ctx.plural`. The core's dictionaries are not part of the contract.
- **Everything goes through `ctx`.** What a plugin registers with `ctx.ui.*`, the backend events it subscribes to with `ctx.onBackend`, and the function `activate` returns are undone when the plugin is switched off. After that, `ctx.ui.*` and `ctx.onBackend` do nothing. Timers it starts itself and its settings stay (see the [known gaps](CONTRACT.md#known-gaps)).
- **Settings are per plugin**: `ctx.settings.get(key, fallback)` and `ctx.settings.set(key, value)` keep a JSON object under the plugin's id in the app settings.
- **A small store is per plugin**: `ctx.storage.get(key, fallback)`, `ctx.storage.set(key, value)` and `ctx.storage.remove(key)` read and write JSON values at once, under keys that no other plugin sees. Use it for a value that the plugin must have at its first frame, such as the count of a sidebar row. A missing or broken value gives `fallback`, and a store that refuses does not throw.
- **Backend services stay in the core.** A plugin calls them with `ctx.backend(command, args)` (the Tauri commands in `src-tauri/src/commands.rs`). Switching a plugin off hides its interface but does not stop the backend: snoozed mail still comes back when the snooze plugin is off. The exception is `mcp`: switching it off closes the port of the agent server.

Plugin points (`ctx.ui`), all in [`src/plugin-api/index.ts`](../src/plugin-api/index.ts):

| Point | What it is |
| --- | --- |
| `command` | a command for the palette and other command lists: `{ id, title, hint?, synonyms?, when?, run }`. `synonyms` is an optional `() => string` of extra words the palette finds the command by besides its title ("people person" for «Contacts»). They count as more words of the title. Community plugins cannot set synonyms yet: a command from the manifest (`contributes.commands`) has no such field. |
| `keybinding` | a command with a key: `{ id, title, key: "h", run, when? }`, listed on Settings → Keys where the user may change the key. Keys are named `Mod+k`, `Shift+r`, `h`, `Delete`; each by its Latin character, so they work on any layout. A key someone took first (the core, the user, an earlier plugin) is not taken from them. The command goes without one and the user is told once. `ctx.keyOf(id)` and `ctx.keyTitle(text, id)` give the key as set now; the `Keys` component shows it with the Russian layout character. `ctx.isKey(e, id)` says whether a press is the command's key in the main window, as the core reads it: the user's keys, on any layout. A page that handles its own keys uses it for a key of the core, e.g. the calendar for «Answer the invitation». It does not compare keys itself |
| `readerToolbar`, `bulkToolbar`, `readerHeader` | components in the reader toolbar, in the panel for several selected messages, next to the sender |
| `messageAction` | an item in the reader's "More" menu |
| `rowAction` | an item in the context menu of list rows, or a submenu (`menu`) |
| `banner` | a line above the opened message, with buttons; in a narrow window the first stays and the rest fold into «⋯» (`detailsTitle` folds the details too) |
| `rowTag` | a label in a list row (`alert` red, `good` green, `info` blue), with an optional quiet `note` in the first line |
| `meetingNote` | a line in the card of a meeting invitation, the last of its rows, e.g. what else is on then. The provider gets `MeetingAt`: the `meeting`, its `start` and `end` in unix seconds and the card's `account_id`. The core reads the wall clock in its zone, else by its offset, else by the reader's clock; `instant(wall)` gives a plugin the same reading. Without an end, `end` is the start again, or a day later for a whole day. The provider returns a component or `null`. The lines stand in the order the plugins registered them. A cancelled meeting and an answer to an invitation have none. A provider that throws loses only its line; the component itself has no error boundary |
| `meetingAction` | a control in the row of actions of a meeting card, e.g. a button that removes a cancelled meeting from the calendar. The provider gets `MeetingCardAt`: the card's `notice` and its `row` with `account_id` and `message_id`. In a card that a plugin draws without the message, `message_id` is empty. The provider returns a component or `null`. Unlike `meetingNote`, it is asked for every card, a cancelled meeting too. In a card with answers, and in one of a meeting called off in Exchange, the controls stand before «⋯». Then «⋯» goes to the end of the row. In other cards the controls stand at the end of the row. A card with no other action gets a row for the controls alone. A provider that throws loses only its controls; the component itself has no error boundary |
| `view` | a list of its own with a sidebar entry (shown while `count` or `shown` says so); `tabs` puts a segmented switch over its list |
| `page` | a page of its own in place of the list and the reader, e.g. a calendar: `{ id, title, icon, component, props?, shown? }`. Its sidebar entry follows «Contacts», and the palette has a command to go there. Both are there while `shown` holds, or always without it; a page shown when `shown` stops holding sends the main window to the home list. `ctx.mail.showPage(id)` opens it. A throw while the component renders or runs its effects costs only the page. The area shows a line, and the rest of the app works. Its event handlers, timers and async work are not contained. The page handles its own keys and stops their propagation, so the keys of the main window do not run as well. The window's own buttons stand over the top right corner of the page. A top bar of the page leaves `var(--wincontrols-room)` free on the right. The bar and its title, not its buttons, may carry `data-tauri-drag-region`, so the window is dragged by the bar as by the reader's toolbar. When the user switches the plugin off while its page is shown, the main window goes back to the home list |
| `listFilter` | a choice in the list's "View" menu that narrows its query (People / Newsletters); each list keeps its own |
| `composeControl` | a control in the compose window; `slot: "send"` joins it to the Send button, `slot: "line"` makes it a quiet line above the buttons |
| `composeReplacements` | a table of typography replacements for the compose editor: `{ from, to }` pairs, e.g. `--` → `—`. The order of the tables is kept, and the editor applies them in that order |
| `sendCheck` | warnings before sending |
| `settingsSection` | a group in Settings, marked «plugin», on the «Plugins» page; the old `page` is accepted and ignored |
| `openSettings` | opens Settings on the plugin's own page with its first group lit, as a search hit lights it |
| `overlay` | a component on top of the window, in the main window and in a window of one message |
| `fileViewer` | a renderer of attachments in the reader: a new format (by `extensions`, `mimes` or `match`), or a better one for a format the core shows (`priority` above 0). The component gets `file` (`ViewedFile`: `bytes()`, `text()`, `openLink()`, `fail()`) besides its `props`; the reader's header, ←/→, Esc, Save and "Open in application" stay the same for every format |

Besides `ctx.ui`:

- **`ctx.people`** is the address book for a plugin that offers people (the palette does, #104). `find(query)` gives who matches by name, address or note, with all their addresses. `open(email)` shows their card in the book of the main window; `allMail(email)` shows every message from any of their addresses.
- **`ctx.plugins.enabled(id)`** says whether a built-in plugin of this id is there and switched on. It is reactive: a component that reads it follows the switch on the Plugins page. It follows the settings, not the start: a plugin switched on counts as on even when its `activate` threw. While the settings are still being read, it gives the defaults. The calendar uses it to show the snoozed messages and the deadlines of waits only while their plugins are on.
- **`ctx.settingName(key)`** is what Settings calls a field of the app settings, in the user's language: the label of its row (`threads` → «Group mail into conversations»). A dependent row gets the label of the row it hangs under first (`offline_attachments` → «Download whole messages: messages with attachments too»), and `dnd_until` is «Do not disturb». It is none for a key Settings does not name.
- **`ctx.pluginName(id)`** is the name of a built-in plugin from its manifest, in the user's language, or none for an unknown id.
- **`ctx.mailboxFieldName(key)`** is what an account's page calls one of its fields (a key of `Account`), in the user's language. It is the label of the field's row: `display_name` is «Sender's name», `color` is «Colour». `waiting` goes by the label of its switch. `quota_warn` has no row of its own and goes by the word of the page's toast, «Warnings». It is none for a key the page does not name.
- **`ctx.keys`** is the «Keys» page of the main window. `list()` gives every command as the page shows it: `{ id, title, keys, defaults, scope, group, owner, locked, changed }`. There `keys` are the keys in force now. `check(id, keys)` says what giving the command exactly these keys would do, and saves nothing. It reads a key as people write it: `ctrl-k`, `Cmd+Shift+P`, `Shift+3` for `#`, the Russian `у` for `e`. It drops duplicates and takes an empty list as no keys at all. The answer `ok` holds the keys as saved and `base`, the user's keys it checked against. It also holds `entry`, what to save in `keybindings.custom` for the command; `null` means back to the defaults. Other answers are `unknown`, `locked`, `bad` (a text that is no key) and `problem` (`system`, `palette` or `letter`, see `KeyCheck`). The last one is `conflict`: another command working at the same time has the key, and `check` never takes it. A plugin does not save keys itself. The settings change, and the page and the keys in force follow them. In the window of one message `list()` is empty and `check` answers `unknown`.
- **`ctx.mail`** works with the list: `reload()` reloads it at once. `scheduleReload()` is for backend events that come in bursts (a sync, a resolved wait): it waits the burst out and reloads once. `saveDraft(draft)` keeps an answer, a forward or a new message in Drafts, with no window and no change of focus. An answer gets the quote and the signature; a forward is what «Forward» makes, with the files of the message. `editDraft(copy)` opens a draft it saved. `accounts()` lists the accounts. `accountColor(id)` gives the colour of an account in the sidebar. `offerUndo(text, run, done?)` offers to take back something that is not a move: a toast with «Undo» for 10 seconds, and `z` does the same. `done` runs once when the 10 seconds end and nothing was taken back, e.g. to remove a meeting on the server only then. It runs at once when the window closes first, and the window waits up to four seconds for the promise `done` returns. It does not run after an undo. Closing the toast does not end the offer. A throw in `done` is logged and shown as an error.
- **`ctx.mail.draftToSend(copy)`** reads a saved draft as it would leave, with the warnings of the checks before sending (`sendCheck`). It refuses a draft that is gone, has changed or is open in a compose window.
- **`ctx.mail.sendDraft(copy, { delaySecs, by })`** sends a saved draft the way the user does, refused as `draftToSend` is. The message waits in the Outbox for `delaySecs`, a finite number of seconds, zero or more. With a delay, a 10-second toast names `by` and the recipients. Its undo takes the message back into a window. The Outbox row names `by` too. It answers `at` (when the message leaves, unix seconds) and `to` (the addresses of to, cc and bcc).
- **`size(bytes, digits?)`** from `@depesha/plugin-api` is the size of a file in the user's language, as the core shows it ("240 КБ", "1,5 МБ"); `digits` fixes the decimals.
- **`MeetingCard`** is the reader's card of a meeting invitation, for a plugin to draw, e.g. in a calendar. It takes `notice` (a `Notice`) and `row` (the `account_id` and `message_id` of the message the invitation came in). It offers the answers the account can send and no actions on a file. Like `Popover`, `Select`, `Keys` and `LaterMenu`, it promises only the props of its contract (`MeetingCardProps`).
- **`openAnswerMenu({ letter, at, onclose? })`** opens the core's menu of answers to an invitation: «Accept» 1, «Tentative» 2, «Decline» 3. It is the menu that the key «Answer the invitation» opens in the reader. `letter` holds the `account_id` and `message_id` of the message the invitation came in, and `at` is an `Anchor`. With an empty `message_id`, no menu opens. `anchorOf(rect)` gives the anchor of an element, as the core makes it for a row of the list. The answer goes as one given in the reader, with the same delay, toast, undo and `z`. Every way of closing gives the focus back to where it was when the menu opened. The ways are an answer, Esc, a modifier, Tab, a press outside and the wheel. A press that puts the focus on another control leaves it there. `onclose` runs once the menu has gone, after the focus is back. The element the focus came from may have left the page. Then the focus is on the body, and the plugin puts it where it belongs: the calendar puts it on the meeting it drew anew. The calendar opens the menu for the meeting under the keyboard.
- **`ComposeContext.options`** are what the core sends with the message, set by a compose control. There is `at` (send later, unix seconds); `followupSecs`, a reminder that long after sending when no answer comes (`followupDays` is its older form). `followup` is a `FollowupPlan` with the rest of that wait. It has `deadline_secs`, or `due_at` and `deadline_at` for a reminder and a deadline at a time of the clock. The times are unix seconds and do not move when the message leaves later than planned. It also has `repeat_secs`, `expect` (whose answer counts) and `kind` (the choice’s name). There is also `park`: whether an answer takes the message it answers to the folder "Waiting for reply" (null: as the account’s `waiting` setting says). The message a reply or forward is written from is `draft.acts_on`. Its fields are `account_id`, `message_id`, `folder` and `act` (`reply`, `reply_all` or `forward`, and `waiting` when it waits in the folder already).
- **`FollowupInfo`** is a sent message’s wait as list rows carry it (`row.followup`). It has `status` (`waiting`, `answered`, `closed`), the next reminder `due`, `deadline`, `ended`, `answered_by`, the `answer`’s row id and the times it `reminded` (the latest 20). For a message an answer took to the folder there are `sent` (when the answer went) and `park` (`pending`, `parked`, `back`, `returned`, `done`). Also `park_folder` and `auto_reply`, the latest auto-reply that did not count. A row also carries `marks` (answered, answered to all, forwarded, with the time or `null` for the server’s mark). It also carries `outgoing` (an answer of it in the outbox) and `answer_came` (back from the folder with the reply, not opened since). `FollowupPlan` and `FollowupInfo` are exported from `@depesha/plugin-api`.

## Community plugins

A folder with `manifest.json` and `main.js`. Examples: `community/external-sender` (a banner for mail from outside), `community/reading-time` (a command), `community/mail-rules` (sorting new mail).

```json
{
  "id": "acme.reading-time",
  "name": { "en": "Reading time", "ru": "Время чтения" },
  "description": { "en": "How long the open message takes to read.", "ru": "Сколько времени займёт чтение открытого письма." },
  "version": "1.0.0",
  "permissions": ["messages.read"],
  "hooks": [],
  "contributes": { "commands": [{ "id": "estimate", "title": { "en": "How long to read", "ru": "Сколько читать" }, "message": true }] }
}
```

```js
depesha.on("command", (id, { message }) => {
  const words = (message?.text ?? "").split(/\s+/).filter(Boolean).length;
  return { toast: `${words} words` };
});
```

Permissions: `messages.read` (the text and headers of messages handed to the hooks), `messages.modify` (actions on new mail: `archive`, `read`, `unread`, `flag`, `delete`, `spam`, `move`). Also `storage` (`depesha.storage.get/set`) and `network:<host>` (requests to that host only; enforced by the frame’s CSP).

`network:<host>` names a public internet host by name. A manifest is refused for an IP address in any form a browser reads as one, or `localhost` or a name under it. It is also refused for a name with a trailing dot, or a name in a local or reserved zone. The refused IP forms include `127.0.0.1`, `127.1`, `0x7f.0.0.1` and any address, not only private ones. The reserved zones are `.local`, `.localdomain`, `.internal`, `.intranet`, `.corp`, `.lan`, `.home`, `.private`, `.arpa` (with `.home.arpa`), `.test`, `.invalid`, `.example`, `.onion`, `.alt`. DNS is not checked when a request is made. The rule keeps a plugin from naming the local network, not a public name from pointing there.

`main` is a plain file name in the plugin’s folder: A–Z, a–z, `0`–`9`, `-`, `_` and inner dots, ending in lowercase `.js` (`main.js`, `plugin-1.js`). No path separators, drive prefixes (`C:x.js`), `:`, `..`, spaces or Windows device names (`con.js`, `nul.js`).

Consent. "Install from folder…" first reads the folder without copying anything. It shows the plugin’s name, version, author, description and every permission and hook in words. Nothing is copied or switched on until the user presses Install. Cancel leaves the disk and the settings as they were. A plugin that reads mail and has a network gets a separate warning naming the hosts the text of messages may go to. Installing over a plugin with the same `id` asks again only when the new version wants a permission or hook the old one was not granted. It marks what is new; otherwise it is updated at once. The backend holds to this too. `extension_inspect` reads a folder, and `extension_install` takes the `permissions` and `hooks` the user agreed to. It refuses a folder whose manifest asks for anything else, so a folder changed after it was shown is not installed. What was agreed to is kept beside the installed copy (`granted.json`).

Installed plugins that fail these checks are not loaded; the Plugins page shows them with the reason and lets them be removed. Plugins installed before consent was asked that read mail and have a network stay off until the user reviews their permissions there.

Hooks, each started only when needed: `messageOpen` returns `{ banner: { text, tone, actions } }`; `newMail` returns `{ actions: [{ id, do, folder? }] }`; `beforeSend` returns `{ warnings: [string] }`. A hook has 1.5 s to answer, loading 5 s, a command 15 s. A plugin that takes longer is stopped and restarted, and the Plugins page of the settings counts its timeouts. An endless loop does not slow the window down because it runs in its own worker.
