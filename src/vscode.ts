// Import settings, shortcuts and snippets from VS Code, or an editor built from it (VSCodium,
// Code - OSS). Loaded only when the user asks, so it costs nothing at start.
// It shows what it would change and what it can't bring over, then changes it.

import "./vscode.css";
import { call } from "./api";
import { addToJsonc, parseJsonc } from "./jsonc";
import { loadMonaco } from "./monaco";
import { onWindows } from "./paths";
import { getSetting, setSetting } from "./settings";
import { readFile, type SnippetFile } from "./snippets";
import { dewimCombo, monacoKey, parseKey, type EditorKey } from "./vscode-keys";
import { h, type App } from "./types";

interface Source {
  name: string;
  folder: string;
  settings: string | null;
  keybindings: string | null;
  snippets: SnippetFile[];
  /** Whether the vscode-neovim extension is installed. */
  neovim: boolean;
}

/** What an import would change, and what it leaves out and why. */
export interface Plan {
  /** Dewim settings: key, value, and how to show them. */
  settings: { key: string; value: unknown; label: string; text: string }[];
  editorOptions: Record<string, unknown>;
  /** Command id to shortcut, "" for none. */
  keys: Record<string, string>;
  editorKeys: EditorKey[];
  /** Files with snippets: the text they will have, and how many snippets are new. */
  snippets: { name: string; text: string; added: string[] }[];
  /** What couldn't be brought over, grouped by why. */
  skipped: Map<string, string[]>;
  errors: string[];
}

// ---------- Settings ----------

/** VS Code editor options that Monaco, Dewim's code editor, takes as they are. */
const OPTIONS = new Set(`
acceptSuggestionOnEnter autoClosingBrackets autoClosingDelete autoClosingOvertype autoClosingQuotes autoIndent
autoSurround bracketPairColorization.enabled bracketPairColorization.independentColorPoolPerBracketType codeLens
colorDecorators copyWithSyntaxHighlighting cursorBlinking cursorSmoothCaretAnimation cursorStyle
cursorSurroundingLines cursorSurroundingLinesStyle cursorWidth detectIndentation dragAndDrop emptySelectionClipboard
fastScrollSensitivity find.addExtraSpaceOnTop find.autoFindInSelection find.loop find.seedSearchStringFromSelection
folding foldingHighlight foldingStrategy fontLigatures fontVariations fontWeight formatOnPaste formatOnType
guides.bracketPairs guides.bracketPairsHorizontal guides.highlightActiveBracketPair guides.highlightActiveIndentation
guides.indentation hover.delay hover.enabled hover.sticky inlayHints.enabled insertSpaces letterSpacing lineHeight
lineNumbers linkedEditing links matchBrackets minimap.autohide minimap.maxColumn minimap.renderCharacters
minimap.scale minimap.showSlider minimap.side minimap.size mouseWheelScrollSensitivity mouseWheelZoom
multiCursorModifier multiCursorPaste occurrencesHighlight padding.bottom padding.top parameterHints.cycle
parameterHints.enabled quickSuggestions quickSuggestionsDelay renderControlCharacters renderFinalNewline
renderLineHighlight renderWhitespace roundedSelection rulers scrollBeyondLastColumn scrollBeyondLastLine
selectionHighlight showFoldingControls smoothScrolling snippetSuggestions stablePeek stickyScroll.enabled
stickyScroll.maxLineCount suggest.preview suggest.showIcons suggestOnTriggerCharacters suggestSelection
tabCompletion trimAutoWhitespace unicodeHighlight.ambiguousCharacters unicodeHighlight.invisibleCharacters
unusualLineTerminators wordBasedSuggestions wordSeparators wordWrapColumn wrappingIndent wrappingStrategy
`.trim().split(/\s+/));
/** Options that VS Code may also write as one object: "editor.minimap": { "side": "left" }. */
const GROUPS = new Set([...OPTIONS].filter((o) => o.includes(".")).map((o) => o.split(".")[0]));

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** Themes count as light by name, since Dewim has one dark and one light theme. */
const isLight = (theme: string) => /light|latte|dawn|\bday\b/i.test(theme) && !/dark/i.test(theme);

