// The debugger: breakpoints beside the line numbers, a panel with the call
// stack and variables, and a debug console under the editor. Speaks the Debug
// Adapter Protocol through core/src/debug.rs, to GDB for C, C++ and Rust, and
// to core/src/debug_adapter.py for Python.

import "./debug.css";
import type * as monaco from "monaco-editor";
import { isNewText, M, whenMonaco } from "./monaco";
import { call, on } from "./api";
import { askForm, field } from "./dialog";
import { icon, iconButton, type IconName } from "./icons";
import { basename, onWindows, pathOf as fileOf, same } from "./paths";
import { h, type App } from "./types";

/** Python tests to debug: the names below the file, and the project's folder. */
export interface TestToDebug {
  dir: string;
  file: string;
  names: string[];
}

/** Files the debugger can run; core/src/debug.rs knows how. */
export const DEBUGGABLE = onWindows ? /\.py$/i : /\.(py|c|cc|cpp|cxx|rs)$/i;

interface Message {
  seq: number;
  type: "request" | "response" | "event";
  command?: string;
  event?: string;
  request_seq?: number;
  success?: boolean;
  message?: string;
  body?: any;
}

interface Frame {
  id: number;
  name: string;
  line: number;
  column: number;
  source?: { path?: string; name?: string };
}

interface Variable {
  name: string;
  value: string;
  type?: string;
  variablesReference: number;
}

interface Started {
  /** Null when the program didn't compile; `log` says why. */
  id: number | null;
  adapter: "python" | "gdb";
  launch: Record<string, unknown>;
  compiled_ms: number | null;
  log: string;
  /** GDB 14 and 15 run the program at the launch request, so breakpoints go first. */
  configure_first: boolean;
}

interface Breakpoint {
  /** Its number while Dewim runs; not saved. */
  id: number;
  line: number;
  /** Stops only when this is true. */
  condition?: string;
  /** Stops from this hit on. */
  hits?: number;
  /** Written to the debug console instead of stopping. */
  log?: string;
  /** Why the debugger refused it. */
  problem?: string;
  /** GDB's number for it. */
  gdb?: number;
}
type Options = Pick<Breakpoint, "condition" | "hits" | "log">;

type State = "starting" | "running" | "paused" | "ended";

class Session {
  seq = 0;
  state: State = "starting";
  threadId = 1;
  frames: Frame[] = [];
  frame: Frame | null = null;
  /** Counts the stops, so that answers about an earlier one can be dropped. */
  stops = 0;
  why = "";
  exitCode: number | null = null;
  /** Files whose breakpoints wait until GDB has paused the program for a moment. */
  readonly changed = new Set<string>();
  /** That pause was asked for. */
  asked = false;
  readonly pending = new Map<number, { resolve: (body: any) => void; reject: (err: Error) => void }>();
  readonly waiting = new Map<string, (() => void)[]>();

  constructor(readonly id: number, readonly adapter: string, readonly path: string, readonly test?: TestToDebug) {}

  request<T = any>(command: string, args: unknown = {}): Promise<T> {
    const seq = ++this.seq;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(seq, { resolve, reject });
      call("debug.send", { id: this.id, message: { seq, type: "request", command, arguments: args } }).catch((err) => {
        this.pending.delete(seq);
        reject(err);
      });
    });
  }

  /** Resolves when the adapter sends this event. */
  once(event: string): Promise<void> {
    return new Promise((resolve) => this.waiting.set(event, [...(this.waiting.get(event) ?? []), resolve]));
  }
}

const KEY = "dewim.breakpoints";
const name = basename;
const stripColours = (text: string) => text.replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, "");

let session: Session | null = null;
let api: Debugger | null = null;

interface Debugger {
  start(path?: string, test?: TestToDebug): Promise<void>;
  stop(): Promise<void>;
  edit(path: string, line: number): Promise<void>;
  resume(command: "continue" | "next" | "stepIn" | "stepOut"): Promise<void>;
}

/** Whether a debugged program is paused, so that F5 continues it. */
export const paused = () => session?.state === "paused";
/** Whether something is being debugged, so that Shift+F5 stops it. */
export const active = () => !!session && session.state !== "ended";
export const resume = () => void api?.resume("continue");
export const stop = () => void api?.stop();
export const debugTest = (test: TestToDebug) => void api?.start(test.file, test);
export const editBreakpoint = (path: string, line: number) => void api?.edit(path, line);

