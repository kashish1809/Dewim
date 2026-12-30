// Widgets (ipywidgets) in notebooks: sliders, buttons, progress bars and so on,
// drawn by Dewim itself. Python keeps a model of each widget, and both sides
// send each other what changed (the Jupyter widget messages, version 2).
// core/src/jupyter_widgets.py is the other end. Widgets that bring their own
// JavaScript aren't loaded; a note takes their place.

import "./notebook-widgets.css";
import { safeHtml, typeset } from "./markdown-render";
import { append, type Output, type OutputArea, type Shown } from "./notebook-outputs";
import { icon, type IconName } from "./icons";
import { h } from "./types";

type State = Record<string, any>;

/** A message about a widget: a new one, a change, the end, or "Python is done with your message". */
export interface CommEvent {
  kind: "open" | "msg" | "close" | "done";
  comm: string;
  data?: { method?: string; state?: State; buffer_paths?: (string | number)[][] };
  /** Files and images in base64; `buffer_paths` says where in the state they go. */
  buffers?: string[];
}

/** What the notebook does for its widgets. */
export interface Host {
  dir: string;
  send(message: State): Promise<unknown>;
  area(cell: () => string): OutputArea;
  /** Whether Python is working on something a widget sent. */
  busy(on: boolean): void;
}

/** Everything a view has to undo when it goes away. `cell` is where its callbacks print. */
class Scope {
  private offs: (() => void)[] = [];
  constructor(readonly cell: () => string, readonly depth = 0) {}
  add(off: () => void) { this.offs.push(off); }
  child() { return new Scope(this.cell, this.depth + 1); }
  dispose() { this.offs.splice(0).forEach((f) => f()); }
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

class Model {
  readonly els = new Set<HTMLElement>();
  readonly areas = new Set<OutputArea>();
  readonly scope = new Scope(() => "");
  private readonly watchers = new Set<(changed: State) => void>();
  private pending: State = {};
  private waiting = false;
  private cell = "";

  constructor(readonly id: string, readonly state: State, private readonly send: (data: State, cell: string, buffers?: string[]) => void) {}

  watch(f: (changed: State) => void, scope: Scope) {
    this.watchers.add(f);
    scope.add(() => this.watchers.delete(f));
  }

  get shown() { return this.els.size > 0; }

  /** Someone used the widget. One change is on its way at a time; meanwhile only the latest is kept. */
  set(patch: State, cell: string) {
    this.apply(patch);
    Object.assign(this.pending, patch);
    this.cell = cell;
    this.flush();
  }

  /** Python changed the widget. What was changed here in the meantime is newer, and Python hears of it next. */
  update(patch: State) {
    this.apply(Object.fromEntries(Object.entries(patch).filter(([k]) => !(k in this.pending))));
  }

  /** Something that isn't a change, such as a click. Changes made before it go first. */
  event(content: State) {
    this.waiting = false;
    this.flush();
    this.send({ method: "custom", content }, this.cell);
  }

  click(cell: string) {
    this.cell = cell;
    this.event({ event: "click" });
  }

  submit(cell: string) {
    this.cell = cell;
    this.event({ event: "submit" });
  }

  upload(value: State[], buffers: string[], cell: string) {
    this.send({ method: "update", state: { value }, buffer_paths: buffers.map((_, i) => ["value", i, "content"]) }, cell, buffers);
  }

  done() {
    this.waiting = false;
    this.flush();
  }

  private apply(patch: State) {
    Object.assign(this.state, patch);
    for (const f of [...this.watchers]) f(patch);
  }

  private flush() {
    if (this.waiting || !Object.keys(this.pending).length) return;
    const state = this.pending;
    this.pending = {};
    this.waiting = true;
    this.send({ method: "update", state, buffer_paths: [] }, this.cell);
  }
}

export class Widgets {
  private models = new Map<string, Model>();
  /** Where cells show a widget, with what to show there without Python. */
  private mounts = new Set<{ el: HTMLElement; fallback: Node[]; scope: Scope }>();
  private sent = 0;
  private busyTimer = 0;

  constructor(readonly host: Host) {}

  handle(e: CommEvent) {
    const model = this.models.get(e.comm);
    if (e.kind === "done") {
      this.sent = Math.max(0, this.sent - 1);
      this.showBusy();
      model?.done();
    } else if (e.kind === "close") {
      if (model) this.close(model);
    } else {
      const state = e.data?.state;
      if (!state) return; // a custom message, which none of these widgets listens for
      e.data!.buffer_paths?.forEach((path, i) => put(state, path, { base64: e.buffers?.[i] ?? "" }));
      if (e.kind === "open") this.open(e.comm, state);
      else if (model && supported(model.state)) model.update(state);
    }
  }

  private open(id: string, state: State) {
    // The data of a widget that can't be shown is only a burden.
    const kept = supported(state) ? state : { _model_name: state._model_name, _model_module: state._model_module };
    const model = new Model(id, kept, (data, cell, buffers) => this.send(id, data, cell, buffers));
    this.models.set(id, model);
    if (state._model_name === "LinkModel" || state._model_name === "DirectionalLinkModel") this.link(model);
  }

  private send(comm: string, data: State, cell: string, buffers: string[] = []) {
    this.sent++;
    this.showBusy();
    this.host.send({ comm, data, cell, buffers }).catch(() => {}); // Python has stopped, and the notebook says so
  }

