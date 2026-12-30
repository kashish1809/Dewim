// Results of programs in reports: what there is, where it is used, and what is
// out of date. core/src/results.py saves them, core/src/results.rs reads them.

import "./results.css";
import { call, on } from "./api";
import { ask } from "./dialog";
import { activeFile, insertLines, openTexts, type Edit } from "./edit";
import { iconButton } from "./icons";
import { notebookText, runNotebook } from "./notebook";
import { pick } from "./palette";
import { RUNNABLE } from "./run";
import { runInTerminal } from "./terminal";
import { h, type App } from "./types";
import type { Changes } from "./watch";

export interface Result {
  type: "value" | "table" | "figure";
  text: string;
  columns: string[] | null;
  rows: string[][] | null;
  right: boolean[] | null;
  /** A file that the preview can show. */
  image: string | null;
  mtime: number | null;
}
interface Row extends Partial<Result> {
  name: string;
  uses: { file: string; line: number }[];
  /** The file that made it, as the results name it, and its path if it can run again. */
  from?: string | null;
  run?: string | null;
  time?: number | null;
  /** Why it may be out of date. */
  stale?: string | null;
}
export type Entries = Record<string, Result>;

const isTex = (path: string) => /\.(tex|ltx)$/i.test(path);
const REPORT = /\.(tex|ltx|md|markdown|mdown|mkd)$/i;
const basename = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** The results that a report can use, or null when its project has none. */
export async function resultsFor(app: App, path: string): Promise<Entries | null> {
  const found = await call<{ entries: Entries } | null>("results.get", { path, root: app.root() });
  return found && found.entries;
}

const waiting = new Set<() => void>();
/** Called shortly after results may have changed: a program ended, or a file did. */
export const onResults = (cb: () => void) => void waiting.add(cb);

let timer = 0;
function changed() {
  clearTimeout(timer);
  // Programs often save several results in a row.
  timer = window.setTimeout(() => waiting.forEach((cb) => cb()), 500);
}

const shape = (r: Partial<Result>) => {
  if (r.type === "table") return `Table, ${r.rows?.length ?? 0} × ${Math.max(r.columns?.length ?? 0, r.rows?.[0]?.length ?? 0)}`;
  return r.type === "figure" ? "Figure" : r.text ?? "";
};

