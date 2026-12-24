// The terminal panel: one or more shells, each in its own small tab.

import "@xterm/xterm/css/xterm.css";
import "./terminal.css";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import { call, on } from "./api";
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
}

type PtyEvent = { id: number; data?: string; code?: number | null };

export function init(app: App) {
  const sessions: Session[] = [];
  let active: Session | null = null;
  let count = 0;
  // Output can arrive before pty.open has told us the id.
  const early = new Map<number, PtyEvent[]>();
  let opening = 0;

  const list = h("div", { class: "terminal-tab-list", style: "display: contents" });
  const add = h("button", { title: "New terminal", "aria-label": "New terminal", onclick: () => create() }, "+");
  const body = h("div", { class: "terminal-body" });
  const panel = h("div", { class: "terminal" }, h("div", { class: "terminal-tabs" }, list, add), body);

  const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();

  function handle(s: Session, e: PtyEvent) {
    if (e.data !== undefined) return s.term.write(e.data);
    s.id = null;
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
      const { cols, rows } = s.term;
      const id = await call<number>("pty.open", { cwd: app.root(), cols, rows });
      if (s.closed) {
        call("pty.close", { id }).catch(console.error);
        return;
      }
      s.id = id;
      if (s.term.cols !== cols || s.term.rows !== rows) resize(s);
      for (const e of early.get(id) ?? []) handle(s, e);
    } catch (err) {
      s.term.write(`${err instanceof Error ? err.message : err}\r\nPress Enter to try again.\r\n`);
    } finally {
      if (--opening === 0) early.clear();
    }
    flush(s);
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

  function create() {
    const term = new Terminal({
      fontFamily: '"JetBrainsMono Nerd Font", "JetBrains Mono", monospace',
      fontSize: 13,
      scrollback: 5000,
      cursorBlink: true,
      theme: {
        background: css("--bg"),
        foreground: css("--text"),
        cursor: css("--text"),
        selectionBackground: "#3b4261",
      },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    const name = `Terminal ${++count}`;
    const screen = h("div", { class: "terminal-screen" });
    const tab = h("div", { class: "terminal-tab" },
      h("button", { onclick: () => show(s) }, name),
      h("button", { title: "Close terminal", "aria-label": `Close ${name}`, onclick: () => close(s) }, "×"),
    );
    const s: Session = { id: null, term, fit, screen, tab, input: "", sending: false, closed: false };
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
      open(s).finally(() => (starting = false));
    };
    term.onData((data) => {
      if (s.id === null && !starting) {
        if (data === "\r") start();
        return;
      }
      s.input += data;
      flush(s);
    });
    term.onResize(() => resize(s));
    term.attachCustomKeyEventHandler((e) => {
      if (e.ctrlKey && e.code === "Backquote") return false; // toggles the panel
      if (e.ctrlKey && e.shiftKey && e.code === "KeyC") {
        if (e.type === "keydown" && term.hasSelection()) {
          navigator.clipboard.writeText(term.getSelection()).catch(() => app.toast("Couldn't copy.", "error"));
        }
        e.preventDefault();
        return false;
      }
      // Let the browser paste, which xterm.js then handles.
      return !(e.ctrlKey && e.shiftKey && e.code === "KeyV");
    });
    start();
    term.focus();
  }

  function show(s: Session) {
    active = s;
    for (const other of sessions) {
      other.screen.hidden = other !== s;
      other.tab.classList.toggle("active", other === s);
    }
    refit();
    s.term.focus();
  }

  function close(s: Session) {
    if (s.closed) return;
    s.closed = true;
    if (s.id !== null) call("pty.close", { id: s.id }).catch(console.error);
    const at = sessions.indexOf(s);
    sessions.splice(at, 1);
    s.term.dispose();
    s.screen.remove();
    s.tab.remove();
    const next = sessions[at] ?? sessions[at - 1];
    if (active !== s) return;
    active = null;
    if (next) show(next);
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
      if (!active) create();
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
