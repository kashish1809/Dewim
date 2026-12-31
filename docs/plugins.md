# Plugins

A plugin is a folder with a `plugin.json` and one plain JavaScript file. There is nothing to build. Dewim keeps plugins in `~/.config/dewim/plugins/<id>/`, and the Plugins page (in the command palette, or Settings > Plugins) installs, allows, turns off and removes them.

**Create a plugin…** in the command palette makes a working example, opens it, and starts it again each time you save. Three more are in [`examples/plugins`](../examples/plugins): a word count, a list of TODO comments and one that sorts lines. Try them with **Install from folder…**.

## plugin.json

```json
{
  "id": "word-count",
  "name": "Word count",
  "version": "1.0.0",
  "description": "Counts words in the status bar.",
  "main": "main.js",
  "dewim": 1,
  "start": true,
  "permissions": ["files:read", "run", "network"],
  "programs": ["prettier"],
  "hosts": ["api.example.com"],
  "commands": [{ "id": "details", "title": "Count words", "keys": "Ctrl+Alt+W" }],
  "settings": [{ "key": "characters", "title": "Show characters too", "type": "switch", "default": false }]
}
```

| Field | Meaning |
|-------|---------|
| `id` | Small letters, digits and dashes. The folder has the same name |
| `name`, `version` | Shown to the user, who sees them before allowing the plugin |
| `description` | Optional, one or two sentences |
| `main` | The JavaScript file; `main.js` unless given |
| `dewim` | The version of the plugin API: `1` |
| `start` | `true` starts the plugin with Dewim. Without it, it starts when one of its commands is used |
| `permissions` | See below; none unless given |
| `programs`, `hosts` | What `run` may start, and which hosts `network` may reach |
| `commands` | Commands that are in the palette before the plugin runs. `keys` is optional |
| `settings` | Fields for the Settings page. `type` is `text`, `number` (whole), `switch`, or `choice` with `options`; `hint` is a second line |

A shortcut is Ctrl+Alt with a letter or a digit. If another command has it already, the plugin's command gets none and the log says so. As for every command, `"keys": {"plugin:<id>:<command>": "Ctrl+Alt+7"}` in `settings.json` sets another one.

## Permissions

Every plugin can see and change the text in the editor, and show messages, a panel and its own status bar text. The rest has to be in `permissions`:

| Permission | Allows |
|------------|--------|
| `files:read` | List, read and open files in the open folder |
| `files:write` | Change and create files there |
| `run` | Run the `programs`, in folders the user trusts. A program can do anything the user can. Not in folders over SSH |
| `network` | Ask the `hosts`, over https |
| `clipboard` | Read and change the clipboard |

A plugin is off until the user has seen this list and allowed it. When a file of it changes, Dewim asks again. The exception is a plugin with "Start again when I save it" on, which is meant for your own: what you save in Dewim is allowed, as long as it doesn't ask for more than before.

## The API

Everything is in the global `dewim`; [`dewim-plugin.d.ts`](dewim-plugin.d.ts) has every call with its types. Calls return promises. When something isn't possible, the promise is rejected with an `Error` that says why.

```js
dewim.commands.register({ id: "details" }, async () => {
  const doc = await dewim.editor.document();
  if (!doc) return dewim.ui.notify("Open a text file first.");
  await dewim.ui.notify(`${doc.name} has ${doc.text.length} characters.`);
});
```

| Part | Calls |
|------|-------|
| Commands | `commands.register({ id, title, keys }, run)` |
| Editor | `editor.document()`, `selection()`, `setText(text, version)`, `setSelection(text, version)`, `insert(text)`, `highlight(ranges, version)`, `problems(list, version)` |
| Events | `on("open" / "active" / "change" / "save", file => …)`, `on("selection", …)`, `on("folder", name => …)`, `on("setting", ({ key, value }) => …)` |
| Status bar | `status.set(text, { title, command })` |
| Messages | `ui.notify(text, "info" / "error")`, `ui.ask(question)`, `ui.askText(question, { value })`, `ui.pick(question, items)` |
| Panel | `panel.show({ title, content })`, `panel.update(content)`, `panel.close()` |
| Completions | `completions.register({ languages, triggers }, at => [{ label, insert, detail }])` |
| Formatters | `formatters.register({ languages }, file => newText)` |
| Settings | `settings.get(key)` |
| Storage | `storage.get(key)`, `set(key, value)`, `delete(key)`, `keys()` |
| Files | `files.list()`, `read(path)`, `write(path, text)`, `open(path, line, col)`, `folder()` |
| Programs | `run(program, args, { input, seconds })` gives `{ code, stdout, stderr }` |
| Network | `fetch(url, { method, headers, body })` gives `{ status, type, redirect, text }` |
| Clipboard | `clipboard.read()`, `clipboard.write(text)` |

