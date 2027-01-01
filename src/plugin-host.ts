// Runs plugins, each in a worker of its own, and does what they ask for. Nothing a
// worker sends is trusted: every message has a size, a rate and a type, every call its
// permission, and files, programs and the network are checked again in core/src/plugins.rs.

import type * as monaco from "monaco-editor";
import { call } from "./api";
import { ask, askForm, askText } from "./dialog";
import { openDocs, setText, type Doc } from "./docs";
import { normal } from "./keys";
import { activeEditor } from "./lsp";
import { M, whenMonaco } from "./monaco";
import { basename, inside, join, relative, same, slashes } from "./paths";
import { drawPanel } from "./plugin-panel";
import { workerScript } from "./plugin-runtime";
import { remoteOf } from "./remote";
import { getSetting, onSetting } from "./settings";
import { h, type App } from "./types";

export type Permission = "files:read" | "files:write" | "run" | "network" | "clipboard";
export interface PluginSetting {
  key: string;
  title: string;
  hint: string;
  type: "text" | "number" | "switch" | "choice";
  default: string | number | boolean;
  options: string[];
}
/** plugin.json, as the backend has checked it. */
export interface Info {
  id: string;
  name: string;
  version: string;
  description: string;
  main: string;
  start: boolean;
  permissions: Permission[];
  programs: string[];
  hosts: string[];
  commands: { id: string; title: string; keys: string }[];
  settings: PluginSetting[];
}
export interface Line {
  level: "info" | "warn" | "error";
  text: string;
  time: Date;
}

/** Characters in one message, either way. */
const MAX_MESSAGE = 8_000_000;
const MAX_TEXT = 4_000_000;
/** Calls that wait for an answer. The worker's own side keeps to 32. */
const MAX_UNDER_WAY = 40;
/** Calls each second; more have to wait for the next. */
const MAX_CALLS = 400;
/** What shows a question. A plugin can ask one at a time. */
const QUESTIONS = ["ui.ask", "ui.askText", "ui.pick"];
/** How long the clipboard may take. The web view can leave a call open for ever. */
const CLIPBOARD_WAIT = 10_000;
/** Messages of any kind each second, before the plugin is stopped. */
const MAX_MESSAGES = 2000;
const MAX_LOG = 500;
/** A worker is asked this often whether it's still there, and stopped when it misses three. */
const BEAT = 2000;
const EVENTS = ["open", "active", "change", "save", "selection", "folder", "setting"];

let app: App;
export const running = new Map<string, Plugin>();
/** Told when a plugin starts, stops or fails, and with true when what's on disk about it changed. */
const watchers = new Set<(saved: boolean) => void>();
export const onPlugins = (cb: (saved: boolean) => void) => (watchers.add(cb), () => void watchers.delete(cb));
const changed = (saved = false) => watchers.forEach((cb) => cb(saved));

// ---------- Checking what comes in ----------

/** Control characters, and those that show text in another order than it has. */
const HIDDEN = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069\ufeff]/g;

function text(value: unknown, what: string, max = MAX_TEXT): string {
  if (typeof value !== "string") throw new Error(`${what} has to be a text.`);
  if (value.length > max) throw new Error(`${what} can have ${max} characters at most.`);
  return value;
}
/** A text to show, cut if it's too long. */
export const label = (value: unknown, what: string, max = 200) => {
  const shown = text(typeof value === "number" ? String(value) : value, what).replace(HIDDEN, "");
  return shown.length > max ? `${shown.slice(0, max)}…` : shown;
};
function whole(value: unknown, what: string): number {
  if (typeof value !== "number" || !Number.isInteger(value) || value < 1 || value > 1e9) throw new Error(`${what} has to be a whole number from 1.`);
  return value;
}
export function items(value: unknown, what: string, max: number): any[] {
  if (!Array.isArray(value)) throw new Error(`${what} has to be a list.`);
  if (value.length > max) throw new Error(`${what} can have ${max} items at most.`);
  return value;
}
/** The fields of an object, or none. From JSON, so there are no getters and no prototype but the usual one. */
export const fields = (value: unknown): Record<string, unknown> => (value && typeof value === "object" && !Array.isArray(value) ? { __proto__: null, ...value } : {}) as Record<string, unknown>;

const list = (value: unknown, what: string) => (value === undefined ? undefined : items(value, what, 50).map((v) => text(v, what, 50)));

// ---------- Editors ----------