  private showBusy() {
    clearTimeout(this.busyTimer);
    if (this.sent) this.busyTimer = window.setTimeout(() => this.host.busy(true), 300);
    else this.host.busy(false);
  }

  private close(model: Model) {
    this.models.delete(model.id);
    model.scope.dispose();
    model.els.forEach((el) => el.remove());
  }

  /** Python is gone, and with it every widget. */
  reset() {
    for (const { el, fallback, scope } of this.mounts) {
      scope.dispose();
      el.replaceChildren(...fallback);
    }
    this.mounts.clear();
    this.models.forEach((m) => m.scope.dispose());
    this.models.clear();
    this.sent = 0;
    this.showBusy();
  }

  /** Show a widget in a cell. Returns null when there's no such widget. */
  mount(el: HTMLElement, id: string, cell: () => string): (() => void) | null {
    const model = this.models.get(id);
    if (!model) return null;
    const mount = { el, fallback: [...el.childNodes], scope: new Scope(cell) };
    el.replaceChildren(this.view(model, mount.scope));
    this.mounts.add(mount);
    return () => {
      this.mounts.delete(mount);
      mount.scope.dispose();
    };
  }

  /** Output that goes to an Output widget instead of its cell. */
  output(id: string, out: Output, clear: boolean) {
    const model = this.models.get(id);
    if (!model) return;
    if (clear) this.clear(id);
    const grown = append(model.state.outputs, out);
    model.areas.forEach((a) => a.added(grown, out));
  }

  clear(id: string) {
    const model = this.models.get(id);
    if (!model) return;
    model.state.outputs = [];
    model.areas.forEach((a) => a.draw([]));
  }

  updateDisplay(displayId: string, out: Output) {
    this.models.forEach((m) => m.areas.forEach((a) => a.update(m.state.outputs, displayId, out)));
  }

  /** The widget that a value such as "IPY_MODEL_1234" stands for. */
  private ref(value: unknown): Model | undefined {
    return typeof value === "string" ? this.models.get(value.replace(/^IPY_MODEL_/, "")) : undefined;
  }

  /** jslink and jsdlink: two values that stay the same without asking Python. */
  private link(link: Model) {
    const [a, from] = link.state.source ?? [];
    const [b, to] = link.state.target ?? [];
    const source = this.ref(a);
    const target = this.ref(b);
    if (!source || !target) return;
    const follow = (one: Model, name: string, other: Model, otherName: string) => (changed: State) => {
      if (name in changed && !same(one.state[name], other.state[otherName])) other.set({ [otherName]: one.state[name] }, "");
    };
    const forward = follow(source, from, target, to);
    source.watch(forward, link.scope);
    if (link.state._model_name === "LinkModel") target.watch(follow(target, to, source, from), link.scope);
    forward(source.state);
  }

  /** Call `f` with the state of a widget's layout or style, now and after every change. */
  follow(model: Model, name: "layout" | "style", scope: Scope, f: (state: State) => void) {
    let inner = scope.child();
    const start = () => {
      inner.dispose();
      inner = scope.child();
      const other = this.ref(model.state[name]);
      if (!other) return;
      other.watch(() => f(other.state), inner);
      f(other.state);
    };
    scope.add(() => inner.dispose());
    model.watch((changed) => { if (name in changed) start(); }, scope);
    start();
  }

  view(model: Model, scope: Scope): HTMLElement {
    const build = supported(model.state) && scope.depth < 40 ? VIEWS[model.state._model_name] : undefined;
    const el = build ? build(model, scope, this) : note(model.state);
    el.classList.add("widget");
    this.follow(model, "layout", scope, (layout) => {
      for (const name of LAYOUT) el.style.setProperty(name, layout[name.replace(/-/g, "_")] ?? "");
    });
    draw(model, scope, (s) => { if (typeof s.tooltip === "string") el.title = s.tooltip; });
    model.els.add(el);
    scope.add(() => model.els.delete(el));
    return el;
  }