const AUTO_SAVE: Record<string, [value: string, text: string]> = {
  off: ["off", "Off"],
  afterDelay: ["pause", "After a pause"],
  onFocusChange: ["leave", "On leaving a file or the window"],
  onWindowChange: ["leave", "On leaving a file or the window"],
};

const SKIP = {
  language: "Settings for one language, like [python]: Dewim uses the same settings for every language",
  editor: "Editor options that Dewim's code editor doesn't have",
  colours: "Colour changes: Dewim has its own dark and light themes",
  terminal: "Terminal settings: Dewim's terminal has none of its own yet",
  files: "File settings, like the auto save delay or hidden files: Dewim has none of these yet",
  window: "Window and layout settings",
  extension: "Settings of extensions",
  snippet: "Snippets whose name is already in Dewim's file: Dewim keeps its own",
  key: "Shortcuts for commands that Dewim doesn't have",
  keyForm: "Shortcuts that Dewim can't use for its own commands: two keys in a row, or a key without Ctrl or Alt",
};

function planSettings(plan: Plan, all: Record<string, unknown>, neovim: boolean) {
  const skip = (why: string, what: string) => {
    const list = plan.skipped.get(why) ?? [];
    list.push(what);
    plan.skipped.set(why, list);
  };
  const set = <T>(key: string, fallback: T, value: T, label: string, text: string) => {
    if (getSetting(key, fallback) !== value) plan.settings.push({ key, value, label, text });
  };
  const put = (path: string, value: unknown) => {
    const [first, second] = path.split(".");
    if (second === undefined) plan.editorOptions[first] = value;
    else plan.editorOptions[first] = { ...(plan.editorOptions[first] as object), [second]: value };
  };

  for (const [key, value] of Object.entries(all)) {
    if (key.startsWith("[")) {
      skip(SKIP.language, key);
      continue;
    }
    const [area] = key.split(".");
    const rest = key.slice(area.length + 1);
    if (area === "editor") {
      if (rest === "fontFamily") {
        if (typeof value === "string" && value.trim()) set("fontFamily", "", value.trim(), "Font", value.trim());
      } else if (rest === "fontSize") {
        if (typeof value === "number") set("fontSize", 14, Math.min(60, Math.max(6, Math.round(value))), "Font size", String(value));
      } else if (rest === "tabSize") {
        if (typeof value === "number") set("tabSize", 4, Math.min(16, Math.max(1, Math.round(value))), "Tab size", String(value));
      } else if (rest === "wordWrap") {
        if (typeof value === "string") set("wordWrap", false, value !== "off", "Word wrap", value === "off" ? "Off" : "On");
      } else if (rest === "minimap.enabled" || (rest === "minimap" && isObject(value) && "enabled" in value)) {
        const on = rest === "minimap" ? (value as Record<string, unknown>).enabled : value;
        if (typeof on === "boolean") set("minimap", true, on, "Minimap", on ? "On" : "Off");
        if (rest === "minimap") for (const [k, v] of Object.entries(value as object)) if (k !== "enabled" && OPTIONS.has(`minimap.${k}`)) put(`minimap.${k}`, v);
      } else if (OPTIONS.has(rest)) put(rest, value);
      else if (GROUPS.has(rest) && isObject(value)) {
        for (const [k, v] of Object.entries(value)) if (OPTIONS.has(`${rest}.${k}`)) put(`${rest}.${k}`, v);
      } else if (rest === "tokenColorCustomizations" || rest === "semanticTokenColorCustomizations") skip(SKIP.colours, key);
      else skip(SKIP.editor, key);
    } else if (key === "workbench.colorTheme") {
      if (typeof value === "string") {
        const theme = isLight(value) ? "light" : "dark";
        set("theme", "dark", theme, "Theme", `${theme === "light" ? "Light" : "Dark"}, for ${value}`);
      }
    } else if (key === "workbench.colorCustomizations") skip(SKIP.colours, key);
    else if (area === "terminal") skip(SKIP.terminal, key);
    else if (key === "files.autoSave" && typeof value === "string" && Object.hasOwn(AUTO_SAVE, value)) set("autoSave", "off", AUTO_SAVE[value][0], "Auto save", AUTO_SAVE[value][1]);
    else if (area === "files") skip(SKIP.files, key);
    else if (["workbench", "window", "explorer", "breadcrumbs", "zenMode", "search", "scm", "debug", "git", "diffEditor", "security", "telemetry", "update", "extensions"].includes(area)) skip(SKIP.window, key);
    else skip(SKIP.extension, key);
  }
  if (neovim) set("neovim", false, true, "Start in Neovim", "On, as you use the Neovim extension in VS Code");
}

