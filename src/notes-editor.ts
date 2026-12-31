// Links between notes in the Markdown editor: completion after [[, going to a
// link with Ctrl+click or F12, a look at the linked note on hover, marking links
// to notes that don't exist, renaming a note together with the links to it, and
// pasting images as attachments.

import "./notes-editor.css";
import type * as monaco from "monaco-editor";
import { call } from "./api";
import { ask, askText } from "./dialog";
import { basename, dirname } from "./files";
import { M, whenMonaco } from "./monaco";
import type { App } from "./types";
import type { Changes } from "./watch";

interface NoteInfo {
  path: string;
  title: string;
  aliases: string[];
  tags: string[];
  mtime: number;
}

interface Note {
  path: string;
  title: string;
  headings: { level: number; text: string; line: number }[];
  blocks: { id: string; line: number }[];
}

interface Resolved {
  path: string | null;
  line: number | null;
}

/** A link in the text: `link` is what goes to notes.resolve, `create` where a missing note would go. */
interface Found {
  link: string;
  name: string;
  create: string;
  /** Written as [text](file.md), which names that one file. */
  markdown: boolean;
  range: monaco.IRange;
}

/** Monaco hands Locations with this scheme to the opener below, which offers to create the note. */
const MISSING = "dewim-new-note";

let app: App;
let notes: Promise<NoteInfo[]> | null = null;
/** What links may call the notes: titles and aliases, in lower case. */
let names: Promise<Set<string>> | null = null;
/** Whether the note of a link exists, by the folder it is linked from and its target. */
let known = new Map<string, Promise<boolean>>();
/** Each editor's way to mark its links again. */
const markers = new Set<() => void>();

const isNote = (path: string) => /\.md$/i.test(path);
const withMd = (name: string) => (isNote(name) ? name : `${name}.md`);
const stem = (path: string) => basename(path).replace(/\.md$/i, "");
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

function list(root: string): Promise<NoteInfo[]> {
  return (notes ??= call<NoteInfo[]>("notes.list", { root }).catch(() => {
    notes = null;
    return [];
  }));
}

const forget = () => {
  notes = names = null;
  known = new Map();
  markers.forEach((again) => again());
};

/** The file a model is, or else the active one (a notebook cell has no file of its own). */
function fileOf(model: monaco.editor.ITextModel): string | null {
  return model.uri.scheme === "file" ? model.uri.fsPath : app.activePath();
}

function noteModel(model: monaco.editor.ITextModel): { root: string; from: string } | null {
  const root = app.root();
  const from = fileOf(model);
  return root && from && model.getLanguageId() === "markdown" ? { root, from } : null;
}

/** Joins and tidies a path, resolving "." and "..". */
function normalize(path: string): string {
  const out: string[] = [];
  for (const part of path.split("/")) {
    if (part === "..") out.pop();
    else if (part && part !== ".") out.push(part);
  }
  return `/${out.join("/")}`;
}

const inside = (root: string, path: string) => path === root || path.startsWith(`${root.replace(/\/$/, "")}/`);
const relative = (root: string, path: string) => path.slice(root.replace(/\/$/, "").length + 1);

// ---------- Finding links ----------

/** Where a new note for a [[target]] goes: a path is from the folder, a name goes next to the note. */
export function createPath(root: string, from: string, target: string): string {
  return normalize(target.includes("/") ? `${root}/${withMd(target)}` : `${dirname(from)}/${withMd(target)}`);
}

/** How many lines the frontmatter takes. */
const frontmatter = (lines: string[]) =>
  lines[0]?.trimEnd() === "---" ? lines.findIndex((l, i) => i > 0 && /^(---|\.\.\.)\s*$/.test(l)) + 1 : 0;