  /** The views of a box's children, which stay as they are when others come and go. */
  children(model: Model, scope: Scope, place: (els: HTMLElement[]) => void) {
    let shown = new Map<string, { el: HTMLElement; scope: Scope }>();
    scope.add(() => shown.forEach((c) => c.scope.dispose()));
    draw(model, scope, (s) => {
      const next: typeof shown = new Map();
      const els = (s.children as unknown[]).flatMap((value, i) => {
        const child = this.ref(value);
        if (!child) return [];
        const key = `${child.id}:${next.has(`${child.id}:0`) ? i : 0}`;
        let c = shown.get(key);
        shown.delete(key);
        if (!c) {
          const inner = scope.child();
          c = { el: this.view(child, inner), scope: inner };
        }
        next.set(key, c);
        return [c.el];
      });
      shown.forEach((c) => c.scope.dispose());
      shown = next;
      place(els);
    }, ["children"]);
  }
}

function put(state: any, path: (string | number)[], value: unknown) {
  const last = path[path.length - 1];
  for (const key of path.slice(0, -1)) state = state?.[key];
  if (state) state[last] = value;
}

/** Run `f` now, and again whenever one of these values changes (any of them, without `names`). */
function draw(model: Model, scope: Scope, f: (state: State) => void, names?: string[]) {
  f(model.state);
  model.watch((changed) => { if (!names || names.some((n) => n in changed)) f(model.state); }, scope);
}

const LAYOUT = [
  "align-content", "align-items", "align-self", "border-top", "border-right", "border-bottom", "border-left", "bottom", "display",
  "flex", "flex-flow", "grid-area", "grid-auto-columns", "grid-auto-flow", "grid-auto-rows", "grid-column", "grid-gap", "grid-row",
  "grid-template-areas", "grid-template-columns", "grid-template-rows", "height", "justify-content", "justify-items", "left", "margin",
  "max-height", "max-width", "min-height", "min-width", "object-fit", "object-position", "order", "overflow", "padding", "right", "top",
  "visibility", "width",
];

// ---------- Parts ----------

/** A control with its description on the left. */
function row(m: Model, s: Scope, w: Widgets, ...parts: HTMLElement[]) {
  const label = h("span", { class: "widget-label" });
  describe(m, s, w, label);
  // A click on the description goes to the field, when there is one.
  const field = parts.length === 1 && parts[0].matches("input, select, textarea");
  return h(field ? "label" : "div", { class: "widget-row" }, label, ...parts);
}

function describe(m: Model, s: Scope, w: Widgets, label: HTMLElement) {
  draw(m, s, (state) => {
    label.hidden = !state.description;
    label.title = state.description ?? "";
    richText(label, state.description ?? "", !!state.description_allow_html, w.host.dir);
  }, ["description", "description_allow_html"]);
  w.follow(m, "style", s, (style) => {
    const width = style.description_width;
    label.style.width = width === "initial" ? "auto" : width ?? "";
    textStyle(label, style);
  });
}

function richText(el: HTMLElement, text: string, html: boolean, dir: string) {
  el.replaceChildren(html ? safeHtml(text, dir, true) : text);
  if (text.includes("$") || text.includes("\\(")) typeset(el);
}

function textStyle(el: HTMLElement, style: State) {
  for (const name of ["font-family", "font-size", "font-style", "font-variant", "font-weight", "text-decoration"]) {
    el.style.setProperty(name, style[name.replace(/-/g, "_")] ?? "");
  }
  el.style.color = style.text_color ?? "";
  el.style.background = style.background ?? "";
}

/** Names of Font Awesome icons that Dewim has an icon for. */
const ICONS: Record<string, IconName> = {
  check: "check", plus: "plus", minus: "minus", times: "x", close: "x", xmark: "x", trash: "trash", play: "play", pause: "pause", stop: "stop",
  refresh: "refresh", rotate: "refresh", sync: "refresh", undo: "undo", repeat: "redo", redo: "redo", search: "search", upload: "push",
  download: "pull", file: "file", folder: "folder", image: "image", table: "table", code: "code", gear: "settings", cog: "settings",
  "arrow-up": "up", "arrow-down": "down", lock: "lock", terminal: "terminal", bug: "bug",
};

function face(button: HTMLElement, text: string, iconName: string) {
  const name = ICONS[(iconName ?? "").replace(/^fa-/, "")];
  button.replaceChildren(...(name ? [icon(name, 14)] : []), ...(text ? [text] : []));
}

function buttonStyle(m: Model, s: Scope, w: Widgets, button: HTMLButtonElement) {
  draw(m, s, (state) => {
    button.dataset.look = state.button_style || "";
    button.disabled = !!state.disabled;
  });
  w.follow(m, "style", s, (style) => {
    textStyle(button, style);
    if (style.button_color) button.style.background = style.button_color;
  });
}

const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));

/** A number the way Python's readout_format asks for it, such as ".2f", ".3g", "d" or ",.1%". */
function format(v: number, spec: string): string {
  const m = /^([+ ]?)(,?)(?:\.(\d+))?(~?)([a-z%]?)$/.exec(spec ?? "");
  if (!m || !Number.isFinite(v)) return String(v);
  const [, sign, comma, digits, , type] = m;
  const n = digits === undefined ? 6 : Number(digits);
  let text =
    type === "f" ? v.toFixed(n)
    : type === "e" ? v.toExponential(n)
    : type === "%" ? (v * 100).toFixed(n) + "%"
    : type === "d" ? Math.round(v).toString()
    : digits === undefined ? String(v)
    : v.toPrecision(Math.max(1, n)).replace(/(\.\d*?)0+(?=e|$)/, "$1").replace(/\.(?=e|$)/, "");
  if (comma) text = text.replace(/^-?\d+/, (d) => d.replace(/\B(?=(\d{3})+$)/g, ","));
  return sign && v >= 0 ? sign + text : text;
}

const numbersIn = (text: string) => (text.replace(/(\d),(?=\d{3})/g, "$1").match(/-?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?/gi) ?? []).map(Number);

// ---------- Sliders ----------

