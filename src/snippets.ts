// The user's own snippets, and those of the open project, in VS Code's format.
// The backend finds the files (core/src/snippets.rs); this reads them, offers them
// while typing and adds new ones.

import type * as monaco from "monaco-editor";
import { call } from "./api";
import { askText } from "./dialog";
import { addToJsonc, parseJsonc } from "./jsonc";
import { completesIn } from "./lsp";
import { loadMonaco, M, monacoLoaded, whenMonaco } from "./monaco";
import { pick } from "./palette";
import { basename, pathOf, same } from "./paths";
import type { App } from "./types";
import type { Changes } from "./watch";

export interface SnippetFile {
  path: string;
  name: string;
  text: string | null;
  error: string | null;
  project: boolean;
}
interface Snippet {
  name: string;
  /** What to type for it. It may have none, and is then only in the "Insert snippet…" list. */
  prefixes: string[];
  body: string;
  description: string;
  /** null for all. */
  languages: string[] | null;
  project: boolean;
}

let app: App;
let snippets: Snippet[] = [];
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** VS Code's names for languages that Monaco calls something else. */
const FROM_VSCODE: Record<string, string> = {
  shellscript: "shell", javascriptreact: "javascript", typescriptreact: "typescript", tex: "latex", jsonc: "json",
};
/** The file for a language has VS Code's name, so that both programs understand it. */
const fileFor = (language: string) => `${language === "shell" ? "shellscript" : language}.json`;

// ---------- Reading ----------

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
/** One text, or a list of them. */
const texts = (v: unknown): string[] => (Array.isArray(v) ? v : [v]).filter((t): t is string => typeof t === "string");

/** The snippets in a file by name, as they are written there. Throws with the line of a mistake. */
export function readFile(file: Pick<SnippetFile, "text" | "error">): Map<string, Record<string, unknown>> {
  if (file.text === null) throw new Error(file.error ?? "it can't be read");
  const all = parseJsonc(file.text) ?? {};
  if (!isObject(all)) throw new Error("line 1: this must start with {");
  return new Map(Object.entries(all).filter((e): e is [string, Record<string, unknown>] => isObject(e[1]) && texts(e[1].body).length > 0));
}

function toSnippets(file: SnippetFile): Snippet[] {
  const own = file.name.endsWith(".json") ? [file.name.slice(0, -5)] : null;
  return [...readFile(file)].map(([name, s]) => {
    const scope = own ?? (typeof s.scope === "string" ? s.scope.split(",").map((l) => l.trim()).filter(Boolean) : []);
    return {
      name,
      prefixes: texts(s.prefix).filter(Boolean),
      body: texts(s.body).join("\n"),
      description: texts(s.description).join(" "),
      languages: scope.length ? scope.map((l) => FROM_VSCODE[l] ?? l) : null,
      project: file.project,
    };
  });
}

/** Mistakes the user was told about already, by file. */
let told = new Map<string, string>();
let turn = 0;

async function load() {
  if (!monacoLoaded()) return;
  const mine = ++turn;
  const files = await call<SnippetFile[]>("snippets.list", { root: app.root() });
  if (mine !== turn) return; // another folder, or a later save
  const found: Snippet[] = [];
  const wrong = new Map<string, string>();
  for (const file of files) {
    try {
      found.push(...toSnippets(file));
    } catch (err) {
      const text = `${file.project ? ".vscode/" : ""}${file.name}, ${message(err)}. Its snippets are off until this is fixed.`;
      wrong.set(file.path, text);
      if (told.get(file.path) !== text) app.toast(text, "error");
    }
  }
  told = wrong;
  snippets = found;
}

const loadSoon = () => void load().catch((err) => app.toast(`Couldn't load snippets: ${message(err)}`, "error"));
const isSnippetFile = (path: string) => /\.code-snippets$|\/dewim\/snippets(\/[^/]*\.json)?$|\/\.vscode$/.test(path);

// ---------- Completions ----------

const forLanguage = (language: string) => snippets.filter((s) => !s.languages || s.languages.includes(language));

/** The text of a snippet without its marks, to show what it looks like. */
export function preview(body: string): string {
  let text = body
    .replace(/(?<!\\)\$\{\d+\|((?:[^,|\\]|\\.)*)(?:\\.|[^}\\])*\|\}/g, "$1")
    .replace(/(?<!\\)\$(?:\d+|\{\d+\})/g, "");
  // From the inside out, as one can stand in another.
  for (let old = ""; old !== text; ) text = (old = text).replace(/(?<!\\)\$\{\w+:((?:[^{}\\]|\\.)*)\}/g, "$1");
  return text.replace(/\\([\\$}])/g, "$1");
}

