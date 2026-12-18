# Language packs

A language pack shows the interface of Depesha in a language that is not built in. English and Russian are built in. A pack is one JSON file with data only. It contains no code, and you do not change the source of Depesha to add a language.

## Install and remove

Open Settings → Look and language. Under the choice of the language, click «Install language pack…» and select the JSON file. Then select the language in the list above. The interface changes at once, without a restart.

To remove a pack, click «Remove» next to it. If the pack is the language on screen, the language goes back to «As in the system».

Depesha keeps installed packs in the folder `languages` in its app data folder, one file per pack, named `<id>.json`. An install of a pack with the same `id` replaces the old file.

## Format

```json
{
  "format": 1,
  "id": "de",
  "name": "Deutsch",
  "locale": "de-DE",
  "version": "1.0",
  "author": "Name <address>",
  "strings": {
    "toast.sent": "Gesendet: {subject}",
    "count.messages": { "one": "{n} Nachricht", "other": "{n} Nachrichten" }
  }
}
```

| Field | Required | Rule |
| --- | --- | --- |
| `format` | yes | `1` |
| `id` | yes | The value of the language setting. A language subtag of 2 or 3 lowercase letters, then optional subtags: `de`, `pt-br`, `zh-hant`. Not `en`, `ru` or `auto` |
| `name` | yes | The name of the language in that language, as the list shows it. 64 characters or fewer |
| `locale` | yes | The BCP 47 tag for dates, numbers and plural rules: `de-DE` |
| `version` | yes | Free text, 32 characters or fewer |
| `author` | no | Free text, 200 characters or fewer |
| `strings` | yes | The translations by key |

The keys of `strings` are the keys of the English text in `src/lib/locales/en.ts`. A value is a string, or an object of plural forms when the English value is one. The forms are the categories of `Intl.PluralRules`: `zero`, `one`, `two`, `few`, `many` and `other`. `other` is required.

A string can use the placeholders of the English string, such as `{subject}`. A plural form can also use `{n}`, the number.

## What Depesha does with a pack

- **Install**: the app refuses a file that is larger than 2 MB, that is not valid JSON, or that breaks a rule of the table. The message names the problem.
- **Missing key**: the interface shows the English text.
- **Unknown key**: the interface ignores it. A key can go when the English text changes.
- **Unknown placeholder**: the interface ignores the string and shows the English text.
- **Not translated by a pack**: the text of plugins and the words of search operators stay in English. The messages of the backend stay in English too: notifications, the tray and errors.

The list of packs in Settings shows the share of the English keys that a pack translates.

## Packs in this repository

The folder `languages` keeps the packs that the project maintains, for example `languages/de.json`. They are not built into the app: you install them like any other pack. The tests check each pack with the install rules and with the English keys, so a key that goes away shows as a failed test.