const docOf = (model: monaco.editor.ITextModel | null | undefined): Doc | undefined => (model ? openDocs().find((d) => d.model === model) : undefined);
const version = (model: monaco.editor.ITextModel) => `${model.id}:${model.getVersionId()}`;
const inFolder = (path: string) => {
  const root = app.root();
  return root && inside(root, path) && !same(root, path) ? relative(root, path) : null;
};
const fileInfo = (path: string | null) => path && {
  path: inFolder(path),
  name: basename(path),
  language: openDocs().find((d) => d.path === path)?.model.getLanguageId() ?? null,
};

/** The code editor in use and its file, or null. */
function current() {
  const editor = activeEditor();
  const doc = docOf(editor?.getModel());
  return editor && doc && app.activeText() !== null ? { editor, doc, model: doc.model } : null;
}

const range = (r: Record<string, unknown>, model: monaco.editor.ITextModel) =>
  model.validateRange(new M.Range(whole(r.line, "line"), whole(r.col, "col"), whole(r.endLine, "endLine"), whole(r.endCol, "endCol")));

/** Monaco reads the text of a hover as Markdown. */
const plain = (s: string) => s.replace(/[\\`*_{}[\]()#+\-.!<>|~&$:/@]/g, "\\$&");

/** Plugins are kept in Dewim's own folder, and so is the list of what they may do. */
export const ownFolder = { path: "" };

/** The active editor, if nothing changed in it since the plugin looked. */
function unchanged(since: unknown) {
  const at = current();
  if (!at) throw new Error("No text file is open in the editor.");
  if (version(at.model) !== text(since, "version", 100)) throw new Error("The text changed in the meantime.");
  return at;
}
function writable(doc: Doc) {
  if (!ownFolder.path || inside(ownFolder.path, doc.path)) throw new Error("A plugin can't change Dewim's own files.");
}

// ---------- What a plugin can ask for ----------

type Method = (p: Plugin, ...args: unknown[]) => unknown;
/** By name: the permission it needs, and what it does. A map, so "constructor" is no method. */
const methods = new Map<string, [Permission | null, Method]>();
const method = (name: string, run: Method, needs: Permission | null = null) => methods.set(name, [needs, run]);
/** A backend command for the plugin. It checks the permission as well. */
const backend = (p: Plugin, cmd: string, args: Record<string, unknown> = {}) => call(`plugins.${cmd}`, { ...args, id: p.info.id });
function root(): string {
  const folder = app.root();
  if (!folder) throw new Error("No folder is open.");
  return folder;
}

method("folder", () => app.root()?.split("/").filter(Boolean).pop() ?? null);
method("on", (p, event) => {
  if (!EVENTS.includes(event as string)) throw new Error(`There is no event ${label(event, "The event")}. There are ${EVENTS.join(", ")}.`);
  p.events.add(event as string);
});

method("commands.register", (p, given) => {
  const c = fields(given);
  const id = text(c.id, "The command's id", 50);
  if (!/^[a-z\d][a-z\d-]*$/.test(id)) throw new Error("A command's id is made of small letters, digits and dashes.");
  if (p.info.commands.some((known) => known.id === id)) return; // there since the plugin was turned on
  if (p.commands.size >= 50) throw new Error("A plugin can have 50 commands at most.");
  p.addCommand(id, label(c.title, "The command's title", 80).replace(/\s+/g, " "), c.keys === undefined ? "" : text(c.keys, "keys", 30));
});

method("editor.document", () => {
  const at = current();
  if (!at) return null;
  if (at.model.getValueLength() > MAX_TEXT) throw new Error("This file is too large for a plugin.");
  return { ...(fileInfo(at.doc.path) as object), text: at.model.getValue(M.editor.EndOfLinePreference.LF), version: version(at.model) };
});
method("editor.selection", (p) => {
  const at = current();
  const s = at?.editor.getSelection();
  if (!at || !s) return null;
  const now = version(at.model);
  p.selected = { version: now, range: s };
  const selected = at.model.getValueInRange(s, M.editor.EndOfLinePreference.LF);
  return { line: s.startLineNumber, col: s.startColumn, endLine: s.endLineNumber, endCol: s.endColumn, text: text(selected, "The selection"), version: now };
});
method("editor.setText", (_, given, since) => {
  const { doc, model } = unchanged(since);
  writable(doc);
  // Line ends stay as they are in the file.
  const value = text(given, "The text").replace(/\r\n?/g, "\n");
  setText(doc, model.getEOL() === "\n" ? value : value.replaceAll("\n", "\r\n"));
});
method("editor.setSelection", (p, given, since) => {
  const { doc, model } = unchanged(since);
  writable(doc);
  const { selected } = p;
  if (!selected || selected.version !== since) throw new Error("Ask for the selection first.");
  model.pushStackElement();
  model.pushEditOperations([], [{ range: selected.range, text: text(given, "The text") }], () => null);
  model.pushStackElement();
});
method("editor.insert", async (_, given) => {
  const value = text(given, "The text");
  const at = current();
  if (!at) throw new Error("No text file is open in the editor.");
  writable(at.doc);
  await app.insert(value);
});
method("editor.highlight", (p, given, since) => {
  const { model } = unchanged(since);
  const styles = ["info", "ok", "warning", "error"];
  const marks = items(given, "The list", 5000).map(fields).map((r) => ({
    range: range(r, model),
    options: {
      inlineClassName: `plugin-mark ${styles.includes(r.style as string) ? r.style : "info"}`,
      hoverMessage: r.hover === undefined ? undefined : { value: plain(label(r.hover, "hover", 1000)) },
      stickiness: M.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
    },
  }));
  const before = p.marks.get(model)?.filter((id) => model.getDecorationRange(id)) ?? [];
  p.marks.set(model, model.deltaDecorations(before, marks));
});
method("editor.problems", (p, given, since) => {
  const { model } = unchanged(since);
  const severities = { error: M.MarkerSeverity.Error, warning: M.MarkerSeverity.Warning, info: M.MarkerSeverity.Info } as Record<string, monaco.MarkerSeverity>;
  const found = items(given, "The list", 5000).map(fields).map((r) => ({
    ...range(r, model),
    message: label(r.message, "message", 1000),
    severity: (Object.hasOwn(severities, String(r.severity)) && severities[String(r.severity)]) || M.MarkerSeverity.Warning,
    source: p.info.name,
  }));
  p.models.add(model);
  M.editor.setModelMarkers(model, p.owner, found);
});

method("status.set", (p, given, options) => {
  const shown = label(given, "The text", 60);
  const { title, command } = fields(options);
  const el = (p.status ??= h("button", { class: "flat plugin-status" }));
  el.textContent = shown;
  el.title = `${p.info.name}${title === undefined ? "" : `: ${label(title, "title")}`}`;
  const id = command === undefined ? null : p.commandId(text(command, "command", 50));
  el.disabled = !id;
  el.onclick = () => id && app.runCommand(id);
  if (!shown) el.remove();
  else if (!el.isConnected) document.getElementById("status-pos")!.before(el);
});

method("ui.notify", (p, given, kind) => {
  p.limit("notify", 10, 10_000);
  app.toast(`${p.info.name}: ${label(given, "The text", 500)}`, kind === "error" ? "error" : "info");
});
/** Every question starts with the plugin's name, so it can't pass for one of Dewim's. */
const question = (p: Plugin, given: unknown) => `${p.info.name}: ${label(given, "The question", 1000)}`;
const okLabel = (options: Record<string, unknown>) => (options.ok === undefined ? "OK" : label(options.ok, "ok", 40));
method("ui.ask", (p, given, options) => ask(question(p, given), okLabel(fields(options))));
method("ui.askText", (p, given, options) => {
  const o = fields(options);
  return askText(question(p, given), o.value === undefined ? "" : label(o.value, "value", 10_000), okLabel(o));
});
method("ui.pick", (p, given, choices) => {
  const names = items(choices, "The choices", 1000).map((c) => label(c, "A choice"));
  if (!names.length) throw new Error("There is nothing to choose from.");
  const select = h("select", { size: Math.min(12, Math.max(2, names.length)), class: "plugin-pick" }, ...names.map((name, i) => h("option", { value: String(i), selected: i === 0 }, name)));
  const press = (button: string) => select.closest("dialog")!.querySelector<HTMLElement>(`footer ${button}`)!.click();
  select.ondblclick = () => press(".primary");
  select.onkeydown = (e) => {
    // A list keeps both keys to itself.
    if (e.key !== "Enter" && e.key !== "Escape") return;
    e.preventDefault();
    press(e.key === "Enter" ? ".primary" : ".flat");
  };
  return askForm(question(p, given), select, "Choose", () => select.selectedIndex);
});

method("panel.show", (p, given) => {
  const { title, content } = fields(given);
  const heading = title ? `${p.info.name}: ${label(title, "title", 80)}` : p.info.name;
  const el = h("div", { class: "plugin-panel" });
  drawPanel(el, content, p.press); // first, as it may refuse what it's given
  if (p.panel?.isConnected && p.panelTitle === heading) {
    drawPanel(p.panel, content, p.press);
    return;
  }
  app.setPreview(heading, el, () => p.panel === el && (p.panel = null));
  p.panel = el;
  p.panelTitle = heading;
});
method("panel.update", (p, content) => {
  if (!p.panel) return false;
  drawPanel(p.panel, content, p.press);
  return true;
});
method("panel.close", (p) => void (p.panel && app.setPreview("", null)));

/** A plugin for one language has the same rank as that language's own completions, so both show. */
const selector = (languages?: string[]) => languages ?? M.languages.getLanguages().map((l) => l.id);
method("completions.register", (p, options, key) => {
  const o = fields(options);
  const [languages, triggers, run] = [list(o.languages, "languages"), list(o.triggers, "triggers"), text(key, "The function", 50)];
  p.limit("register", 50, Infinity);
  whenMonaco(() => p.live && p.keep(M.languages.registerCompletionItemProvider(selector(languages), {
    triggerCharacters: triggers,
    async provideCompletionItems(model, at, _, token) {
      const doc = docOf(model);
      if (!doc) return { suggestions: [] };
      const before = model.getLineContent(at.lineNumber).slice(0, at.column - 1).slice(-10_000);
      const word = model.getWordUntilPosition(at);
      const answer = await p.ask(run, [{ ...(fileInfo(doc.path) as object), line: at.lineNumber, col: at.column, before, word: word.word }], 1000).catch(() => null);
      if (token.isCancellationRequested || !p.live || !Array.isArray(answer)) return { suggestions: [] };
      const place = new M.Range(at.lineNumber, word.startColumn, at.lineNumber, word.endColumn);
      const good = answer.slice(0, 500).map(fields).filter((c) => typeof c.label === "string" && c.label);
      return {
        suggestions: good.map((c) => ({
          label: label(c.label, "label"),
          insertText: typeof c.insert === "string" ? c.insert.slice(0, 10_000) : (c.label as string).slice(0, 200),
          detail: typeof c.detail === "string" ? label(c.detail, "detail") : p.info.name,
          kind: M.languages.CompletionItemKind.Text,
          range: place,
        })),
      };
    },
  })));
});
method("formatters.register", (p, options, key) => {
  const [languages, run] = [list(fields(options).languages, "languages"), text(key, "The function", 50)];
  if (!languages?.length) throw new Error("A formatter needs its languages.");
  p.limit("register", 50, Infinity);
  whenMonaco(() => p.live && p.keep(M.languages.registerDocumentFormattingEditProvider(languages, {
    displayName: p.info.name,
    async provideDocumentFormattingEdits(model, { tabSize, insertSpaces }, token) {
      const doc = docOf(model);
      if (!doc || model.getValueLength() > MAX_TEXT) return [];
      writable(doc);
      const [since, old] = [version(model), model.getValue(M.editor.EndOfLinePreference.LF)];
      try {
        const answer = await p.ask(run, [{ ...(fileInfo(doc.path) as object), text: old, tabSize, spaces: insertSpaces }], 20_000);
        // Late, or for a text that isn't there any more.
        if (answer === null || answer === old || !p.live || token.isCancellationRequested || model.isDisposed() || version(model) !== since) return [];
        return [{ range: model.getFullModelRange(), text: text(answer, "The formatted text") }];
      } catch (err) {
        app.toast(`${p.info.name} couldn't format this file: ${(err as Error).message}`, "error");
        return [];
      }
    },
  })));
});