/** For each line whether it is in a code fence, or starts or ends one. The core counts them the same way. */
function fenced(lines: string[]): boolean[] {
  const start = frontmatter(lines);
  let fence = "";
  return lines.map((line, i) => {
    const m = i < start ? null : /^\s*(`{3,}|~{3,})(.*)$/.exec(line);
    if (!fence) return !!(fence = m?.[1] ?? "");
    if (m && m[1].startsWith(fence) && !m[2].trim()) fence = "";
    return true;
  });
}

/** A line with spaces in place of its inline code. */
function withoutCode(line: string): string {
  const ticks = [...line.matchAll(/`+/g)];
  let out = line;
  for (let i = 0; i < ticks.length; i++) {
    const end = ticks.findIndex((t, j) => j > i && t[0].length === ticks[i][0].length);
    if (end < 0) continue;
    const [from, to] = [ticks[i].index!, ticks[end].index! + ticks[end][0].length];
    out = out.slice(0, from) + " ".repeat(to - from) + out.slice(to);
    i = end;
  }
  return out;
}

/** The links in the lines that `wanted` picks, except in code. */
function linksIn(model: monaco.editor.ITextModel, root: string, from: string, wanted: (line: number) => boolean): Found[] {
  const lines = model.getLinesContent();
  const code = fenced(lines);
  const out: Found[] = [];
  lines.forEach((text, i) => {
    if (code[i] || !wanted(i + 1) || !text.includes("[")) return;
    const line = withoutCode(text);
    const range = (m: RegExpMatchArray): monaco.IRange => ({
      startLineNumber: i + 1,
      startColumn: m.index! + 1,
      endLineNumber: i + 1,
      endColumn: m.index! + 1 + m[0].length,
    });
    for (const m of line.matchAll(/!?\[\[([^[\]\n]+?)\]\]/g)) {
      // In a table the bar before the alias is written as \|.
      const link = m[1].replaceAll("\\|", "|").trim();
      const name = link.split("|")[0].split("#")[0].trim();
      out.push({ link, name: name || stem(from), create: name ? createPath(root, from, name) : from, markdown: false, range: range(m) });
    }
    for (const m of line.matchAll(/\[[^\]\n]*\]\(([^)\s]+)\)/g)) {
      let target = m[1].split("#")[0];
      if (!isNote(target) || /^[a-z][a-z0-9+.-]*:/i.test(target)) continue;
      try {
        target = decodeURIComponent(target);
      } catch {
        // Keep it as it is written.
      }
      const path = normalize(target.startsWith("/") ? `${root}/${target}` : `${dirname(from)}/${target}`);
      if (inside(root, path)) out.push({ link: relative(root, path), name: stem(path), create: path, markdown: true, range: range(m) });
    }
  });
  return out;
}

const linkAt = (model: monaco.editor.ITextModel, at: monaco.Position, root: string, from: string) =>
  linksIn(model, root, from, (line) => line === at.lineNumber)
    .find(({ range }) => at.column >= range.startColumn && at.column <= range.endColumn);

const resolve = (root: string, from: string, link: string) => call<Resolved>("notes.resolve", { root, link, from });

const NOWHERE: Resolved = { path: null, line: null };

/** Where a link leads. */
async function locate(root: string, from: string, found: Found): Promise<Resolved> {
  if (!found.markdown) return resolve(root, from, found.link);
  // Not notes.resolve: that would take a note of the same name in another folder.
  const mtime = await call<number | null>("files.mtime", { path: found.create });
  return mtime === null ? NOWHERE : { path: found.create, line: null };
}

// ---------- Completion ----------

/** Headings of a text, outside code fences. */
function headingsOf(lines: string[]): string[] {
  const code = fenced(lines);
  return lines.flatMap((line, i) => {
    const m = code[i] ? null : /^#{1,6}\s+(.*?)\s*#*\s*$/.exec(line);
    return m?.[1] ? [m[1]] : [];
  });
}