const slider = (kind: { int?: boolean; log?: boolean; range?: boolean } = {}): Build => (m, s, w) => {
  const input = () => h("input", { type: "range" });
  const inputs = kind.range ? [input(), input()] : [input()];
  const track = h("span", { class: "widget-track" }, ...inputs);
  const readout = h("input", { class: "widget-readout", "aria-label": "Value" });
  const box = row(m, s, w, track, readout);
  const base = () => m.state.base ?? 10;
  const toPosition = (v: number) => (kind.log ? Math.log(v) / Math.log(base()) : v);
  const toValue = (p: number) => (kind.log ? Number((base() ** p).toPrecision(12)) : p);
  const values = (): number[] => (kind.range ? m.state.value : [m.state.value]);
  const show = (list: number[]) => {
    const { min, max } = m.state;
    const percent = (v: number) => `${max > min ? clamp(((toPosition(v) - min) / (max - min)) * 100, 0, 100) : 0}%`;
    track.style.setProperty("--from", kind.range ? percent(list[0]) : "0%");
    track.style.setProperty("--to", percent(list[list.length - 1]));
    readout.value = list.map((v) => format(v, m.state.readout_format)).join(" – ");
    readout.size = Math.max(4, readout.value.length);
  };
  const save = (list: number[]) => {
    if (!same(list, values())) m.set({ value: kind.range ? list : list[0] }, s.cell());
  };
  inputs.forEach((el, i) => {
    const read = () => {
      if (kind.range && inputs[0].valueAsNumber > inputs[1].valueAsNumber) el.value = inputs[1 - i].value; // the handles can't pass each other
      return inputs.map((n) => toValue(n.valueAsNumber));
    };
    el.oninput = () => {
      const list = read();
      if (m.state.continuous_update) save(list);
      show(list);
    };
    el.onchange = () => save(read());
  });
  readout.onchange = () => {
    const { min, max } = m.state;
    const typed = numbersIn(readout.value).slice(0, inputs.length)
      .map((v) => clamp(kind.int ? Math.round(v) : v, toValue(min), toValue(max))).sort((a, b) => a - b);
    if (typed.length === inputs.length) save(typed);
    show(values());
  };
  draw(m, s, (state) => {
    inputs.forEach((el, i) => {
      el.min = String(state.min);
      el.max = String(state.max);
      el.step = state.step ? String(state.step) : "any";
      el.disabled = !!state.disabled;
      el.setAttribute("aria-label", kind.range ? (i ? "Highest value" : "Lowest value") : state.description || "Value");
      const position = String(toPosition(values()[i]));
      if (el.value !== position) el.value = position;
    });
    readout.hidden = !state.readout;
    readout.disabled = !!state.disabled;
    track.classList.toggle("vertical", state.orientation === "vertical");
    box.classList.toggle("vertical", state.orientation === "vertical");
    show(values());
  });
  w.follow(m, "style", s, (style) => track.style.setProperty("--handle", style.handle_color ?? ""));
  return box;
};

/** A slider over a list of options. */
const optionSlider = (range: boolean): Build => (m, s, w) => {
  const inputs = (range ? [0, 1] : [0]).map(() => h("input", { type: "range", min: "0", step: "1" }));
  const track = h("span", { class: "widget-track" }, ...inputs);
  const readout = h("span", { class: "widget-readout" });
  const box = row(m, s, w, track, readout);
  const show = (list: number[]) => {
    const labels: string[] = m.state._options_labels;
    const percent = (i: number) => `${labels.length > 1 ? (i / (labels.length - 1)) * 100 : 0}%`;
    track.style.setProperty("--from", range ? percent(list[0]) : "0%");
    track.style.setProperty("--to", percent(list[list.length - 1]));
    readout.textContent = [...new Set(list)].map((i) => labels[i] ?? "").join(" – ");
    inputs.forEach((el, i) => el.setAttribute("aria-valuetext", labels[list[i]] ?? ""));
  };
  const save = (list: number[]) => m.set({ index: range ? list : list[0] }, s.cell());
  inputs.forEach((el, i) => {
    el.oninput = () => {
      if (range && inputs[0].valueAsNumber > inputs[1].valueAsNumber) el.value = inputs[1 - i].value;
      const list = inputs.map((n) => n.valueAsNumber);
      if (m.state.continuous_update) save(list);
      show(list);
    };
    el.onchange = () => { if (!m.state.continuous_update) save(inputs.map((n) => n.valueAsNumber)); };
  });
  draw(m, s, (state) => {
    const list: number[] = range ? state.index ?? [0, 0] : [state.index ?? 0];
    inputs.forEach((el, i) => {
      el.max = String(Math.max(0, state._options_labels.length - 1));
      el.disabled = !!state.disabled;
      el.setAttribute("aria-label", state.description || "Value");
      el.value = String(list[i] ?? 0);
    });
    readout.hidden = !state.readout;
    show(list);
  });
  return box;
};

// ---------- Fields ----------

const numberField = (int: boolean): Build => (m, s, w) => {
  const el = h("input", { type: "number" });
  const save = (final: boolean) => {
    let v = el.valueAsNumber;
    if (Number.isNaN(v)) {
      if (final) show();
      return;
    }
    if (int) v = Math.round(v);
    if (m.state.min !== undefined) v = clamp(v, m.state.min, m.state.max);
    if (final || v === el.valueAsNumber) {
      if (v !== m.state.value) m.set({ value: v }, s.cell());
      if (final) show();
    }
  };
  const show = () => { if (el.valueAsNumber !== m.state.value) el.value = m.state.value === null ? "" : String(m.state.value); };
  el.oninput = () => { if (m.state.continuous_update) save(false); };
  el.onchange = () => save(true);
  draw(m, s, (state) => {
    el.step = state.step ? String(state.step) : "any";
    if (state.min !== undefined) Object.assign(el, { min: String(state.min), max: String(state.max) });
    el.disabled = !!state.disabled;
    show();
  });
  return row(m, s, w, el);
};