export const settingKey = (id: string, key: string) => `plugin.${id}.${key}`;
const settingValue = (id: string, s: PluginSetting) => {
  const value = getSetting(settingKey(id, s.key), s.default);
  return s.type === "choice" && !s.options.includes(value as string) ? s.default : value;
};
method("settings.get", (p, key) => {
  const s = p.info.settings.find((s) => s.key === key);
  if (!s) throw new Error(`There is no setting ${label(key, "The key")} in plugin.json.`);
  return settingValue(p.info.id, s);
});

const storageKey = (key: unknown) => text(key, "The key", 200);
method("storage.get", (p, key) => backend(p, "load", { key: storageKey(key) }));
method("storage.set", (p, key, value) => backend(p, "save", { key: storageKey(key), value: value ?? null }));
method("storage.delete", (p, key) => backend(p, "save", { key: storageKey(key), value: null }));
method("storage.keys", (p) => backend(p, "keys"));

method("files.list", (p) => backend(p, "files", { root: root() }), "files:read");
method("files.read", (p, path) => backend(p, "read", { root: root(), path: text(path, "The path", 4000) }), "files:read");
method("files.write", (p, path, given) => backend(p, "write", { root: root(), path: text(path, "The path", 4000), text: text(given, "The text") }), "files:write");
method("files.open", async (p, path, line, col) => {
  const folder = root();
  const name = text(path, "The path", 4000);
  await backend(p, "path", { root: folder, path: name }); // fails outside the folder
  // Written in the usual way, or a file that is open already would open again.
  const usual = slashes(name).split("/").filter((part) => part && part !== ".").join("/");
  if (p.live) await app.openFile(join(folder, usual), line === undefined ? undefined : whole(line, "line"), col === undefined ? undefined : whole(col, "col"));
}, "files:read");