// ---------- Shortcuts ----------

/** VS Code commands and Dewim's own commands that do the same. */
const COMMANDS: Record<string, string> = {
  "workbench.action.files.openFolder": "file.open_folder",
  "workbench.action.files.openFileFolder": "file.open_folder",
  "workbench.action.files.save": "file.save",
  "workbench.action.files.saveAll": "file.save_all",
  "workbench.action.debug.run": "file.run",
  "workbench.action.closeActiveEditor": "tab.close",
  "workbench.action.nextEditor": "tab.next",
  "workbench.action.nextEditorInGroup": "tab.next",
  "workbench.action.previousEditor": "tab.previous",
  "workbench.action.previousEditorInGroup": "tab.previous",
  "workbench.action.toggleSidebarVisibility": "view.sidebar",
  "workbench.action.splitEditor": "view.split",
  "workbench.action.moveEditorToNextGroup": "view.move_tab",
  "workbench.action.moveEditorToPreviousGroup": "view.move_tab",
  "workbench.action.focusFirstEditorGroup": "view.focus_left",
  "workbench.action.focusSecondEditorGroup": "view.focus_right",
  "workbench.action.showCommands": "palette.commands",
  "workbench.action.quickOpen": "palette.files",
  "workbench.action.openSettings": "settings.open",
  "workbench.action.openSettings2": "settings.open",
  "workbench.action.terminal.toggleTerminal": "terminal.toggle",
  "workbench.action.terminal.new": "terminal.new",
  "workbench.view.scm": "git.show",
  "git.pull": "git.pull",
  "git.push": "git.push",
  "workbench.view.search": "search.show",
  "workbench.action.findInFiles": "search.show",
  "workbench.action.replaceInFiles": "search.replace",
  "workbench.actions.view.problems": "lsp.problems",
  "workbench.action.showAllSymbols": "lsp.symbols",
  "editor.action.formatDocument": "lsp.format",
  "workbench.view.debug": "view.debug",
  "workbench.action.debug.start": "debug.start",
  "workbench.action.debug.continue": "debug.continue",
  "workbench.action.debug.stepOver": "debug.step_over",
  "workbench.action.debug.stepInto": "debug.step_into",
  "workbench.action.debug.stepOut": "debug.step_out",
  "workbench.action.debug.stop": "debug.stop",
  "workbench.action.debug.restart": "debug.restart",
  "editor.debug.action.toggleBreakpoint": "debug.toggle_breakpoint",
  "workbench.debug.viewlet.action.removeAllBreakpoints": "debug.remove_breakpoints",
  "markdown.showPreview": "markdown.preview",
  "markdown.showPreviewToSide": "markdown.preview",
  "latex-workshop.build": "latex.build",
  "latex-workshop.synctex": "latex.forward",
  "latex-workshop.clean": "latex.clean",
  "latex-workshop.wordcount": "latex.word_count",
  "latex-workshop.kill": "latex.stop",
};

