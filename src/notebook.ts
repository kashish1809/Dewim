// Jupyter notebooks (.ipynb): edit cells, run them in Python and save them
// without losing fields we don't know. Opening a notebook never runs anything.

import "./notebook.css";
import type * as monaco from "monaco-editor";
import { loadMonaco, M } from "./monaco";
import { call, on } from "./api";
import type * as Render from "./markdown-render";
import { loadRenderer } from "./markdown";
import { h, type App, type EditableFile, type View } from "./types";
import { getSetting } from "./settings";
import { saveFile } from "./save";
import { join, OutputArea, receive, useRenderer, type Output, type Shown, type Text } from "./notebook-outputs";
import { Variables } from "./notebook-vars";
import type { CommEvent, Widgets } from "./notebook-widgets";
import { ask } from "./dialog";
import { icon, iconButton, type IconName } from "./icons";
import { duration } from "./run";
import { arrange } from "./files";
import { dirname } from "./paths";
import { whenChanged } from "./watch";

/** Set before the first notebook opens. */
let render: typeof Render;

interface CellData {
  cell_type: string;
  source: Text;
  metadata: Record<string, unknown>;
  outputs?: Output[];
  execution_count?: number | null;
  id?: string;
  [key: string]: unknown;
}
interface Notebook {
  cells: CellData[];
  metadata: Record<string, any>;
  nbformat: number;
  nbformat_minor: number;
  [key: string]: unknown;
}

/** Cells are no files, but features such as the spell checker need to know whose they are: the path is the notebook's. */
export const CELL = "notebook-cell";

/** Text as Jupyter saves it: a list of lines that keep their line breaks. */
const lines = (t: string) => t.match(/[^\n]*\n|[^\n]+/g) ?? [];
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

function parse(text: string): Notebook {
  if (!text.trim()) {
    return { cells: [], metadata: { language_info: { name: "python" } }, nbformat: 4, nbformat_minor: 5 };
  }
  const nb = JSON.parse(text);
  if (nb?.nbformat !== 4 || !Array.isArray(nb.cells)) {
    throw new Error("Only notebooks in format 4 can be opened. Convert this one with: jupyter nbconvert --to notebook");
  }
  return nb;
}

// ---------- Cells ----------

/** The open notebooks, by path. */
const views = new Map<string, NotebookView>();
/** An open notebook as it would be saved, or null when it isn't open. */
export const notebookText = (path: string) => views.get(path)?.text() ?? null;
export const runNotebook = (path: string) => views.get(path)?.runAll();

let nextUid = 1;

class Cell {
  readonly uid = nextUid++;
  readonly el = h("div", { class: "notebook-cell", tabIndex: -1 });
  readonly count = h("span", { class: "notebook-count" });
  /** Names the last run, for the output that belongs to it. */
  token = "";
  private body = h("div", { class: "notebook-body" });
  private area: OutputArea;
  private editor: monaco.editor.IStandaloneCodeEditor | null = null;

  constructor(readonly data: CellData, private path: string, private dir: string, private changed: () => void, tools: HTMLElement,
    widget: (id: string, fallback: HTMLElement, cell: () => string) => Shown) {
    this.area = new OutputArea(dir, (id, fallback) => widget(id, fallback, () => this.token));
    this.el.append(this.count, h("div", { class: "notebook-main" }, tools, this.body, this.area.el));
    this.render();
  }

  get isCode() { return this.data.cell_type === "code"; }
  get source() { return join(this.data.source); }

  /** Markdown with pasted images, which notebooks keep inside the cell, put in place. */
  private get markdown() {
    const files = (this.data.attachments ?? {}) as Record<string, Record<string, Text>>;
    return this.source.replace(/\(attachment:([^)\s]+)/g, (all, name) => {
      const [mime, data] = Object.entries(files[name] ?? {})[0] ?? [];
      return mime ? `(data:${mime};base64,${join(data).replace(/\s/g, "")}` : all;
    });
  }

  render() {
    this.closeEditor();
    this.el.dataset.type = this.data.cell_type;
    this.setCount(this.data.execution_count);
    if (this.isCode) this.edit(false);
    else this.show();
    this.renderOutputs();
  }

