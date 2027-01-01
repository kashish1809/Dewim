// Text and changes of documents, wherever they are open: in Monaco, in Neovim, or nowhere.

import { call } from "./api";
import { openDocs } from "./docs";
import { M } from "./monaco";
import { same } from "./paths";
import type { App } from "./types";

/** Lines to put before a line, which starts at 1. */
export interface Edit {
  path: string;
  line: number;
  text: string;
}

/** The file in the active tab. Neovim can move to another one by itself. */
export const activeFile = async (app: App): Promise<string | null> =>
  app.inNeovim() ? call<string | null>("nvim.path") : app.activePath();

/** The text of the open documents that match, saved or not, by path. */
export async function openTexts(app: App, matches: RegExp): Promise<Record<string, string>> {
  const texts: Record<string, string> = {};
  for (const doc of openDocs()) if (matches.test(doc.path)) texts[doc.path] = doc.model.getValue();
  if (app.inNeovim()) {
    const path = await activeFile(app);
    if (path && matches.test(path)) texts[path] = await call<string>("nvim.text");
  }
  return texts;
}

/** Put lines into documents. Open ones are changed in the editor, to look at, undo and save there. */
export async function insertLines(app: App, edits: Edit[]): Promise<void> {
  const inNeovim = app.inNeovim() ? await activeFile(app) : null;
  for (const { path, line, text } of edits) {
    const doc = openDocs().find((d) => same(d.path, path));
    if (same(path, inNeovim)) {
      const quoted = text.split("\n").map((l) => `'${l.replaceAll("'", "''")}'`);
      await call("nvim.command", { command: `call append(${line - 1}, [${quoted.join(", ")}])` });
    } else if (doc) {
      const past = line > doc.model.getLineCount();
      const at = past ? doc.model.getFullModelRange().getEndPosition() : { lineNumber: line, column: 1 };
      const range = new M.Range(at.lineNumber, at.column, at.lineNumber, at.column);
      doc.model.pushEditOperations([], [{ range, text: past ? `\n${text}` : `${text}\n` }], () => null);
    } else {
      const old = await call<string>("files.read", { path });
      const end = old.includes("\r\n") ? "\r\n" : "\n";
      const lines = old.split(end);
      lines.splice(line - 1, 0, ...text.split("\n"));
      await call("files.write", { path, text: lines.join(end) });
    }
  }
}