method("run", async (p, program, args, options) => {
  const { input, seconds } = fields(options);
  const job = {
    root: root(),
    program: text(program, "The program", 60),
    args: items(args ?? [], "The arguments", 1000).map((a) => text(a, "An argument", 100_000)),
    input: input === undefined ? "" : text(input, "input"),
    seconds: seconds === undefined ? 30 : whole(seconds, "seconds"),
  };
  if (!p.info.programs.includes(job.program)) throw new Error(`${job.program} isn't among the "programs" in plugin.json.`);
  if (remoteOf(job.root)) throw new Error("Programs of plugins work only in folders on this computer.");
  if (p.programs >= 4) throw new Error("A plugin can run 4 programs at once.");
  if (!app.trusted() && !p.refused) {
    // Asked once: a plugin can't go on until the user gives in.
    p.refused ||= !(await app.askTrust(`The plugin ${p.info.name} wants to run ${job.program} here.`));
  }
  if (!app.trusted()) throw new Error("This folder isn't trusted.");
  if (!p.live) return;
  p.programs++;
  return backend(p, "run", job).finally(() => p.programs--);
}, "run");

method("fetch", (p, url, options) => {
  const { method, headers, body } = fields(options);
  let address: string;
  try {
    address = new URL(text(url, "The address", 20_000)).href;
  } catch {
    throw new Error("This is no web address.");
  }
  return backend(p, "fetch", {
    url: address,
    method: method === undefined ? "GET" : text(method, "method", 10),
    headers: Object.entries(fields(headers)).slice(0, 100).map(([name, value]) => [name, text(value, "A header", 10_000)]),
    ...(body === undefined ? {} : { body: text(body, "body", 1_000_000) }),
  });
}, "network");