  /** Markdown shows rendered until it's clicked; raw cells show their text. */
  show() {
    if (this.isCode) return;
    this.closeEditor();
    const text = this.source;
    const el = !text.trim()
      ? h("div", { class: "notebook-empty" }, "Empty cell. Click to edit.")
      : this.data.cell_type === "markdown" ? render.renderMarkdown(this.markdown, this.dir) : h("pre", { class: "notebook-text" }, text);
    el.onclick = () => { if (!getSelection()?.toString()) this.edit(true); };
    this.body.replaceChildren(el);
  }

  edit(focus: boolean) {
    if (!this.editor) {
      const box = h("div", { class: "notebook-editor" });
      this.body.replaceChildren(box);
      const ed = M.editor.create(box, {
        model: M.editor.createModel(this.source, this.isCode ? "python" : this.data.cell_type === "markdown" ? "markdown" : "plaintext",
          M.Uri.file(this.path).with({ scheme: CELL, fragment: String(this.uid) })),
        automaticLayout: true,
        minimap: { enabled: false },
        lineNumbers: "off",
        folding: false,
        glyphMargin: false,
        scrollBeyondLastLine: false,
        overviewRulerLanes: 0,
        renderLineHighlight: "none",
        fontSize: 13,
        // The font of the code editor, as main.ts gives it.
        fontFamily: [getSetting("fontFamily", ""), getComputedStyle(document.documentElement).getPropertyValue("--mono").trim()].filter(Boolean).join(", "),
        wordWrap: this.isCode ? "off" : "on",
        padding: { top: 6, bottom: 6 },
        scrollbar: { vertical: "hidden", alwaysConsumeMouseWheel: false },
      });
      const grow = () => { box.style.height = `${ed.getContentHeight()}px`; };
      ed.onDidContentSizeChange(grow);
      grow();
      ed.onDidChangeModelContent(() => {
        this.data.source = lines(ed.getModel()?.getValue(M.editor.EndOfLinePreference.LF) ?? "");
        this.changed();
      });
      this.editor = ed;
    }
    if (focus) this.editor.focus();
  }

  focus() {
    if (this.isCode) this.edit(true);
    else this.el.focus();
  }

  /** `ms`: how long the run took. */
  setCount(n: number | null | undefined | "*", ms?: number | null) {
    this.count.replaceChildren(this.isCode ? `[${n ?? " "}]` : "", ms ? h("small", { title: "How long this cell took" }, duration(ms)) : "");
  }

  renderOutputs() {
    this.area.draw(this.data.outputs ?? []);
  }

  clearOutputs() {
    this.data.outputs = [];
    this.renderOutputs();
  }

  addOutput(out: Output) {
    this.area.add((this.data.outputs ??= []), out);
    this.changed();
  }

  updateDisplay(displayId: string, out: Output) {
    if (this.area.update(this.data.outputs ?? [], displayId, out)) this.changed();
  }

  /** The cell is gone from the screen. */
  close() {
    this.closeEditor();
    this.area.dispose();
  }

  closeEditor() {
    this.editor?.getModel()?.dispose();
    this.editor?.dispose();
    this.editor = null;
  }
}

// ---------- Notebook ----------

class NotebookView implements View {
  readonly el = h("div", { class: "notebook" });
  readonly kind = "Notebook";
  onChange?: () => void;

  private list = h("div", { class: "notebook-cells" });
  private state = h("span", { class: "notebook-state" }, "Python not started");
  private cells: Cell[] = [];
  private active: Cell | null = null;
  private dir: string;
  private version = 0;
  private savedVersion = 0;

  private kernel: number | null = null;
  private starting: Promise<void> | null = null;
  private queue: Cell[] = [];
  private running: { cell: Cell; token: string } | null = null;
  private runs = 0;
  private closed = false;
  private unlisten: (() => void)[];
  /** The last message on its way to Python. They go one by one, so that they stay in order. */
  private sending: Promise<unknown> = Promise.resolve();
  /** Loaded with the first widget. */
  private widgets: Promise<Widgets> | null = null;
  /** Whether Python is working on something a widget sent. */
  private callback = false;
  private vars: Variables;
  private varsButton: HTMLButtonElement;
  private asks = new Map<number, { resolve(result: any): void; reject(err: Error): void }>();
  private asked = 0;

