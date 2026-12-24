// A small Language Server Protocol client for Monaco. The backend only runs
// the servers and moves messages (core/src/lsp.rs); the protocol lives here.

import * as monaco from "monaco-editor";
import "./lsp.css";
import { call, on } from "./api";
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
const SETTINGS: Record<string, any> = {
  basedpyright: { basedpyright: { analysis: { typeCheckingMode: "standard" } } },
};

const TS_SERVER = "typescript-language-server";
const RUN = "dewim.lsp.run";
const MAX_RESTARTS = 3;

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
  const Rules = monaco.languages.CompletionItemInsertTextRule;
  return {
    label: item.labelDetails
      ? { label: item.label, detail: item.labelDetails.detail, description: item.labelDetails.description }
      : item.label,
    kind: monaco.languages.CompletionItemKind[COMPLETION_KINDS[(item.kind ?? 1) - 1] ?? "Text"],
    tags: item.deprecated || item.tags?.includes(1) ? [monaco.languages.CompletionItemTag.Deprecated] : undefined,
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
  const S = monaco.MarkerSeverity;
  const code = d.code === undefined || d.code === null ? undefined : String(d.code);
  return {
    ...toRange(d.range),
    message: d.message,
    severity: [S.Error, S.Warning, S.Info, S.Hint][(d.severity ?? 1) - 1] ?? S.Info,
    source: d.source,
    code: code && d.codeDescription ? { value: code, target: monaco.Uri.parse(d.codeDescription.href) } : code,
    tags: d.tags as monaco.MarkerTag[] | undefined, // same numbers in both
    relatedInformation: d.relatedInformation?.map((r) => ({
      resource: monaco.Uri.parse(r.location.uri),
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
          uri: monaco.Uri.parse(l.targetUri),
          range: toRange(l.targetRange),
          targetSelectionRange: toRange(l.targetSelectionRange),
          originSelectionRange: l.originSelectionRange && toRange(l.originSelectionRange),
        }
      : { uri: monaco.Uri.parse(l.uri), range: toRange(l.range) },
  );
}

const overlaps = (a: LspRange, b: LspRange) => {
  const before = (x: LspPos, y: LspPos) => x.line < y.line || (x.line === y.line && x.character < y.character);
  return !before(a.end, b.start) && !before(b.end, a.start);
};

// ---------- App state ----------

let app: App;
let servers: Promise<ServerInfo[]>;
const clients = new Map<string, Client>();
const restarts = new Map<string, number>();
const hinted = new Set<string>();

const fileInfo = (m: Model) =>
  m.uri.scheme === "file" ? FILES[/\.([^./]+)$/.exec(m.uri.path)?.[1].toLowerCase() ?? ""] : undefined;
const inFolder = (path: string, root: string | null) =>
  root !== null && path.startsWith(root.replace(/\/*$/, "/")) && !path.includes("/../");
const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

// ---------- Workspace edits ----------

/** Apply an edit across files. Open ones change in the editor (undoable), others on disk. */
export async function applyWorkspaceEdit(edit: any, root: string | null, client?: Client): Promise<number> {
  const steps: any[] =
    edit?.documentChanges ??
    Object.entries(edit?.changes ?? {}).map(([uri, edits]) => ({ textDocument: { uri }, edits }));
  const pathOf = (uri: string) => {
    const path = monaco.Uri.parse(uri).fsPath;
    if (!inFolder(path, root)) throw new Error(`Not changing ${path}: it is outside the open folder.`);
    return path;
  };
  // Work everything out first, so a bad edit changes nothing.
  const work: (() => unknown)[] = [];
  const texts = new Map<string, string>();
  const touched = new Set<string>();
  let onDisk = false;
  for (const s of steps) {
    if (s.kind || !monaco.editor.getModel(monaco.Uri.parse(s.textDocument.uri))) onDisk = true;
    if (s.kind === "create") {
      const path = pathOf(s.uri);
      // An existing file stays as it is, and later edits apply to its text.
      if (s.options?.ignoreIfExists && (await call("files.mtime", { path })) !== null) continue;
      texts.set(path, "");
      work.push(() =>
        call("files.create_file", { path }).catch((e) => {
          if (!s.options?.ignoreIfExists) throw e;
        }),
      );
    } else if (s.kind === "rename") {
      const [from, to] = [pathOf(s.oldUri), pathOf(s.newUri)];
      work.push(() => call("files.rename", { from, to }));
    } else if (s.kind) {
      throw new Error(`The language server asked for an unsupported change (${s.kind}).`);
    } else {
      const uri = monaco.Uri.parse(s.textDocument.uri);
      const model = monaco.editor.getModel(uri);
      touched.add(uri.toString());
      if (model) {
        const doc = client?.docs.get(uri.toString());
        const v = s.textDocument.version;
        if (typeof v === "number" && doc && (v !== doc.version || doc.dirty())) {
          throw new Error("The file changed in the meantime. Try again.");
        }
        work.push(() => {
          model.pushStackElement();
          model.pushEditOperations([], s.edits.map(toEdit), () => null);
          model.pushStackElement();
        });
      } else {
        const path = pathOf(s.textDocument.uri);
        const text = applyTextEdits(texts.get(path) ?? (await call<string>("files.read", { path })), s.edits);
        texts.set(path, text);
        work.push(() => call("files.write", { path, text }));
      }
    }
  }
  try {
    for (const w of work) await w();
  } finally {
    if (onDisk) window.dispatchEvent(new Event("files-changed")); // so the tree and open tabs reload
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
    return this.model.uri.toString();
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
  },
};

/** Where a server's dynamic registration belongs in its capabilities. */
const CAPABILITY_OF: Record<string, string> = Object.fromEntries(
  ["completion", "hover", "signatureHelp", "definition", "declaration", "typeDefinition", "implementation",
    "references", "documentHighlight", "documentSymbol", "rename", "codeAction"]
    .map((m) => [`textDocument/${m}`, `${m}Provider`])
    .concat([
      ["textDocument/formatting", "documentFormattingProvider"],
      ["textDocument/rangeFormatting", "documentRangeFormattingProvider"],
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
  private diagnostics = new Map<string, Diagnostic[]>();
  private providers: monaco.IDisposable[] = [];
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
    const rootUri = monaco.Uri.file(this.root).toString();
    const init = await this.request("initialize", {
      processId: r.pid,
      clientInfo: { name: "Dewim" },
      rootPath: this.root,
      rootUri,
      workspaceFolders: [{ uri: rootUri, name: this.root.split("/").pop() || this.root }],
      capabilities: CAPABILITIES,
    });
    if (this.closing) return;
    this.caps = init?.capabilities ?? {};
    this.notify("initialized", {});
    if (SETTINGS[this.server]) this.notify("workspace/didChangeConfiguration", { settings: SETTINGS[this.server] });
    this.ready = true;
    this.register();
    monaco.editor.getModels().forEach((m) => this.open(m));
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
      if (!d.model.isDisposed()) monaco.editor.setModelMarkers(d.model, this.server, []);
    }
    this.docs.clear();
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
      const uri = monaco.Uri.parse(p.uri);
      this.diagnostics.set(uri.toString(), p.diagnostics);
      this.mark(uri);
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
        return [{ uri: monaco.Uri.file(this.root).toString(), name: this.root.split("/").pop() }];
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
        }
        if (this.ready) this.register();
        return null;
      case "client/unregisterCapability":
        for (const r of p.unregisterations) delete this.caps[CAPABILITY_OF[r.method]];
        if (this.ready) this.register();
        return null;
      case "window/showMessageRequest":
        app.toast(`${this.server}: ${p.message}`, p.type === 1 ? "error" : "info");
        return null;
      case "window/showDocument": {
        const uri = monaco.Uri.parse(p.uri);
        if (p.external || uri.scheme !== "file") return { success: false };
        await app.openFile(uri.fsPath, (p.selection?.start.line ?? 0) + 1, (p.selection?.start.character ?? 0) + 1);
        return { success: true };
      }
      case "window/workDoneProgress/create":
        return null;
    }
    if (/^workspace\/.*\/refresh$/.test(method)) return null;
    throw new UnknownMethod(`${method} is not supported`);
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
    this.notify("textDocument/didClose", { textDocument: { uri } });
  }
  saved(path: string) {
    const doc = this.docs.get(monaco.Uri.file(path).toString());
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
    const model = monaco.editor.getModel(uri);
    const list = this.diagnostics.get(uri.toString());
    if (model && list) monaco.editor.setModelMarkers(model, this.server, list.map(toMarker));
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
    const L = monaco.languages;
    const c = this.caps;
    const exts = Object.keys(FILES).filter((e) => FILES[e][0] === this.server);
    const files = exts.map((e) => ({ scheme: "file", pattern: `**/*.${e}` }));
    const doc = (m: Model) => ({ textDocument: { uri: m.uri.toString() } });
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
        const range = new monaco.Range(p.lineNumber, w?.startColumn ?? p.column, p.lineNumber, w?.endColumn ?? p.column);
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

// ---------- Starting and stopping ----------

const activeEditor = () =>
  monaco.editor.getEditors().find((e) => e.getModel()?.uri.fsPath === app.activePath()) ?? null;

async function consider(m: Model) {
  const server = fileInfo(m)?.[0];
  if (!server) return;
  const client = clients.get(server);
  if (client) return client.open(m);
  const root = app.root();
  if (!inFolder(m.uri.fsPath, root)) return;
  const info = (await servers).find((s) => s.server === server);
  if (m.isDisposed() || app.root() !== root || clients.has(server)) return;
  if (info?.installed) await launch(server, root!);
  else if (info && !hinted.has(server)) {
    hinted.add(server);
    app.status(`For code intelligence here, install ${server}: ${info.install}`);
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
    if (app.root() === client.root && !clients.has(client.server)) launch(client.server, client.root);
  }, 500 * n);
}

async function restartAll() {
  const old = [...clients.values()];
  clients.clear();
  restarts.clear();
  hinted.clear();
  servers = fetchServers();
  await Promise.all(old.map((c) => c.stop()));
  await Promise.all(monaco.editor.getModels().map(consider));
}

async function fetchServers(): Promise<ServerInfo[]> {
  try {
    const list = await call<ServerInfo[]>("lsp.available");
    // Monaco has its own TypeScript service: with a real server it would only repeat everything.
    const own = !list.some((s) => s.server === TS_SERVER && s.installed);
    const ts = monaco.languages.typescript;
    for (const d of [ts.typescriptDefaults, ts.javascriptDefaults]) {
      d.setDiagnosticsOptions({ noSemanticValidation: !own, noSyntaxValidation: !own, noSuggestionDiagnostics: !own });
      if (!own) d.setModeConfiguration?.({}); // read when the first such file opens
    }
    return list;
  } catch (e) {
    console.warn("lsp.available: " + message(e));
    return [];
  }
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
  app.setPreview("Language servers", h("div", { class: "lsp-servers" }, h("table", {}, h("thead", {}, head), h("tbody", {}, ...rows))));
}

async function format() {
  const action = activeEditor()?.getAction("editor.action.formatDocument");
  if (action?.isSupported()) await action.run();
  else app.toast("There is no formatter for this file.");
}

export function init(a: App): void {
  app = a;
  servers = fetchServers();
  on<{ id: number; message: any }>("lsp-message", (e) => {
    for (const c of clients.values()) if (c.id === e.id) c.receive(e.message);
  });
  on<{ id: number }>("lsp-exit", (e) => {
    for (const c of [...clients.values()]) if (c.id === e.id) exited(c);
  });

  monaco.editor.onDidCreateModel(consider);
  monaco.editor.onWillDisposeModel((m) => clients.forEach((c) => c.close(m)));
  monaco.editor.registerCommand(RUN, (_accessor, server: string, item: any) => {
    clients.get(server)?.run(item).catch((e) => app.toast(message(e), "error"));
  });
  monaco.editor.registerEditorOpener({
    async openCodeEditor(_source, uri, where) {
      if (uri.scheme !== "file") return false;
      const line = where && ("startLineNumber" in where ? where.startLineNumber : where.lineNumber);
      const col = where && ("startColumn" in where ? where.startColumn : where.column);
      await app.openFile(uri.fsPath, line, col);
      return true;
    },
  });
  app.on("save", (path) => path && clients.forEach((c) => c.saved(path)));
  app.on("folder", () => restartAll());

  app.addCommand({ id: "lsp.restart", title: "Restart language servers", run: restartAll });
  app.addCommand({ id: "lsp.format", title: "Format document", keys: "Shift+Alt+F", run: format });
  app.addCommand({ id: "lsp.servers", title: "Show language servers", run: showServers });
  monaco.editor.getModels().forEach(consider);
}