const inTime = <T>(work: Promise<T>) => new Promise<T>((done, failed) => {
  const timer = setTimeout(() => failed(new Error("The clipboard didn't answer.")), CLIPBOARD_WAIT);
  work.then(done, failed).finally(() => clearTimeout(timer));
});
method("clipboard.read", () => inTime(navigator.clipboard.readText()), "clipboard");
method("clipboard.write", (_, given) => inTime(navigator.clipboard.writeText(text(given, "The text"))), "clipboard");

// ---------- A running plugin ----------

export class Plugin {
  live = true;
  /** Whether its own code has run to the end once. */
  ready = false;
  /** Why it stopped by itself. */
  error = "";
  log: Line[] = [];
  errors = 0;
  events = new Set<string>();
  /** Those it added while running, by their full id. */
  commands = new Set<string>();
  status: HTMLButtonElement | null = null;
  panel: HTMLElement | null = null;
  panelTitle = "";
  marks = new Map<monaco.editor.ITextModel, string[]>();
  models = new Set<monaco.editor.ITextModel>();
  selected: { version: string; range: monaco.IRange } | null = null;
  programs = 0;
  /** The user didn't trust the folder when it asked. */
  refused = false;
  owner: string;
  private worker!: Worker;
  private url = "";
  private before = 0;
  private things: monaco.IDisposable[] = [];
  private waiting = new Map<number, { done(value: unknown): void; failed(err: Error): void }>();
  private next = 0;
  private underWay = 0;
  /** One of its questions is open, or waits for its turn. */
  private asking = false;
  private second = 0;
  private calls = 0;
  private messages = 0;
  private volume = 0;
  private printed = 0;
  private missed = 0;
  private beat = 0;
  private limits = new Map<string, number[]>();

  constructor(readonly info: Info) {
    this.owner = `plugin:${info.id}`;
  }