  /** `mtime`: when the file we loaded was last changed, to notice changes by other programs. */
  constructor(private app: App, private path: string, private nb: Notebook, private mtime: number | null) {
    this.dir = dirname(path);
    const button = (name: IconName, text: string, title: string, onclick: () => void, kind = "flat") => h("button", { class: kind, title, onclick }, icon(name, 15), h("span", {}, text));
    this.vars = new Variables(app, (question) => this.ask(question), () => this.toggleVars());
    this.varsButton = button("table", "Variables", "Show the variables under the cells", () => this.toggleVars());
    this.el.addEventListener("focusin", () => (current = this));
    this.el.append(
      h("div", { class: "bar notebook-bar" },
        button("play", "Run", "Run this cell (Shift+Enter)", () => this.active && this.run(this.active), ""),
        button("play-all", "Run all", "Run every cell from the top", () => this.runAll()),
        button("stop", "Interrupt", "Stop the running cell", () => this.interrupt()),
        button("restart", "Restart", "Restart Python and forget all variables", () => this.restart()),
        button("code", "Code", "Add a code cell below", () => this.add("code")),
        button("text", "Text", "Add a Markdown cell below", () => this.add("markdown")),
        this.varsButton,
        this.state),
      this.list,
    );
    this.cells = nb.cells.map((c) => this.makeCell(c));
    this.list.append(...this.cells.map((c) => c.el));
    if (this.cells[0]) this.select(this.cells[0]);

    this.unlisten = [
      on("jupyter-output", (e: { id: number; cell: string; output: Output; clear?: boolean; to?: string }) => {
        if (e.id !== this.kernel) return;
        const { out, displayId } = receive(e.output);
        if (out.output_type === "update_display_data") {
          this.cells.forEach((c) => c.updateDisplay(displayId!, out));
          this.widgets?.then((w) => w.updateDisplay(displayId!, out));
          return;
        }
        if (e.to) return void this.widgets?.then((w) => w.output(e.to!, out, !!e.clear));
        // Also after the run: threads go on, and widgets call back.
        const cell = this.cells.find((c) => c.token === e.cell);
        if (e.clear) cell?.clearOutputs();
        cell?.addOutput(out);
      }),
      on("jupyter-clear", (e: { id: number; cell: string; to?: string }) => {
        if (e.id !== this.kernel) return;
        if (e.to) this.widgets?.then((w) => w.clear(e.to!));
        else this.cells.find((c) => c.token === e.cell)?.clearOutputs();
      }),
      on("jupyter-comm", (e: CommEvent & { id: number }) => {
        if (e.id !== this.kernel) return;
        this.widgets ??= this.loadWidgets();
        this.widgets.then((w) => w.handle(e));
        if (e.kind === "done") this.vars.refresh();
      }),
      on("jupyter-reply", (e: { id: number; req: number; result?: unknown; error?: string }) => {
        if (e.id !== this.kernel) return;
        const ask = this.asks.get(e.req);
        this.asks.delete(e.req);
        if (e.error) ask?.reject(new Error(e.error));
        else ask?.resolve(e.result);
      }),
      on("jupyter-done", (e: { id: number; cell: string; count: number; ok: boolean; ms: number | null }) => {
        if (e.id !== this.kernel || e.cell !== this.running?.token) return;
        const { cell } = this.running;
        cell.data.execution_count = e.count;
        cell.setCount(e.count, e.ms);
        this.running = null;
        this.changed();
        if (!e.ok) this.clearQueue(); // later cells probably need this one
        this.next();
      }),
      on("jupyter-exit", (e: { id: number }) => {
        if (e.id !== this.kernel) return;
        this.kernel = null;
        this.halt();
        this.gone();
        this.state.textContent = "Python stopped";
        app.toast("Python stopped. Run a cell to start it again.", "error");
      }),
      whenChanged(path, () => this.reload()),
    ];
    views.set(path, this);
  }

  // ----- Cells -----