function complete(model: monaco.editor.ITextModel, at: monaco.Position): monaco.languages.CompletionList {
  const before = model.getLineContent(at.lineNumber).slice(0, at.column - 1);
  const word = model.getWordUntilPosition(at);
  const suggestions = forLanguage(model.getLanguageId()).flatMap((s) => s.prefixes.map((prefix): monaco.languages.CompletionItem => {
    // A prefix can have signs that are no part of a word, such as "#inc": replace what is typed of it.
    let typed = Math.min(prefix.length, before.length);
    while (typed && before.slice(-typed).toLowerCase() !== prefix.slice(0, typed).toLowerCase()) typed--;
    const inWord = /\w/.test(prefix[0]) && /\w/.test(before[before.length - typed - 1] ?? " ");
    const start = typed && !inWord ? at.column - typed : word.startColumn;
    return {
      label: { label: prefix, description: s.name },
      kind: M.languages.CompletionItemKind.Snippet,
      detail: `${s.description || s.name} (${s.project ? "project" : "your"} snippet)`,
      documentation: { value: fence(preview(s.body)) },
      filterText: prefix,
      insertText: s.body,
      insertTextRules: M.languages.CompletionItemInsertTextRule.InsertAsSnippet,
      range: new M.Range(at.lineNumber, start, at.lineNumber, at.column),
    };
  }));
  return { suggestions };
}