  begin(code: string) {
    const { script, before } = workerScript(this.info.id, code);
    this.before = before;
    this.url = URL.createObjectURL(new Blob([script], { type: "text/javascript" }));
    this.worker = new Worker(this.url, { name: `Plugin ${this.info.name}` });
    this.worker.onmessage = (e) => this.receive(e.data);
    this.worker.onmessageerror = () => this.fail("It sent something Dewim can't read.");
    this.worker.onerror = (e) => {
      e.preventDefault();
      const where = e.lineno > this.before ? ` (${this.info.main}, line ${e.lineno - this.before})` : "";
      const message = `${label((e.message || "It couldn't start.").replace(/^Uncaught /, ""), "The error", 1000)}${where}`;
      if (this.ready) this.print("error", message);
      else this.fail(message);
    };
    this.send({ ping: 1 }); // answered when the plugin's own code is through
    this.beat = window.setInterval(() => {
      if (++this.missed > 3) this.fail(this.ready ? "It stopped answering." : "It didn't finish starting.");
      else this.send({ ping: 1 });
    }, BEAT);
  }

  private send(message: unknown) {
    if (this.live) this.worker.postMessage(JSON.stringify(message));
  }

  private receive(data: unknown) {
    if (!this.live) return;
    if (typeof data !== "string" || data.length > MAX_MESSAGE) return this.fail("It sent more than Dewim takes at once.");
    this.tick();
    this.volume += data.length;
    if (++this.messages > MAX_MESSAGES || this.volume > 5 * MAX_MESSAGE) return this.fail("It sent far too much.");
    let m: Record<string, unknown>;
    try {
      m = fields(JSON.parse(data));
    } catch {
      return this.fail("It sent something Dewim can't read.");
    }
    if ("pong" in m) {
      this.missed = 0;
      if (!this.ready) {
        this.ready = true;
        URL.revokeObjectURL(this.url);
        changed();
      }
      return;
    }
    if ("log" in m) {
      if (++this.printed > 200) return this.fail("It printed far too much.");
      return this.print(m.log === "error" || m.log === "warn" ? m.log : "info", String(m.text));
    }
    if ("answer" in m) {
      const asked = this.waiting.get(m.answer as number);
      if (!asked) return; // too late
      this.waiting.delete(m.answer as number);
      if ("error" in m) asked.failed(new Error(label(String(m.error), "The error", 500)));
      else asked.done(m.value);
      return;
    }
    if (typeof m.call !== "string" || typeof m.id !== "number" || !Array.isArray(m.args)) return this.fail("It sent something Dewim doesn't understand.");
    if (++this.underWay > MAX_UNDER_WAY) return this.fail("It asked for too much at once.");
    void this.answer(m.id, m.call, m.args);
  }

  /** Start counting again with each new second. */
  private tick() {
    const now = Math.floor(performance.now() / 1000);
    if (now !== this.second) [this.second, this.messages, this.volume, this.calls, this.printed] = [now, 0, 0, 0, 0];
  }

  private async answer(id: number, name: string, args: unknown[]) {
    let reply: object;
    // Decided as the question comes in. While a later one waits for its turn below, the
    // first could be answered, and then the later one would be shown as well.
    const asks = QUESTIONS.includes(name);
    const refused = asks && this.asking;
    if (asks) this.asking = true;
    try {
      // Calls that come too fast wait, so that Dewim's own work gets its turn.
      this.tick();
      if (++this.calls > MAX_CALLS) await new Promise((done) => setTimeout(done, 1000));
      const found = methods.get(name);
      if (!found) throw new Error(`There is no dewim.${label(name, "The name", 60)}.`);
      const [needs, run] = found;
      if (needs && !this.info.permissions.includes(needs)) throw new Error(`This needs the permission "${needs}" in plugin.json.`);
      if (!this.live) return;
      if (asks) this.limit("ask", 10, 30_000);
      if (refused) throw new Error("The plugin is asking something already.");
      reply = { answer: id, value: (await run(this, ...args.slice(0, 5))) ?? null };
    } catch (err) {
      reply = { answer: id, error: err instanceof Error ? err.message : String(err) };
    }
    if (asks && !refused) this.asking = false;
    this.underWay--;
    this.send(reply);
  }

  /** Throws when something happens more than `most` times in `span` milliseconds. */
  limit(what: string, most: number, span: number) {
    const now = performance.now();
    const times = (this.limits.get(what) ?? []).filter((t) => now - t < span);
    if (times.length >= most) throw new Error("The plugin does this too often.");
    this.limits.set(what, [...times, now]);
  }

