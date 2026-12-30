// The variables of a notebook: a table under the cells, and a viewer for the
// values in it. Python describes them (core/src/jupyter_vars.py) and sends a
// page at a time; nothing here runs the notebook's own code.

import "./notebook-vars.css";
import { ask as confirm } from "./dialog";
import { icon, iconButton } from "./icons";
import { h, type App } from "./types";

interface Info {
  type: string;
  shape: number[] | null;
  unit: string;
  value: string;
  view: "text" | "tree" | "grid" | "image";
}
type Row = Info & { name: string };
type Part = Info & { label: string };
type Cell = string | { missing: string };
interface Grid {
  /** Rows that pass the filters, and all rows. */
  rows: number;
  total: number;
  width: number;
  offset: number;
  left: number;
  /** The sizes of an array's first axes, and which part of them is shown. */
  lead: number[];
  at: number[];
  index: string[];
  columns: { name: string; type: string; number: boolean }[];
  cells: Cell[][];
}
type Opened = Info & { grid?: Grid; children?: Part[]; count?: number; text?: string; image?: string };

/** A variable's name, then the number of a part in it each time. */
type Path = [string, ...number[]];
interface Query {
  offset?: number;
  left?: number;
  at?: number[];
  sort?: [number, boolean] | null;
  filters?: Record<number, string>;
}

const ROWS = 100;
const COLUMNS = 50;
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

function size({ shape, unit }: Info): string {
  if (!shape) return "";
  if (!unit) return shape.map((n) => n.toLocaleString()).join(" × ");
  return `${shape[0].toLocaleString()} ${shape[0] === 1 ? unit.replace(/s$/, "") : unit}`;
}

export class Variables {
  readonly el: HTMLElement;
  private title = h("h3", {});
  private about = h("span", { class: "notebook-vars-about" });
  private state = h("span", { class: "notebook-vars-state", role: "status" });
  private filter = h("input", { type: "search", placeholder: "Filter", "aria-label": "Filter the variables", oninput: () => this.drawTable() });
  private back = iconButton("chevron", "Back to all variables (Esc)", () => this.up(), "notebook-vars-back");
  private copyButton = iconButton("copy", "Copy", () => this.viewed && this.copy(this.viewed.path, this.viewed.query));
  private deleteButton = iconButton("trash", "Delete this variable", () => this.viewed && this.remove(this.viewed.path[0]));
  private body = h("div", { class: "notebook-vars-body" });

  private rows: Row[] = [];
  private cut = false;
  private sort: { by: "name" | "type" | "size" | "value"; down: boolean } = { by: "name", down: false };
  /** What the viewer shows. */
  private viewed: { path: Path; labels: string[]; query: Query; open: Set<string>; drawn?: string } | null = null;
  private asked = 0;
  private timer = 0;
  private busy = false;

