// Text files open in Monaco. One Doc per file, however many tabs show it.

import type * as monaco from "monaco-editor";
import { loadMonaco, M } from "./monaco";
import { call } from "./api";
import { ask } from "./dialog";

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

/** Open a file, or return it if it is open already. */
export async function openDoc(path: string, onEdit: (doc: Doc) => void): Promise<Doc> {
  const open = docs.get(path);
  if (open) return open;
  const mtime = await call<number | null>("files.mtime", { path });
  const text = await call<string>("files.read", { path });
  await loadMonaco();
  const again = docs.get(path); // opened by someone else while we were reading
  if (again) return again;
  const uri = M.Uri.file(path);
  // Another feature (rename, go to definition) may already hold a model for it.
  const model = M.editor.getModel(uri) ?? M.editor.createModel(text, languageFor(path) ?? "plaintext", uri);
  const doc: Doc = { path, model, savedVersion: model.getAlternativeVersionId(), mtime };
  docs.set(path, doc);
  model.onDidChangeContent(() => onEdit(doc));
  return doc;
}

export function closeDoc(doc: Doc) {
  docs.delete(doc.path);
  doc.model.dispose();
}

export async function saveDoc(doc: Doc) {
  const { path, model } = doc;
  const onDisk = await call<number | null>("files.mtime", { path });
  if (onDisk !== null && onDisk !== doc.mtime && !(await ask(`${name(path)} was changed by another program. Overwrite it?`, "Overwrite"))) return;
  const version = model.getAlternativeVersionId();
  doc.mtime = await call<number>("files.write", { path, text: model.getValue() });
  doc.savedVersion = version;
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
    if (text !== model.getValue()) {
      model.pushEditOperations([], [{ range: model.getFullModelRange(), text }], () => null);
    }
    doc.savedVersion = model.getAlternativeVersionId();
    onReload();
  }
}
