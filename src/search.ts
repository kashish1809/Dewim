// Search in files: a side panel with results grouped by file.

import "./search.css";
import { call } from "./api";
import { fileIcon, icon } from "./icons";
import { h, type App } from "./types";

interface Match { line: number; col: number; text: string; start: number; end: number }
interface Result {
  files: { path: string; matches: Match[] }[];
  count: number;
  truncated: boolean;
  cancelled: boolean;
}

export function init(app: App): void {
  const input = h("input", { type: "text", placeholder: "Search in files", spellcheck: false });
  input.setAttribute("aria-label", "Search in files");
  const flags = { case: false, word: false, regex: false };
  const toggle = (key: keyof typeof flags, text: string, title: string) => {
    const b = h("button", { class: "search-toggle", title }, text);
    b.setAttribute("aria-label", title);
    b.setAttribute("aria-pressed", "false");
    b.onclick = () => {
      flags[key] = !flags[key];
      b.setAttribute("aria-pressed", String(flags[key]));
      run();
    };
    return b;
  };
  const summary = h("div", { class: "search-summary" });
  summary.setAttribute("role", "status");
  const results = h("div", { class: "search-results" });
  const el = h("div", { class: "search" },
    h("div", { class: "search-bar" }, input, h("div", { class: "search-toggles" },
      toggle("case", "Aa", "Match case"), toggle("word", "ab", "Whole word"), toggle("regex", ".*", "Regular expression"))),
    summary, results);

  let timer = 0;
  let turn = 0; // only the newest search may show its results

  async function run() {
    clearTimeout(timer);
    const mine = ++turn;
    const root = app.root();
    const query = input.value;
    if (!root || !query) {
      results.replaceChildren();
      summary.textContent = root ? "" : "Open a folder to search in it.";
      call("search.cancel").catch(() => {});
      return;
    }
    summary.textContent = "Searching…";
    try {
      const r = await call<Result>("search.text", { root, query, ...flags });
      if (mine === turn && !r.cancelled) show(root, r);
    } catch (err) {
      if (mine !== turn) return;
      results.replaceChildren();
      summary.textContent = (err as Error).message;
    }
  }

  function show(root: string, r: Result) {
    const files = r.files.length === 1 ? "1 file" : `${r.files.length} files`;
    summary.textContent = !r.count ? "No results"
      : r.truncated ? `First ${r.count} results in ${files}. Narrow your search to see the rest.`
      : `${r.count === 1 ? "1 result" : `${r.count} results`} in ${files}`;
    results.replaceChildren(...r.files.map((f) => {
      const slash = f.path.lastIndexOf("/");
      const group = h("details", { class: "turns", open: true },
        h("summary", { title: f.path }, icon("chevron", 14), fileIcon(f.path, 15), h("span", {}, f.path.slice(slash + 1)),
          h("span", { class: "search-dir" }, slash > 0 ? f.path.slice(0, slash) : ""),
          h("span", { class: "pill" }, String(f.matches.length))));
      for (const m of f.matches) {
        // Drop the indentation, so the match is visible in a narrow panel.
        const indent = Math.min(m.text.length - m.text.trimStart().length, m.start);
        const row = h("button", { class: "search-match", title: `Line ${m.line}` },
          m.text.slice(indent, m.start), h("mark", {}, m.text.slice(m.start, m.end)), m.text.slice(m.end));
        row.onclick = () => app.openFile(`${root.replace(/\/$/, "")}/${f.path}`, m.line, m.col);
        group.append(row);
      }
      return group;
    }));
  }

  input.oninput = () => {
    clearTimeout(timer);
    timer = window.setTimeout(run, 250);
  };
  input.onkeydown = (e) => { if (e.key === "Enter" && !e.isComposing) run(); };
  app.on("folder", () => { results.replaceChildren(); run(); });

  app.addPanel("side", "search", "Search", el);
  app.addCommand({
    id: "search.show",
    title: "Search in files",
    keys: "Ctrl+Shift+F",
    run() {
      app.showPanel("search");
      input.focus();
      input.select();
    },
  });
}
