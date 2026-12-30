// What a cell prints and shows. Output widgets in src/notebook-widgets.ts show the same things.

import type * as Render from "./markdown-render";
import { h } from "./types";

/** Set before the first notebook opens. */
let render: typeof Render;
export const useRenderer = (r: typeof Render) => void (render = r);

export type Text = string | string[];
export interface Output {
  output_type: string;
  name?: string;
  text?: Text;
  data?: Record<string, any>;
  metadata?: Record<string, unknown>;
  execution_count?: number | null;
  ename?: string;
  evalue?: string;
  traceback?: string[];
}

export const join = (t: Text | undefined) => (Array.isArray(t) ? t.join("") : t ?? "");

const VIEW = "application/vnd.jupyter.widget-view+json";
/** Characters of printed text kept in one output: a callback can go on printing for hours. */
const TEXT_MAX = 4_000_000;

/** Plain text of terminal output: no colour codes, and "\r" overwrites the line. */
const plain = (t: string) =>
  t.replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, "").replace(/\r+\n/g, "\n").replace(/[^\n]*\r(?=[^\n])/g, "");

/** The names that display(display_id=…) gave to outputs. They aren't saved. */
const displayIds = new WeakMap<Output, string>();

/** An output as it comes from Python, ready to keep. */
export function receive(out: Output & { transient?: { display_id?: string } }): { out: Output; displayId?: string } {
  const { transient, ...rest } = out;
  if (transient?.display_id) displayIds.set(rest, transient.display_id);
  return { out: rest, displayId: transient?.display_id };
}

/** Add to a list of outputs. Returns the last one when it only grew, instead of a new one. */
export function append(list: Output[], out: Output): Output | null {
  const last = list[list.length - 1];
  if (last && out.output_type === "stream" && last.output_type === "stream" && last.name === out.name) {
    const text = join(last.text) + join(out.text);
    last.text = text.length > TEXT_MAX ? "[Older text was removed]\n" + text.slice(-TEXT_MAX / 2) : text;
    return last;
  }
  // Dragging a slider can fail in the same way again and again.
  if (last && out.output_type === "error" && JSON.stringify(last) === JSON.stringify(out)) return last;
  list.push(out);
  return null;
}

/** Something on screen that has to be told when it goes away. */
export interface Shown {
  el: HTMLElement;
  dispose(): void;
}

export class OutputArea {
  readonly el = h("div", { class: "notebook-outputs" });
  private shown: Shown[] = [];

  /** `widget` shows a live widget, or what it's given when Python doesn't have the widget. */
  constructor(private dir: string, private widget: (id: string, fallback: HTMLElement) => Shown) {}

  draw(list: Output[]) {
    this.dispose();
    this.el.replaceChildren(...list.map((o) => this.output(o)));
  }

  /** Add to the list and to the screen. */
  add(list: Output[], out: Output) {
    this.added(append(list, out), out);
  }

  /** `grown`: what `append` returned. */
  added(grown: Output | null, out: Output) {
    const last = this.el.lastElementChild;
    if (!grown || !last) this.el.append(this.output(grown ?? out));
    else if (out.output_type !== "stream") return;
    else if (/[\r\x1b]/.test(join(grown.text)) || join(grown.text).startsWith("[Older")) last.replaceWith(this.output(grown));
    else last.append(join(out.text));
  }

  /** Change what display() showed under this name. */
  update(list: Output[], displayId: string, out: Output): boolean {
    let found = false;
    list.forEach((o, i) => {
      if (displayIds.get(o) !== displayId) return;
      found = true;
      o.data = out.data;
      o.metadata = out.metadata;
      this.el.children[i]?.replaceWith(this.output(o));
    });
    return found;
  }

  dispose() {
    this.shown.splice(0).forEach((s) => s.dispose());
  }

  /** Other programs write notebooks, too: an output that is wrong must not hide the rest. */
  private output(out: Output): HTMLElement {
    try {
      return this.make(out);
    } catch {
      return h("p", { class: "notebook-note" }, "This output can't be shown.");
    }
  }

  private make(out: Output): HTMLElement {
    const id = out.data?.[VIEW]?.model_id;
    if (typeof id !== "string") return renderOutput(out, this.dir);
    const shown = this.widget(id, h("div", {},
      h("pre", { class: "notebook-text" }, join(out.data!["text/plain"])),
      h("p", { class: "notebook-note" }, "This is a widget. Run the cell to use it.")));
    this.shown.push(shown);
    return shown.el;
  }
}

function renderOutput(out: Output, dir: string): HTMLElement {
  const pre = (text: string, cls = "") => h("pre", { class: `notebook-text ${cls}` }, plain(text));
  if (out.output_type === "stream") return pre(join(out.text), out.name === "stderr" ? "notebook-stderr" : "");
  if (out.output_type === "error") {
    return pre((out.traceback ?? []).join("\n") || `${out.ename}: ${out.evalue}`, "notebook-error");
  }
  const data = out.data ?? {};
  const get = (mime: string) => (typeof data[mime] === "string" || Array.isArray(data[mime]) ? join(data[mime]) : "");
  const alt = get("text/plain") || "Output image";
  if (get("text/html")) {
    const el = h("div", { class: "notebook-html" });
    el.append(render.safeHtml(get("text/html"), dir));
    // Script-only output (interactive charts) has nothing left to show, so use its text.
    if (el.textContent?.trim() || el.querySelector("img")) return el;
  }
  if (get("text/markdown")) return render.renderMarkdown(get("text/markdown"), dir);
  for (const mime of ["image/png", "image/jpeg"]) {
    const b64 = get(mime).replace(/\s/g, "");
    if (b64 && /^[\w+/]+=*$/.test(b64)) return h("img", { src: `data:${mime};base64,${b64}`, alt });
  }
  if (get("image/svg+xml")) {
    // Inside <img>, SVG can't run scripts or load anything.
    return h("img", { src: "data:image/svg+xml," + encodeURIComponent(get("image/svg+xml")), alt });
  }
  if (get("text/latex")) return render.renderMarkdown(get("text/latex"), dir);
  return pre(get("text/plain") || `[${Object.keys(data).join(", ") || "Empty output"}]`);
}
