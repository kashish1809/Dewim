import "./outline.css";
import { call } from "./api";
import { h, type App } from "./types";

export interface Item {
  line: number;
  depth: number;
  text: string;
  /** Shown before the text, e.g. "fn" or "Figure". */
  kind?: string;
}

const LEVELS = ["part", "chapter", "section", "subsection", "subsubsection", "paragraph", "subparagraph"];

/** The text in the braces that open at `at`, which may span lines. */
function braces(src: string, at: number): string {
  let depth = 0;
  for (let i = at; i < src.length; i++) {
    if (src[i] === "\\") i++;
    else if (src[i] === "{") depth++;
    else if (src[i] === "}" && --depth === 0) return src.slice(at + 1, i);
  }
  return src.slice(at + 1).split("\n")[0]; // still being typed
}

const plain = (tex: string) =>
  tex.replace(/\\label\s*\{[^}]*\}/g, "").replace(/\\[a-zA-Z]+\*?\s*/g, "").replace(/\\(.)/g, "$1").replace(/[{}]/g, "").replace(/\s+/g, " ").trim();

function latex(text: string): Item[] {
  // Blank out comments and verbatim text but keep every line break and offset.
  const blank = (s: string) => s.replace(/[^\n]/g, " ");
  const src = text
    .replace(/\\begin\{(verbatim|lstlisting|minted|comment)(\*?)\}[\s\S]*?\\end\{\1\2\}/g, blank)
    .replace(/(^|[^\\])((?:\\\\)*)(%.*)/gm, (_, a, b, c) => a + b + blank(c));
  const items: Item[] = [];
  let line = 1;
  let from = 0;
  let level = -1;
  let float: { item: Item; captioned: boolean } | null = null;
  const re = /\\(part|chapter|(?:sub){0,2}section|(?:sub)?paragraph)\*?\s*(?:\[[^\]]*\]\s*)?(?=\{)|\\(begin|end)\{(figure|table)\*?\}|\\(caption|label)\*?\s*(?:\[[^\]]*\]\s*)?(?=\{)/g;
  for (const m of src.matchAll(re)) {
    for (; from < m.index; from++) if (src[from] === "\n") line++;
    const arg = () => braces(src, m.index + m[0].length);
    if (m[1]) {
      level = LEVELS.indexOf(m[1]);
      items.push({ line, depth: level, text: plain(arg()) || "(untitled)" });
    } else if (m[2] === "begin") {
      const kind = m[3] === "figure" ? "Figure" : "Table";
      float = { item: { line, depth: level + 1, text: "(no caption)", kind }, captioned: false };
      items.push(float.item);
    } else if (m[2]) float = null;
    else if (float && m[4] === "caption") {
      float.item.text = plain(arg()) || float.item.text;
      float.captioned = true;
    } else if (float && !float.captioned) float.item.text = arg(); // the label, until a caption comes
  }
  return items;
}

function markdown(text: string): Item[] {
  const items: Item[] = [];
  const lines = text.split(/\r?\n/);
  let fence = "";
  // Front matter ends with "---", which would look like an underlined heading.
  let i = lines[0] === "---" ? Math.max(lines.indexOf("---", 1), 0) + 1 : 0;
  for (; i < lines.length; i++) {
    const f = lines[i].match(/^ {0,3}(`{3,}|~{3,})(.*)$/);
    if (fence) {
      if (f && f[1].startsWith(fence) && !f[2].trim()) fence = "";
      continue;
    }
    if (f) {
      fence = f[1];
      continue;
    }
    const m = lines[i].match(/^ {0,3}(#{1,6})\s+(.*?)(?:\s+#+)?\s*$/);
    if (m) items.push({ line: i + 1, depth: m[1].length - 1, text: m[2] || "(untitled)" });
    else if (/^ {0,3}(=+|-+)\s*$/.test(lines[i]) && /^ {0,3}[^\s>#|*+-]/.test(lines[i - 1] ?? "")) {
      items.push({ line: i, depth: lines[i].includes("=") ? 0 : 1, text: lines[i - 1].trim() });
    }
  }
  return items;
}

/** One item per matching line, nested by indentation. */
function byLine(text: string, find: (line: string) => { kind: string; text: string } | null): Item[] {
  const items: Item[] = [];
  const open: number[] = []; // indentation of the items around this one
  text.split(/\r?\n/).forEach((l, i) => {
    const found = find(l);
    if (!found) return;
    const indent = l.replace(/\t/g, "    ").search(/\S/);
    while (open.length && open[open.length - 1] >= indent) open.pop();
    items.push({ line: i + 1, depth: open.length, ...found });
    open.push(indent);
  });
  return items;
}

const python = (text: string) => {
  // Text in triple quotes is not code.
  const src = text.replace(/("""|''')[\s\S]*?\1/g, (s) => s.replace(/[^\n]/g, " "));
  return byLine(src, (l) => {
    const m = l.match(/^\s*(?:async\s+)?(def|class)\s+(\w+)/);
    return m && { kind: m[1], text: m[2] };
  });
};

const rust = (text: string) =>
  byLine(text, (l) => {
    const m = l.match(/^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:default|const|async|unsafe|extern(?:\s+"[^"]*")?)\s+)*(fn|struct|enum|trait|mod|union)\s+(\w+)/);
    if (m) return { kind: m[1], text: m[2] };
    const i = l.match(/^\s*(?:unsafe\s+)?impl\b\s*(.*?)\s*(?:\{.*|\bwhere\b.*)?$/);
    return i && { kind: "impl", text: i[1] };
  });

const PARSERS: [RegExp, (text: string) => Item[]][] = [
  [/\.(tex|ltx)$/i, latex],
  [/\.(md|markdown)$/i, markdown],
  [/\.pyi?$/i, python],
  [/\.rs$/i, rust],
];

export function init(app: App): void {
  const panel = h("div", { class: "outline-panel", role: "navigation", "aria-label": "Outline" });
  let timer = 0;
  let shown = ""; // what the list was made from, to keep focus and scroll when nothing changed

  const empty = (text: string) => panel.replaceChildren(h("p", { class: "outline-empty" }, text));

  async function update() {
    if (panel.hidden) return;
    const path = app.activePath();
    const parse = path && PARSERS.find(([ext]) => ext.test(path))?.[1];
    if (!path || !parse) {
      shown = "";
      return empty(path ? "There is no outline for this kind of file." : "Open a file to see its outline.");
    }
    // Neovim keeps its text to itself, so use the saved file.
    const text = app.activeText() ?? (await call<string>("files.read", { path }).catch(() => ""));
    if (app.activePath() !== path) return;
    const items = parse(text);
    const key = JSON.stringify([path, items]);
    if (key === shown) return;
    shown = key;
    if (!items.length) return empty("Nothing to show in this file yet.");
    const top = Math.min(...items.map((i) => i.depth));
    panel.replaceChildren(...items.map((i) =>
      h("button", { class: "outline-item row", title: `${i.text} (line ${i.line})`, style: `padding-left: ${8 + (i.depth - top) * 14}px`, onclick: () => app.openFile(path, i.line) },
        i.kind ? h("span", { class: "outline-kind" }, i.kind) : null,
        h("span", { class: "outline-text" }, i.text))));
  }

  const later = () => {
    clearTimeout(timer);
    timer = window.setTimeout(update, 250);
  };
  app.addPanel("side", "outline", "Outline", panel, update);
  app.addCommand({ id: "view.outline", title: "Show outline", run: () => app.showPanel("outline") });
  app.on("active", update);
  app.on("change", later);
  app.on("save", later);
}
