// Find a paper by its title, authors, DOI or arXiv number, add it to the
// document's .bib file and cite it (core/src/papers.rs).

import { call } from "./api";
import { ask } from "./dialog";
import { activeFile, insertLines, openTexts, type Edit } from "./edit";
import { pick, type Item } from "./palette";
import type { App } from "./types";

interface Paper {
  key: string;
  title: string;
  authors: string;
  year: string;
  venue: string;
  source: string;
  kind: string;
  fields: [string, string][];
}
interface Files {
  main: string;
  bibs: { path: string; exists: boolean }[];
  edits: Edit[];
}

const DOCUMENT = /\.(tex|ltx|md|markdown|mdown|mkd)$/i;
const SOURCES = /\.(tex|ltx|bib|md|markdown|mdown|mkd)$/i;
const isTex = (path: string) => /\.(tex|ltx)$/i.test(path);
const basename = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

const shown = (p: Paper) => ({
  label: p.title || p.key,
  detail: [p.authors, p.year, p.venue].filter(Boolean).join(" · "),
  hint: p.key ? "In your references" : p.source,
});

export function init(app: App): void {
  app.addCommand({ id: "papers.find", title: "Find a paper and cite it", run: find });

  async function find() {
    const active = await activeFile(app);
    if (!active || !DOCUMENT.test(active) || (app.activeText() === null && !app.inNeovim())) return app.toast("Open the LaTeX or Markdown file that cites the paper.");
    const path = active; // for the functions below, where it is known not to be null
    // The box opens at once, so that nothing typed lands in the document.
    const ready = openTexts(app, SOURCES).then(async (open) => {
      const files = await call<Files>("papers.files", { path, open });
      const bibs = files.bibs.filter((b) => b.exists).map((b) => b.path);
      return { files, saved: await call<Paper[]>("papers.saved", { bibs, open }) };
    });
    let timer = 0;
    pick("Title, authors, DOI or arXiv number", "Type to search your references, Crossref and arXiv.", async (query, put) => {
      clearTimeout(timer);
      const online = query.trim().length >= 3;
      if (online) timer = window.setTimeout(search, 500); // not for every letter
      let own: Item[] = [];
      try {
        const { files, saved } = await ready;
        const words = query.toLowerCase().split(/\s+/).filter(Boolean);
        own = saved.filter((p) => {
          const all = `${p.key} ${p.title} ${p.authors} ${p.year} ${p.venue} ${p.fields.find(([n]) => n === "doi")?.[1] ?? ""}`.toLowerCase();
          return words.every((w) => all.includes(w));
        }).slice(0, 50).map((p) => ({ ...shown(p), run: () => (files.edits.length ? add(path, files, p) : cite(path, p.key)) }));
        put(own, online ? "Searching Crossref and arXiv…" : "");
      } catch (err) {
        clearTimeout(timer);
        put([], message(err));
      }

      async function search() {
        try {
          const { files } = await ready;
          const found = await call<{ papers: Paper[]; note: string | null }>("papers.search", { query });
          put([...own, ...found.papers.map((p) => ({ ...shown(p), run: () => add(path, files, p) }))], found.note ?? "");
        } catch (err) {
          put(own, message(err));
        }
      }
    });
  }

  async function add(path: string, files: Files, paper: Paper) {
    try {
      const target = files.bibs[0];
      const name = basename(target.path);
      if (!target.exists || files.edits.length) {
        const make = target.exists ? "Use" : "Create";
        const what = files.edits.length
          ? `${basename(files.main)} has no bibliography yet. ${target.exists ? `Use ${name}, which is` : `Create ${name}`} beside it?`
          : `${basename(files.main)} uses ${name}, which doesn't exist yet. Create it?`;
        if (!(await ask(what, make))) return;
      }
      // A .bib file with unsaved changes is changed in the editor, not on disk.
      const open = await openTexts(app, SOURCES);
      const text = open[target.path];
      const edit = text !== undefined && text !== (await call<string>("files.read", { path: target.path }).catch(() => ""));
      const args = { paper, open, edit, create: true, bibs: files.bibs.filter((b, i) => b.exists || i === 0).map((b) => b.path) };
      const done = await call<{ key: string; added: string | null }>("papers.add", args);
      if (done.added !== null && edit) {
        const lines = text.split("\n").length;
        await insertLines(app, [{ path: target.path, line: lines + 1, text: done.added.replace(/^\n/, "").trimEnd() }]);
      }
      if (files.edits.length) await insertLines(app, files.edits);
      if (!edit) window.dispatchEvent(new Event("files-changed"));
      app.toast(done.added === null ? `${done.key} was in your references already.` : `Added ${done.key} to ${name}${edit ? ", which has unsaved changes" : ""}.`);
      await cite(path, done.key);
    } catch (err) {
      app.toast(message(err), "error");
    }
  }

  async function cite(path: string, key: string) {
    if ((await activeFile(app)) !== path) return app.toast(`To cite it, write ${isTex(path) ? `\\cite{${key}}` : `[@${key}]`}.`);
    const at = app.cursor();
    const before = at ? (app.activeText()?.split(/\r?\n/)[at.line - 1] ?? "").slice(0, at.col - 1) : "";
    // Inside a citation, add to it.
    const inside = isTex(path) ? /\\\w*cite\w*\*?(\[[^\]]*\])*\{([^}]*)$/.exec(before)?.[2] : /\[([^\]]*@[^\]]*)$/.exec(before)?.[1];
    if (inside === undefined) return app.insert(isTex(path) ? `\\cite{${key}}` : `[@${key}]`);
    const first = !inside.trim() || /[,;]\s*$/.test(inside);
    return app.insert(isTex(path) ? `${first ? "" : ","}${key}` : `${first ? "" : "; "}@${key}`);
  }
}