let lists = 0;
const textField = (kind: "text" | "password" | "area" | "combo"): Build => (m, s, w) => {
  const el = kind === "area" ? h("textarea", {}) : h("input", { type: kind === "password" ? "password" : "text", spellcheck: false, autocomplete: "off" });
  const allowed = () => kind !== "combo" || !m.state.ensure_option || !el.value || m.state.options.includes(el.value);
  const save = () => { if (allowed() && el.value !== m.state.value) m.set({ value: el.value }, s.cell()); };
  el.oninput = () => { if (m.state.continuous_update) save(); };
  el.onchange = () => {
    save();
    if (!allowed()) el.value = m.state.value; // not one of the options
  };
  if (kind !== "area") {
    el.addEventListener("keydown", (e) => {
      if ((e as KeyboardEvent).key !== "Enter" || (e as KeyboardEvent).isComposing) return;
      save();
      m.submit(s.cell());
    });
  }
  const options = h("datalist", { id: `widget-list-${++lists}` });
  if (kind === "combo") {
    el.setAttribute("list", options.id);
    draw(m, s, (state) => options.replaceChildren(...state.options.map((o: string) => h("option", { value: o }))), ["options"]);
  }
  draw(m, s, (state) => {
    if (el.value !== state.value) el.value = state.value;
    el.placeholder = (state.placeholder ?? "").replace("\u200b", "");
    el.disabled = !!state.disabled;
    if (el instanceof HTMLTextAreaElement) el.rows = state.rows ?? 3;
  });
  const box = row(m, s, w, el);
  if (kind === "combo") box.append(options);
  return box;
};

const two = (n: number) => String(n).padStart(2, "0");
interface Moment { year: number; month: number; date: number; hours: number; minutes: number; seconds: number; milliseconds: number }

/** Dates and times. `utc`: Python wants the time in UTC, and people want their own. */
const dateField = (type: "date" | "time" | "datetime-local", utc = false): Build => (m, s, w) => {
  const el = h("input", { type, placeholder: { date: "YYYY-MM-DD", time: "HH:MM", "datetime-local": "YYYY-MM-DDTHH:MM" }[type] });
  const write = (v: Moment | null): string => {
    if (!v) return "";
    if (utc) {
      const d = new Date(Date.UTC(v.year, v.month, v.date, v.hours, v.minutes, v.seconds));
      v = { year: d.getFullYear(), month: d.getMonth(), date: d.getDate(), hours: d.getHours(), minutes: d.getMinutes(), seconds: d.getSeconds(), milliseconds: 0 };
    }
    const date = type === "time" ? "" : `${String(v.year).padStart(4, "0")}-${two(v.month + 1)}-${two(v.date)}`;
    const time = type === "date" ? "" : `${two(v.hours)}:${two(v.minutes)}${v.seconds ? `:${two(v.seconds)}` : ""}`;
    return date && time ? `${date}T${time}` : date + time;
  };
  const read = (text: string): Partial<Moment> | null | undefined => {
    if (!text) return null;
    const d = /(\d{4,})-(\d\d?)-(\d\d?)/.exec(text);
    const t = /(\d\d?):(\d\d)(?::(\d\d))?/.exec(text);
    if ((type !== "time" && !d) || (type !== "date" && !t)) return undefined;
    const date = d && { year: Number(d[1]), month: Number(d[2]) - 1, date: Number(d[3]) };
    const time = t && { hours: Number(t[1]), minutes: Number(t[2]), seconds: Number(t[3] ?? 0), milliseconds: 0 };
    if (utc && date && time) {
      const at = new Date(date.year, date.month, date.date, time.hours, time.minutes, time.seconds);
      return { year: at.getUTCFullYear(), month: at.getUTCMonth(), date: at.getUTCDate(), hours: at.getUTCHours(), minutes: at.getUTCMinutes(), seconds: at.getUTCSeconds(), milliseconds: 0 };
    }
    return type === "date" ? date : type === "time" ? time : { ...date, ...time };
  };
  el.onchange = () => {
    const value = read(el.value.trim());
    if (value === undefined) el.value = write(m.state.value);
    else if (!same(value, m.state.value)) m.set({ value }, s.cell());
  };
  draw(m, s, (state) => {
    el.min = write(state.min);
    el.max = write(state.max);
    if (type === "time" && state.step) el.step = String(state.step);
    el.disabled = !!state.disabled;
    if (!same(read(el.value), state.value)) el.value = write(state.value);
  });
  return row(m, s, w, el);
};

/** A colour as #rrggbb, or null when it isn't one. */
function hex(colour: string): string | null {
  if (!CSS.supports("color", colour)) return null;
  const pen = document.createElement("canvas").getContext("2d");
  if (!pen) return null;
  pen.fillStyle = colour;
  return pen.fillStyle.startsWith("#") ? pen.fillStyle : null;
}

