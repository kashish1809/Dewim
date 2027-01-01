// A small Language Server Protocol client for Monaco. The backend only runs
// the servers and moves messages (core/src/lsp.rs); the protocol lives here.

import type * as monaco from "monaco-editor";
import { M, monacoLoaded, whenMonaco } from "./monaco";
import "./palette.css"; // the symbol search looks like the command palette
import "./lsp.css";
import { call, on } from "./api";
import { askAgent, linesAround } from "./ask";
import { fileIcon, icon, iconButton } from "./icons";
import { address, basename, inside, isAbsolute, join, native, onWindows, pathOf, relative, same, slashes } from "./paths";
import { remoteOf } from "./remote";
import { h, type App } from "./types";

type Model = monaco.editor.ITextModel;
type Token = monaco.CancellationToken;

interface LspPos { line: number; character: number }
interface LspRange { start: LspPos; end: LspPos }
interface TextEdit { range: LspRange; newText: string }
interface Diagnostic {
  range: LspRange;
  message: string;
  severity?: number;
  code?: number | string;
  codeDescription?: { href: string };
  source?: string;
  tags?: number[];
  relatedInformation?: { location: { uri: string; range: LspRange }; message: string }[];
}
interface ServerInfo { server: string; installed: boolean; install: string }
/** A file on disk that was created (1), changed (2) or deleted (3). */
interface Change { path: string; type: 1 | 2 | 3 }
/** Not part of the app yet. */
interface Extras { setPanelTitle?(id: string, title: string): void }

/** File extension -> server and the protocol's language id. */
const FILES: Record<string, [server: string, languageId: string]> = {
  rs: ["rust-analyzer", "rust"],
  py: ["basedpyright", "python"],
  pyi: ["basedpyright", "python"],
  c: ["clangd", "c"],
  h: ["clangd", "cpp"],
  cc: ["clangd", "cpp"],
  cpp: ["clangd", "cpp"],
  cxx: ["clangd", "cpp"],
  hh: ["clangd", "cpp"],
  hpp: ["clangd", "cpp"],
  go: ["gopls", "go"],
  ts: ["typescript-language-server", "typescript"],
  mts: ["typescript-language-server", "typescript"],
  cts: ["typescript-language-server", "typescript"],
  tsx: ["typescript-language-server", "typescriptreact"],
  js: ["typescript-language-server", "javascript"],
  mjs: ["typescript-language-server", "javascript"],
  cjs: ["typescript-language-server", "javascript"],
  jsx: ["typescript-language-server", "javascriptreact"],
  tex: ["texlab", "latex"],
  sty: ["texlab", "latex"],
  cls: ["texlab", "latex"],
  bib: ["texlab", "bibtex"],
  sh: ["bash-language-server", "shellscript"],
  bash: ["bash-language-server", "shellscript"],
  lua: ["lua-language-server", "lua"],
  md: ["marksman", "markdown"],
  zig: ["zls", "zig"],
};

/** Answers to workspace/configuration. Everything else uses the server's defaults. */
const TS_HINTS = { inlayHints: { includeInlayParameterNameHints: "literals", includeInlayEnumMemberValueHints: true } };
const SETTINGS: Record<string, any> = {
  basedpyright: { basedpyright: { analysis: { typeCheckingMode: "standard" } } },
  gopls: {
    gopls: { semanticTokens: true, hints: { parameterNames: true, compositeLiteralFields: true, constantValues: true } },
  },
  // Without this, its symbol search finds only types.
  "rust-analyzer": { "rust-analyzer": { workspace: { symbol: { search: { kind: "all_symbols" } } } } },
  "typescript-language-server": { typescript: TS_HINTS, javascript: TS_HINTS },
};

const TS_SERVER = "typescript-language-server";
const RUN = "dewim.lsp.run";
const MAX_RESTARTS = 3;
const PANEL = "lsp-problems"; // the LaTeX panel already has the id "problems"
const MAX_PROBLEMS = 1000;
const MAX_SYMBOLS = 100;

// ---------- Conversion ----------

export const toRange = (r: LspRange): monaco.IRange => ({
  startLineNumber: r.start.line + 1,
  startColumn: r.start.character + 1,
  endLineNumber: r.end.line + 1,
  endColumn: r.end.character + 1,
});
export const fromRange = (r: monaco.IRange): LspRange => ({
  start: { line: r.startLineNumber - 1, character: r.startColumn - 1 },
  end: { line: r.endLineNumber - 1, character: r.endColumn - 1 },
});
/** A file's address from a server. An open file keeps the one it has here: on Windows, a server may write its name in other letters. */
function toUri(text: string): monaco.Uri {
  const uri = M.Uri.parse(text);
  if (!onWindows || uri.scheme !== "file" || M.editor.getModel(uri)) return uri;
  return M.editor.getModels().find((m) => m.uri.scheme === "file" && same(pathOf(m.uri), pathOf(uri)))?.uri ?? uri;
}
const fromPos = (p: monaco.IPosition): LspPos => ({ line: p.lineNumber - 1, character: p.column - 1 });

/** Apply edits to plain text. Positions count UTF-16 units, as strings do here. */
export function applyTextEdits(text: string, edits: TextEdit[]): string {
  const lines = [0];
  for (const m of text.matchAll(/\r\n|\r|\n/g)) lines.push(m.index! + m[0].length);
  const offset = (p: LspPos) => {
    if (p.line >= lines.length) return text.length;
    const end = p.line + 1 < lines.length ? lines[p.line + 1] : text.length;
    const eol = /[\r\n]*$/.exec(text.slice(lines[p.line], end))![0].length;
    return Math.min(lines[p.line] + p.character, end - eol);
  };
  const sorted = edits
    .map((e) => ({ from: offset(e.range.start), to: offset(e.range.end), text: e.newText }))
    .sort((a, b) => a.from - b.from || a.to - b.to); // stable: inserts at one place keep their order
  let out = "";
  let at = 0;
  for (const e of sorted) {
    if (e.from < at) throw new Error("The language server sent overlapping edits.");
    out += text.slice(at, e.from) + e.text;
    at = e.to;
  }
  return out + text.slice(at);
}

