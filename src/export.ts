// Exports the open Markdown file or notebook as PDF, Word or HTML (core/src/export.rs).

import "./export.css";
import { call, inTauri, pickSave } from "./api";
import { ask, askWith } from "./dialog";
import { activeFile, openTexts } from "./edit";
import { notebookText } from "./notebook";
import { h, type App } from "./types";

export const EXPORTABLE = /\.(md|markdown|mdown|mkd|ipynb)$/i;
const FORMATS = [["pdf", "PDF"], ["docx", "Word"], ["html", "HTML"]] as const;
const basename = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

interface Choice {
  format: string;
  to: string;
  code: boolean;
}

/** Ask for the format and the file. */
function choose(path: string): Promise<Choice | null> {
  let format = "pdf";
  const to = h("input", { value: path.replace(/\.[^./]+$/, ".pdf"), spellcheck: false, "aria-label": "File", required: true });
  const setFormat = (value: string) => {
    format = value;
    to.value = `${to.value.replace(/\.(pdf|docx|html)$/i, "")}.${value}`;
    for (const b of formats.children) {
      const on = (b as HTMLElement).dataset.value === value;
      b.setAttribute("aria-checked", String(on));
      (b as HTMLElement).tabIndex = on ? 0 : -1;
    }
  };
  const formats = h("div", { class: "settings-choice", role: "radiogroup", "aria-label": "Format" },
    ...FORMATS.map(([value, name]) => h("button", { type: "button", role: "radio", "data-value": value, onclick: () => setFormat(value) }, name)));
  formats.onkeydown = (e) => {
    const by = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!by) return;
    e.preventDefault();
    const at = FORMATS.findIndex(([value]) => value === format);
    setFormat(FORMATS[(at + by + FORMATS.length) % FORMATS.length][0]);
    formats.querySelector<HTMLElement>("[aria-checked=true]")!.focus();
  };
  setFormat(format);
  const browse = h("button", { type: "button", hidden: !inTauri, onclick: async () => {
    const chosen = await pickSave(to.value);
    if (chosen) to.value = chosen;
    setFormat(format); // a name without its ending gets it
  } }, "Browse…");
  const code = h("input", { type: "checkbox", checked: true });
  const fields = h("div", { class: "export" },
    formats,
    h("div", { class: "export-file" }, to, browse),
    /\.ipynb$/i.test(path) ? h("label", {}, code, "Include the code") : null);
  return askWith<Choice | null>(`Export ${basename(path)}`, fields, "Export", () => ({ format, to: to.value.trim(), code: code.checked }), null);
}

export function init(app: App): void {
  let running = false;

  async function run() {
    if (running) return app.toast("An export is still running. To stop it, use “Stop the export”.");
    const path = await activeFile(app);
    if (!path || !EXPORTABLE.test(path)) return app.toast("Open a Markdown file or a notebook to export it.");
    const chosen = await choose(path);
    if (!chosen) return;
    running = true;
    app.status(`Exporting ${basename(chosen.to)}…`);
    try {
      // What is on screen counts, saved or not.
      const text = notebookText(path) ?? (await openTexts(app, EXPORTABLE))[path] ?? (await call<string>("files.read", { path }));
      const args = { ...chosen, path, text, root: app.root() };
      type Answer = { path: string; notes: string[] } | { exists: true };
      let answer = await call<Answer>("export.run", args);
      if ("exists" in answer) {
        if (!(await ask(`${basename(chosen.to)} already exists. Replace it?`, "Replace"))) return;
        answer = await call<Answer>("export.run", { ...args, overwrite: true });
      }
      if ("exists" in answer) return;
      app.toast([`Exported ${basename(answer.path)}.`, ...answer.notes].join("\n"));
      if (chosen.format !== "html" && app.root() === args.root) await app.openFile(answer.path);
    } catch (err) {
      if (message(err) !== "Stopped.") app.toast(message(err), "error");
    } finally {
      running = false;
      app.status("");
    }
  }

  app.addCommand({ id: "export.open", title: "Export as PDF, Word or HTML", run });
  app.addCommand({ id: "export.stop", title: "Stop the export", run: () => call("export.cancel") });
}