  private makeCell(data: CellData): Cell {
    const act = (name: IconName, title: string, f: () => void) =>
      iconButton(name, title, (e) => { e.stopPropagation(); f(); });
    const tools = h("div", { class: "notebook-tools" },
      act("play", "Run cell", () => this.run(cell)),
      act("up", "Move up", () => this.move(cell, -1)),
      act("down", "Move down", () => this.move(cell, 1)),
      act("swap", "Switch between code and Markdown", () => this.toggleType(cell)),
      act("trash", "Delete cell", () => this.remove(cell)));
    const cell: Cell = new Cell(data, this.path, this.dir, () => this.changed(), tools, (...widget) => this.widget(...widget));
    cell.el.addEventListener("focusin", () => this.select(cell));
    cell.el.addEventListener("mousedown", () => this.select(cell));
    // Capture phase, so these win over the code editor's own keys.
    cell.el.addEventListener("keydown", (e) => this.key(e, cell), true);
    return cell;
  }

  private drop(cell: Cell) {
    cell.close();
    if (cell.token && this.kernel !== null) this.send({ forget: cell.token }).catch(() => {}); // so Python lets go of its widgets
  }

  private key(e: KeyboardEvent, cell: Cell) {
    if ((e.target as HTMLElement).closest(".widget")) return;
    const inside = e.target !== cell.el;
    if (e.key === "Enter" && (e.shiftKey || e.ctrlKey) && !e.altKey) {
      this.run(cell);
      if (e.shiftKey) {
        const next = this.cells[this.cells.indexOf(cell) + 1];
        if (next) next.focus();
        else this.add("code");
      }
    } else if (inside) {
      return;
    } else if (e.key === "Enter") {
      cell.edit(true);
    } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      this.cells[this.cells.indexOf(cell) + (e.key === "ArrowUp" ? -1 : 1)]?.el.focus();
    } else {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
  }

  private select(cell: Cell) {
    if (this.active === cell) return;
    this.active?.el.classList.remove("notebook-active");
    this.active = cell;
    cell.el.classList.add("notebook-active");
  }

  private add(type: string) {
    const data: CellData = { cell_type: type, metadata: {}, source: [] };
    if (type === "code") Object.assign(data, { execution_count: null, outputs: [] });
    // Cell ids exist since format 4.5; older notebooks must not have them.
    if (this.nb.nbformat_minor >= 5) data.id = crypto.randomUUID().slice(0, 8);
    const cell = this.makeCell(data);
    const at = this.active ? this.cells.indexOf(this.active) + 1 : this.cells.length;
    this.cells.splice(at, 0, cell);
    this.list.insertBefore(cell.el, this.list.children[at] ?? null);
    this.changed();
    cell.edit(true);
    this.select(cell);
  }

  private move(cell: Cell, by: number) {
    const from = this.cells.indexOf(cell);
    const other = this.cells[from + by];
    if (!other) return;
    this.cells[from] = other;
    this.cells[from + by] = cell;
    if (by < 0) other.el.before(cell.el);
    else other.el.after(cell.el);
    this.changed();
  }

  private toggleType(cell: Cell) {
    if (cell === this.running?.cell) return this.app.toast("This cell is running.");
    this.queue = this.queue.filter((c) => c !== cell);
    const d = cell.data;
    if (cell.isCode) {
      if (cell.token && this.kernel !== null) this.send({ forget: cell.token }).catch(() => {});
      d.cell_type = "markdown";
      delete d.outputs;
      delete d.execution_count;
    } else {
      d.cell_type = "code";
      d.outputs = [];
      d.execution_count = null;
      delete d.attachments;
    }
    cell.render();
    this.changed();
  }

  private async remove(cell: Cell) {
    if (cell === this.running?.cell) return this.app.toast("This cell is running. Interrupt it first.");
    if (cell.source.trim() && !(await ask("Delete this cell?", "Delete"))) return;
    const at = this.cells.indexOf(cell);
    this.queue = this.queue.filter((c) => c !== cell);
    this.cells.splice(at, 1);
    this.drop(cell);
    cell.el.remove();
    this.active = null;
    const next = this.cells[at] ?? this.cells[at - 1];
    if (next) {
      this.select(next);
      next.el.focus();
    }
    this.changed();
  }

  // ----- Running -----

  private run(cell: Cell) {
    if (!cell.isCode) return cell.show();
    if (cell === this.running?.cell || this.queue.includes(cell)) return;
    cell.setCount("*");
    this.queue.push(cell);
    this.next();
  }

  runAll() {
    this.cells.forEach((c) => this.run(c));
  }