const fence = (text: string) => {
  const sign = "`".repeat(Math.max(3, ...[...text.matchAll(/`+/g)].map((m) => m[0].length + 1)));
  return `${sign}\n${text}\n${sign}`;
};

/** Languages whose completions come with Monaco. */
const BUILT_IN = new Set(["typescript", "javascript", "json", "css", "scss", "less", "html", "handlebars", "razor"]);

/**
 * Monaco asks the providers for a language by its name first, and those for every
 * language ("*"), such as its own list of words in the text, only if those have nothing.
 * So snippets go with whichever will be shown, and don't take the other one's place.
 */
function register() {
  const withOthers = (model: monaco.editor.ITextModel, at: monaco.Position) =>
    completesIn(model) || BUILT_IN.has(model.getLanguageId())
    || (model.getLanguageId() === "latex" && /\\[A-Za-z]*$/.test(model.getLineContent(at.lineNumber).slice(0, at.column - 1)));
  M.languages.registerCompletionItemProvider(M.languages.getLanguages().map((l) => l.id), {
    provideCompletionItems: (model, at) => (withOthers(model, at) ? complete(model, at) : { suggestions: [] }),
  });
  M.languages.registerCompletionItemProvider("*", { provideCompletionItems: complete });
}

// ---------- Commands ----------

/** The editor the user is in, which may be a notebook cell. */
function editor(): monaco.editor.ICodeEditor | undefined {
  if (!monacoLoaded()) return undefined;
  const all = M.editor.getEditors();
  return all.find((e) => e.hasTextFocus()) ?? all.find((e) => {
    const uri = e.getModel()?.uri;
    return !!uri && same(pathOf(uri), app.activePath());
  });
}

const languageTitle = (id: string) => M.languages.getLanguages().find((l) => l.id === id)?.aliases?.[0] ?? id;

const example = (what: string, scope: string) => `{
	// ${what}. Each one has a name, and is offered when you type its prefix.
	// Tab goes to $1, then $2 and at last $0. \${1:text} has text to type over, and
	// \${1|one,two|} a choice. $TM_FILENAME, $CLIPBOARD, $CURRENT_YEAR and others fill in themselves.
	//
	// "Note to self": {${scope}
	// 	"prefix": "todo",
	// 	"body": ["TODO $CURRENT_YEAR-$CURRENT_MONTH-$CURRENT_DATE: \${1:what}", "$0"],
	// 	"description": "Something to do later"
	// }
}
`;

const createFor = (language: string) =>
  call<string>("snippets.create", { name: fileFor(language), text: example(`Your snippets for ${languageTitle(language)}`, "") });

async function edit() {
  const language = editor()?.getModel()?.getLanguageId();
  if (language) return app.openFile(await createFor(language));
  // No file is open that would say which.
  await loadMonaco();
  const open = (id: string) => createFor(id).then((path) => app.openFile(path)).catch((err) => app.toast(message(err), "error"));
  const ids = [...new Set<string>(M.languages.getLanguages().map((l) => l.id))];
  pick("Snippets for which language?", "No languages",
    ids.map((id) => ({ label: languageTitle(id), run: () => open(id) })).sort((a, b) => a.label.localeCompare(b.label)));
}

async function editProject() {
  const root = app.root();
  if (!root) return app.toast("Open a folder first.");
  const text = example("Snippets for everyone who works on this project", '\n\t// \t"scope": "python,markdown",');
  await app.openFile(await call<string>("snippets.create", { root, name: "project.code-snippets", text }));
  window.dispatchEvent(new Event("files-changed")); // the file list shows it
}

function insert() {
  const target = editor();
  const model = target?.getModel();
  if (!target || !model) return app.toast("Open a text file first. In Neovim, use its own snippets.");
  const list = forLanguage(model.getLanguageId());
  pick("Insert snippet", 'No snippets for this language yet. Make one with "Save selection as snippet…".', list.map((s) => ({
    label: s.name, hint: s.prefixes.join(", "), run: () => put(target, s.body),
  })));
}

async function put(target: monaco.editor.ICodeEditor, body: string) {
  const clipboardText = /CLIPBOARD/.test(body) ? await navigator.clipboard.readText().catch(() => "") : undefined;
  target.focus();
  // The part of Monaco that also inserts a chosen completion; it isn't in its types.
  const controller = target.getContribution("snippetController2") as unknown as { insert(body: string, options: object): void } | null;
  controller?.insert(body, { clipboardText });
}

/** The selected lines as they go in a file: signs escaped, and moved to the left. */
export function toBody(text: string, tabSize: number): string | string[] {
  const lines = text.replace(/([\\$}])/g, "\\$1").split(/\r\n|\r|\n/).map((l) => l.replace(/^[ \t]+/, (s) => {
    const width = [...s].reduce((n, c) => (c === "\t" ? n + tabSize - (n % tabSize) : n + 1), 0);
    return "\t".repeat(Math.floor(width / tabSize)) + " ".repeat(width % tabSize); // Monaco turns tabs into what the file uses
  }));
  // The selection often starts behind the first line's indent.
  const indents = lines.slice(/^\s/.test(lines[0]) ? 0 : 1).filter((l) => l.trim()).map((l) => /^\t*/.exec(l)![0].length);
  const less = indents.length ? Math.min(...indents) : 0;
  const out = lines.map((l) => (l.startsWith("\t".repeat(less)) ? l.slice(less) : l));
  while (out.length > 1 && !out[out.length - 1].trim()) out.pop();
  return out.length === 1 ? out[0] : out;
}

async function saveSelection() {
  const target = editor();
  const model = target?.getModel();
  const selection = target?.getSelection();
  const text = model && selection ? model.getValueInRange(selection) : "";
  if (!model || !text.trim()) return app.toast("Select the text for the snippet first.");
  const language = model.getLanguageId();
  const { tabSize } = model.getOptions();
  const name = await askText(`Name of the new ${languageTitle(language)} snippet:`, "", "Next");
  if (!name) return;
  const prefix = await askText("Type this to insert it:", name.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-|-$/g, ""), "Save");
  if (!prefix) return;
  const path = await createFor(language);
  const old = await call<string>("files.read", { path });
  const open = M.editor.getModel(M.Uri.file(path));
  if (open && open.getValue() !== old) throw new Error(`Save ${basename(path)} first: it has changes that aren't saved.`);
  let next: string;
  try {
    if (readFile({ text: old, error: null }).has(name)) throw new Error(`there is already a snippet called "${name}"`);
    next = addToJsonc(old, [`${JSON.stringify(name)}: ${JSON.stringify({ prefix, body: toBody(text, tabSize) }, null, "\t")}`]);
  } catch (err) {
    throw new Error(`Couldn't add the snippet to ${basename(path)}, ${message(err)}.`);
  }
  await call("files.write", { path, text: next });
  window.dispatchEvent(new Event("files-changed")); // loads it, also in an open tab
  app.toast(`Saved. Type ${prefix} to insert it.`);
}

export function init(a: App): void {
  app = a;
  whenMonaco(() => {
    // So that these files get colours and brackets.
    M.languages.register({ id: "json", extensions: [".code-snippets"] });
    register();
    loadSoon();
  });
  app.on("folder", loadSoon);
  app.on("save", (path) => path && isSnippetFile(path) && loadSoon());
  // Also when another program writes them.
  window.addEventListener("files-changed", (e) => {
    const { detail } = e as CustomEvent<Changes | null>;
    if (!detail || detail.all || detail.paths.some(isSnippetFile)) loadSoon();
  });

  app.addCommand({ id: "snippets.edit", title: "Edit snippets for this language", run: edit });
  app.addCommand({ id: "snippets.edit_project", title: "Edit snippets for this project", run: editProject });
  app.addCommand({ id: "snippets.insert", title: "Insert snippet…", run: insert });
  app.addCommand({ id: "snippets.save_selection", title: "Save selection as snippet…", run: saveSelection });
}
