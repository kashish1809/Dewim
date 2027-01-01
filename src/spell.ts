// Spell checking. The dictionaries are in the backend (core/src/spell.rs), prose.ts
// finds the words. Misspelled words become markers, which Monaco underlines, and
// Monaco's quick fix menu (Ctrl+.) offers what could be meant.

import type * as monaco from "monaco-editor";
import { call } from "./api";
import { M, monacoLoaded, whenMonaco } from "./monaco";
import { CELL } from "./notebook";
import { scannerFor, wordsIn, type Word } from "./prose";
import { inside, pathOf } from "./paths";
import { getDictionary, getSetting, onSetting, setSetting, type Dictionaries } from "./settings";
import type { App } from "./types";
import type { Changes } from "./watch";

type Model = monaco.editor.ITextModel;
interface Line {
  /** What the scanner knew before this line, and after it. */
  before: string;
  after: string;
  /** Its words, and once the dictionary has answered only the wrong ones. */
  words: Word[];
}

const OWNER = "spelling";
const ADD = "dewim.spell.add";
const IGNORE = "dewim.spell.ignore";
/** Wait for a pause in typing. */
const PAUSE = 400;
/** Work this many milliseconds at a time, so that typing goes on in a long file. */
const SLICE = 8;
const MAX_TEXT = 10_000_000;
/** More than this means that the text is in another language. */
const MAX_MARKS = 5000;

let app: App;
/** The dictionary in use, or null when checking is off or there is none. */
let language: string | null = null;
/** The dictionary can't be read, which was said already. */
let broken = false;
/** Whether a word is right, for the dictionary in use. */
let known = new Map<string, boolean>();
const checkers = new Map<Model, Checker>();
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

// ---------- Words ignored in one file ----------

const STORE = "ignoredWords";
const MAX_FILES = 200;

function ignored(): Record<string, string[]> {
  try {
    const all = JSON.parse(localStorage[STORE] ?? "{}");
    return all && typeof all === "object" ? all : {};
  } catch {
    return {};
  }
}

function saveIgnored(all: Record<string, string[]>) {
  try {
    localStorage[STORE] = JSON.stringify(Object.fromEntries(Object.entries(all).slice(-MAX_FILES)));
  } catch (err) {
    app.toast(`Couldn't remember the ignored word: ${message(err)}`, "error");
  }
}

// ---------- Checking ----------

const plain = (word: string) => word.normalize("NFC");
const isWrong = (w: Word) => known.get(plain(w.text)) === false && !(w.whole && known.get(plain(w.whole)));

class Checker {
  /** One for each line of the text; null when it has to be read again. */
  private lines: (Line | null)[] = [];
  /** Lines whose words the dictionary hasn't seen yet. */
  private fresh: Line[] = [];
  private timer: number | undefined;
  private listener: monaco.IDisposable;

  constructor(private model: Model, private how: NonNullable<ReturnType<typeof scannerFor>>) {
    this.listener = model.onDidChangeContent((e) => {
      if (e.isFlush) return this.again(PAUSE);
      // The ranges are those before the change, so go from the end.
      for (const { range, text } of [...e.changes].sort((a, b) => b.rangeOffset - a.rangeOffset)) {
        const added: null[] = Array(text.split(/\r\n|\r|\n/).length).fill(null);
        this.lines = this.lines.slice(0, range.startLineNumber - 1).concat(added, this.lines.slice(range.endLineNumber));
      }
      this.later(PAUSE);
    });
    this.again();
  }

  /** Read everything again. The underlines stay until the answer is there. */
  again(ms = 0) {
    this.lines = Array(this.model.getLineCount()).fill(null);
    this.fresh = [];
    this.later(ms);
  }