const colourField: Build = (m, s, w) => {
  const swatch = h("input", { type: "color", "aria-label": "Choose a colour" });
  const text = h("input", { type: "text", spellcheck: false, "aria-label": "Colour" });
  const save = (value: string) => { if (value !== m.state.value) m.set({ value }, s.cell()); };
  swatch.oninput = () => save(swatch.value);
  text.onchange = () => (CSS.supports("color", text.value.trim()) ? save(text.value.trim()) : (text.value = m.state.value ?? ""));
  draw(m, s, (state) => {
    swatch.value = hex(state.value ?? "") ?? "#000000";
    text.value = state.value ?? "";
    text.hidden = !!state.concise;
    swatch.disabled = text.disabled = !!state.disabled;
  });
  return row(m, s, w, swatch, text);
};

const uploadField: Build = (m, s, w) => {
  const file = h("input", { type: "file", hidden: true });
  const button = h("button", { type: "button", onclick: () => file.click() });
  const problem = h("p", { class: "notebook-error", hidden: true });
  file.onchange = async () => {
    const files = [...(file.files ?? [])];
    file.value = ""; // so that the same file can be chosen again
    problem.hidden = true;
    try {
      if (files.reduce((n, f) => n + f.size, 0) > 64e6) throw new Error("This is more than 64 MB. Open the file from Python instead.");
      const buffers = await Promise.all(files.map(base64));
      const value = files.map((f) => ({ name: f.name, type: f.type, size: f.size, last_modified: f.lastModified, content: null }));
      m.state.value = value;
      m.upload(value, buffers, s.cell());
      label();
    } catch (err) {
      problem.textContent = `Couldn't read the file. ${err instanceof Error ? err.message : err}`;
      problem.hidden = false;
    }
  };
  const label = () => face(button, `${m.state.description || "Upload"} (${m.state.value?.length ?? 0})`, m.state.icon);
  draw(m, s, (state) => {
    file.accept = state.accept ?? "";
    file.multiple = !!state.multiple;
    label();
  });
  buttonStyle(m, s, w, button);
  return h("div", { class: "widget-button" }, button, file, problem);
};

function base64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).replace(/^[^,]*,?/, ""));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

// ---------- Buttons and choices ----------

const button: Build = (m, s, w) => {
  const el = h("button", { type: "button", class: "widget-button", onclick: () => m.click(s.cell()) });
  draw(m, s, (state) => face(el, state.description, state.icon));
  buttonStyle(m, s, w, el);
  return el;
};

const toggleButton: Build = (m, s, w) => {
  const el = h("button", { type: "button", class: "widget-button", onclick: () => m.set({ value: !m.state.value }, s.cell()) });
  draw(m, s, (state) => {
    face(el, state.description, state.icon);
    el.setAttribute("aria-pressed", String(!!state.value));
  });
  buttonStyle(m, s, w, el);
  return el;
};

const checkbox: Build = (m, s, w) => {
  const box = h("input", { type: "checkbox", onchange: () => m.set({ value: box.checked }, s.cell()) });
  const text = h("span", {});
  const el = h("label", { class: "widget-check" }, box, text);
  draw(m, s, (state) => {
    box.checked = !!state.value;
    box.disabled = !!state.disabled;
    el.classList.toggle("indent", state.indent !== false);
    richText(text, state.description ?? "", !!state.description_allow_html, w.host.dir);
  });
  w.follow(m, "style", s, (style) => textStyle(text, style));
  return el;
};

const valid: Build = (m, s, w) => {
  const el = h("span", { class: "widget-valid" });
  draw(m, s, (state) => {
    el.classList.toggle("ok", !!state.value);
    el.replaceChildren(icon(state.value ? "check" : "x", 14), state.value ? "Valid" : state.readout ?? "Invalid");
  });
  return row(m, s, w, el);
};

const toggleButtons: Build = (m, s, w) => {
  const group = h("span", { class: "widget-toggles", role: "radiogroup" });
  draw(m, s, (state) => {
    const focused = [...group.children].indexOf(document.activeElement!);
    group.setAttribute("aria-label", state.description || "Options");
    group.replaceChildren(...state._options_labels.map((text: string, i: number) => {
      const b = h("button", {
        type: "button", role: "radio", "aria-checked": String(i === state.index), title: state.tooltips?.[i] ?? "", disabled: !!state.disabled,
        onclick: () => { if (m.state.index !== i) m.set({ index: i }, s.cell()); },
      });
      b.dataset.look = state.button_style || "";
      face(b, text, state.icons?.[i] ?? "");
      return b;
    }));
    (group.children[focused] as HTMLElement | undefined)?.focus();
  }, ["_options_labels", "index", "disabled", "tooltips", "icons", "button_style", "description"]);
  return row(m, s, w, group);
};

let groups = 0;
const radioButtons: Build = (m, s, w) => {
  const group = h("span", { class: "widget-radios", role: "radiogroup" });
  const name = `widget-radio-${++groups}`;
  draw(m, s, (state) => {
    group.setAttribute("aria-label", state.description || "Options");
    group.classList.toggle("across", state.orientation === "horizontal");
    group.replaceChildren(...state._options_labels.map((text: string, i: number) =>
      h("label", {}, h("input", { type: "radio", name, disabled: !!state.disabled, onchange: () => m.set({ index: i }, s.cell()) }), h("span", {}, text))));
  }, ["_options_labels", "disabled", "description", "orientation"]);
  draw(m, s, (state) => group.querySelectorAll("input").forEach((el, i) => (el.checked = i === state.index)));
  return row(m, s, w, group);
};

