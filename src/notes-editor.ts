// Links between notes in the Markdown editor: completion after [[, going to a
// link with Ctrl+click or F12, a look at the linked note on hover, renaming a
// note together with the links to it, and pasting images as attachments.

import type * as monaco from "monaco-editor";
import { call, on } from "./api";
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

/** A link under the cursor: `link` is what goes to notes.resolve, `create` where a missing note would go. */
interface Found {
  link: string;
  name: string;
  create: string;
  range: monaco.IRange;
}

/** Monaco hands Locations with this scheme to the opener below, which offers to create the note. */
const MISSING = "dewim-new-note";

let app: App;
let notes: Promise<NoteInfo[]> | null = null;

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
  notes = null;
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

function linkAt(model: monaco.editor.ITextModel, at: monaco.Position, root: string, from: string): Found | null {
  const line = model.getLineContent(at.lineNumber);
  const range = (index: number, length: number): monaco.IRange => ({
    startLineNumber: at.lineNumber,
    startColumn: index + 1,
    endLineNumber: at.lineNumber,
    endColumn: index + 1 + length,
  });
  const hit = (index: number, length: number) => at.column >= index + 1 && at.column <= index + 1 + length;

  for (const m of line.matchAll(/!?\[\[([^[\]\n]+?)\]\]/g)) {
    if (!hit(m.index!, m[0].length)) continue;
    const link = m[1].trim();
    const name = link.split("|")[0].split("#")[0].trim();
    return { link, name: name || stem(from), create: name ? createPath(root, from, name) : from, range: range(m.index!, m[0].length) };
  }
  for (const m of line.matchAll(/\[[^\]\n]*\]\(([^)\s]+)\)/g)) {
    if (!hit(m.index!, m[0].length)) continue;
    let target = m[1].split("#")[0];
    if (!isNote(target) || /^[a-z][a-z0-9+.-]*:/i.test(target)) return null;
    try {
      target = decodeURIComponent(target);
    } catch {
      // Keep it as it is written.
    }
    const path = normalize(target.startsWith("/") ? `${root}/${target}` : `${dirname(from)}/${target}`);
    if (!inside(root, path)) return null;
    return { link: relative(root, path), name: stem(path), create: path, range: range(m.index!, m[0].length) };
  }
  return null;
}

const resolve = (root: string, from: string, link: string) =>
  call<Resolved>("notes.resolve", { root, link, from }).catch((): Resolved => ({ path: null, line: null }));

// ---------- Completion ----------

/** Headings of a text, outside code fences. */
function headingsOf(text: string): string[] {
  const out: string[] = [];
  let fence = false;
  for (const line of text.split("\n")) {
    if (/^\s*(```|~~~)/.test(line)) fence = !fence;
    else if (!fence) {
      const m = /^#{1,6}\s+(.*?)\s*#*\s*$/.exec(line);
      if (m && m[1]) out.push(m[1]);
    }
  }
  return out;
}

async function complete(model: monaco.editor.ITextModel, at: monaco.Position): Promise<monaco.languages.CompletionList> {
  const none = { suggestions: [] };
  const where = noteModel(model);
  if (!where) return none;
  const text = model.getLineContent(at.lineNumber);
  const m = /!?\[\[([^[\]|\n]*)$/.exec(text.slice(0, at.column - 1));
  if (!m) return none;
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
    if (!target) headings = headingsOf(model.getValue());
    else {
      const found = await resolve(where.root, where.from, target);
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
  const target = await resolve(where.root, where.from, found.link);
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
  if (!root || !inside(root, path)) return;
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
  let start = Math.max(0, from - 1);
  if (start === 0 && lines[0]?.trim() === "---") {
    const end = lines.findIndex((l, i) => i > 0 && /^(---|\.\.\.)\s*$/.test(l));
    if (end > 0) start = end + 1;
  }
  lines = lines.slice(start);
  while (lines.length && !lines[0].trim()) lines.shift();
  const shown = lines.slice(0, count);
  return shown.join("\n") + (lines.length > count ? "\n\n…" : "");
}

async function hover(model: monaco.editor.ITextModel, at: monaco.Position): Promise<monaco.languages.Hover | null> {
  const where = noteModel(model);
  if (!where) return null;
  const found = linkAt(model, at, where.root, where.from);
  if (!found) return null;
  const target = await resolve(where.root, where.from, found.link);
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
    for (const f of app.openFiles()) if (f.dirty && isNote(f.path)) await f.autoSave();
    const { changed } = await call<{ changed: string[] }>("notes.rename", { root, from, to });
    forget();
    window.dispatchEvent(new CustomEvent("file-moved", { detail: [from, to] }));
    const paths = [...new Set([...changed, dirname(from), dirname(to)])];
    window.dispatchEvent(new CustomEvent<Changes>("files-changed", { detail: { paths, git: false, all: false } }));
    const others = changed.filter((p) => p !== from && p !== to).length;
    app.toast(others ? `Renamed. Links changed in ${plural(others, "note")}.` : "Renamed.");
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
  editor.getContainerDomNode().addEventListener(
    "paste",
    (e) => {
      const model = editor.getModel();
      const where = model && noteModel(model);
      const item = [...(e.clipboardData?.items ?? [])].find((i) => i.kind === "file" && i.type.startsWith("image/"));
      const file = item?.getAsFile();
      if (!where || !file) return;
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
    true,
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
    M.editor.getEditors().forEach(watchPaste);
    M.editor.onDidCreateEditor(watchPaste);
  });

  app.on("folder", forget);
  app.on("save", (path) => path && isNote(path) && forget());
  on<Changes>("files-watch", (c) => {
    if (c.all || c.paths.some((p) => isNote(p) || !/\.[^/]*$/.test(p))) forget();
  });

  app.addCommand({ id: "notes.rename", title: "Rename note…", run: rename });
}
