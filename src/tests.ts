// The test panel: a tree of the project's tests, their results, and marks in the
// editor. core/src/testing.rs finds and runs them.

import "./tests.css";
import type * as monaco from "monaco-editor";
import { call, on } from "./api";
import { debugTest, editBreakpoint, DEBUGGABLE } from "./debug";
import { arrange } from "./files";
import { icon, iconButton } from "./icons";
import { showMenu, type MenuItem } from "./menu";
import { isNewText, M, whenMonaco } from "./monaco";
import { inside, key, pathOf as fileOf, relative as relativeTo, same } from "./paths";
import { duration } from "./run";
import { h, type App } from "./types";
import type { Changes } from "./watch";

type State = "none" | "waiting" | "running" | "passed" | "failed" | "skipped";

/** A file, a group in it such as a class, or a test. */
interface Entry {
  suite: Suite;
  file: string;
  /** Below the file, from the outside in; empty for the file itself. */
  names: string[];
  line: number | null;
  parent: Entry | null;
  children: Entry[];
  /** Only seen in a run, such as a test that a macro or a loop makes. */
  made: boolean;
  /** Its own result; for one with children, `stateOf` counts theirs. */
  state: State;
  ms: number | null;
  message: string;
  at: { path: string; line: number } | null;
  row?: HTMLElement;
  /** What the row shows, to draw it again only when that changes. */
  drawn?: string;
}

/** The tests of one project folder that one tool runs. */
interface Suite {
  runner: string;
  dir: string;
}

interface Found extends Suite {
  tests: { file: string; names: string[]; line: number | null; group: boolean }[];
  broken: { file: string; message: string; line: number | null }[];
  problem: string | null;
}

interface Result {
  run: number;
  file: string;
  names: string[];
  line: number | null;
  state: State;
  ms: number | null;
  message: string;
  at: { path: string; line: number } | null;
}

/** Files that can hold tests. Only the backend knows which do. */
const SOURCE = /\.(py|rs|go|[cm]?[jt]sx?)$/;
/** Files that decide what a project's tests are. */
const PROJECT = /\/(pytest\.ini|pyproject\.toml|tox\.ini|setup\.cfg|Cargo\.toml|package\.json|go\.mod)$/;
/** What may be a folder: its name has no dot. */
const FOLDER = /\/[^./]+$/;
/** Projects with up to this many tests start with all of them in sight. */
const FEW = 40;
const WHY = "Finding and running tests runs code from this folder.";

const every = function* (entry: Entry): Generator<Entry> {
  yield entry;
  for (const c of entry.children) yield* every(c);
};
const busy = (s: State) => s === "waiting" || s === "running";

/** The state of a test, or what those in a group add up to. */
function stateOf(e: Entry): State {
  if (!e.children.length) return e.state;
  const all = e.children.map(stateOf);
  // A group fails by itself when its set-up does, and then says why.
  if (all.includes("failed") || (e.state === "failed" && e.message)) return "failed";
  return (["running", "waiting", "passed", "skipped"] as const).find((s) => all.includes(s)) ?? "none";
}