/** VS Code commands whose part in Monaco has another name. */
const EDITOR_NAMES: Record<string, string> = {
  "workbench.action.gotoSymbol": "editor.action.quickOutline",
  "workbench.action.gotoLine": "editor.action.gotoLine",
};

/** Commands of the code editor itself, which Monaco shares with VS Code. */
const EDITOR_COMMAND = /^(editor\.(action|fold|unfold|toggleFold)|cursor|deleteLeft$|deleteRight$|deleteWord|deleteAllLeft$|deleteAllRight$|undo$|redo$|tab$|outdent$|selectAll$|expandLineSelection$|scrollLine|scrollPage|removeSecondaryCursors$|actions\.find|closeFindWidget$|toggleFind|history\.showNext$|history\.showPrevious$|acceptSelectedSuggestion$|acceptAlternativeSelectedSuggestion$|hideSuggestWidget$|selectNextSuggestion$|selectPrevSuggestion$|selectNextPageSuggestion$|selectPrevPageSuggestion$|selectFirstSuggestion$|selectLastSuggestion$|toggleSuggestionDetails$|toggleSuggestionFocus$|focusSuggestion$|closeReferenceSearch$|goToNextReference$|goToPreviousReference$|closeParameterHints$|showNextParameterHint$|showPrevParameterHint$|jumpToNextSnippetPlaceholder$|jumpToPrevSnippetPlaceholder$|leaveSnippet$|closeMarkersNavigation$|lineBreakInsert$|closeAccessibilityHelp$|editor\.unfold|editor\.fold)/;

const PLATFORM = /Mac/.test(navigator.platform) ? "mac" : /Win/.test(navigator.platform) ? "win" : "linux";

function planKeys(plan: Plan, list: unknown[], app: App, M: Parameters<typeof monacoKey>[0]) {
  const skip = (why: string, what: string) => {
    const l = plan.skipped.get(why) ?? [];
    if (!l.includes(what)) l.push(what);
    plan.skipped.set(why, l);
  };
  const commands = new Map(app.commands().map((c) => [c.id, c]));
  for (const item of list) {
    if (!isObject(item) || typeof item.command !== "string") continue;
    const key = typeof item[PLATFORM] === "string" ? (item[PLATFORM] as string) : item.key;
    if (typeof key !== "string") continue;
    const remove = item.command.startsWith("-");
    const name = remove ? item.command.slice(1) : item.command;
    const id = COMMANDS[name];
    if (id && commands.has(id)) {
      const parts = parseKey(key);
      const combo = parts?.length === 1 ? dewimCombo(parts[0]) : null;
      if (!combo || !/^(Ctrl|Alt)\+|^(Shift\+)?F\d+$/.test(combo)) {
        if (!remove) skip(SKIP.keyForm, `${key}: ${name}`);
        continue;
      }
      if (!remove) plan.keys[id] = combo;
      else if (!(id in plan.keys) && commands.get(id)!.keys?.replace(/\s/g, "") === combo) plan.keys[id] = "";
    } else if (EDITOR_NAMES[name] || EDITOR_COMMAND.test(name)) {
      if (monacoKey(M, key) === null) {
        skip(SKIP.keyForm, `${key}: ${name}`);
        continue;
      }
      const k: EditorKey = { key, command: (remove ? "-" : "") + (EDITOR_NAMES[name] ?? name) };
      if (typeof item.when === "string") k.when = item.when;
      if (item.args !== undefined) k.args = item.args;
      plan.editorKeys.push(k);
    } else if (!remove) skip(SKIP.key, name);
  }
}

// ---------- Snippets ----------