  private later(ms: number, from = 0) {
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => this.read(from), ms);
  }

  dispose() {
    clearTimeout(this.timer);
    this.listener.dispose();
    if (!this.model.isDisposed()) M.editor.setModelMarkers(this.model, OWNER, []);
  }

  /** Read the lines that changed, and those after them whose meaning changed with it. */
  private read(from: number) {
    const { lines, model, how } = this;
    const until = performance.now() + SLICE;
    for (let i = from; i < lines.length; i++) {
      const before = i ? lines[i - 1]!.after : how.start;
      if (lines[i]?.before === before) continue;
      if (performance.now() > until) return this.later(0, i);
      const [prose, after] = how.scan(model.getLineContent(i + 1), before);
      const line = { before, after, words: wordsIn(prose) };
      lines[i] = line;
      if (line.words.length) this.fresh.push(line);
    }
    this.timer = undefined;
    void this.check();
  }

  private async check() {
    const asked = known;
    const fresh = this.fresh;
    this.fresh = [];
    const unknown = new Set<string>();
    for (const line of fresh) {
      for (const w of line.words) for (const word of [w.text, w.whole]) if (word && !asked.has(plain(word))) unknown.add(plain(word));
    }
    if (unknown.size) {
      try {
        const words = [...unknown];
        const wrong = new Set(await call<string[]>("spell.check", { language, words }));
        // The answer is about the words, so it stays true even if the text has changed.
        for (const word of words) asked.set(word, !wrong.has(word));
      } catch (err) {
        if (asked === known) stop(message(err));
        return;
      }
    }
    if (asked !== known) return; // the dictionary changed meanwhile, so all is read again
    for (const line of fresh) line.words = line.words.filter(isWrong);
    // If the text changed meanwhile, this runs again soon.
    if (this.timer === undefined && checkers.get(this.model) === this) this.mark();
  }

  mark() {
    const skip = new Set(ignored()[pathOf(this.model.uri)]);
    const marks: monaco.editor.IMarkerData[] = [];
    this.lines.forEach((line, i) => {
      for (const w of line?.words ?? []) {
        if (marks.length >= MAX_MARKS || !isWrong(w) || skip.has(w.text)) continue;
        marks.push({
          severity: M.MarkerSeverity.Info, source: "Spelling", message: `"${w.text}" isn't in the dictionary.`,
          startLineNumber: i + 1, endLineNumber: i + 1, startColumn: w.start + 1, endColumn: w.end + 1,
        });
      }
    });
    M.editor.setModelMarkers(this.model, OWNER, marks);
  }

  /** The misspelled word at a place, also right after typing. */
  at(range: monaco.IRange): Word | undefined {
    const i = range.startLineNumber - 1;
    if (range.endLineNumber !== i + 1) return undefined;
    const words = this.lines[i]?.words
      ?? wordsIn(this.how.scan(this.model.getLineContent(i + 1), this.lines[i - 1]?.after ?? this.how.start)[0]);
    const word = words.find((w) => w.start < range.endColumn && w.end + 1 >= range.startColumn && isWrong(w));
    return word && !ignored()[pathOf(this.model.uri)]?.includes(word.text) ? word : undefined;
  }
}

function watch(model: Model) {
  checkers.get(model)?.dispose();
  checkers.delete(model);
  if (!language || !["file", CELL].includes(model.uri.scheme) || model.getValueLength() > MAX_TEXT) return;
  const how = scannerFor(model.getLanguageId(), model.uri.path, getSetting("spellComments", false));
  if (how) checkers.set(model, new Checker(model, how));
}

function stop(why: string) {
  language = null;
  broken = true;
  M.editor.getModels().forEach(watch);
  app.toast(why, "error");
}

let turn = 0;

/** Start, stop or start again, after a setting or the user's dictionary changed. */
async function restart() {
  if (!monacoLoaded()) return;
  const mine = ++turn;
  let next: string | null = null;
  if (getSetting("spellCheck", true)) {
    try {
      const { installed, preferred } = await call<{ installed: string[]; preferred: string | null }>("spell.languages");
      const chosen = getSetting("spellLanguage", "");
      next = installed.includes(chosen) ? chosen : preferred;
    } catch (err) {
      app.toast(message(err), "error");
    }
    if (mine !== turn) return; // the setting changed again
  }
  language = next;
  broken = false;
  known = new Map();
  M.editor.getModels().forEach(watch);
}

/** The user's dictionary changed. */
function checkAgain() {
  known = new Map();
  for (const c of checkers.values()) c.again();
}
const isOwnWords = (path: string) => path.endsWith("/dewim/dictionary.txt");

// ---------- Quick fixes ----------