  /** Run one of the plugin's functions. Without a limit it may take as long as it answers pings. */
  ask(run: string, args: unknown[], ms = 0): Promise<unknown> {
    return new Promise((done, failed) => {
      if (!this.live) return failed(new Error(`${this.info.name} isn't running.`));
      const id = ++this.next;
      this.waiting.set(id, { done, failed });
      this.send({ run, id, args });
      if (ms) setTimeout(() => this.waiting.delete(id) && failed(new Error("It took too long.")), ms);
    });
  }

  emit(event: string, data: unknown) {
    if (this.events.has(event)) this.send({ event, data });
  }

  /** What a press in its panel runs. */
  press = (run: string, values: Record<string, string | boolean>) => {
    this.ask(run, [values]).catch((err) => this.live && this.report(err));
  };

  report(err: Error) {
    app.toast(`${this.info.name}: ${err.message}`, "error");
  }

  print(level: Line["level"], given: string) {
    // The worker's script starts with Dewim's own lines.
    const shown = label(given, "The text", 4000).replace(/blob:[^\s)]+?:(\d+):(\d+)/g, (_, line, col) => `${this.info.main}:${Math.max(0, line - this.before)}:${col}`);
    this.log.push({ level, text: shown, time: new Date() });
    if (this.log.length > MAX_LOG) this.log.shift();
    if (level === "error") this.errors++;
    changed();
  }

  /** Its commands carry its id and its name, so they can't take the place of others or pass for them. */
  commandId(id: string) {
    return `plugin:${this.info.id}:${id}`;
  }
  addCommand(id: string, title: string, keys: string) {
    const full = this.commandId(id);
    const problem = register(this.info, id, title, keys);
    this.commands.add(full);
    if (problem) this.print("warn", problem);
  }

  /** Something in Monaco that goes when the plugin stops. */
  keep(thing: monaco.IDisposable) {
    this.things.push(thing);
  }

  private fail(why: string) {
    if (!this.live) return;
    this.print("error", why);
    this.stop();
    this.error = why;
    failed.set(this.info.id, this);
    changed();
    failure(this);
  }

  /** Take back everything it added. */
  stop() {
    if (!this.live) return;
    this.live = false;
    clearInterval(this.beat);
    this.worker?.terminate();
    if (this.worker) this.worker.onmessage = this.worker.onerror = this.worker.onmessageerror = null;
    URL.revokeObjectURL(this.url);
    if (running.get(this.info.id) === this) running.delete(this.info.id);
    for (const { failed } of this.waiting.values()) failed(new Error(`${this.info.name} was stopped.`));
    this.waiting.clear();
    this.commands.forEach(app.removeCommand);
    this.status?.remove();
    if (this.panel) app.setPreview("", null);
    for (const thing of this.things) thing.dispose();
    for (const [model, marks] of this.marks) if (!model.isDisposed()) model.deltaDecorations(marks, []);
    for (const model of this.models) if (!model.isDisposed()) M.editor.setModelMarkers(model, this.owner, []);
    if (this.programs) void backend(this, "stop").catch(() => {});
    changed();
  }
}

// ---------- Commands ----------

/** Add a plugin's command. Returns what is wrong with its shortcut, if anything. */
function register(info: Info, id: string, title: string, keys: string): string {
  const full = `plugin:${info.id}:${id}`;
  const own = getSetting<Record<string, unknown>>("keys", {})[full];
  let problem = "";
  if (typeof own === "string") keys = own; // the user's choice
  else if (keys) {
    keys = normal(keys);
    // Monaco has none like this, so no plugin can take copy, paste or undo.
    const taken = app.commands().find((c) => c.id !== full && c.keys && normal(c.keys) === keys);
    if (!/^Ctrl\+Alt\+[A-Z\d]$/.test(keys)) problem = `The shortcut of "${title}" has to be Ctrl+Alt and a letter or digit.`;
    else if (taken) problem = `${keys} already belongs to "${taken.title}", so "${title}" has no shortcut.`;
    if (problem) keys = "";
  }
  app.addCommand({ id: full, title: `${info.name}: ${title}`, keys: keys || undefined, run: () => runCommand(info, id) });
  return problem;
}

async function runCommand(info: Info, id: string) {
  const p = running.get(info.id) ?? (await start(info.id));
  if (!p) return;
  await p.ask(`command:${id}`, []).catch((err) => p.live && p.report(err));
}

// ---------- Turning on, starting and stopping ----------