/** `own`: the files Dewim has. Files it doesn't have are copied as they are, and the others get what is new. */
function planSnippets(plan: Plan, files: SnippetFile[], own: SnippetFile[]) {
  for (const file of files) {
    try {
      const all = readFile(file);
      const mine = own.find((f) => f.name === file.name);
      let there: ReturnType<typeof readFile> = new Map();
      try {
        if (mine) there = readFile(mine);
      } catch (err) {
        plan.errors.push(`Dewim's own ${file.name} has a mistake, ${(err as Error).message}. Fix it to import more snippets for it.`);
        continue;
      }
      const added = [...all.keys()].filter((name) => !there.has(name));
      const kept = [...all.keys()].filter((name) => there.has(name) && !same(all.get(name), there.get(name)));
      if (kept.length) plan.skipped.set(SKIP.snippet, [...(plan.skipped.get(SKIP.snippet) ?? []), ...kept.map((name) => `${file.name}: ${name}`)]);
      if (!added.length) continue;
      const text = mine ? addToJsonc(mine.text!, added.map((name) => `${JSON.stringify(name)}: ${JSON.stringify(all.get(name), null, "\t")}`)) : file.text!;
      plan.snippets.push({ name: file.name, text, added });
    } catch (err) {
      plan.errors.push(`The snippets in ${file.name} could not be read, ${(err as Error).message}.`);
    }
  }
}