function ago(time: number): string {
  const s = Math.max(0, Date.now() / 1000 - time);
  const unit = (n: number, name: string) => `${Math.floor(n)} ${name} ago`;
  if (s < 60) return "just now";
  if (s < 3600) return unit(s / 60, "min");
  if (s < 86400) return unit(s / 3600, "h");
  return new Date(time * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}

export function init(app: App): void {
  window.addEventListener("files-changed", (e) => {
    const c = (e as CustomEvent<Changes | undefined>).detail;
    if (!c || c.all || c.paths.some((p) => /\/results(\/|$)/.test(p))) changed();
  });
  on("pty-exit", changed);
  on("jupyter-done", changed);

  // ---------- Panel ----------

  const summary = h("span", { role: "status" });
  const list = h("div", { class: "results-list" });
  const panel = h("div", { class: "results" },
    h("div", { class: "bar" },
      h("button", { class: "flat", onclick: () => app.runCommand("results.insert") }, "Insert result…"),
      h("button", { class: "flat", title: "For running the project's programs without Dewim", onclick: () => app.runCommand("results.helper") }, "Copy dewim.py into the project"),
      summary),
    list);
  app.addPanel("bottom", "results", "Results", panel, () => void show());

  let shows = 0;
  async function show() {
    const mine = ++shows;
    const root = app.root();
    if (!root) return note("Open a folder to see its results.");
    let rows: Row[];
    try {
      rows = await load(root);
    } catch (err) {
      if (mine === shows) note(message(err));
      return;
    }
    if (mine !== shows || root !== app.root()) return;
    if (!rows.length) return empty();
    const stale = rows.filter((r) => r.stale).length;
    const missing = rows.filter((r) => !r.type).length;
    summary.textContent = [`${rows.length} result${rows.length === 1 ? "" : "s"}`, stale ? `${stale} out of date` : "", missing ? `${missing} missing` : ""].filter(Boolean).join(", ");
    list.replaceChildren(...rows.map((r) => row(root, r)));
  }

  async function load(root: string): Promise<Row[]> {
    const open = await openTexts(app, REPORT);
    const path = await activeFile(app);
    const ask = () => call<{ results: Row[] }>("results.list", { root, path, open });
    const { results } = await ask();
    // Whether a cell has changed is seen in the notebook as it is on screen.
    const notebooks = new Set(results.flatMap((r) => (r.run && r.stale && notebookText(r.run) !== null ? [r.run] : [])));
    if (!notebooks.size) return results;
    for (const nb of notebooks) open[nb] = notebookText(nb)!;
    return (await ask()).results;
  }

  function note(text: string) {
    summary.textContent = "";
    list.replaceChildren(h("p", { class: "results-note" }, text));
  }

  function empty() {
    summary.textContent = "";
    list.replaceChildren(h("div", { class: "results-note" },
      h("p", {}, "Numbers, tables and figures that your code saves show here. In a Python file or a notebook cell:"),
      h("pre", {}, 'import dewim\ndewim.value("accuracy", 0.93, "{:.1%}")\ndewim.table("scores", rows)\ndewim.figure("loss", plt)'),
      h("p", {}, "Run it, then use “Insert result…” in a LaTeX or Markdown file.")));
  }

  function row(root: string, r: Row): HTMLElement {
    const state = !r.type ? h("span", { class: "pill bad", title: "A report uses it, but no program has made it" }, "Missing")
      : r.stale ? h("span", { class: "pill results-stale", title: r.stale }, "Out of date") : null;
    const from = r.from ? `${r.from}${r.time ? `, ${ago(r.time)}` : ""}` : "";
    const use = (u: Row["uses"][number]) =>
      h("button", { class: "flat", title: u.file.slice(root.length + 1), onclick: () => app.openFile(u.file, u.line) }, `${basename(u.file)}:${u.line}`);
    const more = r.uses.length - 3;
    const run = r.run;
    const again = run && (RUNNABLE.test(run) || /\.ipynb$/i.test(run)) ? iconButton("play", `Run ${r.from} again`, () => rerun(run)) : null;
    return h("div", { class: "results-row" },
      h("span", { class: "results-name", title: r.name }, r.name),
      h("span", { class: "results-value", title: shape(r) }, shape(r)),
      h("span", { class: "results-from", title: r.time ? new Date(r.time * 1000).toLocaleString() : "" }, from),
      h("span", { class: "results-uses" }, ...(r.uses.length ? r.uses.slice(0, 3).map(use) : r.type ? ["Not used yet"] : []), more > 0 ? `and ${more} more` : null),
      h("span", { class: "results-state" }, state, again));
  }

  async function rerun(path: string) {
    if (/\.ipynb$/i.test(path)) {
      await app.openFile(path);
      return runNotebook(path);
    }
    await app.saveAll();
    runInTerminal(path);
  }

  const refresh = () => {
    if (panel.offsetParent) void show();
  };
  onResults(refresh);
  app.on("save", refresh);
  app.on("folder", refresh);

  // ---------- Commands ----------

  /** What to write for a result, and in LaTeX the frame around it. */
  function code(name: string, type: Result["type"], tex: boolean): string {
    if (!tex) return type === "value" ? `{{${name}}}` : `\n{{${name}}}\n`;
    if (type === "value") return `\\result{${name}}`;
    const kind = type === "table" ? ["table", "tab"] : ["figure", "fig"];
    return `\\begin{${kind[0]}}[htbp]\n  \\centering\n  \\result{${name}}\n  \\caption{}\n  \\label{${kind[1]}:${name}}\n\\end{${kind[0]}}\n`;
  }

  async function insert() {
    const path = await activeFile(app);
    if (!path || !REPORT.test(path) || (app.activeText() === null && !app.inNeovim())) return app.toast("Open the LaTeX or Markdown file that should show the result.");
    const all = resultsFor(app, path).then((entries) => Object.entries(entries ?? {}).map(([name, r]) => ({ label: name, hint: shape(r).slice(0, 60), run: () => put(path, name, r.type) })));
    pick("Insert a result", "No results yet. Run a program that saves some with dewim.value, dewim.table or dewim.figure.", all);
  }

  async function put(path: string, name: string, type: Result["type"]) {
    try {
      await app.insert(code(name, type, isTex(path)));
      if (!isTex(path)) return;
      const edits = await call<Edit[]>("results.setup", { path, root: app.root(), open: await openTexts(app, REPORT) });
      if (edits.length && (await ask(`${basename(edits[0].path)} doesn't load the results yet. Add the lines for that before \\begin{document}?`, "Add"))) await insertLines(app, edits);
    } catch (err) {
      app.toast(message(err), "error");
    }
  }

  app.addCommand({ id: "results.insert", title: "Insert result", run: insert });
  app.addCommand({ id: "results.show", title: "Show results", run: () => app.showPanel("results") });
  app.addCommand({ id: "results.helper", title: "Copy dewim.py into the project", run: async () => {
    const folder = app.root();
    if (!folder) return app.toast("Open a folder first.");
    const path = await call<string>("results.helper", { folder });
    window.dispatchEvent(new Event("files-changed"));
    app.toast(`Saved ${path}. Programs beside it can now import dewim without Dewim.`);
  } });
}
