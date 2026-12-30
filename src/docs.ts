// Text files open in Monaco. One Doc per file, however many tabs show it.

import type * as monaco from "monaco-editor";
import { loadMonaco, M } from "./monaco";
import { call } from "./api";
import { saveFile } from "./save";

export interface Doc {
  path: string;
  model: monaco.editor.ITextModel;
  /** Model version that matches the file on disk. */
  savedVersion: number;
  mtime: number | null;
}

const docs = new Map<string, Doc>();
const name = (path: string) => path.split("/").pop() || path;

export const isDirty = (doc: Doc) => doc.model.getAlternativeVersionId() !== doc.savedVersion;

export function languageName(doc: Doc): string {
  const id = doc.model.getLanguageId();
  return M.languages.getLanguages().find((l) => l.id === id)?.aliases?.[0] ?? id;
}

function languageFor(path: string): string | undefined {
  const file = name(path).toLowerCase();
  // The longest matching extension wins, so "x.d.ts" beats ".ts".
  let best: [number, string | undefined] = [0, undefined];
  for (const l of M.languages.getLanguages()) {
    if (l.filenames?.some((f) => f.toLowerCase() === file)) return l.id;
    for (const ext of l.extensions ?? []) if (file.endsWith(ext) && ext.length > best[0]) best = [ext.length, l.id];
  }
  return best[1];
}

export const openDocs = () => [...docs.values()];

/** Open a file, or return it if it is open already. `unsaved` is the text of a file that is no longer on disk. */
export async function openDoc(path: string, onEdit: (doc: Doc) => void, unsaved?: string): Promise<Doc> {
  const open = docs.get(path);
  if (open) return open;
  const mtime = await call<number | null>("files.mtime", { path });
  const text = unsaved ?? await call<string>("files.read", { path });
  await loadMonaco();
  const again = docs.get(path); // opened by someone else while we were reading
  if (again) return again;
  const uri = M.Uri.file(path);
  // Another feature (rename, go to definition) may already hold a model for it.
  const model = M.editor.getModel(uri) ?? M.editor.createModel(text, languageFor(path) ?? "plaintext", uri);
  const doc: Doc = { path, model, savedVersion: unsaved === undefined ? model.getAlternativeVersionId() : -1, mtime };
  docs.set(path, doc);
  model.onDidChangeContent(() => onEdit(doc));
  return doc;
}

export function closeDoc(doc: Doc) {
  docs.delete(doc.path);
  doc.model.dispose();
}

/** What saving writes. Monaco leaves out a byte order mark unless asked. */
export const textOf = (doc: Doc) => doc.model.getValue(undefined, true);

export async function saveDoc(doc: Doc, auto?: boolean): Promise<void | false> {
  let version = 0;
  const text = () => {
    version = doc.model.getAlternativeVersionId();
    return textOf(doc);
  };
  const mtime = await saveFile(doc.path, text, doc.mtime, auto);
  if (mtime === false) return false;
  doc.mtime = mtime;
  doc.savedVersion = version;
}

/** Change the text line by line, so the cursor and breakpoints elsewhere stay put. Can be undone. */
export function setText(doc: Doc, text: string) {
  const { model } = doc;
  const old = model.getLinesContent();
  const lines = text.replace(/^\uFEFF/, "").split(/\r\n|\r|\n/);
  let edits: monaco.editor.IIdentifiedSingleEditOperation[];
  if (old.length === lines.length) {
    edits = lines.flatMap((line, i) => (line === old[i] ? [] : [{ range: new M.Range(i + 1, 1, i + 1, old[i].length + 1), text: line }]));
  } else {
    // Only what lies between the first and the last difference.
    let start = 0;
    while (start < old.length - 1 && start < lines.length - 1 && old[start] === lines[start]) start++;
    let end = 0;
    while (end < old.length - 1 - start && end < lines.length - 1 - start && old[old.length - 1 - end] === lines[lines.length - 1 - end]) end++;
    const last = old.length - end;
    edits = [{ range: new M.Range(start + 1, 1, last, old[last - 1].length + 1), text: lines.slice(start, lines.length - end).join("\n") }];
  }
  model.pushStackElement();
  model.pushEditOperations([], edits, () => null);
  const crlf = (text.match(/\r\n/g)?.length ?? 0) * 2 > lines.length - 1; // as Monaco decides
  if (lines.length > 1 && crlf !== (model.getEOL() === "\r\n")) {
    model.pushEOL(crlf ? M.editor.EndOfLineSequence.CRLF : M.editor.EndOfLineSequence.LF);
  }
  model.pushStackElement();
}

/** Reload files that another program changed, unless they have edits here. */
export async function checkDisk(onReload: () => void) {
  for (const doc of docs.values()) {
    if (isDirty(doc)) continue;
    const { path, model } = doc;
    const mtime = await call<number | null>("files.mtime", { path }).catch(() => null);
    if (mtime === null || mtime === doc.mtime) continue;
    const text = await call<string>("files.read", { path }).catch(() => null);
    if (text === null || model.isDisposed() || isDirty(doc)) continue;
    doc.mtime = mtime;
    if (text !== textOf(doc)) setText(doc, text);
    doc.savedVersion = model.getAlternativeVersionId();
    onReload();
  }
}