async function complete(model: monaco.editor.ITextModel, at: monaco.Position): Promise<monaco.languages.CompletionList> {
  const none = { suggestions: [] };
  const where = noteModel(model);
  if (!where) return none;
  const text = model.getLineContent(at.lineNumber);
  const before = text.slice(0, at.column - 1);
  const m = /!?\[\[([^[\]|\n]*)$/.exec(before);
  if (!m) return none;
  // A backtick without its other one is inline code that is still being written.
  if (withoutCode(before).includes("`") || fenced(model.getLinesContent().slice(0, at.lineNumber)).at(-1)) return none;
  const close = text.slice(at.column - 1).startsWith("]]") ? "" : "]]";
  const inner = m[1];
  const hash = inner.indexOf("#");
  const typed = hash < 0 ? inner : inner.slice(hash + 1);
  const range = {
    startLineNumber: at.lineNumber,
    startColumn: at.column - typed.length,
    endLineNumber: at.lineNumber,
    endColumn: at.column,
  };
  const Kind = M.languages.CompletionItemKind;

  if (hash >= 0) {
    const target = inner.slice(0, hash).trim();
    let headings: string[];
    let blocks: string[] = [];
    if (!target) headings = headingsOf(model.getLinesContent());
    else {
      const found = await resolve(where.root, where.from, target).catch(() => NOWHERE);
      if (!found.path) return none;
      const note = await call<Note>("notes.note", { root: where.root, path: found.path }).catch(() => null);
      if (!note) return none;
      headings = note.headings.map((h) => h.text);
      blocks = note.blocks.map((b) => b.id);
    }
    if (typed.startsWith("^")) {
      return {
        suggestions: blocks.map((id, i) => ({
          label: `^${id}`,
          kind: Kind.Reference,
          insertText: `^${id}${close}`,
          sortText: String(i).padStart(5, "0"),
          range,
        })),
      };
    }
    return {
      suggestions: headings.map((heading, i) => ({
        label: heading,
        kind: Kind.Reference,
        insertText: `${heading}${close}`,
        sortText: String(i).padStart(5, "0"),
        range,
      })),
    };
  }

  const all = await list(where.root);
  // A name that two notes share is written as the note's path, so it stays clear which one.
  const count = new Map<string, number>();
  for (const n of all) count.set(n.title.toLowerCase(), (count.get(n.title.toLowerCase()) ?? 0) + 1);
  const suggestions: monaco.languages.CompletionItem[] = [];
  for (const n of all) {
    if (n.path === where.from) continue;
    const rel = relative(where.root, n.path);
    const target = (count.get(n.title.toLowerCase()) ?? 0) > 1 ? rel.replace(/\.md$/i, "") : n.title;
    suggestions.push({ label: n.title, kind: Kind.File, detail: rel, insertText: `${target}${close}`, range });
    for (const alias of n.aliases) {
      suggestions.push({
        label: alias,
        kind: Kind.Reference,
        detail: `${n.title}, ${rel}`,
        insertText: `${target}|${alias}${close}`,
        range,
      });
    }
  }
  return { suggestions };
}

// ---------- Going to a link ----------

async function definition(model: monaco.editor.ITextModel, at: monaco.Position): Promise<monaco.languages.Definition | null> {
  const where = noteModel(model);
  if (!where) return null;
  const found = linkAt(model, at, where.root, where.from);
  if (!found) return null;
  const target = await locate(where.root, where.from, found).catch(() => NOWHERE);
  const line = target.line ?? 1;
  const range = { startLineNumber: line, startColumn: 1, endLineNumber: line, endColumn: 1 };
  if (target.path) {
    const uri = target.path === where.from ? model.uri : M.Uri.file(target.path);
    return { uri, range };
  }
  return { uri: M.Uri.file(found.create).with({ scheme: MISSING }), range };
}

export async function createNote(path: string): Promise<void> {
  const root = app.root();
  if (!root) return;
  if (!inside(root, path)) return app.toast(`${basename(path)} would be outside the folder.`, "error");
  if (!(await ask(`No note named ${stem(path)}. Create ${relative(root, path)}?`, "Create"))) return;
  try {
    await call("files.create_file", { path });
  } catch (err) {
    app.toast(`Couldn't create ${basename(path)}, ${message(err)}.`, "error");
    return;
  }
  forget();
  window.dispatchEvent(new CustomEvent<Changes>("files-changed", { detail: { paths: [dirname(path)], git: false, all: false } }));
  await app.openFile(path);
}

// ---------- Hover ----------

/** The text of a note from a line on, without its frontmatter, at most `count` lines. */
function excerpt(text: string, from: number, count: number): string {
  let lines = text.split("\n");
  lines = lines.slice(from > 1 ? from - 1 : frontmatter(lines));
  while (lines.length && !lines[0].trim()) lines.shift();
  const shown = lines.slice(0, count);
  return shown.join("\n") + (lines.length > count ? "\n\n…" : "");
}

async function hover(model: monaco.editor.ITextModel, at: monaco.Position): Promise<monaco.languages.Hover | null> {
  const where = noteModel(model);
  if (!where) return null;
  const found = linkAt(model, at, where.root, where.from);
  if (!found) return null;
  const target = await locate(where.root, where.from, found).catch(() => NOWHERE);
  if (!target.path) return { range: found.range, contents: [{ value: `No note named ${escape(found.name)}` }] };
  const text = target.path === where.from ? model.getValue() : await call<string>("files.read", { path: target.path }).catch(() => "");
  return {
    range: found.range,
    contents: [
      { value: `**${escape(stem(target.path))}**` },
      { value: excerpt(text, target.line ?? 1, 12) || "Empty note" },
    ],
  };
}

const escape = (text: string) => text.replace(/[\\`*_{}[\]()#+\-.!<>|~]/g, "\\$&");

// ---------- Links to missing notes ----------

/** Lines above and below the view that are marked too, so scrolling a little shows nothing changing. */
const MARGIN = 50;
const MAX_LINKS = 500;

/** Whether the note of a link exists. Each target is looked up once until the notes change. */
function exists(root: string, from: string, found: Found): Promise<boolean> {
  if (found.create === from) return Promise.resolve(true);
  const { markdown, name, create } = found;
  const key = markdown ? create : `${dirname(from)}//${name}`;
  let answer = known.get(key);
  if (!answer) {
    const look = async () => {
      if (!markdown) {
        // Most links are plain names of notes, which takes no call for each.
        names ??= list(root).then((all) => new Set(all.flatMap((n) => [n.title, ...n.aliases]).map((n) => n.toLowerCase())));
        if ((await names).has(name.toLowerCase())) return true;
      }
      return (await locate(root, from, { ...found, link: name })).path !== null;
    };
    // Without an answer, a link is not called missing.
    known.set(key, (answer = look().catch(() => true)));
  }
  return answer;
}

function watchLinks(editor: monaco.editor.ICodeEditor): void {
  const marks = editor.createDecorationsCollection();
  let timer = 0;
  let runs = 0;

  const mark = async () => {
    const mine = runs;
    const model = editor.getModel();
    const where = model && noteModel(model);
    if (!where) return marks.clear();
    const view = editor.getVisibleRanges();
    const near = (line: number) => view.some((r) => line >= r.startLineNumber - MARGIN && line <= r.endLineNumber + MARGIN);
    const links = linksIn(model, where.root, where.from, near).slice(0, MAX_LINKS);
    const there = await Promise.all(links.map((l) => exists(where.root, where.from, l)));
    if (mine !== runs) return;
    marks.set(links.filter((_, i) => !there[i]).map(({ range }) => ({
      range,
      options: { inlineClassName: "note-missing", stickiness: M.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges },
    })));
  };
  /** What a run in progress finds is out of date by then, so it changes nothing. */
  const later = (ms: number) => {
    runs++;
    clearTimeout(timer);
    timer = window.setTimeout(mark, ms);
  };
  const again = () => later(300);

  editor.onDidChangeModel(() => later(0));
  editor.onDidChangeModelContent(again);
  editor.onDidLayoutChange(again);
  editor.onDidScrollChange((e) => e.scrollTopChanged && later(100));
  editor.onDidDispose(() => {
    runs++;
    clearTimeout(timer);
    markers.delete(again);
  });
  markers.add(again);
  later(0);
}

// ---------- Renaming ----------

async function rename(): Promise<void> {
  const root = app.root();
  const from = app.activePath();
  if (!root || !from || !isNote(from)) {
    app.toast("Open a note in a folder to rename it.");
    return;
  }
  const name = await askText("New name:", stem(from), "Rename");
  if (!name || name === stem(from)) return;
  const to = normalize(name.includes("/") ? `${root}/${withMd(name)}` : `${dirname(from)}/${withMd(name)}`);
  if (!inside(root, to)) {
    app.toast("The note has to stay in the folder.", "error");
    return;
  }
  try {
    // Links in open notes change on disk, so what they have unsaved goes there first.
    for (const f of app.openFiles()) if (f.dirty && (isNote(f.path) || f.path.endsWith(".canvas"))) await f.autoSave();
    const { changed, skipped } = await call<{ changed: string[]; skipped: { path: string; why: string }[] }>("notes.rename", { root, from, to });
    forget();
    window.dispatchEvent(new CustomEvent("file-moved", { detail: [from, to] }));
    const paths = [...new Set([...changed, dirname(from), dirname(to)])];
    window.dispatchEvent(new CustomEvent<Changes>("files-changed", { detail: { paths, git: false, all: false } }));
    const others = changed.filter((p) => p !== from && p !== to).length;
    const done = others ? `Renamed. Links changed in ${plural(others, "file")}.` : "Renamed.";
    if (!skipped.length) return app.toast(done);
    const more = skipped.length > 1 ? ` and ${plural(skipped.length - 1, "other file")}` : "";
    app.toast(`${done} The old link stays in ${basename(skipped[0].path)}${more}: ${skipped[0].why}.`, "error");
  } catch (err) {
    app.toast(`Couldn't rename ${basename(from)}, ${message(err)}.`, "error");
  }
}

// ---------- Pasting images ----------

const EXTENSIONS: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "image/svg+xml": "svg",
  "image/bmp": "bmp",
  "image/avif": "avif",
};

function base64(file: Blob): Promise<string> {
  return new Promise((done, fail) => {
    const reader = new FileReader();
    reader.onload = () => done(String(reader.result).replace(/^data:[^,]*,/, ""));
    reader.onerror = () => fail(reader.error);
    reader.readAsDataURL(file);
  });
}

function pasteName(file: File): string {
  if (file.name && file.name !== "image.png") return file.name;
  const d = new Date();
  const two = (n: number) => String(n).padStart(2, "0");
  const when = `${d.getFullYear()}${two(d.getMonth() + 1)}${two(d.getDate())}${two(d.getHours())}${two(d.getMinutes())}${two(d.getSeconds())}`;
  return `Pasted image ${when}.${EXTENSIONS[file.type] ?? "png"}`;
}

function watchPaste(editor: monaco.editor.ICodeEditor): void {
  const closed = new AbortController();
  editor.onDidDispose(() => closed.abort());
  editor.getContainerDomNode().addEventListener(
    "paste",
    (e) => {
      const model = editor.getModel();
      const where = model && noteModel(model);
      const item = [...(e.clipboardData?.items ?? [])].find((i) => i.kind === "file" && i.type.startsWith("image/"));
      const file = item?.getAsFile();
      if (!where || !file || editor.getOption(M.editor.EditorOption.readOnly)) return;
      e.preventDefault();
      e.stopPropagation();
      const selection = editor.getSelection();
      void (async () => {
        try {
          const data = await base64(file);
          const { link } = await call<{ path: string; link: string }>("notes.attachment", {
            root: where.root,
            from: where.from,
            name: pasteName(file),
            data,
          });
          if (editor.getModel() !== model || !selection) return;
          editor.executeEdits("notes", [{ range: selection, text: link, forceMoveMarkers: true }]);
          editor.pushUndoStop();
        } catch (err) {
          app.toast(`Couldn't save the image, ${message(err)}.`, "error");
        }
      })();
    },
    { capture: true, signal: closed.signal },
  );
}

// ---------- Start ----------

export function init(a: App): void {
  app = a;
  whenMonaco(() => {
    M.languages.registerCompletionItemProvider("markdown", {
      triggerCharacters: ["[", "#", "^"],
      provideCompletionItems: complete,
    });
    M.languages.registerDefinitionProvider("markdown", { provideDefinition: definition });
    M.languages.registerHoverProvider("markdown", { provideHover: hover });
    M.editor.registerEditorOpener({
      async openCodeEditor(_source, uri) {
        if (uri.scheme !== MISSING) return false;
        await createNote(uri.fsPath);
        return true;
      },
    });
    const watch = (editor: monaco.editor.ICodeEditor) => {
      watchPaste(editor);
      watchLinks(editor);
    };
    M.editor.getEditors().forEach(watch);
    M.editor.onDidCreateEditor(watch);
  });

  app.on("folder", forget);
  app.on("save", (path) => path && isNote(path) && forget());
  window.addEventListener("files-changed", (e) => {
    const c = (e as CustomEvent<Changes | undefined>).detail;
    // Other files matter only when a link names them, as ![[image.png]] does.
    const linked = new Set([...known.keys()].map((key) => basename(key).toLowerCase()));
    if (!c || c.all || c.paths.some((p) => isNote(p) || !/\.[^/]*$/.test(p) || linked.has(basename(p).toLowerCase()))) forget();
  });

  app.addCommand({ id: "notes.rename", title: "Rename note…", run: rename });
}
