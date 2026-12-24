import * as monaco from "monaco-editor";

// Highlighting, folding and completion for LaTeX and BibTeX, which Monaco lacks.

const MATH_ENVS = "equation|align|alignat|gather|multline|flalign|eqnarray|displaymath|math";
const VERBATIM_ENVS = "verbatim|Verbatim|lstlisting|minted|comment";

const ENVIRONMENTS: Record<string, string> = {
  document: "\t$0",
  abstract: "\t$0",
  itemize: "\t\\item $0",
  enumerate: "\t\\item $0",
  description: "\t\\item[$1] $0",
  equation: "\t$1\n\t\\label{eq:$2}",
  "equation*": "\t$0",
  align: "\t$1 &= $2 \\\\\\\\\n\t$0",
  "align*": "\t$1 &= $2 \\\\\\\\\n\t$0",
  figure: "\t\\centering\n\t\\includegraphics[width=0.8\\textwidth]{$1}\n\t\\caption{$2}\n\t\\label{fig:$3}",
  table: "\t\\centering\n\t\\caption{$1}\n\t\\label{tab:$2}\n\t\\begin{tabular}{${3:lcr}}\n\t\t$0\n\t\\end{tabular}",
  tabular: "",
  center: "\t$0",
  quote: "\t$0",
  matrix: "\t$1 & $2 \\\\\\\\\n\t$0",
  pmatrix: "\t$1 & $2 \\\\\\\\\n\t$0",
  bmatrix: "\t$1 & $2 \\\\\\\\\n\t$0",
  cases: "\t$1 & $2 \\\\\\\\\n\t$0",
  theorem: "\t$0",
  proof: "\t$0",
  verbatim: "$0",
  minipage: "",
  frame: "",
  tikzpicture: "\t$0",
  thebibliography: "",
};
// These take an argument after \begin{…}.
const WITH_ARGUMENT: Record<string, string> = {
  tabular: "{${1:lcr}}\n\t$0",
  minipage: "{${1:0.5\\textwidth}}\n\t$0",
  frame: "{$1}\n\t$0",
  thebibliography: "{${1:99}}\n\t\\bibitem{$2} $0",
};

/** Commands with one {argument}, then commands without. */
const ONE_ARGUMENT = ("documentclass usepackage title author date part chapter section subsection subsubsection paragraph " +
  "textbf textit texttt textsc emph underline footnote caption label ref eqref pageref autoref cref cite citep citet " +
  "input include includegraphics bibliography bibliographystyle addbibresource url sqrt mathbb mathcal mathrm mathbf " +
  "mathit text hat bar vec tilde dot ddot overline hspace vspace pagestyle").split(" ");
const PLAIN = ("maketitle tableofcontents listoffigures listoftables item centering newpage clearpage noindent bigskip " +
  "medskip smallskip hline toprule midrule bottomrule textwidth linewidth today LaTeX ldots cdots quad qquad left right " +
  "alpha beta gamma delta epsilon varepsilon zeta eta theta iota kappa lambda mu nu xi pi rho sigma tau upsilon phi varphi " +
  "chi psi omega Gamma Delta Theta Lambda Xi Pi Sigma Phi Psi Omega sum prod int oint lim inf sup max min log ln exp sin " +
  "cos tan infty partial nabla cdot times div pm mp leq geq neq approx equiv sim propto in notin subset subseteq cup cap " +
  "emptyset forall exists to rightarrow leftarrow Rightarrow Leftarrow Leftrightarrow mapsto langle rangle printbibliography").split(" ");
const TWO_ARGUMENTS: Record<string, string> = {
  frac: "frac{$1}{$2}",
  href: "href{$1}{$2}",
  newcommand: "newcommand{\\\\$1}{$2}",
  renewcommand: "renewcommand{\\\\$1}{$2}",
  textcolor: "textcolor{$1}{$2}",
  setlength: "setlength{\\\\$1}{$2}",
};

let done = false;