const select = (kind: "one" | "list" | "many"): Build => (m, s, w) => {
  const el = h("select", { multiple: kind === "many" });
  el.onchange = () => {
    if (kind === "many") m.set({ index: [...el.options].flatMap((o, i) => (o.selected ? [i] : [])) }, s.cell());
    else if (el.selectedIndex >= 0) m.set({ index: el.selectedIndex }, s.cell());
  };
  draw(m, s, (state) => {
    el.replaceChildren(...state._options_labels.map((text: string) => h("option", {}, text)));
  }, ["_options_labels"]);
  draw(m, s, (state) => {
    if (kind !== "one") el.size = Math.max(2, state.rows ?? 5);
    el.disabled = !!state.disabled;
    if (kind === "many") [...el.options].forEach((o, i) => (o.selected = state.index.includes(i)));
    else el.selectedIndex = state.index ?? -1;
  });
  return row(m, s, w, el);
};

// ---------- Things to look at ----------

const progress: Build = (m, s, w) => {
  const fill = h("span", {});
  const bar = h("span", { class: "widget-progress", role: "progressbar" }, fill);
  const el = row(m, s, w, bar);
  draw(m, s, ({ value, min, max, bar_style, orientation, description }) => {
    const part = `${max > min ? clamp(((value - min) / (max - min)) * 100, 0, 100) : 0}%`;
    const vertical = orientation === "vertical";
    fill.style.width = vertical ? "" : part;
    fill.style.height = vertical ? part : "";
    bar.classList.toggle("vertical", vertical);
    el.classList.toggle("vertical", vertical);
    bar.dataset.look = bar_style || "";
    bar.setAttribute("aria-label", description || "Progress");
    for (const [name, v] of [["now", value], ["min", min], ["max", max]]) bar.setAttribute(`aria-value${name}`, String(v));
  });
  w.follow(m, "style", s, (style) => (fill.style.background = style.bar_color ?? ""));
  return el;
};

const text = (kind: "label" | "html" | "math"): Build => (m, s, w) => {
  const content = h("span", { class: "widget-text" });
  draw(m, s, (state) => {
    if (kind === "html") content.replaceChildren(safeHtml(state.value, w.host.dir, true));
    else richText(content, state.value, kind === "math", w.host.dir);
  }, ["value"]);
  w.follow(m, "style", s, (style) => textStyle(content, style));
  const el = row(m, s, w, content);
  el.classList.add("widget-free");
  return el;
};

const image: Build = (m, s) => {
  const el = h("span", { class: "widget-image" });
  draw(m, s, ({ value, format, width, height }) => {
    const type = format === "jpg" ? "jpeg" : format === "svg" ? "svg+xml" : format;
    if (!/^[a-z+-]+$/.test(type) || type === "url") {
      return el.replaceChildren(h("p", { class: "notebook-note" }, "Dewim doesn't load images from the web. Load it in Python and use Image(value=…) instead."));
    }
    const img = h("img", { src: `data:image/${type};base64,${value?.base64 ?? ""}`, alt: "Image" });
    const size = (v: string) => (/^\d+$/.test(v ?? "") ? `${v}px` : v ?? "");
    img.style.width = size(width);
    img.style.height = size(height);
    el.replaceChildren(img);
  });
  return el;
};

const output: Build = (m, s, w) => {
  const area = w.host.area(s.cell);
  m.areas.add(area);
  s.add(() => { m.areas.delete(area); area.dispose(); });
  draw(m, s, (state) => {
    state.outputs = [...(state.outputs ?? [])];
    area.draw(state.outputs);
  }, ["outputs"]);
  return h("div", { class: "widget-output" }, area.el);
};

const play: Build = (m, s) => {
  const act = (name: IconName, title: string, f: () => void) => h("button", { type: "button", class: "icon-button", title, "aria-label": title, onclick: f }, icon(name, 14));
  const start = act("play", "Play", () => {
    const { value, min, max, step } = m.state;
    m.set({ playing: true, ...(value + step > max ? { value: min } : {}) }, s.cell());
  });
  const pause = act("pause", "Pause", () => m.set({ playing: false }, s.cell()));
  const stop = act("stop", "Stop and go back to the start", () => m.set({ playing: false, value: m.state.min }, s.cell()));
  const again = act("refresh", "Repeat", () => m.set({ repeat: !m.state.repeat }, s.cell()));
  let timer = 0;
  // Shown twice, it still counts once: only the first view keeps the time.
  const leads = () => m.els.values().next().value === el;
  const tick = () => {
    const { value, min, max, step, repeat } = m.state;
    if (!leads()) return;
    if (value + step <= max) m.set({ value: value + step }, s.cell());
    else if (repeat) m.set({ value: min }, s.cell());
    else m.set({ playing: false }, s.cell());
  };
  const el = h("div", { class: "widget-play", role: "group", "aria-label": "Play" }, start, pause, stop, again);
  draw(m, s, (state) => {
    start.hidden = !!state.playing;
    pause.hidden = !state.playing;
    again.hidden = state.show_repeat === false;
    again.classList.toggle("on", !!state.repeat);
    again.setAttribute("aria-pressed", String(!!state.repeat));
    for (const b of [start, pause, stop, again]) b.disabled = !!state.disabled;
  });
  draw(m, s, (state) => {
    clearInterval(timer);
    if (state.playing) timer = window.setInterval(tick, Math.max(20, state.interval));
  }, ["playing", "interval"]);
  s.add(() => clearInterval(timer));
  return el;
};