export function init(app: App) {
  // ---------- Breakpoints, by file ----------

  const breakpoints = new Map<string, Breakpoint[]>();
  let lastId = 0;
  const newPoint = (line: number, options: Options = {}): Breakpoint => ({ id: ++lastId, line, ...options });
  try {
    for (const [path, list] of Object.entries(JSON.parse(localStorage.getItem(KEY) ?? "{}"))) {
      if (!Array.isArray(list)) continue;
      // Plain ones are saved as their line only.
      const points = list.map((p) => (typeof p === "number" ? { line: p } : p)).filter((p) => p && Number.isInteger(p.line) && p.line > 0)
        .map((p) => newPoint(p.line, options(p)));
      if (points.length) breakpoints.set(path, points);
    }
  } catch {
    // None remembered.
  }

  /** What was asked of a breakpoint, without empty values or anything of the wrong type. */
  function options(p: any): Options {
    return {
      ...(typeof p.condition === "string" && p.condition.trim() ? { condition: p.condition.trim() } : {}),
      ...(Number.isInteger(p.hits) && p.hits > 1 ? { hits: p.hits } : {}),
      ...(typeof p.log === "string" && p.log.trim() ? { log: p.log.trim() } : {}),
    };
  }

  const saved = (points: Breakpoint[]) => points.map((p) => (Object.keys(options(p)).length ? { line: p.line, ...options(p) } : p.line));

  function remember() {
    try {
      localStorage.setItem(KEY, JSON.stringify(Object.fromEntries([...breakpoints].map(([path, points]) => [path, saved(points)]))));
    } catch {
      // Not remembered, but still set.
    }
  }

  /** A file's path as its breakpoints are kept under, which may have other capital letters on Windows. */
  const kept = (path: string) => [...breakpoints.keys()].find((p) => same(p, path)) ?? path;

  function setPoints(path: string, points: Breakpoint[]) {
    path = kept(path);
    if (points.length) breakpoints.set(path, points.sort((a, b) => a.line - b.line));
    else breakpoints.delete(path);
    remember();
    drawAll();
    renderBreakpoints();
    sendLater(path);
  }

  const pointsIn = (path: string | null) => (path && breakpoints.get(kept(path))) || [];
  const pointAt = (path: string | null, line: number) => pointsIn(path).find((p) => p.line === line);

  function toggle(path: string, line: number) {
    const old = pointAt(path, line);
    setPoints(path, old ? pointsIn(path).filter((p) => p !== old) : [...pointsIn(path), newPoint(line)]);
  }

  /** Ask for a breakpoint's condition, hit count and message. Adds the breakpoint if there is none. */
  async function edit(path: string, line: number) {
    const old = pointAt(path, line);
    const input = (value: string | number | undefined, more = {}) => h("input", { value: String(value ?? ""), spellcheck: false, ...more });
    const condition = input(old?.condition, { class: "mono" });
    const hits = input(old?.hits, { type: "number", min: "1", step: "1", placeholder: "1" });
    const log = input(old?.log, { class: "mono" });
    const answer = await askForm(`${old ? "Breakpoint" : "New breakpoint"} on line ${line} of ${name(path)}`, h("div", {},
      field("Condition", condition, "Stops only when this is true, for example: count > 10"),
      field("Hit count", hits, "Stops from this hit on. Hits where the condition is false don't count."),
      field("Message", log, "Writes this to the debug console instead of stopping. {count} shows a value.")),
    old ? "Save" : "Add", () => options({ condition: condition.value, hits: Number(hits.value), log: log.value }));
    if (!answer) return;
    // It may have moved or gone while the question was open.
    const now = old && pointsIn(path).includes(old) ? old : pointAt(path, line);
    setPoints(path, [...pointsIn(path).filter((p) => p !== now), { id: now?.id ?? ++lastId, line: now?.line ?? line, ...answer }]);
  }

  const timers = new Map<string, number>();
  function sendLater(path: string) {
    clearTimeout(timers.get(path));
    timers.set(path, window.setTimeout(() => {
      timers.delete(path);
      const s = session;
      if (!s || s.state === "ended" || s.state === "starting") return;
      if (s.adapter !== "gdb" || s.state === "paused") return void send(s, path);
      // GDB takes breakpoints only while the program is paused: stopped() sends them and goes on.
      s.changed.add(path);
      if (s.asked) return;
      s.asked = true;
      s.request("pause", { threadId: s.threadId }).catch((err) => {
        s.changed.clear();
        s.asked = false;
        print(`Couldn't set the breakpoints: ${message(err)}\n`, "error");
      });
    }, 150));
  }

  async function send(s: Session, path: string) {
    const points = pointsIn(path);
    try {
      const { breakpoints: got = [] } = await s.request<{ breakpoints: { id?: number; verified: boolean; message?: string }[] }>("setBreakpoints", {
        source: { path, name: name(path) },
        breakpoints: points.map(({ id, line, condition, hits, log }) => s.adapter === "gdb"
          ? { line, condition: gdbCondition(id, { condition, hits, log }) }
          : { line, condition, hitCondition: hits && String(hits), logMessage: log }),
      });
      points.forEach((p, i) => {
        const before = p.problem;
        p.gdb = got[i]?.id;
        // GDB quotes the rest of the condition, with what Dewim added to it.
        p.problem = got[i]?.verified === false ? got[i].message?.replace(/\)? && \$dewim_point\(.*\)/, "") : undefined;
        if (p.problem && p.problem !== before && saved([p])[0] !== p.line) print(`The breakpoint on line ${p.line} of ${name(path)} won't stop: ${p.problem}\n`, "error");
      });
      drawAll();
      renderBreakpoints();
    } catch (err) {
      print(`Couldn't set the breakpoints in ${name(path)}: ${message(err)}\n`, "error");
    }
  }

  // ---------- In the editor ----------

  interface Marks {
    breakpoints: monaco.editor.IEditorDecorationsCollection;
    here: monaco.editor.IEditorDecorationsCollection;
    hint: monaco.editor.IEditorDecorationsCollection;
  }
  const marks = new Map<monaco.editor.ICodeEditor, Marks>();
  /** The line the program is paused on, or the frame chosen in the call stack. */
  let here: { path: string; line: number; top: boolean } | null = null;

  const pathOf = (e: monaco.editor.ICodeEditor) => {
    const uri = e.getModel()?.uri;
    return uri?.scheme === "file" ? fileOf(uri) : null;
  };

  function draw(e: monaco.editor.ICodeEditor) {
    const m = marks.get(e);
    const path = pathOf(e);
    if (!m) return;
    m.breakpoints.set(pointsIn(path).map((p) => ({
      range: new M.Range(p.line, 1, p.line, 1),
      options: {
        glyphMarginClassName: `debug-breakpoint ${kindOf(p)}`,
        glyphMarginHoverMessage: { value: [...describe(p).map(asText), ...(p.problem ? [asText(p.problem)] : []), "Click to remove it, right-click to change it"].join("\n\n") },
        stickiness: M.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
      },
    })));
    m.here.set(here && same(here.path, path) ? [{
      range: new M.Range(here.line, 1, here.line, 1),
      options: { isWholeLine: true, className: here.top ? "debug-here" : "debug-here frame", glyphMarginClassName: here.top ? "debug-here-glyph" : "debug-here-glyph frame" },
    }] : []);
  }

  function drawAll() {
    marks.forEach((_, e) => draw(e));
  }

  function watch(e: monaco.editor.ICodeEditor) {
    if (marks.has(e)) return;
    marks.set(e, { breakpoints: e.createDecorationsCollection(), here: e.createDecorationsCollection(), hint: e.createDecorationsCollection() });
    const debuggable = () => DEBUGGABLE.test(pathOf(e) ?? "");
    /** The line whose breakpoint the mouse is on, or could add. */
    const lineAt = (target: monaco.editor.IMouseTarget) =>
      target.type === M.editor.MouseTargetType.GUTTER_GLYPH_MARGIN && debuggable() && !target.element?.classList.contains("test-glyph") ? target.position?.lineNumber : undefined;
    e.onMouseDown((ev) => {
      const line = lineAt(ev.target);
      if (!line || !ev.event.leftButton) return;
      marks.get(e)!.hint.clear();
      toggle(pathOf(e)!, line);
    });
    e.onContextMenu((ev) => {
      const line = lineAt(ev.target);
      if (line) void edit(pathOf(e)!, line);
    });
    e.onMouseMove((ev) => {
      const line = lineAt(ev.target);
      marks.get(e)!.hint.set(line && !pointAt(pathOf(e), line) ? [{ range: new M.Range(line, 1, line, 1), options: { glyphMarginClassName: "debug-breakpoint-hint" } }] : []);
    });
    e.onMouseLeave(() => marks.get(e)?.hint.clear());
    e.onDidChangeModel(() => draw(e));
    // Typing above a breakpoint moves it with its line.
    e.onDidChangeModelContent((ev) => {
      const path = pathOf(e);
      const points = pointsIn(path);
      if (!path || !points.length) return;
      if (isNewText(ev, points.at(-1)!.line)) return drawAll();
      // Fewer when lines with breakpoints were deleted; two can end up on one line.
      const lines = points.map((_, i) => marks.get(e)!.breakpoints.getRange(i)?.startLineNumber);
      if (points.every((p, i) => p.line === lines[i])) return;
      const left = new Map<number, Breakpoint>();
      points.forEach((p, i) => {
        const line = lines[i];
        if (line && !(left.has(line) && kindOf(p) === "")) left.set(line, Object.assign(p, { line }));
      });
      setPoints(path, [...left.values()]);
    });
    e.onDidDispose(() => marks.delete(e));
    draw(e);
  }
  whenMonaco(() => {
    M.editor.getEditors().forEach(watch);
    M.editor.onDidCreateEditor(watch);
  });

  // Values under the mouse while paused.
  const WORDS = new Set(["def", "class", "return", "if", "elif", "else", "for", "while", "in", "not", "and", "or", "is", "import", "from", "as", "with", "try", "except", "finally", "lambda", "pass", "None", "True", "False",
    "int", "char", "float", "double", "void", "long", "short", "unsigned", "signed", "struct", "const", "static", "sizeof", "fn", "let", "mut", "pub", "use", "impl", "match", "loop", "break", "continue", "auto", "true", "false"]);
  whenMonaco(() => M.languages.registerHoverProvider(["python", "c", "cpp", "rust"], {
    async provideHover(model, pos) {
      const s = session;
      if (!s || s.state !== "paused" || !s.frame) return null;
      const word = model.getWordAtPosition(pos);
      if (!word) return null;
      const line = model.getLineContent(pos.lineNumber);
      let start = word.startColumn - 1;
      for (let m; (m = line.slice(0, start).match(/([A-Za-z_]\w*)(\.|->)$/)); ) start -= m[0].length;
      const text = line.slice(start, word.endColumn - 1);
      if (WORDS.has(text) || /^\d/.test(text)) return null;
      const stops = s.stops;
      try {
        const r = await s.request<{ result: string }>("evaluate", { expression: text, frameId: s.frame.id, context: "hover" });
        if (s.stops !== stops || !r.result) return null;
        const shown = r.result.length > 2000 ? `${r.result.slice(0, 2000)}…` : r.result;
        return {
          range: new M.Range(pos.lineNumber, start + 1, pos.lineNumber, word.endColumn),
          contents: [{ value: "```" + model.getLanguageId() + "\n" + shown.replace(/```/g, "` ` `") + "\n```" }],
        };
      } catch {
        return null; // not something that has a value here
      }
    },
  }));

  // ---------- The panel ----------

  const tools = h("div", { class: "debug-tools" });
  const status = h("p", { class: "debug-status", role: "status" });
  const variables = h("div", { class: "debug-tree" });
  const stack = h("div", { class: "debug-list" });
  const points = h("div", { class: "debug-list" });
  const section = (title: string, body: HTMLElement, extra: HTMLElement | null = null) =>
    h("section", { class: "debug-section" }, h("header", {}, h("h3", {}, title), extra), body);
  const removeAll = iconButton("trash", "Remove all breakpoints", () => app.runCommand("debug.remove_breakpoints"));
  const panel = h("div", { class: "debug-panel" },
    h("header", { class: "side-head" }, h("h2", {}, "Debug"), tools),
    status,
    h("div", { class: "debug-sections" },
      section("Variables", variables),
      section("Call stack", stack),
      section("Breakpoints", points, removeAll)),
  );
  app.addPanel("side", "debug", "Run and debug", panel, () => renderBreakpoints());

  function button(name: IconName, title: string, command: string) {
    return iconButton(name, title, () => app.runCommand(command));
  }

  function render() {
    const s = session;
    const state = s?.state ?? "ended";
    tools.replaceChildren(...(
      state === "paused" ? [
        button("play", "Continue (F5)", "debug.continue"),
        button("step-over", "Step over (F10)", "debug.step_over"),
        button("step-into", "Step into (F11)", "debug.step_into"),
        button("step-out", "Step out (Shift+F11)", "debug.step_out"),
        button("restart", "Restart (Ctrl+Shift+F5)", "debug.restart"),
        button("stop", "Stop (Shift+F5)", "debug.stop"),
      ] : state === "running" ? [
        button("pause", "Pause (F6)", "debug.start"),
        button("restart", "Restart (Ctrl+Shift+F5)", "debug.restart"),
        button("stop", "Stop (Shift+F5)", "debug.stop"),
      ] : state === "starting" ? [
        button("stop", "Stop (Shift+F5)", "debug.stop"),
      ] : [
        button("bug", "Debug this file (F6)", "debug.start"),
      ]));
    status.textContent =
      !s ? `Click left of a line number to add a breakpoint, or press F9. Then press F6 to debug the open file: Python, C, C++ or Rust.`
      : state === "starting" ? s.why
      : state === "running" ? `Running ${name(s.path)}`
      : state === "paused" ? s.why
      : s.why;
    status.classList.toggle("paused", state === "paused");
    renderStack();
    input.disabled = !s || state === "ended" || state === "starting" || (state === "running" && s.adapter !== "python");
    input.placeholder = state === "paused" ? "Evaluate an expression in the selected frame"
      : state === "running" && s?.adapter === "python" ? "Type input for the program and press Enter"
      : state === "running" ? "Pause the program to evaluate expressions"
      : "Start debugging to use the console";
  }

  function renderStack() {
    const s = session;
    if (!s || s.state !== "paused") {
      stack.replaceChildren(h("p", { class: "debug-empty" }, s && s.state === "running" ? "Running…" : "Not paused."));
      variables.replaceChildren(h("p", { class: "debug-empty" }, s && s.state === "running" ? "Running…" : "Not paused."));
      return;
    }
    stack.replaceChildren(...s.frames.map((f) =>
      h("button", {
        class: `row debug-frame${f === s.frame ? " active" : ""}${f.source?.path ? "" : " subtle"}`,
        title: f.source?.path ? `${f.source.path}:${f.line}` : "No source for this frame",
        onclick: () => void choose(s, f),
      }, h("span", { class: "debug-frame-name" }, f.name), h("span", { class: "debug-where" }, f.source?.path ? `${name(f.source.path)}:${f.line}` : ""))));
  }

  function renderBreakpoints() {
    const all = [...breakpoints].flatMap(([path, points]) => points.map((point) => ({ path, point })));
    removeAll.hidden = !all.length;
    if (!all.length) return points.replaceChildren(h("p", { class: "debug-empty" }, "No breakpoints."));
    points.replaceChildren(...all.map(({ path, point }) => {
      const { line, problem } = point;
      const more = describe(point).slice(1);
      return h("div", { class: "debug-point", oncontextmenu: (e: Event) => (e.preventDefault(), edit(path, line)) },
        h("button", { class: "row", title: [`${path}:${line}`, ...more, ...(problem ? [problem] : [])].join("\n"), onclick: () => app.openFile(path, line) },
          h("span", { class: `debug-dot ${kindOf(point)}` }),
          h("span", { class: "debug-point-text" },
            h("span", { class: "debug-frame-name" }, name(path)),
            ...more.map((text) => h("small", {}, text)),
            problem ? h("small", { class: "debug-problem" }, problem) : null),
          h("span", { class: "debug-where" }, `line ${line}`)),
        iconButton("edit", `Change the breakpoint on line ${line} of ${name(path)}`, () => edit(path, line)),
        iconButton("x", `Remove the breakpoint on line ${line} of ${name(path)}`, () => toggle(path, line)));
    }));
  }

  // ---------- Variables ----------

  /** What is open in the variables tree, by path, kept from stop to stop. */
  const open = new Set<string>();
  const closed = new Set<string>();

  async function choose(s: Session, f: Frame) {
    s.frame = f;
    here = f.source?.path ? { path: f.source.path, line: f.line, top: f === s.frames[0] } : null;
    drawAll();
    renderStack();
    if (f.source?.path) void app.openFile(f.source.path, f.line);
    const stops = s.stops;
    try {
      const { scopes } = await s.request<{ scopes: { name: string; variablesReference: number; expensive?: boolean }[] }>("scopes", { frameId: f.id });
      if (s.stops !== stops || s.frame !== f) return;
      variables.replaceChildren(...scopes.map((scope, i) => {
        const shown = !scope.expensive && (i === 0 || !/global|register/i.test(scope.name));
        return node(s, { name: scope.name, value: "", variablesReference: scope.variablesReference }, 0, scope.name, shown, true);
      }));
      if (!scopes.length) variables.replaceChildren(h("p", { class: "debug-empty" }, "No variables here."));
    } catch (err) {
      if (s.stops === stops) variables.replaceChildren(h("p", { class: "debug-empty" }, message(err)));
    }
  }

  function node(s: Session, v: Variable, depth: number, key: string, shownFirst = false, scope = false): HTMLElement {
    const can = v.variablesReference > 0;
    const kids = h("div", { class: "debug-kids" });
    const chevron = can ? icon("chevron", 12) : h("span", { class: "debug-no-chevron" });
    const row = h("button", {
      class: `row debug-var${scope ? " scope" : ""}`,
      style: `padding-left: ${6 + depth * 14}px`,
      title: v.type ? `${v.name}: ${v.type}\n${v.value}` : v.value,
      "aria-expanded": can ? "false" : null,
    }, chevron, h("span", { class: "debug-var-name" }, v.name), v.value ? h("span", { class: "debug-var-value" }, v.value) : null);
    if (!can) row.removeAttribute("aria-expanded");
    const box = h("div", {}, row, kids);
    let loaded = false;
    const show = async (yes: boolean) => {
      row.setAttribute("aria-expanded", String(yes));
      kids.hidden = !yes;
      (yes ? open : closed).add(key);
      (yes ? closed : open).delete(key);
      if (!yes || loaded) return;
      loaded = true;
      const stops = s.stops;
      try {
        const { variables: list } = await s.request<{ variables: Variable[] }>("variables", { variablesReference: v.variablesReference });
        if (s.stops !== stops) return;
        kids.replaceChildren(...list.map((c) => node(s, c, depth + 1, `${key}/${c.name}`)));
        if (!list.length) kids.replaceChildren(h("p", { class: "debug-empty", style: `padding-left: ${20 + depth * 14}px` }, "Empty"));
      } catch (err) {
        kids.replaceChildren(h("p", { class: "debug-empty" }, message(err)));
      }
    };
    if (can) {
      row.onclick = () => void show(row.getAttribute("aria-expanded") !== "true");
      if (open.has(key) || (shownFirst && !closed.has(key))) void show(true);
      else kids.hidden = true;
    }
    return box;
  }

  // ---------- The debug console ----------

  type Line = HTMLPreElement & { raw: string };
  const output = h("div", { class: "debug-output", role: "log" });
  const input = h("input", { class: "debug-input", spellcheck: false, "aria-label": "Debug console input" });
  const history: string[] = [];
  let back = 0;
  const consolePanel = h("div", { class: "debug-console" }, output, input);
  app.addPanel("bottom", "debug-console", "Debug console", consolePanel);

  function print(text: string, kind: "stdout" | "stderr" | "info" | "error" | "result" | "input" | "console" = "stdout") {
    if (!text) return;
    const atEnd = output.scrollHeight - output.scrollTop - output.clientHeight < 24;
    const last = output.lastElementChild as Line | null;
    // Output streams in pieces of lines: one block for each run of it.
    const streams = kind === "stdout" || kind === "stderr" || kind === "console";
    let el: Line;
    if (last && streams && last.dataset.kind === kind) (el = last).raw += text;
    else {
      el = Object.assign(h("pre", { class: `debug-line ${kind}` }), { raw: text });
      el.dataset.kind = kind;
      output.append(el);
    }
    el.textContent = el.raw.replace(/\n$/, ""); // a block ends its last line by itself
    while (output.childElementCount > 5000) output.firstElementChild!.remove();
    if (atEnd) output.scrollTop = output.scrollHeight;
  }

  input.onkeydown = async (e) => {
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      if (!history.length) return;
      back = Math.max(0, Math.min(history.length, back + (e.key === "ArrowUp" ? 1 : -1)));
      input.value = back ? history[history.length - back] : "";
      e.preventDefault();
      return;
    }
    if (e.key !== "Enter") return;
    const s = session;
    const text = input.value;
    if (!s) return;
    input.value = "";
    back = 0;
    if (text.trim() && history[history.length - 1] !== text) history.push(text);
    if (s.state === "running" && s.adapter === "python") {
      print(`${text}\n`, "input");
      return void s.request("dewimInput", { text: `${text}\n` }).catch((err) => print(message(err), "error"));
    }
    if (s.state !== "paused" || !text.trim()) return;
    print(`> ${text}`, "input");
    // GDB runs console input as its own commands: there, "-exec" says so and the rest is an expression.
    const command = s.adapter === "gdb" && /^-exec\s/.test(text);
    const context = s.adapter === "gdb" && !command ? "watch" : "repl";
    try {
      const r = await s.request<{ result: string }>("evaluate", { expression: command ? text.replace(/^-exec\s+/, "") : text, frameId: s.frame?.id, context });
      if (r.result) print(r.result, "result");
    } catch (err) {
      print(message(err), "error");
    }
  };

  // ---------- Messages from the adapter ----------

  /** Messages for a session that debug.start has not yet answered. */
  const early = new Map<number, [string, any][]>();
  let starting = 0;

  on<{ id: number; message: Message }>("debug-message", ({ id, message: m }) => {
    if (session?.id === id) handle(session, m);
    else if (starting) early.set(id, [...(early.get(id) ?? []), ["message", m]]);
  });
  on<{ id: number; text: string }>("debug-log", ({ id, text }) => {
    if (session?.id === id) print(`${text}\n`, "console");
    else if (starting) early.set(id, [...(early.get(id) ?? []), ["log", text]]);
  });
  on<{ id: number; code: number | null }>("debug-exit", ({ id }) => {
    if (session?.id === id) end(session);
    else if (starting) early.set(id, [...(early.get(id) ?? []), ["exit", null]]);
  });

  function handle(s: Session, m: Message) {
    if (m.type === "response") {
      const p = s.pending.get(m.request_seq!);
      if (!p) return;
      s.pending.delete(m.request_seq!);
      if (m.success) p.resolve(m.body ?? {});
      else p.reject(new Error(m.message || `${m.command} failed`));
      return;
    }
    if (m.type === "request") {
      // Dewim asks for nothing that needs these, such as runInTerminal.
      void call("debug.send", { id: s.id, message: { seq: ++s.seq, type: "response", request_seq: m.seq, command: m.command, success: false, message: "Dewim doesn't support this." } }).catch(() => {});
      return;
    }
    const body = m.body ?? {};
    s.waiting.get(m.event!)?.forEach((resolve) => resolve());
    s.waiting.delete(m.event!);
    switch (m.event) {
      case "stopped":
        void stopped(s, body);
        break;
      case "continued":
        if (s.state === "paused") running(s);
        break;
      case "output":
        // GDB is told of breakpoints before it loads the program; they take hold once it has.
        if (s.adapter === "gdb" && /^(Reading symbols from .*\.\.\.|No source file named .*\.|Breakpoint \d+ (\(.*\) pending|at 0x.*)\.)\n?$/.test(body.output ?? "")) break;
        if (body.category !== "telemetry") print(body.output ?? "", body.category === "stderr" ? "stderr" : body.category === "console" || body.category === "important" ? "console" : "stdout");
        break;
      case "exited":
        s.exitCode = body.exitCode ?? null;
        break;
      case "terminated":
        void finish(s);
        break;
    }
  }

  async function stopped(s: Session, body: any) {
    const reason: string = body.reason ?? "";
    s.threadId = body.threadId ?? s.threadId;
    if (s.asked) {
      // GDB was paused only to take new breakpoints, unless it stopped for a reason of its own.
      while (s.changed.size) {
        const paths = [...s.changed];
        s.changed.clear(); // one that changes while these are sent goes next
        await Promise.all(paths.map((path) => send(s, path)));
      }
      s.asked = false;
      if (reason === "pause" && s.state === "running") {
        return void s.request("continue", { threadId: s.threadId }).catch((err) => print(`${message(err)}\n`, "error"));
      }
    }
    s.state = "paused";
    const stops = ++s.stops;
    s.why = reason === "breakpoint" ? "Paused on a breakpoint"
      : reason === "exception" ? `Stopped on an exception: ${body.text ?? body.description ?? ""}`.trim()
      : reason === "pause" ? "Paused"
      : reason === "entry" ? "Paused at the start"
      : "Paused";
    if (reason === "exception") print(`${body.text ?? body.description ?? "An exception was raised."}\n`, "error");
    try {
      const r = await s.request<{ stackFrames: Frame[] }>("stackTrace", { threadId: s.threadId, startFrame: 0, levels: 200 });
      if (s.stops !== stops) return;
      s.frames = r.stackFrames;
    } catch (err) {
      if (s.stops !== stops) return;
      s.frames = [];
      print(`Couldn't read the call stack: ${message(err)}\n`, "error");
    }
    if (reason === "breakpoint" && s.adapter === "gdb" && s.frames[0]) void explain(s, body.hitBreakpointIds ?? [], s.frames[0].id);
    const top = s.frames.find((f) => f.source?.path) ?? s.frames[0];
    if (top) s.why += top.source?.path ? ` in ${top.name}, ${name(top.source.path)} line ${top.line}` : ` in ${top.name}`;
    render();
    app.showPanel("debug");
    if (top) await choose(s, top);
  }

  /** GDB also stops when a condition can't be worked out, but doesn't say so. */
  async function explain(s: Session, ids: number[], frameId: number) {
    for (const p of [...breakpoints.values()].flat()) {
      if (!p.condition || !p.gdb || !ids.includes(p.gdb)) continue;
      await s.request("evaluate", { expression: p.condition, frameId, context: "watch" }).catch((err) => {
        if (s.state === "paused") print(`The condition "${p.condition}" failed: ${message(err)}\n`, "error");
      });
    }
  }

  function running(s: Session) {
    s.state = "running";
    s.frames = [];
    s.frame = null;
    here = null;
    drawAll();
    render();
  }

  async function finish(s: Session) {
    if (s.state === "ended") return;
    await call("debug.stop", { id: s.id }).catch(() => {});
    end(s);
  }

  function end(s: Session, why?: string, kind: "info" | "error" = "info") {
    if (s.state === "ended") return;
    s.state = "ended";
    s.pending.forEach((p) => p.reject(new Error("The debugger has stopped.")));
    s.pending.clear();
    s.why = why ?? (s.exitCode === null ? `${name(s.path)} has stopped.` : `${name(s.path)} ended with exit code ${s.exitCode}.`);
    print(`${s.why}\n`, kind);
    if (session === s) {
      here = null;
      drawAll();
    }
    render();
  }

  // ---------- Starting and stopping ----------

  async function start(path = app.activePath() ?? "", test?: TestToDebug) {
    if (!DEBUGGABLE.test(path)) return app.toast("Dewim can debug Python, C, C++ and Rust files. Open one first.");
    if (session && session.state !== "ended") await stopNow();
    if (same(path, app.activePath())) await app.save();
    output.replaceChildren();
    for (const p of [...breakpoints.values()].flat()) p.problem = p.gdb = undefined;
    app.showPanel("debug");
    app.showPanel("debug-console");
    const placeholder = new Session(0, "", path, test);
    placeholder.why = /\.py$/i.test(path) ? `Starting ${name(path)}…` : `Building ${name(path)} with debug information…`;
    session = placeholder;
    render();
    starting++;
    let r: Started;
    try {
      r = await call<Started>("debug.start", { path, test: test ?? null });
    } catch (err) {
      starting--;
      return end(placeholder, message(err), "error");
    }
    starting--;
    // Stopped, or started again, while it was building.
    if (session !== placeholder || placeholder.state === "ended") return void (r.id !== null && call("debug.stop", { id: r.id }).catch(() => {}));
    if (r.log.trim()) print(stripColours(r.log).replace(/\n*$/, "\n"), r.id === null ? "stderr" : "console");
    if (r.id === null) return end(placeholder, `${name(path)} didn't compile. The messages above say why.`, "error");
    const s = new Session(r.id, r.adapter, path, test);
    s.why = `Starting ${name(path)}…`;
    session = s;
    render();
    for (const [kind, data] of early.get(r.id) ?? []) {
      if (kind === "message") handle(s, data);
      else if (kind === "log") print(`${data}\n`, "console");
      else end(s);
    }
    early.clear();
    try {
      await s.request("initialize", {
        clientID: "dewim", clientName: "Dewim", adapterID: r.adapter, locale: "en",
        linesStartAt1: true, columnsStartAt1: true, pathFormat: "path", supportsVariableType: true,
      });
      const initialized = s.once("initialized");
      if (r.configure_first) {
        await initialized;
        await Promise.all([...breakpoints.keys()].map((p) => send(s, p)));
        await s.request("configurationDone");
        await s.request("launch", r.launch);
      } else {
        // Adapters answer the launch request before or after configurationDone.
        const launched = s.request("launch", r.launch);
        launched.catch(() => {}); // reported below
        await Promise.race([initialized, launched.then(() => initialized)]);
        await Promise.all([...breakpoints.keys()].map((p) => send(s, p)));
        await s.request("configurationDone");
        await launched;
      }
      if (s.state === "starting") {
        s.state = "running";
        render();
      }
    } catch (err) {
      if (s.state === "ended") return;
      print(`Couldn't start debugging: ${message(err)}\n`, "error");
      await finish(s);
    }
  }

  async function stopNow() {
    const s = session;
    if (!s || s.state === "ended") return;
    if (s.id) {
      const asked = s.request("disconnect", { terminateDebuggee: true }).catch(() => {});
      await Promise.race([asked, new Promise((r) => setTimeout(r, 800))]);
      await call("debug.stop", { id: s.id }).catch(() => {});
    }
    s.exitCode = null;
    end(s);
  }

  async function step(command: "continue" | "next" | "stepIn" | "stepOut") {
    const s = session;
    if (!s || s.state !== "paused") return app.toast(s && s.state === "running" ? "The program is running." : "Start debugging with F6 first.");
    running(s);
    try {
      await s.request(command, { threadId: s.threadId });
    } catch (err) {
      print(`${message(err)}\n`, "error");
    }
  }

  api = { start, stop: stopNow, edit, resume: step };

  // ---------- Commands ----------

  app.addCommand({
    id: "debug.start",
    title: "Debug this file, or pause it while it runs",
    keys: "F6",
    run: async () => {
      if (session?.state === "running") return session.request("pause", { threadId: session.threadId }).catch((err) => app.toast(message(err), "error"));
      if (session?.state === "paused") return;
      await start();
    },
  });
  app.addCommand({
    id: "debug.toggle_breakpoint",
    title: "Add or remove a breakpoint on this line",
    keys: "F9",
    run: () => {
      const path = app.activePath();
      const at = app.cursor();
      if (!path || !at || !DEBUGGABLE.test(path)) return app.toast("Breakpoints work in Python, C, C++ and Rust files.");
      toggle(path, at.line);
    },
  });
  app.addCommand({
    id: "debug.edit_breakpoint",
    title: "Set a condition, hit count or message for the breakpoint on this line",
    run: () => {
      const path = app.activePath();
      const at = app.cursor();
      if (!path || !at || !DEBUGGABLE.test(path)) return app.toast("Breakpoints work in Python, C, C++ and Rust files.");
      return edit(path, at.line);
    },
  });
  app.addCommand({ id: "debug.continue", title: "Debug: continue (F5)", run: () => step("continue") });
  app.addCommand({ id: "debug.step_over", title: "Debug: step over", keys: "F10", run: () => step("next") });
  app.addCommand({ id: "debug.step_into", title: "Debug: step into", keys: "F11", run: () => step("stepIn") });
  app.addCommand({ id: "debug.step_out", title: "Debug: step out", keys: "Shift+F11", run: () => step("stepOut") });
  app.addCommand({ id: "debug.stop", title: "Stop debugging (Shift+F5)", run: stopNow });
  app.addCommand({
    id: "debug.restart",
    title: "Restart debugging",
    keys: "Ctrl+Shift+F5",
    run: () => (session ? start(session.path, session.test) : start()),
  });
  app.addCommand({
    id: "debug.remove_breakpoints",
    title: "Remove all breakpoints",
    run: () => {
      for (const path of [...breakpoints.keys()]) setPoints(path, []);
    },
  });
  app.addCommand({ id: "view.debug", title: "Show run and debug", run: () => app.showPanel("debug") });

  render();
  renderBreakpoints();
}

function message(err: unknown) {
  return err instanceof Error ? err.message : String(err);
}

/** The class of a breakpoint's mark. */
const kindOf = (p: Breakpoint) => `${p.log ? "log" : p.condition || p.hits ? "conditional" : ""}${p.problem ? " refused" : ""}`.trim();

/** What a breakpoint does, a line for each part. */
function describe(p: Breakpoint): string[] {
  return [
    p.log ? "Log point" : "Breakpoint",
    ...(p.condition ? [`when ${p.condition}`] : []),
    ...(p.hits ? [`from hit ${p.hits} on`] : []),
    ...(p.log ? [`writes: ${p.log}`] : []),
  ];
}

/** Text for a Markdown message that shows it as it is. */
const asText = (text: string) => text.replace(/[\\`*_{}[\]()#+\-.!<>|~&]/g, "\\$&");

/** The condition GDB gets: what the user wrote, and a call to core/src/debug_gdb.py for the rest. */
function gdbCondition(id: number, { condition, hits, log }: Options): string | undefined {
  if (!hits && !log) return condition;
  const bytes = new TextEncoder().encode((log ?? "").replaceAll("\0", ""));
  const numbers: string[] = [];
  for (let i = 0; i < bytes.length; i += 7) numbers.push(`0x${[...bytes.slice(i, i + 7)].map((b) => b.toString(16).padStart(2, "0")).join("")}`);
  const call = `$dewim_point(${[id, hits ?? 1, ...numbers].join(", ")})`;
  return condition ? `(${condition}) && ${call}` : call;
}