export function registerLatex(): void {
  if (done) return;
  done = true;
  const { languages } = monaco;
  languages.register({ id: "latex", extensions: [".tex", ".sty", ".cls", ".ltx"], aliases: ["LaTeX"] });
  languages.register({ id: "bibtex", extensions: [".bib"], aliases: ["BibTeX"] });

  const pairs = [["{", "}"], ["[", "]"], ["(", ")"]] as [string, string][];
  const closing = pairs.map(([open, close]) => ({ open, close }));
  languages.setLanguageConfiguration("latex", {
    comments: { lineComment: "%" },
    brackets: pairs,
    autoClosingPairs: [...closing, { open: "$", close: "$", notIn: ["comment"] }],
    surroundingPairs: [...closing, { open: "$", close: "$" }],
    wordPattern: /\\?[A-Za-z@]+\*?|[^\s\\{}[\]()$&%#_^~,.;:!?'"`=+\-*/<>|]+/,
    onEnterRules: [{
      beforeText: /^\s*\\begin\{[^}]+\}.*$/,
      afterText: /^\s*\\end\{/,
      action: { indentAction: languages.IndentAction.IndentOutdent },
    }],
  });
  languages.setLanguageConfiguration("bibtex", {
    comments: { lineComment: "%" },
    brackets: pairs,
    autoClosingPairs: [...closing, { open: '"', close: '"' }],
    surroundingPairs: [...closing, { open: '"', close: '"' }],
  });

  languages.setMonarchTokensProvider("latex", {
    defaultToken: "",
    tokenizer: {
      root: [
        [/%.*$/, "comment"],
        [new RegExp(`(\\\\begin)(\\{)((?:${VERBATIM_ENVS})\\*?)(\\})`),
          ["keyword", "delimiter.curly", { token: "type", next: "@verbatim.$3" }, "delimiter.curly"]],
        [new RegExp(`(\\\\begin)(\\{)((?:${MATH_ENVS})\\*?)(\\})`),
          ["keyword", "delimiter.curly", { token: "type", next: "@mathEnv.$3" }, "delimiter.curly"]],
        [/(\\(?:begin|end))(\s*\{)([^}]*)(\})/, ["keyword", "delimiter.curly", "type", "delimiter.curly"]],
        [/(\\verb\*?)([^A-Za-z\s*])/, ["keyword", { token: "string", next: "@verb.$2" }]],
        [/(\\(?:label|[a-zA-Z]*ref|[a-zA-Z]*cite[a-zA-Z]*|input|include|includegraphics|usepackage|documentclass|bibliography)\*?)(\s*(?:\[[^\]]*\])?\s*)(\{)([^}%]*)(\})/,
          ["keyword", "", "delimiter.curly", "string", "delimiter.curly"]],
        [/\$\$/, { token: "string.math", next: "@mathDouble" }],
        [/\$/, { token: "string.math", next: "@mathInline" }],
        [/\\\[/, { token: "string.math", next: "@mathDisplay" }],
        [/\\\(/, { token: "string.math", next: "@mathParen" }],
        [/\\[a-zA-Z@]+\*?/, "keyword"],
        [/\\./, "keyword"],
        [/[{}]/, "delimiter.curly"],
        [/[[\]]/, "delimiter.square"],
        [/[&~^_#]/, "operator"],
      ],
      math: [
        [/%.*$/, "comment"],
        [/\\[a-zA-Z@]+\*?/, "keyword"],
        [/\\./, "keyword"],
        [/[{}]/, "delimiter.curly"],
        [/\d+(\.\d+)?/, "number"],
        [/[&^_=+\-*/<>]/, "operator"],
        [/[^\\$%{}\d&^_=+\-*/<>]+/, "variable"],
      ],
      mathInline: [[/\$/, { token: "string.math", next: "@pop" }], [/^\s*$/, { token: "", next: "@pop" }], { include: "@math" }],
      mathDouble: [[/\$\$/, { token: "string.math", next: "@pop" }], { include: "@math" }],
      mathDisplay: [[/\\\]/, { token: "string.math", next: "@pop" }], { include: "@math" }],
      mathParen: [[/\\\)/, { token: "string.math", next: "@pop" }], { include: "@math" }],
      mathEnv: [
        [/(\\end)(\{)([^}]*)(\})/, { cases: {
          "$3==$S2": { token: "keyword", next: "@pop" },
          "@default": "keyword",
        } }],
        { include: "@math" },
      ],
      verbatim: [
        [/(\\end)(\{)([^}]*)(\})/, { cases: {
          "$3==$S2": { token: "keyword", next: "@pop" },
          "@default": "string",
        } }],
        [/[^\\]+/, "string"],
        [/./, "string"],
      ],
      verb: [[/./, { cases: { "$0==$S2": { token: "string", next: "@pop" }, "@default": "string" } }], [/$/, "", "@pop"]],
    },
  });
  languages.setMonarchTokensProvider("bibtex", {
    defaultToken: "",
    ignoreCase: true,
    tokenizer: {
      root: [
        [/%.*$/, "comment"],
        [/(@[a-z]+)(\s*[{(]\s*)([^\s,{}=]+)(\s*,)/, ["keyword", "delimiter.curly", "type", "delimiter"]],
        [/@[a-z]+/, "keyword"],
        [/([\w-]+)(\s*=)/, ["variable", "operator"]],
        [/"/, { token: "string", next: "@quoted" }],
        [/\{/, "delimiter.curly"],
        [/\}/, "delimiter.curly"],
        [/\d+/, "number"],
      ],
      quoted: [[/[^"\\]+/, "string"], [/\\./, "string"], [/"/, { token: "string", next: "@pop" }]],
    },
  });

  languages.registerFoldingRangeProvider("latex", { provideFoldingRanges: (model) => foldingRanges(model.getLinesContent()) });
  languages.registerCompletionItemProvider("latex", {
    triggerCharacters: ["\\", "{", ","],
    provideCompletionItems: complete,
  });
}

const LEVELS = ["part", "chapter", "section", "subsection", "subsubsection"];

/** Environments, and sections up to the next one of the same or a higher level. */
export function foldingRanges(lines: string[]): { start: number; end: number }[] {
  const out: { start: number; end: number }[] = [];
  const envs: { name: string; line: number }[] = [];
  let sections: { level: number; line: number }[] = [];
  const closeSections = (level: number, end: number) => {
    for (const s of sections) if (s.level >= level && end > s.line) out.push({ start: s.line, end });
    sections = sections.filter((s) => s.level < level);
  };
  lines.forEach((raw, i) => {
    const n = i + 1;
    const line = raw.replace(/(^|[^\\])%.*/, "$1");
    const section = /^\s*\\(part|chapter|(?:sub){0,2}section)\*?\s*[[{]/.exec(line);
    if (section) {
      const level = LEVELS.indexOf(section[1]);
      closeSections(level, n - 1);
      sections.push({ level, line: n });
    }
    for (const [, kind, name] of line.matchAll(/\\(begin|end)\s*\{([^}]*)\}/g)) {
      if (kind === "begin") {
        envs.push({ name, line: n });
        continue;
      }
      if (name === "document") closeSections(0, n - 1);
      const at = envs.map((e) => e.name).lastIndexOf(name);
      if (at < 0) continue;
      if (n - 1 > envs[at].line) out.push({ start: envs[at].line, end: n - 1 });
      envs.length = at;
    }
  });
  closeSections(0, lines.length);
  return out;
}

/** All matches of a pattern's first group in the open files of these languages. */
function collect(pattern: RegExp, ...ids: string[]): string[] {
  const found = new Set<string>();
  for (const model of monaco.editor.getModels()) {
    if (!ids.includes(model.getLanguageId())) continue;
    for (const m of model.getValue().matchAll(pattern)) found.add(m[1].trim());
  }
  return [...found];
}

function complete(model: monaco.editor.ITextModel, pos: monaco.Position): monaco.languages.CompletionList {
  const { CompletionItemKind: Kind, CompletionItemInsertTextRule: Rule } = monaco.languages;
  const line = model.getLineContent(pos.lineNumber);
  const before = line.slice(0, pos.column - 1);
  const after = line.slice(pos.column - 1);
  // Replace what was typed, and the "}" that was closed automatically if asked to.
  const range = (typed: string, extra = 0) =>
    new monaco.Range(pos.lineNumber, pos.column - typed.length, pos.lineNumber, pos.column + extra);

  const key = /\\([a-zA-Z]*)\*?\s*(?:\[[^\]]*\]\s*)*\{([^{}]*)$/.exec(before);
  if (key) {
    const typed = key[2].split(",").pop()!.trimStart();
    const list = (names: string[], detail: string) => ({
      suggestions: names.map((label) => ({ label, detail, kind: Kind.Reference, insertText: label, range: range(typed) })),
    });
    if (/ref$/i.test(key[1])) return list(collect(/\\label\s*\{([^}]+)\}/g, "latex"), "label");
    if (/cite/i.test(key[1])) {
      const bib = collect(/@(?!string|comment|preamble)[a-zA-Z]+\s*[{(]\s*([^\s,{}]+)\s*,/gi, "bibtex");
      return list([...new Set([...bib, ...collect(/\\bibitem(?:\[[^\]]*\])?\s*\{([^}]+)\}/g, "latex")])], "citation");
    }
    if (key[1] === "end") return list(collect(/\\begin\{([^}]+)\}/g, "latex"), "environment");
    if (key[1] !== "begin") return { suggestions: [] };
    return {
      suggestions: Object.entries(ENVIRONMENTS).map(([name, body]) => ({
        label: name,
        kind: Kind.Snippet,
        detail: "environment",
        insertText: `${name}}${WITH_ARGUMENT[name] ?? `\n${body}`}\n\\\\end{${name}}`,
        insertTextRules: Rule.InsertAsSnippet,
        range: range(typed, after.startsWith("}") ? 1 : 0),
      })),
    };
  }

  const command = /\\([a-zA-Z]*)$/.exec(before);
  if (!command) return { suggestions: [] };
  const item = (name: string, snippet: string) => ({
    label: `\\${name}`,
    filterText: `\\${name}`,
    kind: Kind.Function,
    insertText: `\\\\${snippet}`,
    insertTextRules: Rule.InsertAsSnippet,
    // Open the list of labels, keys or environments right away.
    command: /ref$|cite|^begin$/.test(name) ? { id: "editor.action.triggerSuggest", title: "Suggest" } : undefined,
    range: range(command[0]),
  });
  return {
    suggestions: [
      item("begin", "begin{$0}"),
      item("end", "end{$0}"),
      ...ONE_ARGUMENT.map((n) => item(n, `${n}{$1}$0`)),
      ...PLAIN.map((n) => item(n, n)),
      ...Object.entries(TWO_ARGUMENTS).map(([n, s]) => item(n, `${s}$0`)),
    ],
  };
}