Good to know:

- **Versions.** `document()` and `selection()` give a `version`. Hand it back when you change the text: if the user typed in the meantime, or went to another file, nothing is changed and the call fails. Undo takes back what a plugin did.
- **Lines and columns** start at 1, and line ends are always `\n`, whatever the file has.
- **The editor** is Dewim's own code editor. In Neovim, notebooks, tables and PDFs, `document()` and `selection()` give `null`.
- **"change" and "selection"** come once the user pauses for a moment. If you change the text in "change", make sure that it ends.
- **Files** are read from the disk, so without unsaved changes. Paths start at the open folder, and `write` needs the file's folder to exist.
- **Another folder.** A plugin that may use files or programs starts again when the user opens another folder, so it never mixes up two. Others get "folder".
- **Folders over SSH.** Files can be listed, read and written there as usual. `run` fails, because the program would run on this computer and not where the files are.
- **Take breaks.** A plugin that doesn't answer for about 8 seconds is stopped, so don't compute for longer in one go. Waiting for a promise is fine.
- **console.log** goes to Plugins > Log.

### Panels

```js
await dewim.panel.show({
  title: "Search",
  content: [
    { type: "input", id: "words", label: "Words" },
    { type: "input", id: "case", label: "Match case", kind: "checkbox" },
    { type: "button", text: "Search", primary: true, run: (values) => search(values.words, values.case) },
    { type: "list", items: [{ text: "A result", detail: "line 3", run: () => dewim.files.open("a.py", 3) }] },
  ],
});
```

The elements are `heading`, `text`, `markdown`, `list`, `table` (`columns`, `rows`), `button` and `input` (`kind` is `text`, `checkbox` or `choice` with `options`). A plugin can't use HTML. In Markdown, pictures and links to files aren't shown. `run` gets the values of all fields by their `id`.

### Limits

A message has 8 million characters at most, a text 4 million, the network 2 MB, a program's output 2 MB and storage 1 MB. More than 400 calls in a second wait for the next one. Completions have 1 second, the clipboard 10, formatters 20. A plugin can show 10 messages in 10 seconds, ask 10 questions in 30, and run 4 programs at once.

## Sharing a plugin

Put `plugin.json` and the JavaScript file at the top of a public Git repository. Others install it with **Install from Git…** and its https address, and use the same again for a new version. Dewim takes only these two files.

## How plugins are kept apart

- Each plugin runs in a Web Worker of its own. Before its code starts, Dewim removes everything from that worker except the JavaScript language itself, timers and a few helpers such as `URL` and `TextEncoder`. That leaves no `fetch`, WebSocket, storage, other workers or `eval`. If something can't be removed, the plugin doesn't start. `import()` can't be removed because it is part of the language, so plugins that contain it are refused.
- The page's security policy also applies in the worker. It blocks other websites, code made from text, and scripts that aren't Dewim's.
- In the desktop app, Tauri only answers calls that carry a key made at each start. The key is given to the main page and not to workers. The development server in a browser has no such key, so don't use it with plugins you don't trust.
- Dewim checks each message and permission outside the worker, and checks files, programs and the network once more in its backend. File paths can't leave the open folder, also not through links, and `.git` and Dewim's own files are out of reach.
- `network` goes through `curl`, straight to an address that Dewim has checked: not into private networks, without a proxy, without cookies, and without following redirects.

What this doesn't stop: a plugin that you allow to run programs can do anything through them. A plugin that fills the memory on purpose can still bring Dewim down; unsaved text comes back afterwards. And a plugin with both `files:read` and `network` can send your files to its hosts, so read what it asks for.
