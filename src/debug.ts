// The debugger: breakpoints beside the line numbers, a panel with the call
// stack and variables, and a debug console under the editor. Speaks the Debug
// Adapter Protocol through core/src/debug.rs, to GDB for C, C++ and Rust, and
// to core/src/debug_adapter.py for Python.

import "./debug.css";
import type * as monaco from "monaco-editor";
import { M, whenMonaco } from "./monaco";
import { call, on } from "./api";
import { icon, iconButton, type IconName } from "./icons";
import { h, type App } from "./types";

/** Files the debugger can run; core/src/debug.rs knows how. */
export const DEBUGGABLE = /\.(py|c|cc|cpp|cxx|rs)$/i;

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
  readonly pending = new Map<number, { resolve: (body: any) => void; reject: (err: Error) => void }>();
  readonly waiting = new Map<string, (() => void)[]>();

  constructor(readonly id: number, readonly adapter: string, readonly path: string) {}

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
const name = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const stripColours = (text: string) => text.replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, "");

let session: Session | null = null;
let api: Debugger | null = null;

interface Debugger {
  start(path?: string): Promise<void>;
  stop(): Promise<void>;
  resume(command: "continue" | "next" | "stepIn" | "stepOut"): Promise<void>;
}

/** Whether a debugged program is paused, so that F5 continues it. */
export const paused = () => session?.state === "paused";
/** Whether something is being debugged, so that Shift+F5 stops it. */
export const active = () => !!session && session.state !== "ended";
export const resume = () => void api?.resume("continue");
export const stop = () => void api?.stop();
export const debugFile = (path: string) => void api?.start(path);