async function fixes(model: Model, range: monaco.Range, context: monaco.languages.CodeActionContext, token: monaco.CancellationToken) {
  const none = { actions: [], dispose() {} };
  const word = context.only && !"quickfix".startsWith(context.only) ? undefined : checkers.get(model)?.at(range);
  if (!word) return none;
  const versionId = model.getVersionId();
  const line = range.startLineNumber;
  const place = new M.Range(line, word.start + 1, line, word.end + 1);
  const found = await call<string[]>("spell.suggest", { language, word: plain(word.text) }).catch(() => []);
  if (token.isCancellationRequested) return none;
  const diagnostics = M.editor.getModelMarkers({ owner: OWNER, resource: model.uri }).filter((m) => m.startLineNumber === line && m.startColumn === place.startColumn);
  const action = (title: string, more: Partial<monaco.languages.CodeAction>) => ({ title, kind: "quickfix", diagnostics, ...more });
  // "Dewim's" adds "Dewim".
  const base = word.text.replace(/['’]s$/, "");
  return {
    actions: [
      ...found.map((text) => action(text, { edit: { edits: [{ resource: model.uri, versionId, textEdit: { range: place, text } }] } })),
      action(`Add "${base}" to your dictionary`, { command: { id: ADD, title: "Add", arguments: [base] } }),
      action(`Ignore "${word.text}" in this file`, { command: { id: IGNORE, title: "Ignore", arguments: [word.text, pathOf(model.uri)] } }),
    ],
    dispose() {},
  };
}

export function init(a: App): void {
  app = a;
  whenMonaco(() => {
    M.editor.onDidCreateModel(watch);
    M.editor.onDidChangeModelLanguage((e) => watch(e.model));
    M.editor.onWillDisposeModel((model) => {
      checkers.get(model)?.dispose();
      checkers.delete(model);
    });
    M.languages.registerCodeActionProvider("*", { provideCodeActions: fixes }, { providedCodeActionKinds: ["quickfix"] });
    M.editor.registerCommand(ADD, async (_accessor, word: string) => {
      try {
        await call("spell.add", { word });
        checkAgain();
      } catch (err) {
        app.toast(message(err), "error");
      }
    });
    M.editor.registerCommand(IGNORE, (_accessor, word: string, path: string) => {
      const { [path]: words = [], ...others } = ignored();
      saveIgnored({ ...others, [path]: [...words.filter((w) => w !== word), word] }); // the newest file last
      for (const c of checkers.values()) c.mark();
    });
    M.editor.addEditorAction({
      id: "dewim.quick_fix",
      label: "Quick fix…",
      contextMenuGroupId: "1_modification",
      contextMenuOrder: 0,
      precondition: "!editorReadonly",
      run: (editor) => editor.trigger("menu", "editor.action.quickFix", null),
    });
    void restart();
  });
  onSetting((key) => {
    if (["spellCheck", "spellLanguage", "spellComments"].includes(key)) void restart();
  });
  // A dictionary may have been installed meanwhile.
  const look = () => {
    if (!language && !broken && getSetting("spellCheck", true)) void restart();
  };
  window.addEventListener("focus", look);
  app.on("open", look);
  app.on("save", (path) => path && isOwnWords(path) && checkAgain());
  window.addEventListener("files-changed", (e) => {
    if ((e as CustomEvent<Changes | null>).detail?.paths.some(isOwnWords)) checkAgain(); // saved by another program, or Neovim
  });
  window.addEventListener("file-moved", (e) => {
    const [from, to] = (e as CustomEvent<[string, string | null]>).detail;
    const all = ignored();
    const moved = Object.entries(all).filter(([path]) => inside(from, path));
    if (!moved.length || !to) return;
    for (const [path, words] of moved) {
      delete all[path];
      all[to + path.slice(from.length)] = words;
    }
    saveIgnored(all);
  });

  app.addCommand({
    id: "spell.toggle",
    title: "Turn spell check on or off",
    async run() {
      const on = !getSetting("spellCheck", true);
      await setSetting("spellCheck", on);
      if (on) {
        const found = await call<Dictionaries>("spell.languages");
        if (!found.preferred) return app.toast(`No spelling dictionary is installed. ${getDictionary(found).join("")}`, "error");
      }
      app.toast(`Spell check is ${on ? "on" : "off"}.`);
    },
  });
  app.addCommand({ id: "spell.words", title: "Edit your spelling dictionary", run: async () => app.openFile(await call<string>("spell.own_path")) });
}