/** The plugins that are on, running or not. */
const enabled = new Map<string, { info: Info; warnings: string[] }>();
/** Those that stopped by themselves, for their error and their log. */
export const failed = new Map<string, Plugin>();
export const enabledInfos = () => [...enabled.values()].map((e) => e.info);

/** Put an allowed plugin's commands into the palette, and start it if it asks for that. */
export async function enable(info: Info) {
  disable(info.id);
  const warnings = info.commands.map((c) => register(info, c.id, c.title, c.keys)).filter(Boolean);
  enabled.set(info.id, { info, warnings });
  changed();
  if (info.start) await start(info.id);
}

export function disable(id: string) {
  starting.delete(id);
  running.get(id)?.stop();
  failed.delete(id);
  enabled.get(id)?.info.commands.forEach((c) => app.removeCommand(`plugin:${id}:${c.id}`));
  enabled.delete(id);
  changed();
}

const starting = new Map<string, Promise<Plugin | null>>();

/** Start a plugin that is on, unless it runs. Null when it can't be, which the user is told. */
export function start(id: string): Promise<Plugin | null> {
  const known = starting.get(id);
  if (known) return known;
  let job!: Promise<Plugin | null>;
  job = (async () => {
    const there = running.get(id);
    if (there) return there;
    try {
      const { info, code } = await call<{ info: Info; code: string }>("plugins.start", { id });
      if (starting.get(id) !== job) return null; // turned off in the meantime
      const p = new Plugin(info);
      enabled.get(id)?.warnings.forEach((w) => p.print("warn", w));
      failed.delete(id);
      running.set(id, p);
      try {
        p.begin(code);
      } catch (err) {
        p.stop();
        throw err;
      }
      changed();
      return p;
    } catch (err) {
      app.toast(`${enabled.get(id)?.info.name ?? id} can't start: ${(err as Error).message}`, "error");
      return null;
    }
  })().finally(() => starting.get(id) === job && starting.delete(id));
  starting.set(id, job);
  return job;
}

export async function restart(id: string) {
  running.get(id)?.stop();
  await start(id);
}

/** Says that a plugin failed, with what can be done about it. */
function failure(p: Plugin) {
  const { id, name } = p.info;
  const button = (title: string, run: () => unknown) => h("button", { type: "button", onclick: () => (el.remove(), run()) }, title);
  const el = h("div", { class: "toast error plugin-failure", role: "alert" },
    h("p", {}, `The plugin ${name} was stopped. ${p.error}`),
    h("footer", {}, button("Turn off", () => turnOff(id)), button("Restart", () => restart(id)), button("Close", () => {})));
  document.querySelectorAll(`.plugin-failure[data-plugin="${id}"]`).forEach((old) => old.remove());
  el.dataset.plugin = id;
  document.getElementById("toasts")!.append(el);
}

export async function turnOff(id: string) {
  disable(id);
  await call("plugins.set", { id, on: false }).catch((err) => app.toast((err as Error).message, "error"));
  changed(true);
}

// ---------- Events ----------

/** Run `cb` when nothing new has come for `ms`. */
function settled<T>(ms: number, cb: (value: T) => void) {
  let timer = 0;
  return (value: T) => {
    clearTimeout(timer);
    timer = window.setTimeout(cb, ms, value);
  };
}

export function init(a: App) {
  app = a;
  const emit = (event: string, data: unknown) => running.forEach((p) => p.emit(event, data));
  app.on("open", (path) => emit("open", fileInfo(path)));
  app.on("active", (path) => emit("active", fileInfo(path)));
  app.on("save", (path) => emit("save", fileInfo(path)));
  const typed = settled<string | null>(300, (path) => emit("change", fileInfo(path)));
  app.on("change", (path) => running.size && typed(path));
  app.on("folder", (root) => {
    // What such a plugin is in the middle of belongs to the folder before.
    for (const p of [...running.values()]) {
      if (p.info.permissions.some((x) => x.startsWith("files:") || x === "run")) void restart(p.info.id);
      else p.emit("folder", root.split("/").filter(Boolean).pop() ?? "");
    }
  });
  onSetting((key, value) => {
    for (const p of running.values()) {
      const s = p.info.settings.find((s) => settingKey(p.info.id, s.key) === key);
      if (s) p.emit("setting", { key: s.key, value });
    }
  });
  const moved = settled<void>(150, () => emit("selection", null));
  whenMonaco(() => {
    const watch = (editor: monaco.editor.ICodeEditor) => editor.onDidChangeCursorSelection(() => running.size && moved());
    M.editor.getEditors().forEach(watch);
    M.editor.onDidCreateEditor(watch);
  });
}