export function init(app: App) {
  // ---------- Breakpoints, by file ----------

  const breakpoints = new Map<string, number[]>();
  try {
    for (const [path, lines] of Object.entries(JSON.parse(localStorage.getItem(KEY) ?? "{}") as Record<string, number[]>)) {
      if (Array.isArray(lines) && lines.length) breakpoints.set(path, lines.filter((n) => Number.isInteger(n) && n > 0));
    }
  } catch {
    // None remembered.
  }

  function remember() {
    try {
      localStorage.setItem(KEY, JSON.stringify(Object.fromEntries(breakpoints)));
    } catch {
      // Not remembered, but still set.
    }
  }

  function setLines(path: string, lines: number[], tell = true) {
    const sorted = [...new Set(lines)].sort((a, b) => a - b);
    const before = breakpoints.get(path) ?? [];
    if (before.join() === sorted.join()) return;
    if (sorted.length) breakpoints.set(path, sorted);
    else breakpoints.delete(path);
    remember();
    drawAll();
    renderBreakpoints();
    if (tell) sendLater(path);
  }

  function toggle(path: string, line: number) {
    const lines = breakpoints.get(path) ?? [];
    setLines(path, lines.includes(line) ? lines.filter((l) => l !== line) : [...lines, line]);
  }

  const timers = new Map<string, number>();
  function sendLater(path: string) {
    clearTimeout(timers.get(path));
    timers.set(path, window.setTimeout(() => {
      timers.delete(path);
      if (session && session.state !== "ended" && session.state !== "starting") void send(session, path);
    }, 150));
  }

  async function send(s: Session, path: string) {
    const lines = breakpoints.get(path) ?? [];
    try {
      await s.request("setBreakpoints", { source: { path, name: name(path) }, breakpoints: lines.map((line) => ({ line })) });
    } catch (err) {
      print(`Couldn't set the breakpoints in ${name(path)}: ${message(err)}`, "error");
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
    return uri?.scheme === "file" ? uri.fsPath : null;
  };

  function draw(e: monaco.editor.ICodeEditor) {
    const m = marks.get(e);
    const path = pathOf(e);
    if (!m) return;
    const lines = (path && breakpoints.get(path)) || [];
    m.breakpoints.set(lines.map((line) => ({
      range: new M.Range(line, 1, line, 1),
      options: {
        glyphMarginClassName: "debug-breakpoint",
        glyphMarginHoverMessage: { value: "Breakpoint: click to remove it" },
        stickiness: M.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
      },
    })));
    m.here.set(here && here.path === path ? [{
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
    e.onMouseDown((ev) => {
      const path = pathOf(e);
      if (ev.target.type !== M.editor.MouseTargetType.GUTTER_GLYPH_MARGIN || !path || !debuggable()) return;
      const line = ev.target.position?.lineNumber;
      if (line) toggle(path, line);
    });
    e.onMouseMove((ev) => {
      const line = ev.target.type === M.editor.MouseTargetType.GUTTER_GLYPH_MARGIN && debuggable() ? ev.target.position?.lineNumber : null;
      const has = line && (breakpoints.get(pathOf(e)!) ?? []).includes(line);
      marks.get(e)!.hint.set(line && !has ? [{ range: new M.Range(line, 1, line, 1), options: { glyphMarginClassName: "debug-breakpoint-hint" } }] : []);
    });
    e.onMouseLeave(() => marks.get(e)?.hint.clear());
    e.onDidChangeModel(() => draw(e));
    // Typing above a breakpoint moves it with its line.
    e.onDidChangeModelContent(() => {
      const path = pathOf(e);
      if (!path || !breakpoints.has(path)) return;
      const lines = marks.get(e)!.breakpoints.getRanges().map((r) => r.startLineNumber);
      setLines(path, lines);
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
    const all = [...breakpoints].flatMap(([path, lines]) => lines.map((line) => ({ path, line })));
    removeAll.hidden = !all.length;
    if (!all.length) return points.replaceChildren(h("p", { class: "debug-empty" }, "No breakpoints."));
    points.replaceChildren(...all.map(({ path, line }) =>
      h("div", { class: "debug-point" },
        h("button", { class: "row", title: `${path}:${line}`, onclick: () => app.openFile(path, line) },
          h("span", { class: "debug-dot" }), h("span", { class: "debug-frame-name" }, name(path)), h("span", { class: "debug-where" }, `line ${line}`)),
        iconButton("x", `Remove the breakpoint on line ${line} of ${name(path)}`, () => toggle(path, line)))));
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
        if (s.adapter === "gdb" && /^(No source file named .*\.|Breakpoint \d+ \(.*\) pending\.)\n?$/.test(body.output ?? "")) break;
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
    s.state = "paused";
    s.threadId = body.threadId ?? s.threadId;
    const stops = ++s.stops;
    const reason: string = body.reason ?? "";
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
    const top = s.frames.find((f) => f.source?.path) ?? s.frames[0];
    if (top) s.why += top.source?.path ? ` in ${top.name}, ${name(top.source.path)} line ${top.line}` : ` in ${top.name}`;
    render();
    app.showPanel("debug");
    if (top) await choose(s, top);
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

  async function start(path = app.activePath() ?? "") {
    if (!DEBUGGABLE.test(path)) return app.toast("Dewim can debug Python, C, C++ and Rust files. Open one first.");
    if (session && session.state !== "ended") await stopNow();
    if (path === app.activePath()) await app.save();
    output.replaceChildren();
    app.showPanel("debug");
    app.showPanel("debug-console");
    const placeholder = new Session(0, "", path);
    placeholder.why = /\.py$/i.test(path) ? `Starting ${name(path)}…` : `Building ${name(path)} with debug information…`;
    session = placeholder;
    render();
    starting++;
    let r: Started;
    try {
      r = await call<Started>("debug.start", { path });
    } catch (err) {
      starting--;
      return end(placeholder, message(err), "error");
    }
    starting--;
    // Stopped, or started again, while it was building.
    if (session !== placeholder || placeholder.state === "ended") return void (r.id !== null && call("debug.stop", { id: r.id }).catch(() => {}));
    if (r.log.trim()) print(stripColours(r.log).replace(/\n*$/, "\n"), r.id === null ? "stderr" : "console");
    if (r.id === null) return end(placeholder, `${name(path)} didn't compile. The messages above say why.`, "error");
    const s = new Session(r.id, r.adapter, path);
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

  api = { start, stop: stopNow, resume: step };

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
  app.addCommand({ id: "debug.continue", title: "Debug: continue (F5)", run: () => step("continue") });
  app.addCommand({ id: "debug.step_over", title: "Debug: step over", keys: "F10", run: () => step("next") });
  app.addCommand({ id: "debug.step_into", title: "Debug: step into", keys: "F11", run: () => step("stepIn") });
  app.addCommand({ id: "debug.step_out", title: "Debug: step out", keys: "Shift+F11", run: () => step("stepOut") });
  app.addCommand({ id: "debug.stop", title: "Stop debugging (Shift+F5)", run: stopNow });
  app.addCommand({
    id: "debug.restart",
    title: "Restart debugging",
    keys: "Ctrl+Shift+F5",
    run: () => (session ? start(session.path) : start()),
  });
  app.addCommand({
    id: "debug.remove_breakpoints",
    title: "Remove all breakpoints",
    run: () => {
      const paths = [...breakpoints.keys()];
      breakpoints.clear();
      remember();
      drawAll();
      renderBreakpoints();
      paths.forEach(sendLater);
    },
  });
  app.addCommand({ id: "view.debug", title: "Show run and debug", run: () => app.showPanel("debug") });

  render();
  renderBreakpoints();
}

function message(err: unknown) {
  return err instanceof Error ? err.message : String(err);
}