// ---------- Boxes ----------

const box = (kind: "across" | "down" | "grid"): Build => (m, s, w) => {
  const el = h("div", { class: `widget-box ${kind}` });
  draw(m, s, (state) => { el.dataset.look = state.box_style || ""; }, ["box_style"]);
  w.children(m, s, (els) => el.replaceChildren(...els));
  return el;
};

const stack: Build = (m, s, w) => {
  const el = h("div", { class: "widget-box down" });
  const show = () => [...el.children].forEach((c, i) => ((c as HTMLElement).hidden = i !== m.state.selected_index));
  w.children(m, s, (els) => { el.replaceChildren(...els); show(); });
  draw(m, s, show, ["selected_index"]);
  return el;
};

/** Tabs, and an accordion: headings that show their content under them. */
const panels = (tabs: boolean): Build => (m, s, w) => {
  const heads = h("div", { class: "widget-tabs", role: "tablist" });
  const el = h("div", { class: tabs ? "widget-tab" : "widget-accordion" }, ...(tabs ? [heads] : []));
  let views: HTMLElement[] = [];
  let buttons: HTMLButtonElement[] = [];
  const select = () => views.forEach((v, i) => {
    const on = i === m.state.selected_index;
    v.hidden = !on;
    buttons[i].setAttribute(tabs ? "aria-selected" : "aria-expanded", String(on));
    if (tabs) buttons[i].tabIndex = on || (m.state.selected_index === null && i === 0) ? 0 : -1;
  });
  const titles = () => buttons.forEach((b, i) => {
    const title = m.state.titles?.[i] || String(i + 1);
    b.replaceChildren(...(tabs ? [] : [icon("chevron", 14)]), title);
  });
  heads.onkeydown = (e) => {
    const to = buttons.indexOf(document.activeElement as HTMLButtonElement) + (e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : NaN);
    if (!buttons[to]) return;
    e.preventDefault();
    buttons[to].click();
    buttons[to].focus();
  };
  w.children(m, s, (els) => {
    views = els;
    buttons = els.map((_, i) => h("button", {
      type: "button", ...(tabs ? { role: "tab" } : {}),
      onclick: () => m.set({ selected_index: !tabs && m.state.selected_index === i ? null : i }, s.cell()),
    }));
    if (tabs) {
      heads.replaceChildren(...buttons);
      el.replaceChildren(heads, ...els);
    } else el.replaceChildren(...els.flatMap((v, i) => [buttons[i], v]));
    titles();
    select();
  });
  draw(m, s, titles, ["titles"]);
  draw(m, s, select, ["selected_index"]);
  return el;
};

// ---------- All of them ----------

type Build = (model: Model, scope: Scope, widgets: Widgets) => HTMLElement;

const VIEWS: Record<string, Build> = {
  IntSliderModel: slider({ int: true }), FloatSliderModel: slider(), FloatLogSliderModel: slider({ log: true }),
  IntRangeSliderModel: slider({ int: true, range: true }), FloatRangeSliderModel: slider({ range: true }),
  SelectionSliderModel: optionSlider(false), SelectionRangeSliderModel: optionSlider(true),
  IntTextModel: numberField(true), BoundedIntTextModel: numberField(true), FloatTextModel: numberField(false), BoundedFloatTextModel: numberField(false),
  TextModel: textField("text"), TextareaModel: textField("area"), PasswordModel: textField("password"), ComboboxModel: textField("combo"),
  DatePickerModel: dateField("date"), TimeModel: dateField("time"), DatetimeModel: dateField("datetime-local", true),
  NaiveDatetimeModel: dateField("datetime-local"), ColorPickerModel: colourField, FileUploadModel: uploadField,
  ButtonModel: button, ToggleButtonModel: toggleButton, CheckboxModel: checkbox, ValidModel: valid,
  ToggleButtonsModel: toggleButtons, RadioButtonsModel: radioButtons, DropdownModel: select("one"), SelectModel: select("list"), SelectMultipleModel: select("many"),
  IntProgressModel: progress, FloatProgressModel: progress, LabelModel: text("label"), HTMLModel: text("html"), HTMLMathModel: text("math"),
  ImageModel: image, OutputModel: output, PlayModel: play,
  BoxModel: box("across"), HBoxModel: box("across"), VBoxModel: box("down"), GridBoxModel: box("grid"),
  StackModel: stack, TabModel: panels(true), AccordionModel: panels(false),
};

const ours = (state: State) => /^@jupyter-widgets\/(base|controls|output)$/.test(state._model_module);
/** Whether Dewim draws this widget, or it's something to do with one: a layout, a style or a link. */
const supported = (state: State) => ours(state) && (!!VIEWS[state._model_name] || /(Layout|Style|Link)Model$/.test(state._model_name));

function note(state: State): HTMLElement {
  const name = String(state._model_name ?? "").replace(/Model$/, "") || "This widget";
  const why = ours(state) ? `Dewim can't show the ${name} widget yet.`
    : `${name} comes from ${state._model_module || "another package"} and draws itself with its own JavaScript, which Dewim doesn't run.`;
  const instead = state._model_module === "jupyter-matplotlib" ? " Use %matplotlib inline to see the figure as a picture." : "";
  return h("p", { class: "notebook-note" }, why + instead);
}