const escapeMarkdown = (s: string) => s.replace(/[\\`*_{}[\]()#+\-.!<>|~&]/g, "\\$&");

/** Any of the protocol's text shapes as Markdown. Not trusted, so Monaco drops HTML and command links. */
export function toMarkdown(c: any): monaco.IMarkdownString {
  if (typeof c === "string") return { value: c };
  if (c?.language !== undefined) return { value: "```" + c.language + "\n" + c.value + "\n```" };
  return { value: c?.kind === "plaintext" ? escapeMarkdown(c.value) : c?.value ?? "" };
}
const toDoc = (d: any) => (d === undefined || typeof d === "string" ? d : toMarkdown(d));

const COMPLETION_KINDS = [
  "Text", "Method", "Function", "Constructor", "Field", "Variable", "Class", "Interface", "Module", "Property",
  "Unit", "Value", "Enum", "Keyword", "Snippet", "Color", "File", "Reference", "Folder", "EnumMember", "Constant",
  "Struct", "Event", "Operator", "TypeParameter",
] as const;

export function toCompletion(
  item: any,
  fallback: monaco.IRange,
  server: string,
): monaco.languages.CompletionItem {
  const e = item.textEdit;
  const Rules = M.languages.CompletionItemInsertTextRule;
  return {
    label: item.labelDetails
      ? { label: item.label, detail: item.labelDetails.detail, description: item.labelDetails.description }
      : item.label,
    kind: M.languages.CompletionItemKind[COMPLETION_KINDS[(item.kind ?? 1) - 1] ?? "Text"],
    tags: item.deprecated || item.tags?.includes(1) ? [M.languages.CompletionItemTag.Deprecated] : undefined,
    detail: item.detail,
    documentation: toDoc(item.documentation),
    sortText: item.sortText,
    filterText: item.filterText,
    preselect: item.preselect,
    commitCharacters: item.commitCharacters,
    insertText: e?.newText ?? item.insertText ?? item.label,
    insertTextRules:
      (item.insertTextFormat === 2 ? Rules.InsertAsSnippet : 0) | (item.insertTextMode === 1 ? Rules.KeepWhitespace : 0),
    range: !e ? fallback : e.range ? toRange(e.range) : { insert: toRange(e.insert), replace: toRange(e.replace) },
    additionalTextEdits: item.additionalTextEdits?.map(toEdit),
    command: item.command && { id: RUN, title: item.command.title ?? "", arguments: [server, item.command] },
  };
}
const toEdit = (e: TextEdit) => ({ range: toRange(e.range), text: e.newText });

function toMarker(d: Diagnostic): monaco.editor.IMarkerData {
  const S = M.MarkerSeverity;
  const code = d.code === undefined || d.code === null ? undefined : String(d.code);
  return {
    ...toRange(d.range),
    message: d.message,
    severity: [S.Error, S.Warning, S.Info, S.Hint][(d.severity ?? 1) - 1] ?? S.Info,
    source: d.source,
    code: code && d.codeDescription ? { value: code, target: M.Uri.parse(d.codeDescription.href) } : code,
    tags: d.tags as monaco.MarkerTag[] | undefined, // same numbers in both
    relatedInformation: d.relatedInformation?.map((r) => ({
      resource: toUri(r.location.uri),
      message: r.message,
      ...toRange(r.location.range),
    })),
  };
}

function toSymbol(s: any): monaco.languages.DocumentSymbol {
  const range = toRange(s.range ?? s.location.range);
  return {
    name: s.name || "(unnamed)",
    detail: s.detail ?? "",
    kind: s.kind - 1,
    tags: s.tags ?? [],
    containerName: s.containerName,
    range,
    selectionRange: s.selectionRange ? toRange(s.selectionRange) : range,
    children: s.children?.map(toSymbol),
  };
}

function toLinks(result: any): monaco.languages.LocationLink[] {
  return (Array.isArray(result) ? result : result ? [result] : []).map((l: any) =>
    l.targetUri
      ? {
          uri: toUri(l.targetUri),
          range: toRange(l.targetRange),
          targetSelectionRange: toRange(l.targetSelectionRange),
          originSelectionRange: l.originSelectionRange && toRange(l.originSelectionRange),
        }
      : { uri: toUri(l.uri), range: toRange(l.range) },
  );
}

export function toHint(i: any, server: string): monaco.languages.InlayHint {
  return {
    label: typeof i.label === "string" ? i.label : i.label.map((p: any) => ({
      label: p.value,
      tooltip: toDoc(p.tooltip),
      location: p.location && { uri: toUri(p.location.uri), range: toRange(p.location.range) },
      command: p.command && { id: RUN, title: p.command.title ?? "", arguments: [server, p.command] },
    })),
    position: { lineNumber: i.position.line + 1, column: i.position.character + 1 },
    kind: i.kind, // same numbers in both
    tooltip: toDoc(i.tooltip),
    paddingLeft: i.paddingLeft,
    paddingRight: i.paddingRight,
    textEdits: i.textEdits?.map(toEdit),
  };
}

const escapeRegExp = (s: string) => s.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");

/** A file pattern of the protocol (*, **, ?, {a,b}, [a-z], [!a]) as a test on whole paths. */
export function globToRegExp(glob: string, folder = ""): RegExp {
  let out = folder ? escapeRegExp(folder.replace(/\/*$/, "/")) : "";
  let open = 0;
  for (let i = 0; i < glob.length; i++) {
    const c = glob[i];
    const set = c === "[" ? /^\[(!?)([^\]]+)\]/.exec(glob.slice(i)) : null;
    if (glob.startsWith("**/", i)) {
      out += "(?:.*/)?"; // also no folder at all
      i += 2;
    } else if (glob.startsWith("**", i)) {
      out += ".*";
      i++;
    } else if (set) {
      out += `[${set[1] && "^"}${set[2].replace(/[\\^[]/g, "\\$&")}]`;
      i += set[0].length - 1;
    } else if (c === "{") {
      out += "(?:";
      open++;
    } else if (c === "}" && open) {
      out += ")";
      open--;
    } else if (c === "," && open) out += "|";
    else if (c === "*") out += "[^/]*";
    else if (c === "?") out += "[^/]";
    else out += escapeRegExp(c);
  }
  return new RegExp(`^${out}${")".repeat(open)}$`, onWindows ? "i" : "");
}

const overlaps = (a: LspRange, b: LspRange) => {
  const before = (x: LspPos, y: LspPos) => x.line < y.line || (x.line === y.line && x.character < y.character);
  return !before(a.end, b.start) && !before(b.end, a.start);
};

// ---------- Semantic colours ----------

/** The servers' token types by the name whose colour they get in theme.ts. */
const TOKEN_NAMES: Record<string, string> = Object.fromEntries(
  Object.entries({
    type: "namespace module type class enum interface struct union trait typeAlias typeParameter builtinType concept primitive",
    function: "function method member",
    macro: "macro procMacro decorator attribute",
    property: "property event",
    parameter: "parameter",
    number: "enumMember const static constParameter",
    keyword: "keyword selfKeyword selfTypeKeyword",
    comment: "comment", // clangd: code left out by the preprocessor
  }).flatMap(([name, types]) => types.split(" ").map((t) => [t, name])),
);

// ---------- App state ----------

let app: App;
let servers: Promise<ServerInfo[]>;
const clients = new Map<string, Client>();
const restarts = new Map<string, number>();
const hinted = new Set<string>();

const infoOf = (path: string): [string, string] | undefined => FILES[/\.([^./]+)$/.exec(path)?.[1].toLowerCase() ?? ""];
const fileInfo = (m: Model) => (m.uri.scheme === "file" ? infoOf(m.uri.path) : undefined);
const inFolder = (path: string, root: string | null) =>
  root !== null && inside(root, path) && !same(root, path) && !path.includes("/../");
const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

// ---------- Workspace edits ----------

/** Apply an edit across files. Open ones change in the editor (undoable), others on disk. */
export async function applyWorkspaceEdit(edit: any, root: string | null, client?: Client): Promise<number> {
  const steps: any[] =
    edit?.documentChanges ??
    Object.entries(edit?.changes ?? {}).map(([uri, edits]) => ({ textDocument: { uri }, edits }));
  const fileOf = (uri: string) => {
    const path = pathOf(toUri(uri));
    if (!inFolder(path, root)) throw new Error(`Not changing ${path}: it is outside the open folder.`);
    return path;
  };
  const under = (path: string, folder: string) => inside(folder, path);

  // An open file that gets a new path is closed and opened again, so it changes
  // on disk like files that aren't open. That needs its text to be saved.
  const moving = steps.filter((s) => s.kind === "rename").map((s) => fileOf(s.oldUri));
  const moves = (path: string) => moving.some((from) => under(path, from));
  for (const m of M.editor.getModels()) {
    if (m.uri.scheme !== "file" || !moves(pathOf(m.uri))) continue;
    if (m.getValue() !== (await call<string>("files.read", { path: pathOf(m.uri) }))) {
      throw new Error(`Save ${basename(pathOf(m.uri))} first: this also gives it a new name.`);
    }
  }

  // Work everything out first, so a bad edit changes nothing.
  const work: (() => unknown)[] = [];
  const texts = new Map<string, string>(); // as the steps so far leave them
  const moved: [from: string, to: string][] = []; // planned
  const done: [from: string, to: string][] = [];
  const written = new Map<string, string>(); // on disk, by path
  const touched = new Set<string>();
  let onDisk = false;
  const read = (path: string) => {
    if (texts.has(path)) return texts.get(path)!;
    // Still under its old name while we plan.
    for (const [from, to] of [...moved].reverse()) if (under(path, to)) path = from + path.slice(to.length);
    return call<string>("files.read", { path });
  };
  for (const s of steps) {
    const uri = toUri(s.textDocument?.uri ?? s.uri ?? s.oldUri);
    const model = s.kind || moves(pathOf(uri)) ? null : M.editor.getModel(uri);
    if (!model) onDisk = true;
    if (s.kind === "create") {
      const path = fileOf(s.uri);
      // An existing file stays as it is, and later edits apply to its text.
      if (s.options?.ignoreIfExists && (await call("files.mtime", { path })) !== null) continue;
      texts.set(path, "");
      work.push(() =>
        call("files.create_file", { path }).catch((e) => {
          if (!s.options?.ignoreIfExists) throw e;
        }),
      );
    } else if (s.kind === "rename") {
      const [from, to] = [fileOf(s.oldUri), fileOf(s.newUri)];
      if ((await call("files.mtime", { path: to })) !== null) {
        if (s.options?.ignoreIfExists) continue;
        throw new Error(`${basename(to)} already exists.`);
      }
      for (const [path, text] of [...texts]) {
        if (!under(path, from)) continue;
        texts.delete(path);
        texts.set(to + path.slice(from.length), text);
      }
      moved.push([from, to]);
      work.push(async () => {
        await call("files.rename", { from, to });
        done.push([from, to]);
      });
    } else if (s.kind) {
      throw new Error(`The language server asked for an unsupported change (${s.kind}).`);
    } else {
      touched.add(uri.toString());
      const doc = client?.docs.get(uri.toString());
      const v = s.textDocument.version;
      if (typeof v === "number" && doc && (v !== doc.version || doc.dirty())) {
        throw new Error("The file changed in the meantime. Try again.");
      }
      if (model) {
        work.push(() => {
          model.pushStackElement();
          model.pushEditOperations([], s.edits.map(toEdit), () => null);
          model.pushStackElement();
        });
      } else {
        const path = fileOf(s.textDocument.uri);
        const text = applyTextEdits(await read(path), s.edits);
        texts.set(path, text);
        work.push(async () => {
          await call("files.write", { path, text });
          written.set(path, text);
        });
      }
    }
  }
  try {
    for (const w of work) await w();
  } finally {
    // So the tree and open tabs follow, also after a step that failed.
    for (const detail of done) window.dispatchEvent(new CustomEvent("file-moved", { detail }));
    if (onDisk) window.dispatchEvent(new Event("files-changed"));
    for (const [path, text] of written) {
      const now = done.reduce((p, [from, to]) => (under(p, from) ? to + p.slice(from.length) : p), path);
      clients.forEach((c) => c.wroteOnDisk(now, text));
    }
  }
  return touched.size;
}

// ---------- Documents ----------

/** Keeps one model and the server's copy of it the same. */
class Doc {
  version = 1;
  private changes: { range: LspRange; rangeLength: number; text: string }[] = [];
  private full = false;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private listener: monaco.IDisposable;

  constructor(private client: Client, readonly model: Model, languageId: string) {
    client.notify("textDocument/didOpen", {
      textDocument: { uri: this.uri, languageId, version: this.version, text: model.getValue() },
    });
    this.listener = model.onDidChangeContent((e) => {
      if (client.syncKind !== 2 || e.isFlush || e.isEolChange) this.full = true;
      // Ranges all refer to the text before the event: going from the end keeps them valid.
      else
        for (const c of [...e.changes].sort((a, b) => b.rangeOffset - a.rangeOffset))
          this.changes.push({ range: fromRange(c.range), rangeLength: c.rangeLength, text: c.text });
      clearTimeout(this.timer);
      this.timer = setTimeout(() => this.flush(), 150);
    });
  }
  get uri() {
    return address(this.model.uri);
  }
  dirty() {
    return this.full || this.changes.length > 0;
  }
  flush() {
    clearTimeout(this.timer);
    if (!this.dirty()) return;
    const contentChanges = this.full ? [{ text: this.model.getValue() }] : this.changes;
    this.changes = [];
    this.full = false;
    this.version++;
    if (this.client.syncKind !== 0) {
      this.client.notify("textDocument/didChange", {
        textDocument: { uri: this.uri, version: this.version },
        contentChanges,
      });
    }
  }
  /** Stop following the model, without telling the server. */
  detach() {
    clearTimeout(this.timer);
    this.listener.dispose();
  }
}

// ---------- One running server ----------

const CAPABILITIES = {
  general: { positionEncodings: ["utf-16"] },
  window: { workDoneProgress: true, showMessage: {}, showDocument: { support: true } },
  workspace: {
    applyEdit: true,
    configuration: true,
    workspaceFolders: true,
    didChangeConfiguration: {},
    executeCommand: {},
    didChangeWatchedFiles: { dynamicRegistration: true, relativePatternSupport: true },
    symbol: {
      symbolKind: { valueSet: Array.from({ length: 26 }, (_, i) => i + 1) },
      resolveSupport: { properties: ["location.range"] },
    },
    semanticTokens: { refreshSupport: true },
    inlayHint: { refreshSupport: true },
    workspaceEdit: { documentChanges: true, resourceOperations: ["create", "rename"], failureHandling: "abort" },
  },
  textDocument: {
    synchronization: { didSave: true },
    publishDiagnostics: { relatedInformation: true, tagSupport: { valueSet: [1, 2] }, codeDescriptionSupport: true },
    completion: {
      contextSupport: true,
      completionItem: {
        snippetSupport: true,
        commitCharactersSupport: true,
        documentationFormat: ["markdown", "plaintext"],
        deprecatedSupport: true,
        preselectSupport: true,
        tagSupport: { valueSet: [1] },
        insertReplaceSupport: true,
        labelDetailsSupport: true,
        insertTextModeSupport: { valueSet: [1, 2] },
        resolveSupport: { properties: ["documentation", "detail", "additionalTextEdits", "command"] },
      },
      completionItemKind: { valueSet: COMPLETION_KINDS.map((_, i) => i + 1) },
    },
    hover: { contentFormat: ["markdown", "plaintext"] },
    signatureHelp: {
      contextSupport: true,
      signatureInformation: {
        documentationFormat: ["markdown", "plaintext"],
        parameterInformation: { labelOffsetSupport: true },
        activeParameterSupport: true,
      },
    },
    definition: { linkSupport: true },
    declaration: { linkSupport: true },
    typeDefinition: { linkSupport: true },
    implementation: { linkSupport: true },
    references: {},
    documentHighlight: {},
    documentSymbol: { hierarchicalDocumentSymbolSupport: true },
    formatting: {},
    rangeFormatting: {},
    rename: { prepareSupport: true },
    codeAction: {
      codeActionLiteralSupport: {
        codeActionKind: { valueSet: ["", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports"] },
      },
      isPreferredSupport: true,
      disabledSupport: true,
      dataSupport: true,
      resolveSupport: { properties: ["edit"] },
    },
    inlayHint: { resolveSupport: { properties: ["tooltip", "textEdits", "label.tooltip", "label.location", "label.command"] } },
    semanticTokens: {
      requests: { full: { delta: true } },
      tokenTypes: ["namespace", "type", "class", "enum", "interface", "struct", "typeParameter", "parameter", "variable",
        "property", "enumMember", "event", "function", "method", "macro", "keyword", "modifier", "comment", "string",
        "number", "regexp", "operator", "decorator"],
      tokenModifiers: ["declaration", "definition", "readonly", "static", "deprecated", "abstract", "async",
        "modification", "documentation", "defaultLibrary"],
      formats: ["relative"],
      // Monaco colours text, numbers and operators itself.
      augmentsSyntaxTokens: true,
    },
  },
};

/** Where a server's dynamic registration belongs in its capabilities. */
const CAPABILITY_OF: Record<string, string> = Object.fromEntries(
  ["completion", "hover", "signatureHelp", "definition", "declaration", "typeDefinition", "implementation",
    "references", "documentHighlight", "documentSymbol", "rename", "codeAction", "inlayHint", "semanticTokens"]
    .map((m) => [`textDocument/${m}`, `${m}Provider`])
    .concat([
      ["textDocument/formatting", "documentFormattingProvider"],
      ["textDocument/rangeFormatting", "documentRangeFormattingProvider"],
      ["workspace/symbol", "workspaceSymbolProvider"],
    ]),
);

export class Client {
  readonly docs = new Map<string, Doc>();
  caps: any = {};
  ready = false;
  /** Set when we end the server ourselves, so its exit isn't a crash. */
  closing = false;
  id = 0;
  readonly started = Date.now();
  private nextRequest = 1;
  private pending = new Map<number, { resolve(v: any): void; reject(e: Error): void }>();
  private queue: Promise<unknown> = Promise.resolve();
  /** By file, also for files that aren't open. */
  readonly diagnostics = new Map<string, Diagnostic[]>();
  private providers: monaco.IDisposable[] = [];
  /** Fire when the server says that its earlier answers are out of date. */
  private hintsChanged = new M.Emitter<void>();
  private tokensChanged = new M.Emitter<void>();
  /** Files the server wants to hear about, by registration. `kind` adds up 1: created, 2: changed, 4: deleted. */
  private watchers = new Map<string, { pattern: RegExp; kind: number }[]>();
  private progress = new Map<string | number, string>();

  constructor(readonly server: string, readonly root: string) {}

  async start() {
    let r = await call<{ id: number; reused: boolean; pid: number }>("lsp.start", { root: this.root, server: this.server });
    if (r.reused) {
      // Left over from before a page reload; a server can only be initialised once.
      await call("lsp.stop", { id: r.id });
      r = await call("lsp.start", { root: this.root, server: this.server });
    }
    this.id = r.id;
    if (this.closing) return this.stop();
    const rootUri = address(M.Uri.file(this.root));
    const init = await this.request("initialize", {
      processId: r.pid,
      clientInfo: { name: "Dewim" },
      rootPath: native(this.root),
      rootUri,
      workspaceFolders: [{ uri: rootUri, name: basename(this.root) }],
      capabilities: CAPABILITIES,
    });
    if (this.closing) return;
    this.caps = init?.capabilities ?? {};
    this.notify("initialized", {});
    if (SETTINGS[this.server]) this.notify("workspace/didChangeConfiguration", { settings: SETTINGS[this.server] });
    this.ready = true;
    this.register();
    M.editor.getModels().forEach((m) => this.open(m));
  }

  /** End the server and forget everything it told us. */
  async stop() {
    this.closing = true;
    this.cleanUp();
    if (this.id) await call("lsp.stop", { id: this.id }).catch(() => {});
  }

  cleanUp() {
    this.ready = false;
    this.providers.forEach((p) => p.dispose());
    this.providers = [];
    for (const d of this.docs.values()) {
      d.detach();
      if (!d.model.isDisposed()) M.editor.setModelMarkers(d.model, this.server, []);
    }
    this.docs.clear();
    this.diagnostics.clear();
    showProblemsSoon();
    this.watchers.clear();
    for (const p of this.pending.values()) p.reject(new Error(`${this.server} has stopped.`));
    this.pending.clear();
    if (this.progress.size) app.status("");
    this.progress.clear();
  }

  // ----- Messages -----

  /** Messages go one at a time: the backend handles calls in parallel and could swap them. */
  private send(msg: object) {
    const sent = this.queue.then(() => call("lsp.send", { id: this.id, message: { jsonrpc: "2.0", ...msg } }));
    this.queue = sent.catch(() => {});
    return sent;
  }
  notify(method: string, params: unknown) {
    this.send({ method, params }).catch(() => {}); // a stopped server reports through lsp-exit
  }
  /** Resolves to null when cancelled or when the server says its answer is out of date. */
  request(method: string, params: unknown, token?: Token): Promise<any> {
    if (token?.isCancellationRequested) return Promise.resolve(null);
    this.docs.forEach((d) => d.flush());
    const id = this.nextRequest++;
    return new Promise((resolve, reject) => {
      const cancel = token?.onCancellationRequested(() => {
        if (!this.pending.delete(id)) return;
        this.notify("$/cancelRequest", { id });
        resolve(null);
      });
      const done = <T>(f: (v: T) => void) => (v: T) => {
        cancel?.dispose();
        f(v);
      };
      this.pending.set(id, { resolve: done(resolve), reject: done(reject) });
      this.send({ id, method, params }).catch((e) => {
        if (this.pending.delete(id)) done(reject)(e);
      });
    });
  }
  /** For features Monaco asks for by itself: a failure is logged, not shown. */
  private ask(method: string, params: unknown, token?: Token) {
    return this.request(method, params, token).catch((e) => {
      console.warn(`${this.server} ${method}: ${message(e)}`);
      return null;
    });
  }

  async receive(m: any) {
    if (m.method === undefined) {
      const p = this.pending.get(m.id);
      if (!p) return;
      this.pending.delete(m.id);
      // Cancelled by the server, or the text changed: no answer rather than an error.
      if (m.error && ![-32800, -32801, -32802].includes(m.error.code)) p.reject(new Error(m.error.message));
      else p.resolve(m.error ? null : m.result);
    } else if (m.id === undefined) {
      this.notified(m.method, m.params);
    } else {
      try {
        const result = await this.answer(m.method, m.params);
        this.send({ id: m.id, result: result ?? null }).catch(() => {});
      } catch (e) {
        const code = e instanceof UnknownMethod ? -32601 : -32603;
        this.send({ id: m.id, error: { code, message: message(e) } }).catch(() => {});
      }
    }
  }

  private notified(method: string, p: any) {
    if (method === "textDocument/publishDiagnostics") {
      const uri = toUri(p.uri);
      if (p.diagnostics.length) this.diagnostics.set(uri.toString(), p.diagnostics);
      else this.diagnostics.delete(uri.toString());
      this.mark(uri);
      showProblemsSoon();
    } else if (method === "window/showMessage") {
      if (p.type === 1) app.toast(`${this.server}: ${p.message}`, "error");
      else app.status(p.message);
    } else if (method === "$/progress") {
      const v = p.value ?? {};
      if (v.kind === "begin") this.progress.set(p.token, v.title);
      const title = this.progress.get(p.token);
      if (title === undefined) return;
      if (v.kind === "end") this.progress.delete(p.token);
      const percent = typeof v.percentage === "number" ? ` ${Math.round(v.percentage)}%` : "";
      if (v.kind !== "end") app.status(`${this.server}: ${title}${v.message ? " " + v.message : ""}${percent}`);
      else if (!this.progress.size) app.status("");
    }
  }

  private async answer(method: string, p: any): Promise<unknown> {
    switch (method) {
      case "workspace/configuration":
        return p.items.map((i: { section?: string }) =>
          (i.section ? i.section.split(".") : []).reduce((o: any, k) => o?.[k], SETTINGS[this.server]) ?? null,
        );
      case "workspace/workspaceFolders":
        return [{ uri: address(M.Uri.file(this.root)), name: basename(this.root) }];
      case "workspace/applyEdit":
        try {
          await applyWorkspaceEdit(p.edit, this.root, this);
          return { applied: true };
        } catch (e) {
          return { applied: false, failureReason: message(e) };
        }
      case "client/registerCapability":
        for (const r of p.registrations) {
          const cap = CAPABILITY_OF[r.method];
          if (cap) this.caps[cap] = r.registerOptions ?? true;
          if (r.method === "workspace/didChangeWatchedFiles") this.watch(r.id, r.registerOptions.watchers);
        }
        if (this.ready) this.register();
        return null;
      case "client/unregisterCapability":
        for (const r of p.unregisterations) {
          delete this.caps[CAPABILITY_OF[r.method]];
          this.watchers.delete(r.id);
        }
        if (this.ready) this.register();
        return null;
      case "window/showMessageRequest":
        app.toast(`${this.server}: ${p.message}`, p.type === 1 ? "error" : "info");
        return null;
      case "window/showDocument": {
        const uri = toUri(p.uri);
        if (p.external || uri.scheme !== "file") return { success: false };
        await app.openFile(pathOf(uri), (p.selection?.start.line ?? 0) + 1, (p.selection?.start.character ?? 0) + 1);
        return { success: true };
      }
      case "window/workDoneProgress/create":
        return null;
      case "workspace/semanticTokens/refresh":
        this.tokensChanged.fire();
        return null;
      case "workspace/inlayHint/refresh":
        this.hintsChanged.fire();
        return null;
    }
    if (/^workspace\/.*\/refresh$/.test(method)) return null;
    throw new UnknownMethod(`${method} is not supported`);
  }

  // ----- Files on disk -----

  private watch(id: string, watchers: { globPattern: any; kind?: number }[]) {
    const list = watchers.map(({ globPattern: g, kind }) => {
      const glob = slashes(typeof g === "string" ? g : g.pattern);
      const folder = typeof g !== "string" ? pathOf(M.Uri.parse(g.baseUri.uri ?? g.baseUri)) : isAbsolute(glob) || glob.startsWith("**") ? "" : this.root;
      return { pattern: globToRegExp(glob, folder), kind: kind ?? 7 };
    });
    this.watchers.set(id, list);
    lookForChanges([]); // the first look only takes stock
  }
  get watching() {
    return this.watchers.size > 0;
  }
  filesChanged(list: Change[]) {
    const all = [...this.watchers.values()].flat();
    const changes = list
      .filter((c) => all.some((w) => w.kind & (1 << (c.type - 1)) && w.pattern.test(c.path)))
      .map((c) => ({ uri: address(M.Uri.file(c.path)), type: c.type }));
    if (changes.length) this.notify("workspace/didChangeWatchedFiles", { changes });
  }

  // ----- Documents -----

  /** 0: the server wants no changes, 1: whole text, 2: edits. */
  get syncKind(): number {
    const s = this.caps.textDocumentSync;
    return (typeof s === "object" && s ? s.change : s) ?? 0;
  }
  open(m: Model) {
    const info = fileInfo(m);
    const uri = m.uri.toString();
    if (!this.ready || info?.[0] !== this.server || this.docs.has(uri)) return;
    this.docs.set(uri, new Doc(this, m, info[1]));
    this.mark(m.uri);
  }
  close(m: Model) {
    const uri = m.uri.toString();
    const doc = this.docs.get(uri);
    if (!doc) return;
    doc.detach();
    this.docs.delete(uri);
    this.notify("textDocument/didClose", { textDocument: { uri: address(m.uri) } });
  }
  /**
   * We changed a file that isn't open on disk, such as in a rename. A server
   * that doesn't watch it would keep its old copy, so it gets the new text once.
   */
  wroteOnDisk(path: string, text: string) {
    const info = infoOf(path);
    const file = toUri(M.Uri.file(path).toString());
    const uri = address(file);
    const watched = [...this.watchers.values()].flat().some((w) => w.pattern.test(path));
    if (!this.ready || info?.[0] !== this.server || this.docs.has(file.toString()) || watched) return;
    this.notify("textDocument/didOpen", { textDocument: { uri, languageId: info[1], version: 1, text } });
    this.notify("textDocument/didClose", { textDocument: { uri } });
  }
  saved(path: string) {
    const doc = this.docs.get(M.Uri.file(path).toString());
    const sync = this.caps.textDocumentSync;
    const save = typeof sync === "number" ? sync > 0 : sync?.save; // the short form includes saves
    if (!doc) return;
    doc.flush();
    if (!save) return;
    this.notify("textDocument/didSave", {
      textDocument: { uri: doc.uri },
      text: save.includeText ? doc.model.getValue() : undefined,
    });
  }
  private mark(uri: monaco.Uri) {
    const model = M.editor.getModel(uri);
    const list = this.diagnostics.get(uri.toString()) ?? [];
    if (model) M.editor.setModelMarkers(model, this.server, list.map(toMarker));
  }

  // ----- Commands and code actions -----

  /** Run a Command, or a CodeAction with an edit, a command or both. */
  async run(item: any) {
    if (typeof item.command === "string") return this.execute(item);
    if (!item.edit && this.caps.codeActionProvider?.resolveProvider) {
      item = (await this.request("codeAction/resolve", item)) ?? item;
    }
    if (item.edit) await applyWorkspaceEdit(item.edit, this.root, this);
    if (item.command) await this.execute(item.command);
  }
  private async execute(c: { command: string; arguments?: unknown[] }) {
    if (c.command.startsWith("editor.action.")) activeEditor()?.trigger("lsp", c.command, null);
    else await this.request("workspace/executeCommand", { command: c.command, arguments: c.arguments });
  }

  // ----- Monaco providers -----

  private register() {
    this.providers.forEach((p) => p.dispose());
    const L = M.languages;
    const c = this.caps;
    const exts = Object.keys(FILES).filter((e) => FILES[e][0] === this.server);
    const files = exts.map((e) => ({ scheme: "file", pattern: `**/*.${e}` }));
    const doc = (m: Model) => ({ textDocument: { uri: address(m.uri) } });
    const at = (m: Model, p: monaco.IPosition) => ({ ...doc(m), position: fromPos(p) });
    const list: (monaco.IDisposable | false | undefined)[] = [];
    const raw = new WeakMap<object, any>();

    if (c.completionProvider) {
      list.push(
        L.registerCompletionItemProvider(files, {
          triggerCharacters: c.completionProvider.triggerCharacters,
          provideCompletionItems: async (m, p, ctx, token) => {
            const context = { triggerKind: ctx.triggerKind + 1, triggerCharacter: ctx.triggerCharacter };
            const r = await this.ask("textDocument/completion", { ...at(m, p), context }, token);
            const w = m.getWordUntilPosition(p);
            const range = {
              startLineNumber: p.lineNumber,
              endLineNumber: p.lineNumber,
              startColumn: w.startColumn,
              endColumn: p.column,
            };
            const suggestions = (Array.isArray(r) ? r : r?.items ?? []).map((i: any) => {
              const item = toCompletion(i, range, this.server);
              raw.set(item, i);
              return item;
            });
            return { suggestions, incomplete: r?.isIncomplete ?? false };
          },
          resolveCompletionItem: async (item, token) => {
            const i = raw.get(item);
            if (!i || !c.completionProvider.resolveProvider) return item;
            const r = await this.ask("completionItem/resolve", i, token);
            if (!r) return item;
            const full = toCompletion(r, item.range as monaco.IRange, this.server);
            item.documentation = full.documentation ?? item.documentation;
            item.detail = full.detail ?? item.detail;
            item.additionalTextEdits = full.additionalTextEdits ?? item.additionalTextEdits;
            item.command = full.command ?? item.command;
            return item;
          },
        }),
      );
    }
    if (c.hoverProvider) {
      list.push(
        L.registerHoverProvider(files, {
          provideHover: async (m, p, token) => {
            const r = await this.ask("textDocument/hover", at(m, p), token);
            if (!r) return null;
            const contents = (Array.isArray(r.contents) ? r.contents : [r.contents]).map(toMarkdown);
            return { contents, range: r.range && toRange(r.range) };
          },
        }),
      );
    }
    if (c.signatureHelpProvider) {
      list.push(
        L.registerSignatureHelpProvider(files, {
          signatureHelpTriggerCharacters: c.signatureHelpProvider.triggerCharacters,
          signatureHelpRetriggerCharacters: c.signatureHelpProvider.retriggerCharacters,
          provideSignatureHelp: async (m, p, token, ctx) => {
            const context = {
              triggerKind: ctx.triggerKind,
              triggerCharacter: ctx.triggerCharacter,
              isRetrigger: ctx.isRetrigger,
            };
            const r = await this.ask("textDocument/signatureHelp", { ...at(m, p), context }, token);
            if (!r?.signatures?.length) return null;
            const signatures = r.signatures.map((s: any) => ({
              label: s.label,
              documentation: toDoc(s.documentation),
              activeParameter: s.activeParameter,
              parameters: (s.parameters ?? []).map((q: any) => ({ label: q.label, documentation: toDoc(q.documentation) })),
            }));
            const value = { signatures, activeSignature: r.activeSignature ?? 0, activeParameter: r.activeParameter ?? 0 };
            return { value, dispose() {} };
          },
        }),
      );
    }
    const links = (method: string) => async (m: Model, p: monaco.Position, token: Token) =>
      toLinks(await this.ask(`textDocument/${method}`, at(m, p), token));
    list.push(
      c.definitionProvider && L.registerDefinitionProvider(files, { provideDefinition: links("definition") }),
      c.declarationProvider && L.registerDeclarationProvider(files, { provideDeclaration: links("declaration") }),
      c.typeDefinitionProvider && L.registerTypeDefinitionProvider(files, { provideTypeDefinition: links("typeDefinition") }),
      c.implementationProvider && L.registerImplementationProvider(files, { provideImplementation: links("implementation") }),
      c.referencesProvider &&
        L.registerReferenceProvider(files, {
          provideReferences: async (m, p, context, token) =>
            toLinks(
              await this.ask(
                "textDocument/references",
                { ...at(m, p), context: { includeDeclaration: context.includeDeclaration } },
                token,
              ),
            ),
        }),
      c.documentHighlightProvider &&
        L.registerDocumentHighlightProvider(files, {
          provideDocumentHighlights: async (m, p, token) =>
            ((await this.ask("textDocument/documentHighlight", at(m, p), token)) ?? []).map((x: any) => ({
              range: toRange(x.range),
              kind: (x.kind ?? 1) - 1,
            })),
        }),
      c.documentSymbolProvider &&
        L.registerDocumentSymbolProvider(files, {
          displayName: this.server,
          provideDocumentSymbols: async (m, token) =>
            ((await this.ask("textDocument/documentSymbol", doc(m), token)) ?? []).map(toSymbol),
        }),
      c.documentFormattingProvider &&
        L.registerDocumentFormattingEditProvider(files, {
          displayName: this.server,
          provideDocumentFormattingEdits: async (m, o, token) =>
            ((await this.ask("textDocument/formatting", { ...doc(m), options: { ...o } }, token)) ?? []).map(toEdit),
        }),
      c.documentRangeFormattingProvider &&
        L.registerDocumentRangeFormattingEditProvider(files, {
          displayName: this.server,
          provideDocumentRangeFormattingEdits: async (m, r, o, token) =>
            (
              (await this.ask("textDocument/rangeFormatting", { ...doc(m), range: fromRange(r), options: { ...o } }, token)) ?? []
            ).map(toEdit),
        }),
      c.inlayHintProvider &&
        L.registerInlayHintsProvider(files, {
          displayName: this.server,
          onDidChangeInlayHints: this.hintsChanged.event,
          provideInlayHints: async (m, r, token) => {
            const found = (await this.ask("textDocument/inlayHint", { ...doc(m), range: fromRange(r) }, token)) ?? [];
            const hints = found.map((i: any) => {
              const hint = toHint(i, this.server);
              raw.set(hint, i);
              return hint;
            });
            return { hints, dispose() {} };
          },
          resolveInlayHint: async (hint, token) => {
            const i = raw.get(hint);
            const r = i && c.inlayHintProvider.resolveProvider && (await this.ask("inlayHint/resolve", i, token));
            return r ? toHint(r, this.server) : hint;
          },
        }),
      c.semanticTokensProvider?.full && L.registerDocumentSemanticTokensProvider(files, this.tokensProvider(c.semanticTokensProvider)),
      c.renameProvider && L.registerRenameProvider(files, this.renameProvider(at)),
      c.codeActionProvider &&
        L.registerCodeActionProvider(files, {
          provideCodeActions: async (m, r, ctx, token) => {
            const range = fromRange(r);
            const diagnostics = (this.diagnostics.get(m.uri.toString()) ?? []).filter((d) => overlaps(d.range, range));
            const context = { diagnostics, only: ctx.only ? [ctx.only] : undefined, triggerKind: ctx.trigger };
            const found = (await this.ask("textDocument/codeAction", { ...doc(m), range, context }, token)) ?? [];
            // Everything runs through our command: Monaco can't edit files that aren't open.
            const actions = found.map((a: any) => ({
              title: a.title,
              kind: typeof a.command === "string" ? undefined : a.kind,
              isPreferred: a.isPreferred,
              disabled: a.disabled?.reason,
              diagnostics: a.diagnostics?.map(toMarker),
              command: { id: RUN, title: a.title, arguments: [this.server, a] },
            }));
            return { actions, dispose() {} };
          },
        }),
    );
    this.providers = list.filter((d): d is monaco.IDisposable => !!d);
  }

  private tokensProvider(c: any): monaco.languages.DocumentSemanticTokensProvider {
    // Monaco skips a type without a name, which keeps the plain highlighter's colour.
    const legend = { tokenTypes: c.legend.tokenTypes.map((t: string) => TOKEN_NAMES[t] ?? ""), tokenModifiers: c.legend.tokenModifiers };
    return {
      onDidChange: this.tokensChanged.event,
      getLegend: () => legend,
      provideDocumentSemanticTokens: async (m, previousResultId, token) => {
        const textDocument = { uri: address(m.uri) };
        const r = previousResultId && c.full.delta
          ? await this.ask("textDocument/semanticTokens/full/delta", { textDocument, previousResultId }, token)
          : await this.ask("textDocument/semanticTokens/full", { textDocument }, token);
        // Without an answer Monaco would drop all colours; an error with this word keeps them.
        if (!r) throw new Error("busy");
        if (!r.edits) return { resultId: r.resultId, data: new Uint32Array(r.data) };
        const edits = r.edits.map((e: any) => ({ start: e.start, deleteCount: e.deleteCount, data: e.data && new Uint32Array(e.data) }));
        return { resultId: r.resultId, edits };
      },
      releaseDocumentSemanticTokens() {},
    };
  }

  private renameProvider(at: (m: Model, p: monaco.IPosition) => object): monaco.languages.RenameProvider {
    return {
      provideRenameEdits: async (m, p, newName, token) => {
        try {
          const edit = await this.request("textDocument/rename", { ...at(m, p), newName }, token);
          if (!edit) return { edits: [], rejectReason: "Nothing to rename here." };
          const n = await applyWorkspaceEdit(edit, this.root, this);
          app.status(`Renamed in ${n} ${n === 1 ? "file" : "files"}`);
          return { edits: [] }; // already applied, also in files that aren't open
        } catch (e) {
          return { edits: [], rejectReason: message(e) };
        }
      },
      resolveRenameLocation: async (m, p, token) => {
        const w = m.getWordAtPosition(p);
        const range = new M.Range(p.lineNumber, w?.startColumn ?? p.column, p.lineNumber, w?.endColumn ?? p.column);
        const word = { range, text: w?.word ?? "" };
        if (!this.caps.renameProvider.prepareProvider) return word;
        const no = (why: string) => ({ ...word, rejectReason: why });
        try {
          const r = await this.request("textDocument/prepareRename", at(m, p), token);
          if (!r) return no("This can't be renamed.");
          if (r.defaultBehavior) return word;
          const at2 = toRange(r.range ?? r);
          return { range: at2, text: r.placeholder ?? m.getValueInRange(at2) };
        } catch (e) {
          return no(message(e));
        }
      },
    };
  }
}

class UnknownMethod extends Error {}

// ---------- Files changed by other programs ----------

let looking: Promise<unknown> = Promise.resolve();
let toLook: string[] | null = [];
let lookTimer: ReturnType<typeof setTimeout> | undefined;

/** Tell the servers what is new at these paths, or anywhere in the folder. */
function lookForChanges(paths: string[] | null) {
  const root = app.root();
  // One at a time, so that the newest state of a file is told last.
  looking = looking.then(async () => {
    try {
      const list = await call<Change[]>("lsp.changed", paths ? { root, paths } : { root });
      if (list.length && app.root() === root) clients.forEach((c) => c.filesChanged(list));
    } catch (e) {
      console.warn("lsp.changed: " + message(e));
    }
  });
}

/** The same, once things are quiet. */
function lookSoon(paths: string[] | null) {
  if (!app.root() || ![...clients.values()].some((c) => c.watching)) return;
  toLook = paths && toLook && [...toLook, ...paths];
  clearTimeout(lookTimer);
  lookTimer = setTimeout(() => {
    const now = toLook && [...new Set(toLook)];
    toLook = [];
    if (now?.length !== 0) lookForChanges(now);
  }, 200);
}

// ---------- Problems panel ----------

const LEVELS = ["Error", "Warning", "Info"];
const levelOf = (d: Diagnostic) => (d.severity ?? 1) - 1;
const shortPath = (path: string) => {
  const root = app.root();
  return inFolder(path, root) ? relative(root!, path) : path;
};

const problems = h("div", { class: "lsp-problems" });
/** Files the user folded up. */
const folded = new Set<string>();
let problemsTimer: ReturnType<typeof setTimeout> | undefined;

function showProblemsSoon() {
  clearTimeout(problemsTimer);
  problemsTimer = setTimeout(showProblems, 100);
}

function showProblems() {
  const byFile = new Map<string, Diagnostic[]>();
  for (const c of clients.values()) {
    for (const [uri, list] of c.diagnostics) {
      const path = pathOf(M.Uri.parse(uri));
      const shown = list.filter((d) => levelOf(d) < LEVELS.length); // hints only fade code out
      if (shown.length) byFile.set(path, [...(byFile.get(path) ?? []), ...shown]);
    }
  }
  const files = [...byFile].map(([path, list]) => {
    list.sort((a, b) => levelOf(a) - levelOf(b) || a.range.start.line - b.range.start.line || a.range.start.character - b.range.start.character);
    return { path, list };
  });
  files.sort((a, b) => levelOf(a.list[0]) - levelOf(b.list[0]) || (a.path < b.path ? -1 : 1));
  const count = files.reduce((n, f) => n + f.list.length, 0);
  (app as App & Extras).setPanelTitle?.(PANEL, count ? `Problems (${count})` : "Problems");
  if (problems.hidden) return;

  if (!count) {
    const running = [...clients.values()].some((c) => c.ready);
    problems.replaceChildren(h("p", { class: "lsp-empty" },
      running ? "No problems found." : "Problems in your code show up here once a language server is running. Open a code file to start one."));
    return;
  }
  const focused = [...problems.querySelectorAll("button")].indexOf(document.activeElement as HTMLButtonElement);
  const top = problems.scrollTop;
  let left = MAX_PROBLEMS;
  problems.replaceChildren(
    ...files.flatMap(({ path, list }) => {
      if (left <= 0) return [];
      const rows = list.slice(0, left).map((d) => {
        const { line, character } = d.range.start;
        const level = LEVELS[levelOf(d)];
        const from = [d.source, d.code].filter((x) => x !== undefined && x !== null && x !== "").join(" ");
        const about = `${level}${from ? ` from ${from}` : ""} in line ${line + 1}: ${d.message}`;
        return h("div", { class: "lsp-line" }, h("button", { class: "row lsp-problem", title: d.message, onclick: () => app.openFile(path, line + 1, character + 1) },
          h("span", { class: `lsp-level lsp-${level.toLowerCase()}` }, level),
          h("span", { class: "lsp-message" }, d.message),
          h("span", { class: "lsp-source" }, from),
          h("span", { class: "lsp-place" }, `${line + 1}:${character + 1}`)),
          iconButton("agent", "Ask an agent about this problem", async () => askAgent({ ...(await linesAround(path, line + 1)), problem: about })));
      });
      left -= rows.length;
      const short = shortPath(path);
      const slash = short.lastIndexOf("/");
      const group = h("details", { class: "turns", open: !folded.has(path) },
        h("summary", { title: path }, icon("chevron", 14), fileIcon(short, 15), h("span", {}, short.slice(slash + 1)), h("span", { class: "lsp-dir" }, slash > 0 ? short.slice(0, slash) : ""),
          h("span", { class: "pill" }, String(list.length))),
        ...rows);
      group.ontoggle = () => (group.open ? folded.delete(path) : folded.add(path));
      return [group];
    }),
    ...(count > MAX_PROBLEMS ? [h("p", { class: "lsp-empty" }, `Showing the first ${MAX_PROBLEMS} of ${count} problems.`)] : []),
  );
  problems.scrollTop = top;
  if (focused >= 0) problems.querySelectorAll("button")[focused]?.focus();
}

// ---------- Symbols in the whole project ----------

function findSymbols() {
  if (document.querySelector(".palette-back")) return; // one search box at a time
  if (!app.root()) return app.toast("Open a folder first.");
  const sources = [...clients.values()].filter((c) => c.ready && c.caps.workspaceSymbolProvider);
  if (!sources.length) return app.toast("No language server that can search symbols is running. Open a code file first.");

  const before = document.activeElement as HTMLElement | null;
  const label = "Search symbols in the project";
  const input = h("input", { type: "text", spellcheck: false, placeholder: label });
  const list = h("div", { class: "palette-list", id: "lsp-symbols", role: "listbox", "aria-label": label });
  for (const [k, v] of Object.entries({
    role: "combobox", "aria-label": label, "aria-expanded": "true", "aria-controls": "lsp-symbols", "aria-autocomplete": "list",
  })) input.setAttribute(k, v);
  const back = h("div", { class: "palette-back" }, h("div", { class: "palette-box", role: "dialog", "aria-modal": "true", "aria-label": label }, input, list));
  let found: { client: Client; symbol: any }[] = [];
  let selected = 0;
  let search: monaco.CancellationTokenSource | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const end = (refocus = true) => {
    clearTimeout(timer);
    search?.cancel();
    input.onblur = null; // removing the box blurs it once more
    back.remove();
    if (refocus) before?.focus();
  };
  const say = (text: string) => list.replaceChildren(h("div", { class: "palette-empty" }, text));
  const choose = async (at: number) => {
    const { client, symbol } = found[at] ?? {};
    if (!client) return;
    end();
    try {
      // Some servers leave the place out until it is needed.
      const s = symbol.location.range ? symbol : (await client.request("workspaceSymbol/resolve", symbol)) ?? symbol;
      const start = s.location.range?.start;
      await app.openFile(pathOf(toUri(s.location.uri)), start && start.line + 1, start && start.character + 1);
    } catch (e) {
      app.toast(message(e), "error");
    }
  };
  const select = (i: number) => {
    selected = found.length ? (i + found.length) % found.length : 0;
    [...list.children].forEach((el, n) => el.setAttribute("aria-selected", String(n === selected)));
    const el = found.length ? list.children[selected] : null;
    el?.scrollIntoView({ block: "nearest" });
    if (el) input.setAttribute("aria-activedescendant", el.id);
    else input.removeAttribute("aria-activedescendant");
  };
  const run = async () => {
    search?.cancel();
    const mine = (search = new M.CancellationTokenSource());
    const query = input.value.trim();
    if (!query) {
      found = [];
      return say("Type part of a name");
    }
    let error = "";
    const answers = await Promise.all(sources.map(async (client) => {
      try {
        const r: any[] | null = await client.request("workspace/symbol", { query }, mine.token);
        return (r ?? []).map((symbol) => ({ client, symbol }));
      } catch (e) {
        error = `${client.server}: ${message(e)}`;
        return [];
      }
    }));
    if (mine.token.isCancellationRequested) return;
    found = answers.flat().slice(0, MAX_SYMBOLS);
    if (!found.length) return say(error || "No symbols found");
    list.replaceChildren(...found.map(({ symbol: s }, i) => {
      const line = s.location.range ? `:${s.location.range.start.line + 1}` : "";
      const row = h("div", { class: "palette-item", id: `lsp-symbol-${i}`, role: "option", title: pathOf(toUri(s.location.uri)) },
        h("span", { class: "palette-label" }, s.name,
          h("span", { class: "lsp-container" }, [M.languages.SymbolKind[s.kind - 1], s.containerName].filter(Boolean).join(" in "))),
        h("kbd", {}, shortPath(pathOf(toUri(s.location.uri))) + line));
      row.onmousedown = (e) => e.preventDefault(); // it would take the focus from the input
      row.onclick = () => choose(i);
      return row;
    }));
    select(0);
  };

  input.oninput = () => {
    clearTimeout(timer);
    timer = setTimeout(run, 120);
  };
  input.onblur = () => document.hasFocus() && end(false); // another box opened on top
  back.onmousedown = (e) => {
    if (e.target !== back) return;
    e.preventDefault();
    end();
  };
  back.onkeydown = (e) => {
    if (e.isComposing) return;
    if (e.key === "ArrowDown") select(selected + 1);
    else if (e.key === "ArrowUp") select(selected - 1);
    else if (e.key === "Enter") choose(selected);
    else if (e.key === "Escape") end();
    else if (e.key !== "Tab") return; // the input is the only stop
    e.preventDefault();
    e.stopPropagation();
  };
  document.body.append(back);
  input.focus();
  run();
}

// ---------- Starting and stopping ----------

export const activeEditor = () => {
  if (!monacoLoaded()) return null;
  // One file can be open on both sides of a split.
  const showing = M.editor.getEditors().filter((e) => {
    const uri = e.getModel()?.uri;
    return !!uri && same(pathOf(uri), app.activePath());
  });
  return showing.find((e) => e.hasTextFocus()) ?? showing[0] ?? null;
};

/** Whether a language server offers completions for this file. */
export function completesIn(model: Model): boolean {
  const client = clients.get(fileInfo(model)?.[0] ?? "");
  return !!client?.ready && !!client.caps.completionProvider;
}

/** A server with none of its files open stops after this long, to give its memory back. */
const IDLE_STOP = 5 * 60_000;
const idle = new Map<string, number>();

/** Stops the servers that no open file needs any more, once IDLE_STOP has passed. */
function stopUnused(closing: Model) {
  for (const [server, client] of clients) {
    const used = M.editor.getModels().some((m) => m !== closing && !m.isDisposed() && fileInfo(m)?.[0] === server);
    if (used || idle.has(server)) continue;
    idle.set(server, window.setTimeout(() => {
      idle.delete(server);
      if (clients.get(server) !== client || M.editor.getModels().some((m) => fileInfo(m)?.[0] === server)) return;
      clients.delete(server);
      client.stop();
    }, IDLE_STOP));
  }
}

async function consider(m: Model) {
  const server = fileInfo(m)?.[0];
  if (!server) return;
  clearTimeout(idle.get(server));
  idle.delete(server);
  const client = clients.get(server);
  if (client) return client.open(m);
  const root = app.root();
  // Servers can run a project's own code, such as build scripts.
  if (!inFolder(pathOf(m.uri), root) || !app.trusted() || remoteOf(root)) return;
  const info = (await servers).find((s) => s.server === server);
  if (m.isDisposed() || app.root() !== root || clients.has(server) || !app.trusted()) return;
  if (info?.installed) await launch(server, root!);
  else if (info && !hinted.has(server)) {
    hinted.add(server);
    const id = m.getLanguageId();
    const name = M.languages.getLanguages().find((l) => l.id === id)?.aliases?.[0] ?? id;
    const hint = `For ${name} code intelligence, install ${server}: ${info.install}`;
    app.status(hint);
    setTimeout(() => document.getElementById("status-text")!.textContent === hint && app.status(""), 15_000);
  }
}

async function launch(server: string, root: string) {
  const client = new Client(server, root);
  clients.set(server, client);
  try {
    await client.start();
  } catch (e) {
    if (client.closing || clients.get(server) !== client) return; // a crash is handled by exited()
    clients.delete(server);
    await client.stop();
    app.toast(`Couldn't start ${server}: ${message(e)}`, "error");
  }
}

function exited(client: Client) {
  if (client.closing) return;
  clients.delete(client.server);
  client.cleanUp();
  client.closing = true;
  // Only crashes in quick succession count.
  const n = (Date.now() - client.started > 300_000 ? 0 : restarts.get(client.server) ?? 0) + 1;
  restarts.set(client.server, n);
  if (n > MAX_RESTARTS) {
    app.toast(`${client.server} keeps stopping. Use "Restart language servers" to try again.`, "error");
    return;
  }
  app.status(`${client.server} stopped, restarting (${n} of ${MAX_RESTARTS})`);
  setTimeout(() => {
    if (app.root() === client.root && !clients.has(client.server) && app.trusted()) launch(client.server, client.root);
  }, 500 * n);
}

async function restartAll() {
  const old = [...clients.values()];
  clients.clear();
  restarts.clear();
  hinted.clear();
  chooseTypeScript();
  servers = fetchServers();
  await Promise.all(old.map((c) => c.stop()));
  if (monacoLoaded()) await Promise.all(M.editor.getModels().map(consider));
}

async function fetchServers(server?: string): Promise<ServerInfo[]> {
  try {
    return await call<ServerInfo[]>("lsp.available", server ? { server } : {});
  } catch (e) {
    console.warn("lsp.available: " + message(e));
    return [];
  }
}

/** Monaco has its own TypeScript service: next to a real server it would only repeat everything. */
async function chooseTypeScript() {
  // Asked on its own, as Monaco reads the answer when the first such file opens.
  const own = !(await fetchServers(TS_SERVER))[0]?.installed;
  whenMonaco(() => {
    const ts = M.languages.typescript;
    for (const d of [ts.typescriptDefaults, ts.javascriptDefaults]) {
      d.setDiagnosticsOptions({ noSemanticValidation: !own, noSyntaxValidation: !own, noSuggestionDiagnostics: !own });
      if (!own) d.setModeConfiguration?.({});
    }
  });
}

async function showServers() {
  servers = fetchServers();
  const rows = (await servers).map((s) =>
    h("tr", {},
      h("td", {}, s.server),
      h("td", { class: s.installed ? "lsp-installed" : "lsp-missing" },
        clients.get(s.server)?.ready ? "Running" : s.installed ? "Installed" : "Not installed"),
      h("td", {}, s.installed ? null : h("code", {}, s.install)),
    ),
  );
  const head = h("tr", {}, h("th", {}, "Server"), h("th", {}, "Status"), h("th", {}, "Install with"));
  const note = remoteOf(app.root()) ? h("p", {}, "Language servers work only in folders on this computer, so none runs here.") : null;
  app.setPreview("Language servers", h("div", { class: "lsp-servers" }, note, h("table", {}, h("thead", {}, head), h("tbody", {}, ...rows))));
}

async function format() {
  const action = activeEditor()?.getAction("editor.action.formatDocument");
  if (action?.isSupported()) await action.run();
  else app.toast("There is no formatter for this file.");
}

export function init(a: App): void {
  app = a;
  chooseTypeScript();
  servers = fetchServers();
  on<{ id: number; message: any }>("lsp-message", (e) => {
    for (const c of clients.values()) if (c.id === e.id) c.receive(e.message);
  });
  on<{ id: number }>("lsp-exit", (e) => {
    for (const c of [...clients.values()]) if (c.id === e.id) exited(c);
  });

  // Monaco loads with the first text file.
  whenMonaco(() => {
    M.editor.onDidCreateModel(consider);
    M.editor.onWillDisposeModel((m) => {
      clients.forEach((c) => c.close(m));
      stopUnused(m);
    });
    M.editor.registerCommand(RUN, (_accessor, server: string, item: any) => {
      clients.get(server)?.run(item).catch((e) => app.toast(message(e), "error"));
    });
    M.editor.registerEditorOpener({
      async openCodeEditor(_source, uri, where) {
        if (uri.scheme !== "file") return false;
        const line = where && ("startLineNumber" in where ? where.startLineNumber : where.lineNumber);
        const col = where && ("startColumn" in where ? where.startColumn : where.column);
        await app.openFile(pathOf(uri), line, col);
        return true;
      },
    });
    M.editor.getModels().forEach(consider);
  });
  app.on("save", (path) => {
    if (!path) return;
    clients.forEach((c) => c.saved(path));
    lookSoon([path]);
  });
  app.on("folder", () => {
    folded.clear();
    restartAll();
  });
  app.on("trust", () => monacoLoaded() && M.editor.getModels().forEach(consider));
  window.addEventListener("files-changed", (e) => {
    const { paths, all } = (e as CustomEvent<{ paths?: string[]; all?: boolean } | null>).detail ?? {};
    const root = app.root() ?? "";
    lookSoon(paths && !all ? paths.map((p) => (isAbsolute(p) ? p : join(root, p))) : null);
  });

  app.addCommand({ id: "lsp.restart", title: "Restart language servers", run: restartAll });
  app.addCommand({ id: "lsp.format", title: "Format document", keys: "Shift+Alt+F", run: format });
  app.addPanel("bottom", PANEL, "Problems", problems, showProblems);
  app.addCommand({ id: "lsp.problems", title: "Show problems", keys: "Ctrl+Shift+M", run: () => app.showPanel(PANEL) });
  app.addCommand({ id: "lsp.symbols", title: "Go to symbol in project", keys: "Ctrl+T", run: findSymbols });
  app.addCommand({ id: "lsp.servers", title: "Show language servers", run: showServers });
}
