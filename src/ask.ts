// "Ask an agent": hands a question about some code, a problem or a program's
// output to T3 Code, or to an agent's own command line in the terminal.

import "./ask.css";
import type * as monaco from "monaco-editor";
import { call, openT3Window } from "./api";
import { ask, askForm } from "./dialog";
import { M, monacoLoaded, whenMonaco } from "./monaco";
import { pathOf, relative, same } from "./paths";
import { localOnly } from "./remote";
import { runProgram } from "./terminal";
import { h, type App } from "./types";

export interface Subject {
  /** The file it is about, and the lines. */
  path?: string;
  from?: number;
  to?: number;
  code?: string;
  /** What a language server says about it, and where. */
  problem?: string;
  /** What a terminal shows. */
  output?: string;
}
interface Agent { id: string; name: string }

const MAX_CODE = 20_000;
const MAX_OUTPUT = 8_000;
const LAST = "askAgent";

let askAbout: (about: Subject) => void;
/** Open the box for a question about something. */
export const askAgent = (about: Subject) => askAbout(about);

/** A block that no line of the text can end early. */
function block(text: string, language = ""): string {
  const longest = Math.max(2, ...[...text.matchAll(/`+/g)].map((m) => m[0].length));
  const fence = "`".repeat(longest + 1);
  return `${fence}${language}\n${text.replace(/\n$/, "")}\n${fence}`;
}

/** The part of the prompt that follows the question. */
function describe(about: Subject, root: string): string {
  const { path, from, to, code, problem, output } = about;
  const parts: string[] = [];
  if (path) {
    const short = relative(root, path);
    const lines = from ? (to && to > from ? `, lines ${from} to ${to}` : `, line ${from}`) : "";
    parts.push(`File: ${short}${lines}`);
  }
  if (code?.trim()) parts.push(block(code.length > MAX_CODE ? `${code.slice(0, MAX_CODE)}\n[…]` : code, /\.(\w+)$/.exec(path ?? "")?.[1]));
  if (problem) parts.push(`Problem: ${problem}`);
  if (output) parts.push(`Output in the terminal:\n${block(output.length > MAX_OUTPUT ? `[…]\n${output.slice(-MAX_OUTPUT)}` : output)}`);
  return parts.join("\n\n");
}

export function init(app: App): void {
  let busy = false;

  askAbout = async (about) => {
    const root = app.root();
    if (!root) return app.toast("Open a folder first.");
    if (localOnly(app, "Coding agents work")) return;
    if (busy || !(await app.askTrust("Coding agents can run commands in this folder."))) return;
    busy = true;
    try {
      const agents = await call<Agent[]>("agent.list");
      if (!agents.length) {
        return app.toast("No coding agent is installed. Install T3 Code with: npm install -g t3\nor an agent for the terminal: Claude Code, Codex or opencode.", "error");
      }
      const context = describe(about, root);
      const question = h("textarea", { required: true, placeholder: about.problem || about.output ? "Such as: What causes this, and how do I fix it?" : "Such as: What does this do?" });
      question.setAttribute("aria-label", "Question");
      const where = h("select", {}, ...agents.map((a) => h("option", { value: a.id }, a.name)));
      try { where.value = localStorage.getItem(LAST) ?? ""; } catch { /* storage is only a convenience */ }
      if (!where.value) where.value = agents[0].id;
      const note = h("small");
      where.onchange = () => (note.textContent = where.value === "t3code"
        ? "T3 Code starts working on it at once, in a new thread, with the access set there: full access, unless you changed it."
        : "Opens in the terminal, in this folder. What it may do without asking is up to its own settings.");
      where.onchange(new Event("change"));
      const form = h("div", { class: "ask-agent" }, question, h("label", {}, "Ask", where), note,
        context ? h("details", {}, h("summary", {}, "What is sent with it"), h("pre", {}, context)) : null);
      const id = await askForm("Ask an agent", form, "Ask", () => where.value);
      if (!id || app.root() !== root) return;
      try { localStorage.setItem(LAST, id); } catch { /* not remembered */ }
      // Agents read the files on disk.
      await app.saveAll();
      const prompt = [question.value.trim(), context].filter(Boolean).join("\n\n");
      if (id === "t3code") await toT3(root, prompt);
      else runProgram(agents.find((a) => a.id === id)!.name, await call<string[]>("agent.command", { root, id, prompt }), root);
    } catch (err) {
      app.toast((err as Error).message, "error");
    } finally {
      busy = false;
      app.status("");
    }
  };

  async function toT3(root: string, prompt: string) {
    app.status("Starting T3 Code…");
    const { url, started, error } = await call<{ url: string | null; started: boolean; error?: string }>("t3code.ask", { root, prompt });
    if (started) {
      app.toast("T3 Code is working on it, in a new thread.");
      return openT3Window(url!);
    }
    const why = error ? `T3 Code didn't take the question:\n${error}\n\n` : "The T3 Code app can't be handed a question. ";
    if (!(await ask(`${why}Dewim can copy it and open T3 Code. Paste it there with Ctrl+V.`, "Copy and open"))) return;
    await navigator.clipboard.writeText(prompt);
    if (url) await openT3Window(url);
    else await call("t3code.open", { root });
    app.toast("Paste with Ctrl+V in T3 Code.");
  }

  // ---------- From the editor ----------

  let last: monaco.editor.ICodeEditor | null = null;

  function fromEditor() {
    const path = app.activePath();
    if (!path) return app.toast("Open a file, and select the code you want to ask about.");
    const all = monacoLoaded() ? M.editor.getEditors() : [];
    const shows = (e: monaco.editor.ICodeEditor | null) => {
      const uri = e?.getModel()?.uri;
      return !!uri && same(pathOf(uri), path);
    };
    const editor = shows(last) ? last : all.find(shows);
    const [s, model] = [editor?.getSelection(), editor?.getModel()];
    if (!s || !model || app.activeText() === null) return askAbout({ path });
    if (s.isEmpty()) return askAbout({ path, from: s.startLineNumber });
    // A selection of whole lines ends at the start of the next one.
    const to = s.endColumn === 1 ? s.endLineNumber - 1 : s.endLineNumber;
    askAbout({ path, from: s.startLineNumber, to, code: model.getValueInRange(s) });
  }

  const watch = (e: monaco.editor.ICodeEditor) => {
    // Only editors for files, not those in diffs and notebooks.
    if (!e.getContainerDomNode().classList.contains("editor")) return;
    e.onDidFocusEditorText(() => (last = e));
    // Monaco ignores actions for an editor that it is still making.
    queueMicrotask(() => (e as monaco.editor.IStandaloneCodeEditor).addAction({ id: "dewim.ask-agent", label: "Ask an agent…", contextMenuGroupId: "z_agent", run: fromEditor }));
  };
  whenMonaco(() => {
    M.editor.getEditors().forEach(watch);
    M.editor.onDidCreateEditor(watch);
  });
  app.addCommand({ id: "agent.ask", title: "Ask an agent about the selected code", keys: "Ctrl+Alt+Q", run: fromEditor });
}

/** A few lines around a place in a file, for a problem there. */
export async function linesAround(path: string, line: number): Promise<Subject> {
  const open = monacoLoaded() ? M.editor.getModel(M.Uri.file(path)) : null;
  const text = open ? open.getValue() : await call<string>("files.read", { path }).catch(() => "");
  const lines = text.split("\n");
  const from = Math.max(1, line - 5);
  const to = Math.min(lines.length, line + 5);
  return { path, from, to, code: lines.slice(from - 1, to).join("\n") };
}