export function makePlan(source: Source, app: App, M: Parameters<typeof monacoKey>[0], own: SnippetFile[]): Plan {
  const plan: Plan = { settings: [], editorOptions: {}, keys: {}, editorKeys: [], snippets: [], skipped: new Map(), errors: [] };
  const read = (name: string, text: string | null) => {
    if (!text?.trim()) return null;
    try {
      return parseJsonc(text);
    } catch (err) {
      plan.errors.push(`${name} could not be read, ${(err as Error).message}.`);
      return null;
    }
  };
  const settings = read("settings.json", source.settings);
  planSettings(plan, isObject(settings) ? settings : {}, source.neovim);
  const keys = read("keybindings.json", source.keybindings);
  if (Array.isArray(keys)) planKeys(plan, keys, app, M);
  planSnippets(plan, source.snippets, own);
  return plan;
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** Change the settings. A new import replaces the options and shortcuts of an earlier one. */
async function apply(plan: Plan, source: Source) {
  for (const s of plan.settings) await setSetting(s.key, s.value);
  const extra: [string, unknown, unknown][] = [
    ["editorOptions", plan.editorOptions, {}],
    ["keys", plan.keys, {}],
    ["editorKeys", plan.editorKeys, []],
  ];
  for (const [key, value, empty] of extra) {
    if (!same(getSetting<unknown>(key, empty), value)) await setSetting(key, value);
  }
  // Dewim's files may have changed since the plan was made.
  const now: Plan = { ...plan, snippets: [], skipped: new Map(), errors: [] };
  if (plan.snippets.length) planSnippets(now, source.snippets, await ownSnippets());
  for (const { name, text } of now.snippets) {
    const path = await call<string>("snippets.create", { name, text });
    await call("files.write", { path, text });
  }
  if (now.snippets.length) window.dispatchEvent(new Event("files-changed"));
}

const ownSnippets = () => call<SnippetFile[]>("snippets.list");

// ---------- The page ----------

const count = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

function page(app: App, sources: Source[], M: Parameters<typeof monacoKey>[0], own: SnippetFile[]): HTMLElement {
  const el = h("div", { class: "settings vscode-import", tabIndex: -1 });
  let chosen = 0;
  const row = (label: string, value: Node | string, hint = "") =>
    h("div", { class: "settings-row" }, h("span", { class: "settings-label" }, label, hint ? h("small", {}, hint) : null),
      typeof value === "string" ? h("span", { class: "vscode-value" }, value) : value);
  const group = (title: string, ...rows: (HTMLElement | null)[]) =>
    h("section", { class: "settings-group" }, h("h3", {}, title), h("div", { class: "settings-card" }, ...rows));

  const render = () => {
    const source = sources[chosen];
    const plan = makePlan(source, app, M, own);
    const titles = new Map(app.commands().map((c) => [c.id, c.title]));
    const options = Object.entries(plan.editorOptions).flatMap(([k, v]) => (isObject(v) ? Object.keys(v).map((s) => `${k}.${s}`) : [k]));
    const keyRows = Object.entries(plan.keys).map(([id, key]) => row(titles.get(id) ?? id, key ? h("kbd", {}, key.replaceAll("+", " ")) : "No shortcut"));
    const editorKeyCount = plan.editorKeys.filter((k) => !k.command.startsWith("-")).length;
    const nothing = !plan.settings.length && !options.length && !keyRows.length && !plan.editorKeys.length && !plan.snippets.length;
    const snippetCount = plan.snippets.reduce((n, f) => n + f.added.length, 0);

    const intro = h("p", { class: "vscode-intro" }, nothing
      ? `Dewim already has everything it can take from ${source.name}.`
      : `Dewim found your ${source.name} settings. Here is what it would change.`);
    const done = h("p", { class: "vscode-done", role: "status" });
    const button = h("button", { type: "button", class: "primary", disabled: nothing }, "Import");
    button.onclick = async () => {
      button.disabled = true;
      try {
        await apply(plan, source);
        own = await ownSnippets();
      } catch (err) {
        button.disabled = false;
        return app.toast(`The import stopped: ${(err as Error).message}`, "error");
      }
      const parts = [
        plan.settings.length || options.length ? count(plan.settings.length + options.length, "setting") : "",
        keyRows.length || editorKeyCount ? count(keyRows.length + editorKeyCount, "shortcut") : "",
        snippetCount ? count(snippetCount, "snippet") : "",
      ].filter(Boolean);
      done.textContent = `Imported ${parts.join(", ").replace(/, ([^,]*)$/, " and $1")} from ${source.name}.`;
      app.toast(done.textContent);
      intro.textContent = `Dewim now uses these settings from ${source.name}.`;
    };

    const picker = sources.length > 1
      ? h("div", { class: "settings-choice", role: "radiogroup" }, ...sources.map((s, i) =>
        h("button", { type: "button", role: "radio", "aria-checked": String(i === chosen), onclick: () => { chosen = i; render(); } }, s.name)))
      : null;
    el.replaceChildren(...[
      intro,
      picker ? group("From", row("Editor", picker)) : null,
      ...plan.errors.map((e) => h("p", { class: "vscode-error", role: "alert" }, e)),
      plan.settings.length ? group("Settings", ...plan.settings.map((s) => row(s.label, s.text))) : null,
      options.length ? group("Editor options",
        row(count(options.length, "option"), "", options.join(", "))) : null,
      keyRows.length || plan.editorKeys.length ? group("Shortcuts",
        ...keyRows,
        plan.editorKeys.length ? row(count(editorKeyCount, "shortcut") + " in the code editor", "", "Like commenting lines or moving the cursor; they work while the editor has the keyboard") : null,
      ) : null,
      snippetCount ? group("Snippets",
        ...plan.snippets.map((f) => row(f.name, count(f.added.length, "snippet"), f.added.join(", ")))) : null,
      plan.skipped.size ? group("Not imported", ...[...plan.skipped].map(([why, what]) =>
        h("details", { class: "settings-row vscode-skipped" }, h("summary", {}, why, h("small", {}, count(what.length, "item"))), h("p", {}, what.join(", "))))) : null,
      h("footer", { class: "vscode-footer" }, button, done),
      h("p", { class: "settings-file" }, source.folder),
    ].filter((n): n is HTMLElement => n !== null));
  };
  if (sources.length) render();
  else el.append(h("p", { class: "vscode-intro" },
    `Dewim found no VS Code settings or snippets. It looks where VS Code, VS Code Insiders, Code - OSS and VSCodium keep them${onWindows ? "" : ", including their Flatpak builds"}.`));
  return el;
}

/** Find VS Code's settings and show what importing them would change. */
export async function show(app: App): Promise<void> {
  const [sources, M, own] = await Promise.all([call<Source[]>("settings.vscode"), loadMonaco(), ownSnippets()]);
  const el = page(app, sources, M, own);
  app.setPreview("Import from VS Code", el);
  el.focus();
}