  /** Run the first waiting cell. One at a time, so an error can stop the rest. */
  private async next() {
    if (this.running || this.starting || this.closed) return;
    if (!this.queue.length) {
      if (this.kernel !== null) this.state.textContent = "Python ready";
      this.vars.setBusy(false);
      return;
    }
    try {
      if (this.kernel === null) {
        await (this.starting = this.start());
        this.starting = null;
      }
      const cell = this.queue.shift();
      if (!cell || this.closed) return;
      cell.token = `${cell.uid}:${++this.runs}`;
      this.running = { cell, token: cell.token };
      this.state.textContent = "Running…";
      this.vars.setBusy(true);
      cell.clearOutputs();
      cell.setCount("*");
      this.changed();
      await this.send({ cell: cell.token, code: cell.source });
    } catch (err) {
      this.starting = null;
      this.halt();
      this.state.textContent = "Python not running";
      this.app.toast(message(err), "error");
    }
  }

  private async start() {
    this.state.textContent = "Starting Python…";
    const k = await call<{ id: number; python: string; version: string }>("jupyter.start", { path: this.path });
    if (this.closed) return void call("jupyter.stop", { id: k.id }).catch(() => {});
    this.kernel = k.id;
    this.vars.refresh();
    this.state.title = `Python ${k.version} (${k.python})`;
  }

  private send(message: Record<string, unknown>): Promise<unknown> {
    const id = this.kernel;
    const sent = this.sending.then(() => call("jupyter.send", { id, message }));
    this.sending = sent.catch(() => {});
    return sent;
  }

  /** Ask Python about the variables. It answers between cells. */
  private ask<T>(vars: Record<string, unknown>): Promise<T> {
    return new Promise((resolve, reject) => {
      if (this.kernel === null) return reject(new Error("Python isn't running. Run a cell to see its variables."));
      const req = ++this.asked;
      this.asks.set(req, { resolve, reject });
      this.send({ vars, req }).catch((err) => {
        this.asks.delete(req);
        reject(err);
      });
    });
  }

  /** Python and all it knew are gone. */
  private gone() {
    this.widgets?.then((w) => w.reset());
    this.asks.forEach((a) => a.reject(new Error("Python stopped.")));
    this.asks.clear();
    this.vars.clear();
  }

  toggleVars() {
    const show = !this.vars.el.isConnected;
    if (show) this.el.append(this.vars.el);
    else this.vars.el.remove();
    this.varsButton.classList.toggle("on", show);
    this.varsButton.setAttribute("aria-pressed", String(show));
    if (show && this.kernel === null) this.vars.clear();
    else if (show) this.vars.setBusy(!!this.running);
    else if (this.el.isConnected) this.varsButton.focus();
  }

  private async loadWidgets(): Promise<Widgets> {
    const { Widgets } = await import("./notebook-widgets");
    return new Widgets({
      dir: this.dir,
      send: (message) => this.send(message),
      area: (cell) => new OutputArea(this.dir, (id, fallback) => this.widget(id, fallback, cell)),
      busy: (on) => {
        this.callback = on;
        if (this.kernel !== null && !this.running && !this.starting) this.state.textContent = on ? "Running…" : "Python ready";
      },
    });
  }

  /** Where a cell shows a widget: the live one, or `fallback` when Python doesn't have it. */
  private widget(id: string, fallback: HTMLElement, cell: () => string): Shown {
    const el = h("div", { class: "notebook-widget" }, fallback);
    let closed = false;
    let unmount: (() => void) | null = null;
    this.widgets?.then((w) => { if (!closed) unmount = w.mount(el, id, cell); });
    return { el, dispose: () => { closed = true; unmount?.(); } };
  }

  private clearQueue() {
    for (const c of this.queue.splice(0)) c.setCount(c.data.execution_count);
  }

  private halt() {
    this.clearQueue();
    this.running?.cell.setCount(this.running.cell.data.execution_count);
    this.running = null;
  }

  private interrupt() {
    this.clearQueue();
    if (this.kernel === null || (!this.running && !this.callback)) return;
    call("jupyter.interrupt", { id: this.kernel }).catch((err) => this.app.toast(message(err), "error"));
  }