  /** `send` asks Python; the answer waits until no cell runs. */
  constructor(private app: App, private send: <T>(question: Record<string, unknown>) => Promise<T>, close: () => void) {
    const grip = h("div", { class: "grip horizontal" });
    this.el = h("section", { class: "notebook-vars", "aria-label": "Variables", tabIndex: -1 },
      grip,
      h("header", { class: "bar" }, this.back, this.title, this.about, this.state, this.filter, this.copyButton, this.deleteButton,
        iconButton("x", "Close the variables", close)),
      this.body);
    grip.onpointerdown = (e) => {
      grip.setPointerCapture(e.pointerId);
      const start = e.clientY + this.el.offsetHeight;
      grip.onpointermove = (m) => (this.el.style.height = `${Math.max(90, Math.min(this.el.parentElement!.offsetHeight - 120, start - m.clientY))}px`);
      grip.onlostpointercapture = () => (grip.onpointermove = null);
    };
    this.el.addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || !this.viewed) return;
      e.stopPropagation();
      this.up();
    });
    this.head();
  }

  /** The values may have changed. */
  refresh() {
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => { if (!this.busy && this.el.isConnected) void this.load(); }, 60);
  }

  setBusy(busy: boolean) {
    this.busy = busy;
    this.state.textContent = busy ? "Updates when the cell finishes" : "";
    this.body.classList.toggle("busy", busy);
    if (!busy) this.refresh();
  }

  /** Python isn't running, so there are no variables. */
  clear() {
    this.asked++;
    this.rows = [];
    this.viewed = null;
    this.setBusy(false);
    clearTimeout(this.timer);
    this.head();
    this.note("Python isn't running. Run a cell to see its variables.");
  }

  private note(text: string) {
    this.body.replaceChildren(h("p", { class: "notebook-note" }, text));
    if (this.viewed) this.viewed.drawn = undefined;
  }

  private head() {
    const v = this.viewed;
    this.title.textContent = v ? v.labels.join(" › ") : "Variables";
    this.back.hidden = this.copyButton.hidden = !v;
    this.deleteButton.hidden = v?.path.length !== 1;
    this.filter.hidden = !!v;
    this.about.textContent = v ? "" : this.rows.length ? String(this.rows.length) : "";
  }

  /** Returns whether it worked, or doesn't matter any more. */
  private async load(): Promise<boolean> {
    const asked = ++this.asked;
    const v = this.viewed;
    // Say why nothing happens when the answer has to wait.
    const slow = window.setTimeout(() => { if (asked === this.asked) this.state.textContent = this.busy ? "Python is busy. This shows when the cell finishes" : "Loading…"; }, 250);
    try {
      const answer = await this.send<any>(v ? { do: "open", path: v.path, ...v.query } : { do: "list" });
      if (asked !== this.asked) return true;
      if (v) this.drawValue(answer);
      else {
        Object.assign(this, { rows: answer.rows, cut: answer.cut });
        this.drawTable();
      }
      return true;
    } catch (err) {
      if (asked !== this.asked) return true;
      if (v?.drawn) this.app.toast(message(err), "error"); // the rows from before stay
      else this.note(message(err));
      return false;
    } finally {
      clearTimeout(slow);
      if (asked === this.asked && !this.busy) this.state.textContent = "";
    }
  }

  // ---------- The table ----------

  private drawTable() {
    if (this.viewed) return;
    this.head();
    const wanted = this.filter.value.trim().toLowerCase();
    const { by, down } = this.sort;
    const key = (r: Row) => (by === "size" ? (r.shape ?? [-1]).reduce((a, b) => a * b, 1) : by === "type" ? r.type : by === "value" ? r.value : r.name);
    const rows = this.rows
      .filter((r) => r.name.toLowerCase().includes(wanted) || r.type.toLowerCase().includes(wanted))
      .sort((a, b) => {
        const [x, y] = [key(a), key(b)];
        const order = typeof x === "number" ? x - (y as number) : x.localeCompare(y as string, undefined, { numeric: true });
        return (down ? -order : order) || a.name.localeCompare(b.name);
      });
    if (!this.rows.length) return this.note("No variables yet. They appear here when a cell sets one.");
    if (!rows.length) return this.note("No variable has this name or type.");
    const heading = (name: typeof by, text: string) =>
      h("th", { "aria-sort": by === name ? (down ? "descending" : "ascending") : "none" },
        h("button", { class: "flat", onclick: () => { this.sort = { by: name, down: by === name && !down }; this.drawTable(); this.focus(`th:nth-child(${["name", "type", "size", "value"].indexOf(name) + 1}) button`); } },
          text, ...(by === name ? [icon(down ? "down" : "up", 12)] : [])));
    const scroll = this.body.scrollTop;
    const focused = this.body.contains(document.activeElement) ? (document.activeElement as HTMLElement).dataset.key : undefined;
    const table = h("table", { class: "notebook-vars-table" },
      h("thead", {}, h("tr", {}, heading("name", "Name"), heading("type", "Type"), heading("size", "Size"), heading("value", "Value"), h("th", {}))),
      h("tbody", {}, ...rows.map((r) => this.row(r))));
    table.onkeydown = (e) => {
      const step = { ArrowDown: "nextElementSibling", ArrowUp: "previousElementSibling" }[e.key] as "nextElementSibling" | undefined;
      const to = step && (e.target as HTMLElement).closest("tbody tr")?.[step];
      if (!to) return;
      e.preventDefault();
      to.querySelector("button")?.focus();
    };
    this.body.replaceChildren(table, ...(this.cut ? [h("p", { class: "notebook-note" }, "There are more variables than fit here, or they took too long to read.")] : []));
    this.body.scrollTop = scroll;
    if (focused) this.focus(`[data-key="${CSS.escape(focused)}"]`);
  }

  private row(r: Row): HTMLElement {
    const open = () => this.open([r.name], [r.name]);
    const name = h("button", { class: "flat", onclick: open }, r.name);
    name.dataset.key = r.name;
    const row = h("tr", { ondblclick: open },
      h("td", {}, name),
      h("td", { title: r.type }, r.type),
      h("td", {}, size(r)),
      h("td", { class: "value", title: r.value, onclick: open }, r.value),
      h("td", {}, h("span", {},
        iconButton("copy", `Copy ${r.name}`, () => this.copy([r.name], {})),
        iconButton("trash", `Delete ${r.name}`, () => this.remove(r.name)))));
    return row;
  }

  private focus(selector: string) {
    this.body.querySelector<HTMLElement>(selector)?.focus();
  }

  // ---------- One value ----------

  private open(path: Path, labels: string[]) {
    this.viewed = { path, labels, query: {}, open: new Set() };
    this.head();
    this.note("");
    this.back.focus();
    void this.load();
  }

  private up() {
    const name = this.viewed?.path[0];
    this.viewed = null;
    this.drawTable();
    if (name) this.focus(`[data-key="${CSS.escape(name)}"]`);
    void this.load();
  }

  private async change(query: Query) {
    const v = this.viewed!;
    const before = v.query;
    v.query = { ...before, ...query };
    if (!(await this.load())) v.query = before;
  }

  private drawValue(o: Opened) {
    const v = this.viewed!;
    this.about.textContent = [o.type, size(o)].filter(Boolean).join(", ");
    if (o.grid) return this.drawGrid(o.grid);
    v.drawn = undefined;
    const scroll = this.body.scrollTop;
    if (o.children) this.body.replaceChildren(this.parts(v.path, v.labels, o.children, o.count ?? 0, 0));
    else if (o.image) this.body.replaceChildren(h("img", { src: `data:image/png;base64,${o.image}`, alt: v.labels.join(" › ") }));
    else this.body.replaceChildren(...this.text(v.path, o.text ?? "", o.count ?? 0));
    this.body.scrollTop = scroll;
  }

  private text(path: Path, start: string, count: number): HTMLElement[] {
    const pre = h("pre", { class: "notebook-text" }, start);
    let length = [...start].length; // Python counts characters, not UTF-16 units
    if (length >= count) return [pre];
    const more = h("button", { class: "flat", onclick: () => this.more(more, async () => {
      const { text = "" } = await this.send<Opened>({ do: "open", path, offset: length });
      pre.append(text);
      length += [...text].length;
      if (!text || length >= count) more.remove();
    }) }, "Show more");
    return [pre, more];
  }

  private async more(button: HTMLButtonElement, load: () => Promise<void>) {
    button.disabled = true;
    try {
      await load();
    } catch (err) {
      this.app.toast(message(err), "error");
    }
    button.disabled = false;
    if (!this.el.contains(document.activeElement)) this.el.focus(); // the button has gone, and Esc should still work
  }

  /** The parts of a list, a dict or an object, as a tree. */
  private parts(path: Path, labels: string[], first: Part[], count: number, depth: number): HTMLElement {
    const box = h("div", { class: "notebook-vars-parts", role: "group" });
    let shown = 0;
    const add = (parts: Part[]) => {
      box.append(...parts.map((p, i) => this.part([...path, shown + i], [...labels, p.label], p, depth)));
      shown += parts.length;
      if (shown < count && parts.length) box.append(more);
    };
    const more = h("button", { class: "flat", onclick: () => this.more(more, async () => {
      add((await this.send<Opened>({ do: "open", path, offset: shown })).children ?? []);
      more.textContent = label();
      if (shown >= count) more.remove();
    }) });
    const label = () => `Show more (${(count - shown).toLocaleString()} left)`;
    add(first);
    more.textContent = label();
    if (!count) box.append(h("p", { class: "notebook-note" }, "Empty"));
    return box;
  }

  private part(path: Path, labels: string[], p: Part, depth: number): HTMLElement {
    const v = this.viewed!;
    const tree = p.view === "tree" && p.shape?.[0] !== 0;
    const key = path.join("/");
    const row = h("button", { class: "row", title: `${p.type}\n${p.value}` },
      tree ? icon("chevron", 12) : h("span", { class: "notebook-vars-leaf" }),
      h("span", { class: "name" }, p.label), h("span", { class: "value" }, p.value), h("small", {}, [p.type, size(p)].filter(Boolean).join(", ")));
    row.style.paddingLeft = `${8 + depth * 16}px`;
    const el = h("div", {}, row);
    if (!tree) {
      row.onclick = () => this.open(path, labels);
      return el;
    }
    let kids: HTMLElement | null = null;
    const toggle = async () => {
      const open = row.getAttribute("aria-expanded") !== "true";
      row.setAttribute("aria-expanded", String(open));
      if (open) v.open.add(key);
      else v.open.delete(key);
      if (kids) kids.hidden = !open;
      if (!open || kids) return;
      try {
        const o = await this.send<Opened>({ do: "open", path });
        el.append((kids = this.parts(path, labels, o.children ?? [], o.count ?? 0, depth + 1)));
        kids.hidden = row.getAttribute("aria-expanded") !== "true";
      } catch (err) {
        row.setAttribute("aria-expanded", "false");
        v.open.delete(key);
        this.app.toast(message(err), "error");
      }
    };
    row.setAttribute("aria-expanded", "false");
    row.onclick = toggle;
    if (v.open.has(key)) void toggle();
    return el;
  }

  private drawGrid(g: Grid) {
    const v = this.viewed!;
    v.query.offset = g.offset;
    v.query.left = g.left;
    // The headings stay while only the rows change, so that a filter keeps the keyboard.
    const drawn = JSON.stringify([g.columns, g.left, g.lead]);
    if (v.drawn !== drawn) {
      this.body.replaceChildren(
        h("div", { class: "notebook-grid", tabIndex: 0 },
          h("table", {}, h("thead", {}, h("tr", {}, h("th", {}), ...g.columns.map((c, i) => this.column(c, g.left + i)))), h("tbody", {}))),
        h("footer", { class: "bar" }));
      v.drawn = drawn;
    }
    const [sorted, down] = v.query.sort ?? [-1, false];
    this.body.querySelectorAll("th[data-column]").forEach((th) => {
      const on = Number((th as HTMLElement).dataset.column) === sorted;
      th.setAttribute("aria-sort", on ? (down ? "descending" : "ascending") : "none");
      th.querySelector("button .icon")?.remove();
      if (on) th.querySelector("button")!.append(icon(down ? "down" : "up", 12));
    });
    this.body.querySelector("tbody")!.replaceChildren(...g.cells.map((cells, i) =>
      h("tr", {}, h("th", { title: g.index[i] }, g.index[i]), ...cells.map((c, j) =>
        typeof c === "string"
          ? h("td", { class: g.columns[j].number ? "number" : "", title: c }, c)
          : h("td", { class: "missing" }, c.missing)))));
    const n = (x: number) => x.toLocaleString();
    const pager = (what: "row" | "column", from: number, step: number, count: number, more: string, go: (to: number) => void) => [
      iconButton("chevron", `Previous ${what}s`, () => go(from - step), "notebook-vars-back"),
      h("span", {}, count ? `${what === "row" ? "Rows" : "Columns"} ${n(from + 1)}–${n(Math.min(count, from + step))} of ${n(count)}${more}` : `No ${what}s${more}`),
      iconButton("chevron", `Next ${what}s`, () => go(from + step)),
    ];
    const rows = pager("row", g.offset, ROWS, g.rows, g.rows < g.total ? `, filtered from ${n(g.total)}` : "", (offset) => this.page({ offset }));
    const columns = g.width > COLUMNS ? pager("column", g.left, COLUMNS, g.width, "", (left) => void this.change({ left })) : [];
    for (const [[previous, , next], from, step, count] of [[rows, g.offset, ROWS, g.rows], [columns, g.left, COLUMNS, g.width]] as [HTMLElement[], number, number, number][]) {
      if (previous) (previous as HTMLButtonElement).disabled = from === 0;
      if (next) (next as HTMLButtonElement).disabled = from + step >= count;
    }
    const axes = g.lead.map((length, i) => {
      const input = h("input", { type: "number", min: "0", max: String(length - 1), value: String(g.at[i]) });
      input.onchange = () => void this.change({ at: g.at.map((a, j) => (i === j ? input.valueAsNumber || 0 : a)), offset: 0 });
      return h("label", {}, `Axis ${i}`, input);
    });
    const foot = this.body.querySelector("footer")!;
    const focused = [...foot.querySelectorAll("button, input")].indexOf(document.activeElement!);
    foot.replaceChildren(...rows, ...columns, ...axes);
    if (focused >= 0) foot.querySelectorAll<HTMLElement>("button, input")[focused]?.focus();
  }

  private page(query: Query) {
    this.body.querySelector(".notebook-grid")?.scrollTo({ top: 0 });
    void this.change(query);
  }

  private column(c: Grid["columns"][number], j: number): HTMLElement {
    const v = this.viewed!;
    let timer = 0;
    const filter = h("input", { type: "search", placeholder: c.number ? "> 5" : "Filter", value: v.query.filters?.[j] ?? "", "aria-label": `Filter ${c.name}`,
      title: "Text to look for, or a comparison such as > 5, <= 10, = Oslo or != 0" });
    filter.oninput = () => {
      clearTimeout(timer);
      timer = window.setTimeout(() => { if (this.viewed === v) this.page({ filters: { ...v.query.filters, [j]: filter.value }, offset: 0 }); }, 300);
    };
    const th = h("th", { class: c.number ? "number" : "" },
      h("button", { class: "flat", title: `Sort by ${c.name}`, onclick: () => {
        const [by, down] = v.query.sort ?? [-1, false];
        this.page({ sort: by !== j ? [j, false] : down ? null : [j, true], offset: 0 }); // up, down, as it was
      } }, h("span", {}, c.name)),
      h("small", {}, c.type), filter);
    th.dataset.column = String(j);
    return th;
  }

  // ---------- Actions ----------

  private async copy(path: Path, query: Query) {
    try {
      const answer = this.send<{ text: string; cut: boolean }>({ do: "copy", path, ...query });
      // WebKit lets a click copy only when the clipboard is asked for at once, so it gets a promise.
      const [{ cut }] = await Promise.all([answer, navigator.clipboard.write([
        new ClipboardItem({ "text/plain": answer.then(({ text }) => new Blob([text], { type: "text/plain" })) }),
      ])]);
      this.app.toast(cut ? "Copied the first part. All of it is too much for the clipboard." : "Copied.");
    } catch (err) {
      this.app.toast(`Couldn't copy. ${message(err)}`, "error");
    }
  }

  private async remove(name: string) {
    if (!(await confirm(`Delete the variable ${name}? Cells that use it will need it to be set again.`, "Delete"))) return;
    try {
      await this.send({ do: "delete", name });
    } catch (err) {
      this.app.toast(message(err), "error");
    }
    if (this.viewed?.path[0] === name) this.up();
    else void this.load();
  }
}
