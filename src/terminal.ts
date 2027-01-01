// The terminal panel: one or more shells, each in its own small tab.

import "./terminal.css";
import type { FitAddon } from "@xterm/addon-fit";
import type { Terminal } from "@xterm/xterm";
import { call, on } from "./api";
import { fileIcon, icon, iconButton } from "./icons";
import { askAgent } from "./ask";
import * as debug from "./debug";
import { basename, onWindows } from "./paths";
import { duration, size, type Job, type Plan, type Usage } from "./run";
import { h, type App } from "./types";

interface Session {
  /** Null until the shell has started, and again after it has ended. */
  id: number | null;
  term: Terminal;
  fit: FitAddon;
  screen: HTMLElement;
  tab: HTMLElement;
  /** Keystrokes that wait for the write before them. */
  input: string;
  sending: boolean;
  closed: boolean;
  /** The N in "Terminal N", for a plain terminal tab. */
  number?: number;
  /** For a tab that runs one program instead of a shell. */
  program?: Program;
  /** For a tab that runs a job: how the last run went, and a way to run it again. */
  run?: Run;
  again?: () => void;
}

interface Program {
  title: string;
  cmd: string[];
  /** Null for a program that has nothing to do with the open folder. */
  cwd: string | null;
  /** Close its tab when it worked. */
  close: boolean;
  onEnd: (code: number | null) => void;
}

interface Run {
  job: Job;
  state: "compiling" | "running" | "ended";
  started: number;
  compiled: number | null;
  code: number | null;
  usage: Usage | null;
  stopped: boolean;
}

/** Exit codes that mean the system ended the program. */
const CRASHES: Record<number, string> = onWindows ? {
  0xc000013a: "Interrupted",
  0xc0000409: "Crashed: aborted",
  0xc0000094: "Crashed: impossible calculation",
  0xc00000fd: "Crashed: too many calls inside each other",
  0xc0000005: "Crashed: used memory it doesn't own",
} : {
  130: "Interrupted",
  134: "Crashed: aborted",
  136: "Crashed: impossible calculation",
  137: "Killed",
  139: "Crashed: used memory it doesn't own",
};

let xterm: Promise<typeof import("./terminal-xterm")> | undefined;
const loadXterm = () => (xterm ??= import("./terminal-xterm"));

/** Windows wraps and redraws lines itself, in two ways: xterm.js has to know which. */
async function windowsPty() {
  const agent = (navigator as { userAgentData?: { getHighEntropyValues(names: string[]): Promise<{ platformVersion?: string }> } }).userAgentData;
  const version = await agent?.getHighEntropyValues(["platformVersion"]).catch(() => null);
  // 13 and up stands for Windows 11, whose first build is 22000. 19045 is the last one of Windows 10.
  return { backend: "conpty" as const, buildNumber: parseInt(version?.platformVersion ?? "") >= 13 ? 22000 : 19045 };
}

/** A blinking cursor repaints the screen twice a second, so it blinks only while you type. */
const BLINK_FOR = 10_000;

/** Run a job in a terminal tab of its own, or again in the one it has. */
export let runJob: (job: Job) => Promise<void>;
/** Whether a job runs now. */
export let isRunning: (key: string) => boolean;
export let stopJob: (key: string) => void;
/** Show the terminal tab of a job. */
export let showJob: (key: string) => void;
const jobListeners: (() => void)[] = [];
/** Calls back when a job starts or ends. */
export const onJobs = (cb: () => void) => void jobListeners.push(cb);

export const runInTerminal = (path: string) => runJob({
  key: path,
  file: path,
  name: basename(path),
  icon: () => fileIcon(path, 13),
  prepare: () => call<Plan>("run.prepare", { path }),
  cancel: () => void call("run.cancel", { path }).catch(console.error),
});