  private async restart() {
    if (this.kernel === null || this.starting) return;
    this.halt();
    this.gone();
    this.state.textContent = "Restarting Python…";
    try {
      await (this.starting = call("jupyter.restart", { id: this.kernel }));
      this.state.textContent = "Python ready";
    } catch (err) {
      this.kernel = null;
      this.state.textContent = "Python not running";
      this.app.toast(message(err), "error");
    }
    this.starting = null;
    if (this.kernel !== null) this.vars.refresh();
    this.next();
  }

  // ----- View -----

  private changed() {
    this.version++;
    this.onChange?.();
  }

  isDirty() { return this.version !== this.savedVersion; }

  text(): string {
    const cells = this.cells.map(({ data }) => {
      if (!data.outputs) return data;
      return { ...data, outputs: data.outputs.map((o) => (typeof o.text === "string" ? { ...o, text: lines(o.text) } : o)) };
    });
    return JSON.stringify({ ...this.nb, cells }, null, 1) + "\n";
  }

  async save(auto?: boolean): Promise<void | false> {
    let version = 0;
    const text = () => ((version = this.version), this.text());
    const mtime = await saveFile(this.path, text, this.mtime, auto);
    if (mtime === false) return false;
    this.mtime = mtime;
    this.savedVersion = version;
    this.onChange?.();
  }

  readonly file: EditableFile = {
    text: () => this.text(),
    mtime: () => this.mtime,
    restore: (text) => {
      if (this.running || this.starting || this.queue.length) throw new Error("its cells are running");
      this.replace(parse(text), this.mtime);
      this.changed();
    },
  };

  /** Show what another program wrote, unless there are edits here or cells to run. */
  private async reload() {
    const { mtime: before } = this;
    const free = () => !this.closed && !this.isDirty() && !this.running && !this.starting && !this.queue.length && this.mtime === before;
    if (!free()) return;
    try {
      const mtime = await call<number | null>("files.mtime", { path: this.path });
      if (mtime === null || mtime === before) return;
      const nb = parse(await call<string>("files.read", { path: this.path }));
      if (free()) this.replace(nb, mtime);
    } catch {} // unreadable just now: keep what is shown
  }

  private replace(nb: Notebook, mtime: number | null) {
    this.nb = nb;
    this.mtime = mtime;
    const old = this.cells;
    const scroll = this.list.scrollTop;
    const focused = this.list.contains(document.activeElement);
    const at = this.active ? old.indexOf(this.active) : 0;
    // Cells that didn't change keep their element, so only the others are drawn again.
    const same = new Map<string, Cell[]>();
    for (const c of old) {
      const key = JSON.stringify(c.data);
      same.set(key, [...(same.get(key) ?? []), c]);
    }
    this.cells = nb.cells.map((c) => same.get(JSON.stringify(c))?.shift() ?? this.makeCell(c));
    arrange(this.list, this.cells.map((c) => c.el));
    for (const c of old) if (!this.cells.includes(c)) this.drop(c);
    this.list.scrollTop = scroll;
    const active = this.active && this.cells.includes(this.active) ? this.active : this.cells[Math.min(at, this.cells.length - 1)];
    if (active) this.select(active);
    else this.active = null;
    if (focused && !this.list.contains(document.activeElement)) active?.focus();
  }

  focus() { this.active?.focus(); }

  dispose() {
    this.closed = true;
    if (current === this) current = null;
    if (views.get(this.path) === this) views.delete(this.path);
    this.unlisten.forEach((f) => f());
    this.cells.forEach((c) => c.close());
    this.asks.clear();
    if (this.kernel !== null) call("jupyter.stop", { id: this.kernel }).catch(() => {});
  }
}

/** The notebook that was used last. */
let current: NotebookView | null = null;

export function init(app: App): void {
  app.addCommand({ id: "notebook.variables", title: "Notebook: show or hide the variables", run: () => {
    if (current?.el.isConnected) current.toggleVars();
    else app.toast("Open a notebook first.");
  } });
  app.addViewer(
    (path) => /\.ipynb$/i.test(path),
    async (path) => {
      const mtime = await call<number | null>("files.mtime", { path });
      const text = await call<string>("files.read", { path });
      // Code cells are Monaco editors, and text cells are Markdown.
      [, render] = await Promise.all([loadMonaco(), loadRenderer()]);
      useRenderer(render);
      return new NotebookView(app, path, parse(text), mtime);
    },
  );
}
