import "./latex.css";
import { call } from "./api";
import { createPdfView, type PdfView } from "./pdf";
import { onResults, resultsFor } from "./results";
import { h, type App } from "./types";

interface Problem {
  severity: "error" | "warning";
  file: string;
  line: number;
  message: string;
}

interface BuildResult {
  ok: boolean;
  pdf: string | null;
  problems: Problem[];
  log: string;
}

const basename = (p: string) => p.split(/[\\/]/).pop() ?? p;
const isTex = (p: string | null): p is string => !!p && /\.(tex|ltx)$/i.test(p);
const isBib = (p: string | null) => !!p && /\.bib$/i.test(p);

// Storage can be blocked or full; the setting is then just not remembered.
function remembered(key: string): string | null {
  try { return localStorage.getItem(key); } catch { return null; }
}
function remember(key: string, value: string) {
  try { localStorage.setItem(key, value); } catch { /* not remembered */ }
}

export function init(app: App): void {
  let preview: { path: string; view: PdfView } | null = null;
  let building: string | null = null; // the file the running build started from
  let again: string | null = null; // saved during a build: build once more after it
  let lastTex: string | null = null;

  // ---------- Panel ----------

  const onSave = h("input", { type: "checkbox", checked: remembered("latex.buildOnSave") === "1" });
  onSave.onchange = () => remember("latex.buildOnSave", onSave.checked ? "1" : "0");
  const onNewResults = h("input", { type: "checkbox", checked: remembered("latex.buildOnResults") !== "0" });
  onNewResults.onchange = () => remember("latex.buildOnResults", onNewResults.checked ? "1" : "0");
  const engine = h("select", { title: "LaTeX engine" },
    ...[["pdf", "pdfLaTeX"], ["xelatex", "XeLaTeX"], ["lualatex", "LuaLaTeX"]].map(([value, name]) => h("option", { value }, name)));
  engine.value = remembered("latex.engine") ?? "pdf";
  if (!engine.value) engine.value = "pdf";
  engine.onchange = () => remember("latex.engine", engine.value);
  const buildButton = h("button", { class: "primary", title: "Build (Ctrl+Alt+B)", onclick: () => app.runCommand("latex.build") }, "Build");
  const stopButton = h("button", { hidden: true, onclick: () => app.runCommand("latex.stop") }, "Stop");
  const state = h("span", { class: "latex-state", role: "status" });
  const list = h("div", { class: "latex-list" });
  const panel = h("div", { class: "latex-panel" },
    h("div", { class: "bar latex-bar" }, buildButton, stopButton, engine, h("label", {}, onSave, "Build on save"),
      h("label", { title: "Build the open document again when a program saves new results for it" }, onNewResults, "Build on new results"), state), list);
  app.addPanel("bottom", "problems", "LaTeX", panel);

  function show(result: BuildResult) {
    const errors = result.problems.filter((p) => p.severity === "error").length;
    const warnings = result.problems.length - errors;
    const plural = (n: number, what: string) => `${n} ${what}${n === 1 ? "" : "s"}`;
    state.textContent = `${result.ok ? "Built" : "Failed"}: ${plural(errors, "error")}, ${plural(warnings, "warning")}`;
    list.replaceChildren(
      ...result.problems.map((p) =>
        h("button", { class: `row latex-problem latex-${p.severity}`, onclick: () => openAt(p.file, p.line) },
          h("span", { class: "latex-kind" }, p.severity === "error" ? "Error" : "Warning"),
          h("span", { class: "latex-message" }, p.message),
          h("span", { class: "latex-place" }, `${basename(p.file)}:${p.line}`))),
      h("details", {}, h("summary", {}, "Log"), h("pre", {}, result.log)));
  }

  const openAt = (file: string, line: number) =>
    app.openFile(file, line).catch((err: Error) => app.toast(err.message, "error"));

  // ---------- Build ----------

  /** The LaTeX file to work on: the active tab, or the last one used. */
  function target(): string | null {
    const active = app.activePath();
    const path = isTex(active) ? active : lastTex;
    if (!path) app.toast(isBib(active) ? "Open the .tex file that uses this bibliography first." : "Open a .tex file first.", "error");
    return path;
  }

  /** The document last built, and the results it was built with. */
  let built: { path: string; results: string } | null = null;
  const resultsNow = async (path: string) => JSON.stringify(await resultsFor(app, path).catch(() => null));

  onResults(async () => {
    const last = built;
    // Only for a document on show: a build opens its PDF.
    if (!onNewResults.checked || !last || !preview?.view.el.isConnected) return;
    if ((await resultsNow(last.path)) !== last.results && built === last) build(last.path);
  });
  app.on("folder", () => (built = null));

  async function build(path: string) {
    if (building) {
      again = path;
      return;
    }
    building = path;
    built = { path, results: await resultsNow(path) };
    stopButton.hidden = false;
    state.textContent = "Building…";
    app.status("Building LaTeX…");
    try {
      const result = await call<BuildResult>("latex.build", { path, engine: engine.value });
      show(result);
      app.status(state.textContent ?? "");
      if (!result.ok) app.showPanel("problems");
      if (result.pdf) await showPdf(result.pdf);
    } catch (err) {
      state.textContent = (err as Error).message;
      app.status("");
      if (state.textContent !== "Build stopped.") app.toast(state.textContent, "error");
    } finally {
      building = null;
      stopButton.hidden = true;
      const next = again;
      again = null;
      if (next) build(next);
    }
  }

  async function showPdf(path: string) {
    // Another preview may have taken its place; then show it again.
    if (preview?.path === path && preview.view.el.isConnected) return preview.view.reload();
    const view = await createPdfView(path);
    view.onDoubleClick = async (page, x, y) => {
      try {
        const at = await call<{ file: string; line: number }>("latex.inverse", { pdf: path, page, x, y });
        await openAt(at.file, at.line);
      } catch (err) {
        app.toast((err as Error).message, "error");
      }
    };
    const old = preview;
    preview = { path, view };
    app.setPreview(basename(path), view.el, () => {
      view.dispose?.();
      if (preview?.view === view) preview = null;
    });
    old?.view.dispose?.();
  }

  async function forward() {
    const tex = target();
    if (!tex) return;
    if (!preview) return app.toast("Build the document first.", "error");
    const pos = app.cursor();
    try {
      const at = await call<{ page: number; x: number; y: number; h: number }>("latex.forward", {
        tex, line: pos?.line ?? 1, col: pos?.col ?? 1, pdf: preview.path,
      });
      preview.view.scrollTo(at.page, at.x, at.y, at.h);
    } catch (err) {
      app.toast((err as Error).message, "error");
    }
  }

  // ---------- Commands ----------

  app.addCommand({ id: "latex.build", title: "LaTeX: Build", keys: "Ctrl+Alt+B", run: async () => {
    const path = target();
    if (!path) return;
    saving = true;
    try { await app.saveAll(); } finally { saving = false; }
    await build(path);
  } });
  app.addCommand({ id: "latex.forward", title: "LaTeX: Show cursor position in PDF", keys: "Ctrl+Alt+J", run: forward });
  app.addCommand({ id: "latex.clean", title: "LaTeX: Remove build files", run: async () => {
    const path = target();
    if (!path) return;
    try {
      await call("latex.clean", { path });
      app.toast("Removed the build files.");
    } catch (err) {
      app.toast((err as Error).message, "error");
    }
  } });
  app.addCommand({ id: "latex.word_count", title: "LaTeX: Count words", run: async () => {
    const path = target();
    if (!path) return;
    saving = true; // texcount reads the files on disk
    try { await app.saveAll(); } finally { saving = false; }
    try {
      const n = await call<{ file: string; text: number; headers: number; captions: number }>("latex.word_count", { path });
      app.toast(`${basename(n.file)}: ${n.text} words in the text, ${n.headers} in headings, ${n.captions} in captions and notes.`);
    } catch (err) {
      app.toast((err as Error).message, "error");
    }
  } });
  app.addCommand({ id: "latex.stop", title: "LaTeX: Stop build", run: () => {
    again = null;
    return building ? call("latex.cancel", { path: building }) : undefined;
  } });

  let saving = false; // the build command saves files itself
  app.on("save", (path, auto) => {
    // A .bib file is built through the document last worked on.
    const doc = isTex(path) ? path : isBib(path) ? lastTex : null;
    // Not after auto save, which would build half a sentence at every pause.
    if (onSave.checked && !saving && !auto && doc) build(doc);
  });
  app.on("active", (path) => {
    if (isTex(path)) lastTex = path;
  });
}