let startProgram: (program: Program) => void;
/** Run a program in a terminal tab of its own, in `cwd` if it needs a folder. Gives its exit code, or null when it was closed or didn't start. */
export const runProgram = (title: string, cmd: string[], cwd: string | null, close = false) =>
  new Promise<number | null>((onEnd) => startProgram({ title, cmd, cwd, close, onEnd }));

/** Colours for programs in the terminal, on the dark and the light panel. */
const DARK = {
  black: "#3a3a3a", red: "#e58e84", green: "#80bda3", yellow: "#d0a46c", blue: "#8fb3d9", magenta: "#c3a1d6", cyan: "#7fbcc2", white: "#d8d8d8",
  brightBlack: "#7d7d7d", brightRed: "#f0a89f", brightGreen: "#9dd3bb", brightYellow: "#e6c08d", brightBlue: "#aecbe8", brightMagenta: "#d8bde8", brightCyan: "#a0d3d8", brightWhite: "#ffffff",
};
const LIGHT = {
  black: "#1b1d1c", red: "#b0372b", green: "#1c6b48", yellow: "#85570f", blue: "#245f8f", magenta: "#7a3f96", cyan: "#176d78", white: "#5c615f",
  brightBlack: "#727775", brightRed: "#c4483b", brightGreen: "#25835a", brightYellow: "#9a6715", brightBlue: "#2f73ab", brightMagenta: "#9150b0", brightCyan: "#1f8290", brightWhite: "#1b1d1c",
};

/** What is selected in a terminal, or else its last lines. */
function outputOf(term: Terminal): string {
  if (term.hasSelection()) return term.getSelection().trim();
  const buffer = term.buffer.active;
  const lines: string[] = [];
  for (let i = Math.max(0, buffer.length - 200); i < buffer.length; i++) {
    const line = buffer.getLine(i);
    // A long line goes on in the next row.
    if (line?.isWrapped && lines.length) lines[lines.length - 1] += line.translateToString(true);
    else lines.push(line?.translateToString(true) ?? "");
  }
  return lines.join("\n").trim();
}

type PtyEvent = { id: number; data?: string; code?: number | null; usage?: Usage | null };