export function init(app: App): void {
  /** By the key of their path. */
  const files = new Map<string, Entry>();
  let suites: Suite[] = [];
  /** What went wrong, by the project or run it went wrong in. */
  const problems = new Map<string, string>();
  /** All tests were looked for, not only those of files that were open. */
  let complete = false;
  let finding = 0;
  /** `failed` holds the keys of what has failed in this run. */
  let run: { id: number; started: number; stopping: boolean; failed: Set<string> } | null = null;
  let lastRun = "";
  const closed = new Set<string>();
  const opened = new Set<string>();

  // ---------- The panel ----------

  const tools = h("div", { class: "tests-tools" });
  const summary = h("div", { class: "tests-summary", role: "status" });
  const tree = h("div", { class: "tests-tree" });
  app.addPanel("side", "tests", "Tests", h("section", {},
    h("header", { class: "side-head" }, h("h2", {}, "Tests"), tools), summary, tree), () => {
    if (!complete && !finding) void findAll();
    draw();
  });
  const output = h("pre", { class: "tests-output", tabIndex: 0 });
  app.addPanel("bottom", "tests-output", "Test output", output);

  const button = (name: Parameters<typeof iconButton>[0], title: string, command: string) => iconButton(name, title, () => app.runCommand(command));
  const buttons = {
    output: button("terminal", "Show the output", "tests.output"),
    refresh: button("refresh", "Look for tests again", "tests.refresh"),
    failed: button("restart", "Run the failed tests again", "tests.run_failed"),
    all: button("play-all", "Run all tests", "tests.run_all"),
    stop: button("stop", "Stop", "tests.stop"),
  };
  tools.append(...Object.values(buttons));

  const keyOf = (e: Entry) => [e.file, ...e.names].join("\0");
  const relative = (path: string) => relativeTo(app.root() ?? "", path);
  const isOpen = (e: Entry) => {
    const key = keyOf(e);
    if (closed.has(key)) return false;
    return opened.has(key) || stateOf(e) === "failed" || total <= FEW;
  };
  const leaves = () => [...files.values()].flatMap((f) => [...every(f)]).filter((e) => (e.names.length ? !e.children.length : e.state === "failed"));

  /** How many tests there are, as last drawn. */
  let total = 0;
  let frame = 0;
  /** Draw once for all that changes at one time. */
  function draw() {
    frame ||= requestAnimationFrame(() => {
      frame = 0;
      drawPanel();
      marks.forEach((_, e) => mark(e));
    });
  }

  function drawPanel() {
    const all = leaves();
    total = all.length;
    const count = (s: State) => all.filter((e) => e.state === s).length;
    const [passed, failed, skipped] = [count("passed"), count("failed"), count("skipped")];
    buttons.stop.hidden = !run;
    buttons.all.hidden = !!run;
    buttons.all.disabled = !files.size;
    buttons.failed.hidden = !!run || !failed;
    buttons.output.hidden = !output.firstChild;
    const parts = [failed && h("b", { class: "failed" }, `${failed} failed`), passed && h("b", { class: "passed" }, `${passed} passed`), skipped && h("span", {}, `${skipped} skipped`)].filter((p) => p !== 0) as HTMLElement[];
    const now = run?.stopping ? "Stopping…" : run ? `Running, ${all.filter((e) => busy(e.state)).length} to go` : finding ? "Looking for tests…" : parts.length ? lastRun : files.size ? `${total} ${total === 1 ? "test" : "tests"}` : "";
    summary.replaceChildren(...parts, ...(now ? [h("span", {}, now)] : []));
    summary.hidden = !parts.length && !now;

    const rows: HTMLElement[] = [];
    const add = (e: Entry, depth: number) => {
      rows.push(row(e, depth));
      if (e.children.length && isOpen(e)) e.children.forEach((c) => add(c, depth + 1));
    };
    [...files.values()].sort((a, b) => a.file.localeCompare(b.file)).forEach((f) => add(f, 0));
    const notes = !app.root() ? [note("Open a folder to see its tests.")]
      : !app.trusted() ? [note(WHY, h("button", { onclick: () => app.askTrust(WHY) }, "Trust folder…"))]
      : [...[...problems.values()].map((p) => note(p)), ...(complete && !finding && !files.size && !problems.size ? [note("No tests found. Dewim looks for pytest and unittest, cargo test, Node's test runner, Vitest, Jest and go test.")] : [])];
    arrange(tree, [...notes, ...rows]);
  }

  const note = (text: string, action: HTMLElement | null = null) => {
    const [first, ...rest] = text.split("\n");
    return h("div", { class: "tests-note" }, h("p", {}, first), rest.length ? h("pre", {}, rest.join("\n")) : null, action);
  };

  function row(e: Entry, depth: number): HTMLElement {
    const state = stateOf(e);
    const group = e.children.length > 0;
    const expanded = group && isOpen(e);
    const now = [state, group, expanded, e.ms, e.message, e.at?.line, depth, !!run].join("\0");
    if (e.row && e.drawn === now) return e.row;
    e.drawn = now;
    const name = e.names.at(-1) ?? relative(e.file);
    const slash = name.lastIndexOf("/");
    const main = h("button", { class: "row", title: e.names.length ? `${e.names.join(" > ")}\n${relative(e.file)}${e.line ? `:${e.line}` : ""}` : e.file, onclick: () => (group ? toggle(e) : open(e)) },
      group ? icon("chevron", 14) : h("span", { class: "tests-leaf" }),
      sign(state),
      h("span", { class: "tests-name" }, ...(e.names.length || slash < 0 ? [name] : [h("small", {}, name.slice(0, slash + 1)), name.slice(slash + 1)])),
      e.ms !== null && !busy(state) && !group ? h("span", { class: "tests-time" }, duration(e.ms)) : null);
    if (group) main.setAttribute("aria-expanded", String(expanded));
    main.style.paddingLeft = `${4 + depth * 14}px`;
    main.onkeydown = (k) => keys(k, e);
    main.oncontextmenu = (m) => {
      m.preventDefault();
      menu(e, m.clientX, m.clientY, () => main.focus());
    };
    const el = h("div", { class: "tests-row" },
      h("div", { class: "tests-line" }, main,
        iconButton("play", `Run ${name}`, () => start([e])),
        canDebug(e) ? iconButton("bug", `Debug ${name}`, () => debug(e)) : null),
      e.message && !busy(e.state) ? h("button", { class: `tests-message ${e.state}`, title: e.at ? `Go to ${relative(e.at.path)}:${e.at.line}` : e.message, style: `margin-left: ${36 + depth * 14}px`, onclick: () => open(e, true) }, e.message) : null);
    // The focus stays on a row that is drawn again.
    const at = e.row ? [...e.row.querySelectorAll("button")].indexOf(document.activeElement as HTMLButtonElement) : -1;
    if (e.row?.isConnected) e.row.replaceWith(el);
    if (at >= 0) (el.querySelectorAll("button")[at] ?? main).focus();
    return (e.row = el);
  }

  const LABELS: Record<State, string> = { none: "Not run", waiting: "Waiting", running: "Running", passed: "Passed", failed: "Failed", skipped: "Skipped" };
  function sign(state: State): HTMLElement {
    const name = ({ passed: "check", failed: "error", skipped: "skip" } as const)[state as "passed"] ?? "dot";
    return h("span", { class: `tests-sign ${state}`, role: "img", "aria-label": LABELS[state] }, icon(name, 14));
  }

  function toggle(e: Entry) {
    const key = keyOf(e);
    const was = isOpen(e);
    (was ? closed : opened).add(key);
    (was ? opened : closed).delete(key);
    drawPanel();
  }

  /** Go to a test, or to the line where it failed. */
  function open(e: Entry, failure = false) {
    const at = failure ? e.at : null;
    void app.openFile(at?.path ?? e.file, at?.line ?? e.line ?? e.parent?.line ?? undefined);
  }

  function keys(k: KeyboardEvent, e: Entry) {
    if (k.ctrlKey || k.altKey || k.metaKey) return;
    const all = [...tree.querySelectorAll<HTMLElement>(".tests-line > .row")];
    const at = all.indexOf(k.currentTarget as HTMLElement);
    const group = e.children.length > 0;
    if (k.key === "ArrowDown") all[at + 1]?.focus();
    else if (k.key === "ArrowUp") all[at - 1]?.focus();
    else if (k.key === "ArrowRight") group && !isOpen(e) ? toggle(e) : all[at + 1]?.focus();
    else if (k.key === "ArrowLeft") group && isOpen(e) ? toggle(e) : e.parent?.row?.querySelector<HTMLElement>(".row")?.focus();
    else if (k.key === "ContextMenu" || (k.key === "F10" && k.shiftKey)) {
      const r = (k.currentTarget as HTMLElement).getBoundingClientRect();
      menu(e, r.left + 24, r.bottom, () => e.row?.querySelector<HTMLElement>(".row")?.focus());
    } else return;
    k.preventDefault();
  }

  const canDebug = (e: Entry) => e.suite.runner === "python";
  function menu(e: Entry, x: number, y: number, back: () => void, more: MenuItem[] = []) {
    showMenu([
      ["Run", "", () => start([e])],
      ...(canDebug(e) ? [["Debug", "", () => debug(e)] as MenuItem] : []),
      ...(e.message ? [["Copy the message", "", () => navigator.clipboard.writeText(e.message).then(() => app.toast("Copied."), () => app.toast("Couldn't copy.", "error"))] as MenuItem] : []),
      ...more,
    ], x, y, e.names.at(-1) ?? relative(e.file), back);
  }

  // ---------- Finding ----------

  /** Put what was found in place of what was known, of all files or those of one file or folder. Results stay. */
  function take(found: Found[], only?: string) {
    remember(found);
    const before = new Map(files);
    const looked = (path: string) => !only || inside(only, path);
    for (const path of before.keys()) if (looked(path)) files.delete(path);
    for (const s of found) {
      const suite: Suite = suites.find((x) => x.runner === s.runner && same(x.dir, s.dir)) ?? { runner: s.runner, dir: s.dir };
      if (!suites.includes(suite)) suites.push(suite);
      const entryOf = (path: string) => {
        let f = files.get(key(path));
        if (!f) files.set(key(path), (f = entry(suite, path, [], null)));
        return f;
      };
      for (const t of s.tests) {
        const e = below(entryOf(t.file), t.names, false);
        e.line = t.line;
      }
      for (const b of s.broken) Object.assign(entryOf(b.file), { state: "failed", message: b.message, line: b.line, at: b.line ? { path: b.file, line: b.line } : null });
    }
    if (!only) suites = suites.filter((s) => found.some((f) => f.runner === s.runner && same(f.dir, s.dir)));
    for (const [path, old] of before) {
      const now = files.get(path);
      if (!now || now === old) continue;
      for (const o of every(old)) {
        if (!o.names.length) continue;
        // One from a run stays while the group it is in is still there.
        const e = lookup(now, o.names) ?? (o.made && lookup(now, o.names.slice(0, -1)) ? below(now, o.names, true) : null);
        if (e) Object.assign(e, { state: o.state, ms: o.ms, message: o.message, at: o.at, row: o.row, drawn: undefined });
      }
      if (!now.children.length && now.state !== "failed") files.delete(path);
      now.row = old.row;
    }
  }

  function remember(found: Found[]) {
    for (const { runner, dir, problem } of found) problem ? problems.set(`${runner} ${dir}`, problem) : problems.delete(`${runner} ${dir}`);
  }

  const entry = (suite: Suite, file: string, names: string[], parent: Entry | null, made = false): Entry =>
    ({ suite, file, names, line: null, parent, children: [], made, state: "none", ms: null, message: "", at: null });

  function lookup(from: Entry, names: string[]): Entry | undefined {
    let e: Entry | undefined = from;
    for (const n of names) e = e?.children.find((c) => c.names.at(-1) === n);
    return e;
  }

  /** The entry with these names below a file, added if it isn't there. */
  function below(file: Entry, names: string[], made: boolean): Entry {
    let e = file;
    for (const [i, n] of names.entries()) {
      let next = e.children.find((c) => c.names.at(-1) === n);
      if (!next) e.children.push((next = entry(file.suite, file.file, names.slice(0, i + 1), e, made)));
      e = next;
    }
    return e;
  }

  /** Counts the folders opened, so that an answer about an earlier one is dropped. */
  let folder = 0;

  async function findAll() {
    const root = app.root();
    if (!root || !app.trusted()) return;
    const mine = folder;
    finding++;
    draw();
    try {
      const found = await call<Found[]>("testing.find", { root });
      if (mine !== folder) return;
      problems.clear();
      take(found);
      complete = true;
    } catch (err) {
      if (mine === folder) problems.set("", (err as Error).message);
    } finally {
      if (mine === folder) finding--;
      draw();
    }
  }

  const turns = new Map<string, number>();
  /** Look at one file or folder again. */
  async function findIn(file: string) {
    const root = app.root();
    if (!root || !app.trusted() || !inside(root, file)) return;
    const mine = folder;
    const turn = (turns.get(file) ?? 0) + 1;
    turns.set(file, turn);
    const found = await call<Found[]>("testing.find", { root, file }).catch(() => null);
    if (!found || mine !== folder || turns.get(file) !== turn) return;
    // While its project is broken, what is known of the file stays.
    if (found.some((s) => s.problem)) remember(found);
    else take(found, file);
    draw();
  }

  const timers = new Map<string, number>();
  const later = (key: string, what: () => unknown) => {
    clearTimeout(timers.get(key));
    timers.set(key, window.setTimeout(() => (timers.delete(key), what()), 300));
  };
  const lookAgain = (path: string) => {
    if (PROJECT.test(path)) return complete && later("", findAll);
    if (SOURCE.test(path) || FOLDER.test(path)) later(path, () => findIn(path));
  };

  app.on("folder", () => {
    if (run) void call("testing.stop").catch(() => {});
    folder++;
    files.clear();
    suites = [];
    problems.clear();
    complete = false;
    finding = 0;
    run = null;
    lastRun = "";
    opened.clear();
    closed.clear();
    output.textContent = "";
    if (shown()) void findAll();
    draw();
  });
  const shown = () => !!tree.offsetParent;
  app.on("trust", () => {
    if (shown()) void findAll();
    else openedFile();
  });
  // Marks in the editor don't wait for the panel, but only the open file is looked at.
  const openedFile = () => {
    const path = app.activePath();
    if (path && !complete && !files.has(key(path)) && SOURCE.test(path) && /test|describe/i.test(app.activeText() ?? "")) lookAgain(path);
  };
  app.on("active", openedFile);
  app.on("save", (path) => path && lookAgain(path));
  window.addEventListener("files-changed", (ev) => {
    const c = (ev as CustomEvent<Changes | undefined>).detail;
    if (!c) return;
    if (!complete) return c.paths.filter((p) => files.has(key(p))).forEach(lookAgain);
    // Many files at once, such as those of another branch.
    if (c.all || c.paths.length > 10) later("", findAll);
    else c.paths.forEach(lookAgain);
  });

  // ---------- Running ----------

  /** Run some entries, or all tests. */
  async function start(chosen: Entry[] | null) {
    if (run) return app.toast("Tests are running already. Stop them first.");
    const root = app.root();
    if (!root) return app.toast("Open a folder first.");
    if (!(await app.askTrust(WHY)) || run) return;
    const mine = folder;
    await app.saveAll();
    if (!chosen && !complete) await findAll();
    if (mine !== folder || run) return;
    // Saving can have made new entries for the same tests.
    const entries = (chosen ?? [...files.values()]).map((e) => { const f = files.get(key(e.file)); return (f && lookup(f, e.names)) ?? e; });
    if (!entries.length) return app.toast("There are no tests to run.");
    const id = Math.floor(Math.random() * 2 ** 40);
    run = { id, started: performance.now(), stopping: false, failed: new Set() };
    lastRun = "";
    problems.delete("run");
    output.textContent = "";
    for (const e of entries) {
      for (const x of every(e)) Object.assign(x, { state: x.children.length ? "none" : "waiting", ms: null, message: "", at: null });
      // What a group said about itself goes too, as it is set up again.
      for (let up = e.parent; up; up = up.parent) Object.assign(up, { state: "none", message: "", at: null });
    }
    draw();
    const groups = suites.filter((s) => entries.some((e) => e.suite === s));
    try {
      await call("testing.run", {
        root, run: id,
        suites: groups.map((s) => ({ ...s, items: chosen ? entries.filter((e) => e.suite === s).map((e) => ({ file: e.file, names: e.names })) : null })),
      });
    } catch (err) {
      if (run?.id === id) end((err as Error).message, false);
    }
  }

  function end(problem: string, stopped: boolean) {
    if (!run) return;
    lastRun = `${stopped ? "Stopped after" : "in"} ${duration(performance.now() - run.started)}`;
    run = null;
    for (const f of files.values()) {
      for (const e of [...every(f)]) {
        if (!busy(e.state)) continue;
        e.state = "none";
        // It was asked for, and there is nothing in the source that says it exists.
        if (e.made && !e.children.length && !stopped && !problem) e.parent!.children.splice(e.parent!.children.indexOf(e), 1);
      }
    }
    if (problem) {
      problems.set("run", problem);
      app.showPanel("tests");
    }
    draw();
  }

  on<Result>("test-result", (r) => {
    if (run?.id !== r.run) return;
    let f = files.get(key(r.file));
    if (!f) {
      const suite = suites.find((s) => inside(s.dir, r.file));
      if (!suite) return;
      files.set(key(r.file), (f = entry(suite, r.file, [], null, true)));
    }
    const e = below(f, r.names, true);
    if (e.line === null && r.line) e.line = r.line;
    // A Rust file can be part of two programs, so its tests run twice: one failure is enough.
    if (r.state === "failed") run.failed.add(keyOf(e));
    else if (run.failed.has(keyOf(e))) return;
    // The reason comes after the result, and the state "running" again before some.
    if (r.state === "running" && !busy(e.state) && e.state !== "none") return;
    Object.assign(e, { state: r.state, ms: r.ms ?? e.ms, message: r.message, at: r.at });
    // Nothing in a file that doesn't load can run.
    if (r.state === "failed" && r.message) for (const x of every(e)) if (busy(x.state)) x.state = "none";
    draw();
  });
  on<{ run: number; text: string }>("test-output", ({ run: id, text }) => {
    if (run?.id !== id) return;
    const atEnd = output.scrollHeight - output.scrollTop - output.clientHeight < 24;
    output.append(text);
    if (atEnd) output.scrollTop = output.scrollHeight;
    buttons.output.hidden = false;
  });
  on<{ run: number; stopped: boolean; problem: string }>("test-end", (e) => run?.id === e.run && end(e.problem, e.stopped));

  async function debug(e: Entry) {
    if (!(await app.askTrust(WHY))) return;
    await app.saveAll();
    debugTest({ dir: e.suite.dir, file: e.file, names: e.names });
  }

  // ---------- In the editor ----------

  interface Marks {
    tests: monaco.editor.IEditorDecorationsCollection;
    failures: monaco.editor.IEditorDecorationsCollection;
    /** The entries behind each decoration, in the same order. */
    shownTests: Entry[];
    shownFailures: Entry[];
    /** What is drawn, to leave it alone while it stays the same. */
    drawn: string;
  }
  const marks = new Map<monaco.editor.ICodeEditor, Marks>();
  const pathOf = (e: monaco.editor.ICodeEditor) => {
    const uri = e.getModel()?.uri;
    return uri?.scheme === "file" ? fileOf(uri) : null;
  };

  /** The entry whose mark is on a line: the outermost one. */
  const entriesOf = (path: string | null) => {
    const file = path && files.get(key(path));
    const byLine = new Map<number, Entry>();
    if (file) for (const e of every(file)) if (e.names.length && e.line && !byLine.has(e.line)) byLine.set(e.line, e);
    return [...byLine.values()];
  };

  function mark(editor: monaco.editor.ICodeEditor, again = false) {
    const m = marks.get(editor);
    const model = editor.getModel();
    if (!m || !model) return;
    const path = pathOf(editor);
    const last = model.getLineCount();
    m.shownTests = entriesOf(path).filter((e) => e.line! <= last);
    const failed = [...files.values()].flatMap((f) => [...every(f)]).filter((e) => e.state === "failed" && same(e.at?.path, path) && e.at!.line <= last);
    m.shownFailures = failed.filter((e, i) => failed.findIndex((o) => o.at!.line === e.at!.line) === i);
    const now = JSON.stringify([m.shownTests.map((e) => [e.line, stateOf(e)]), m.shownFailures.map((e) => [e.at!.line, e.message])]);
    if (now === m.drawn && !again) return;
    m.drawn = now;
    m.tests.set(m.shownTests.map((e) => {
      const state = stateOf(e);
      return {
        range: new M.Range(e.line!, 1, e.line!, 1),
        options: {
          glyphMarginClassName: `test-glyph ${state}`,
          glyphMargin: { position: M.editor.GlyphMarginLane.Left },
          glyphMarginHoverMessage: { value: `${LABELS[state]}. Click to run ${e.children.length ? "these tests" : "this test"}, right-click for more` },
          stickiness: M.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
        },
      };
    }));
    m.failures.set(m.shownFailures.map((e) => {
      const line = e.at!.line;
      const text = e.message.split("\n").find((l) => l.trim())?.trim() ?? "";
      return {
        range: new M.Range(line, 1, line, model.getLineMaxColumn(line)),
        options: {
          isWholeLine: true,
          className: "test-failure",
          hoverMessage: { value: `\`\`\`text\n${e.message.replace(/```/g, "` ` `")}\n\`\`\`` },
          after: { content: `    ${text.length > 120 ? `${text.slice(0, 120)}…` : text}`, inlineClassName: "test-failure-text" },
          overviewRuler: { color: "#e5534b", position: M.editor.OverviewRulerLane.Left },
          stickiness: M.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
        },
      };
    }));
  }

  function watchEditor(editor: monaco.editor.ICodeEditor) {
    if (marks.has(editor)) return;
    marks.set(editor, { tests: editor.createDecorationsCollection(), failures: editor.createDecorationsCollection(), shownTests: [], shownFailures: [], drawn: "" });
    const entryAt = (target: monaco.editor.IMouseTarget) =>
      target.type === M.editor.MouseTargetType.GUTTER_GLYPH_MARGIN && target.element?.classList.contains("test-glyph")
        ? entriesOf(pathOf(editor)).find((e) => e.line === target.position?.lineNumber) : undefined;
    editor.onMouseDown((ev) => {
      const e = ev.event.leftButton ? entryAt(ev.target) : undefined;
      if (e) void start([e]);
    });
    editor.onContextMenu((ev) => {
      const e = entryAt(ev.target);
      if (!e) return;
      const point: MenuItem[] = DEBUGGABLE.test(e.file) ? [["Breakpoint…", "", () => editBreakpoint(e.file, e.line!)]] : [];
      menu(e, ev.event.posx, ev.event.posy, () => editor.focus(), point);
    });
    editor.onDidChangeModel(() => mark(editor, true));
    // Lines move with the text until the file is saved and read again.
    editor.onDidChangeModelContent((ev) => {
      const m = marks.get(editor)!;
      const lines = [...m.shownTests.map((e) => e.line!), ...m.shownFailures.map((e) => e.at!.line)];
      if (!lines.length) return;
      if (isNewText(ev, Math.max(...lines))) return mark(editor, true);
      m.shownTests.forEach((e, i) => (e.line = m.tests.getRange(i)?.startLineNumber ?? e.line));
      m.shownFailures.forEach((e, i) => {
        const { path, line } = e.at!;
        // The line itself was replaced along with others, so nobody can say where it is now.
        const gone = ev.changes.some(({ range: r }) => r.startLineNumber < line && (line < r.endLineNumber || (line === r.endLineNumber && r.endColumn > 1)));
        e.at = gone ? null : { path, line: m.failures.getRange(i)?.startLineNumber ?? line };
      });
      draw();
    });
    editor.onDidDispose(() => marks.delete(editor));
    mark(editor);
  }
  whenMonaco(() => {
    M.editor.getEditors().forEach(watchEditor);
    M.editor.onDidCreateEditor(watchEditor);
  });

  // ---------- Commands ----------

  /** The test the cursor is in: the last one that starts above it. */
  async function atCursor(): Promise<Entry | null> {
    const path = app.activePath();
    const at = app.cursor();
    if (!path || !at) return app.toast("Put the cursor in a test first."), null;
    if (!files.has(key(path)) && (await app.askTrust(WHY))) await findIn(path);
    const file = files.get(key(path));
    const all = file ? [...every(file)].filter((e) => e.names.length && e.line && e.line <= at.line) : [];
    const best = all.reduce<Entry | null>((b, e) => (!b || e.line! > b.line! ? e : b), null);
    if (!best) app.toast("There is no test at the cursor.");
    return best;
  }

  const commands: [id: string, title: string, run: () => unknown, keys?: string][] = [
    ["run_all", "Run all tests", () => start(null)],
    ["run_failed", "Run the failed tests again", () => {
      const failed = leaves().filter((e) => e.state === "failed");
      return failed.length ? start(failed) : app.toast("No test has failed.");
    }],
    ["run_file", "Run the tests in this file", async () => {
      const path = app.activePath();
      if (path && !files.has(key(path)) && (await app.askTrust(WHY))) await findIn(path);
      const file = path && files.get(key(path));
      return file ? start([file]) : app.toast("There are no tests in this file.");
    }],
    ["run_at_cursor", "Run the test at the cursor", async () => { const e = await atCursor(); if (e) await start([e]); }, "Ctrl+Alt+R"],
    ["debug_at_cursor", "Debug the test at the cursor (Python)", async () => {
      const e = await atCursor();
      if (e) await (canDebug(e) ? debug(e) : app.toast("Dewim can debug Python tests."));
    }],
    ["stop", "Stop the tests", () => {
      if (!run) return;
      run.stopping = true;
      draw();
      return call("testing.stop");
    }],
    ["refresh", "Look for tests again", async () => ((await app.askTrust(WHY)) ? findAll() : undefined)],
    ["output", "Show the output of the tests", () => app.showPanel("tests-output")],
  ];
  for (const [id, title, act, keys] of commands) app.addCommand({ id: `tests.${id}`, title, keys, run: act });
  app.addCommand({ id: "view.tests", title: "Show tests", run: () => app.showPanel("tests") });
  draw();
}