export function init(app: App) {
  const sessions: Session[] = [];
  let active: Session | null = null;
  // Output can arrive before pty.open has told us the id.
  const early = new Map<number, PtyEvent[]>();
  let opening = 0;

  const list = h("div", { class: "terminal-tab-list", style: "display: contents" });
  const add = iconButton("plus", "New terminal", () => create());
  const askIt = iconButton("agent", "Ask an agent about this output, or the part you selected", () => {
    const output = active && outputOf(active.term);
    if (output) askAgent({ path: active?.run?.job.file, output });
    else app.toast("There is no output yet.");
  });
  const body = h("div", { class: "terminal-body" });
  const result = h("div", { class: "run-result", role: "status" });
  const panel = h("div", { class: "terminal" }, h("div", { class: "terminal-tabs" }, list, add, askIt, result), body);

  const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();

  function handle(s: Session, e: PtyEvent) {
    if (e.data !== undefined) return s.term.write(e.data);
    s.id = null;
    if (s.run) {
      Object.assign(s.run, { state: "ended", code: e.code ?? null, usage: e.usage ?? null });
      return showResult();
    }
    if (s.program) {
      s.program.onEnd(e.code ?? null);
      if (s.program.close && e.code === 0) return close(s);
      s.term.write(`\r\n\x1b[2m[Ended${e.code ? ` with code ${e.code}` : ""}]\x1b[0m\r\n`);
      return;
    }
    if (e.code === 0) return close(s);
    s.term.write(`\r\n\x1b[2m[Ended with code ${e.code ?? "unknown"}. Press Enter to start again.]\x1b[0m\r\n`);
  }

  function receive(e: PtyEvent) {
    const s = sessions.find((s) => s.id === e.id);
    if (s) handle(s, e);
    else if (opening) early.set(e.id, [...(early.get(e.id) ?? []), e]);
  }
  on<PtyEvent>("pty-data", receive);
  on<PtyEvent>("pty-exit", receive);

  async function open(s: Session) {
    opening++;
    try {
      const plan = s.run ? await prepare(s, s.run) : null;
      if (s.run && !plan) return;
      const { cols, rows } = s.term;
      const id = await call<number>("pty.open", plan ? { cwd: plan.cwd, cmd: plan.cmd, env: plan.env ?? null, cols, rows, measure: true } : { cwd: s.program ? s.program.cwd : app.root(), cmd: s.program?.cmd, cols, rows });
      if (s.closed) {
        call("pty.close", { id }).catch(console.error);
        return;
      }
      s.id = id;
      if (s.run) {
        Object.assign(s.run, { state: "running", started: performance.now() });
        if (s.run.stopped) stopRun(s);
        showResult();
      }
      if (s.term.cols !== cols || s.term.rows !== rows) resize(s);
      for (const e of early.get(id) ?? []) handle(s, e);
    } catch (err) {
      if (s.run) s.run.state = "ended";
      showResult();
      s.term.write(`${err instanceof Error ? err.message : err}\r\n${s.program ? "" : "Press Enter to try again.\r\n"}`);
      s.program?.onEnd(null);
    } finally {
      if (--opening === 0) early.clear();
    }
    flush(s);
  }

  /** Null when the job can't run. */
  async function prepare(s: Session, run: Run): Promise<Plan | null> {
    Object.assign(run, { state: "compiling", started: performance.now(), compiled: null, code: null, usage: null, stopped: false });
    showResult();
    const plan = await run.job.prepare();
    run.compiled = plan.compiled_ms;
    if (plan.log) s.term.write(plan.log.replace(/\r?\n/g, "\r\n"));
    if (s.closed) return null;
    if (plan.cmd && !run.stopped) return plan;
    run.state = "ended";
    showResult();
    return null;
  }

  let ticking = 0;

  /** How the program in the open tab is doing, beside the tabs. */
  function showResult() {
    jobListeners.forEach((cb) => cb());
    clearInterval(ticking);
    const s = active;
    const run = s?.run;
    result.hidden = !run;
    if (!s || !run) return;
    const stat = (name: string, value: string | HTMLElement) => h("span", {}, name, h("b", {}, value));
    const pill = (text: string, kind = "") => h("span", { class: `pill ${kind}`, role: "status" }, text);
    const parts: HTMLElement[] = [];
    if (run.state === "ended") {
      const u = run.usage;
      if (run.stopped) parts.push(pill("Stopped"));
      else if (!u) parts.push(pill(run.compiled !== null ? "Didn't compile" : "Didn't start", "bad"));
      else if (run.code === 0) parts.push(pill("Finished", "good"));
      else parts.push(pill(CRASHES[(run.code ?? 0) >>> 0] ?? `Ended with code ${run.code ?? "unknown"}`, "bad"));
      if (u) parts.push(stat("Time", duration(u.ms)));
      if (u?.cpu_ms !== undefined) parts.push(stat("CPU time", duration(u.cpu_ms)));
      if (u && "peak_kb" in u) parts.push(stat("Peak memory", u.peak_kb ? size(u.peak_kb * 1024) : "too quick to see"));
    } else {
      // Only the time changes while it runs, so that the button stays put under the pointer.
      const time = h("span");
      const tick = () => (time.textContent = `${((performance.now() - run.started) / 1000).toFixed(1)} s`);
      tick();
      ticking = window.setInterval(tick, 100);
      parts.push(pill(run.state === "compiling" ? "Preparing" : "Running"), stat("Time", time));
    }
    if (run.compiled !== null && (run.usage || run.state === "running")) parts.push(stat("Compiled in", duration(run.compiled)));
    parts.push(run.state === "ended"
      ? iconButton("play", "Run again (F5)", () => runJob(run.job))
      : iconButton("stop", "Stop (Shift+F5)", () => stopRun(s)));
    result.replaceChildren(...parts);
  }

  function stopRun(s: Session) {
    if (!s.run || s.run.state === "ended") return;
    s.run.stopped = true;
    if (s.id !== null) call("pty.close", { id: s.id }).catch(console.error);
    else s.run.job.cancel?.();
  }

  /** One write at a time, so keys can't overtake each other. */
  async function flush(s: Session) {
    if (s.sending) return;
    s.sending = true;
    while (s.input && s.id !== null) {
      const data = s.input;
      s.input = "";
      await call("pty.write", { id: s.id, data }).catch(console.error);
    }
    s.sending = false;
  }

  function resize(s: Session) {
    if (s.id !== null) call("pty.resize", { id: s.id, cols: s.term.cols, rows: s.term.rows }).catch(console.error);
  }

  /** Terminals still waiting for xterm.js to load. */
  let pending = 0;

  function create(job?: Job, program?: Program) {
    pending++;
    Promise.all([loadXterm(), onWindows ? windowsPty() : undefined]).then(
      ([x, pty]) => createWith(x, pty, job, program),
      (err) => app.toast(`The terminal didn't load: ${(err as Error).message}`, "error"),
    ).finally(() => pending--);
  }

  function createWith({ Terminal, FitAddon }: typeof import("./terminal-xterm"), pty?: Awaited<ReturnType<typeof windowsPty>>, job?: Job, program?: Program) {
    if (job && sessionOf(job.key)) return; // clicked twice while xterm.js was loading
    const term = new Terminal({
      fontFamily: css("--mono"),
      fontSize: 13,
      scrollback: 5000,
      cursorBlink: false,
      ...(pty && { windowsPty: pty }),
      theme: {
        background: css("--bg"),
        foreground: css("--text"),
        cursor: css("--text"),
        selectionBackground: css("--line"),
        ...(document.documentElement.dataset.theme === "light" ? LIGHT : DARK),
      },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    // A closed terminal's number is free again: the new tab takes the lowest free one.
    let number: number | undefined;
    if (!job && !program) {
      const taken = new Set(sessions.map((s) => s.number));
      for (number = 1; taken.has(number); number++);
    }
    const name = job?.name ?? program?.title ?? `Terminal ${number}`;
    const screen = h("div", { class: "terminal-screen" });
    const tab = h("div", { class: "terminal-tab" },
      h("button", { onclick: () => show(s) }, job?.icon() ?? icon("terminal", 13), name),
      iconButton("x", `Close ${name}`, () => close(s)),
    );
    const s: Session = { id: null, term, fit, screen, tab, input: "", sending: false, closed: false, number, program };
    if (job) s.run = { job, state: "compiling", started: performance.now(), compiled: null, code: null, usage: null, stopped: false };
    sessions.push(s);
    list.append(tab);
    body.append(screen);
    show(s);
    term.open(screen);
    refit();

    let starting = true;
    const start = () => {
      starting = true;
      s.input = "";
      if (s.run) term.reset();
      open(s).finally(() => (starting = false));
    };
    let still = 0;
    term.onData((data) => {
      term.options.cursorBlink = true;
      clearTimeout(still);
      still = window.setTimeout(() => (term.options.cursorBlink = false), BLINK_FOR);
      if (s.id === null && !starting) {
        // Not a program that was started for one purpose: that would do it twice.
        if (data === "\r" && !s.program) start();
        return;
      }
      s.input += data;
      flush(s);
    });
    term.onResize(() => resize(s));
    const copy = () => navigator.clipboard.writeText(term.getSelection()).catch(() => app.toast("Couldn't copy.", "error"));
    term.attachCustomKeyEventHandler((e) => {
      if (e.getModifierState("AltGraph")) return true; // types a character, such as \ or @
      if (e.ctrlKey && e.code === "Backquote") return false; // toggles the panel
      if (s.run && e.key === "F5" && !e.ctrlKey && !e.altKey) {
        if (e.type === "keydown") e.shiftKey ? stopRun(s) : runJob(s.run.job);
        e.preventDefault();
        return false;
      }
      if (e.ctrlKey && e.shiftKey && e.code === "KeyC") {
        if (e.type === "keydown" && term.hasSelection()) copy();
        e.preventDefault();
        return false;
      }
      // As in Windows' own terminal: Ctrl+V pastes too, and Ctrl+C copies what is selected, or else stops the program.
      if (onWindows && e.ctrlKey && !e.shiftKey && !e.altKey) {
        const key = e.key.toLowerCase();
        if (key === "v") return false;
        if (key === "c" && e.type === "keydown" && term.hasSelection()) {
          copy();
          term.clearSelection();
          e.preventDefault();
          return false;
        }
      }
      // Let the browser paste, which xterm.js then handles.
      return !(e.ctrlKey && e.shiftKey && e.code === "KeyV");
    });
    if (s.run) s.again = () => void (starting || start());
    start();
    term.focus();
  }

  app.addCommand({
    id: "run.stop",
    title: "Stop the running program",
    keys: "Shift+F5",
    run: () => {
      if (debug.active()) return debug.stop();
      const s = active?.run ? active : sessions.find((s) => s.run && s.run.state !== "ended");
      if (s) stopRun(s);
    },
  });

  const sessionOf = (key: string) => sessions.find((s) => s.run?.job.key === key);
  isRunning = (key) => (sessionOf(key)?.run?.state ?? "ended") !== "ended";
  stopJob = (key) => {
    const s = sessionOf(key);
    if (s) stopRun(s);
  };
  showJob = (key) => {
    app.showPanel("terminal");
    const s = sessionOf(key);
    if (s) show(s);
  };
  runJob = async (job) => {
    app.showPanel("terminal");
    const s = sessionOf(job.key);
    if (!s) return create(job);
    s.run!.job = job; // its command line may have changed
    show(s);
    // The old run has to end before the next one starts, or its exit would be taken for the new one's.
    const busy = () => s.run!.state !== "ended";
    if (busy()) {
      stopRun(s);
      for (let i = 0; busy() && i < 100; i++) await new Promise((r) => setTimeout(r, 50));
    }
    if (!s.closed) s.again?.();
  };

  startProgram = (program) => {
    app.showPanel("terminal");
    create(undefined, program);
  };

  function show(s: Session) {
    active = s;
    for (const other of sessions) {
      other.screen.hidden = other !== s;
      other.tab.classList.toggle("active", other === s);
    }
    refit();
    showResult();
    s.term.focus();
  }

  function close(s: Session) {
    if (s.closed) return;
    s.closed = true;
    if (s.id !== null) call("pty.close", { id: s.id }).catch(console.error);
    else if (s.run?.state === "compiling") stopRun(s);
    s.program?.onEnd(null);
    const at = sessions.indexOf(s);
    sessions.splice(at, 1);
    s.term.dispose();
    s.screen.remove();
    s.tab.remove();
    const next = sessions[at] ?? sessions[at - 1];
    if (active !== s) return showResult();
    active = null;
    if (next) show(next);
    else showResult();
  }

  function refit() {
    if (active?.term.element && body.clientWidth && body.clientHeight) active.fit.fit();
  }
  new ResizeObserver(refit).observe(body);

  /** Show and focus the terminal, or hide the bottom area if it already has the focus. */
  function toggle() {
    const area = panel.closest<HTMLElement>("#bottom");
    if (area && panel.contains(document.activeElement)) area.hidden = true;
    else app.showPanel("terminal");
  }

  app.addPanel("bottom", "terminal", "Terminal", panel, () => {
    // Wait until the panel has its size.
    requestAnimationFrame(() => {
      if (!active) pending || create();
      else show(active);
    });
  });
  app.addCommand({ id: "terminal.toggle", title: "Toggle terminal", keys: "Ctrl+`", run: toggle });
  app.addCommand({
    id: "terminal.new",
    title: "New terminal",
    run: () => {
      const first = sessions.length === 0;
      app.showPanel("terminal");
      if (!first) create();
    },
  });
}
