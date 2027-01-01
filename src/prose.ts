// Finds the words to spell check in a text, and leaves out what isn't prose: code,
// maths, commands, links and names. It reads one line at a time and carries a state
// from line to line, so after an edit only the lines that changed are read again.

import { basename } from "./paths";

export interface Word {
  text: string;
  /** Places in the line, starting at 0. */
  start: number;
  end: number;
  /** For a part of a word with hyphens: all of it. */
  whole?: string;
}

/** Gives the line back with everything but prose replaced by spaces, and the state for the next line. */
export type Scanner = (line: string, state: string) => [prose: string, state: string];

const spaces = (n: number) => " ".repeat(n);
const hide = (text: string, pattern: RegExp) => text.replace(pattern, (m) => spaces(m.length));

/** Reads a line from left to right, keeping or hiding what it passes. */
class Reader {
  at = 0;
  prose = "";
  constructor(readonly line: string) {}
  get done() { return this.at >= this.line.length; }
  get char() { return this.line[this.at]; }
  keep(n: number) {
    this.prose += this.line.slice(this.at, this.at + n);
    this.at += n;
  }
  skip(n = this.line.length) {
    n = Math.min(n, this.line.length - this.at);
    this.prose += spaces(n);
    this.at += n;
  }
  /** Match a sticky pattern here, without moving. */
  match(pattern: RegExp) {
    pattern.lastIndex = this.at;
    return pattern.exec(this.line);
  }
  /** Hide what matches here, if it does. */
  pass(pattern: RegExp) {
    const m = this.match(pattern);
    if (m) this.skip(m[0].length);
    return m;
  }
}

// ---------- LaTeX ----------

const count = (n: number, names: string) => names.split(" ").map((name) => [name, n] as const);

/** Environments that hold no prose. */
const NOT_PROSE = new Set(("equation align alignat gather multline flalign eqnarray displaymath math dmath split subequations " +
  "verbatim Verbatim lstlisting minted comment tikzpicture pgfpicture axis filecontents luacode").split(" "));
/** Environments with arguments that are no prose. */
const ENV_ARGUMENTS = new Map([
  ...count(1, "tabular longtable array minipage multicols thebibliography subfigure column spacing adjustbox tabu"),
  ...count(2, "tabularx tabular* wrapfigure list"),
]);
/** Commands whose arguments aren't prose, and how many of them. References and citations are known by their names. */
const ARGUMENTS = new Map([
  ...count(1, "label input include includeonly includegraphics includepdf usepackage RequirePackage documentclass LoadClass bibliography bibliographystyle " +
    "addbibresource bibitem url path href hyperlink hypertarget hypersetup pagestyle thispagestyle pagenumbering color textcolor colorbox hspace vspace " +
    "texttt lstinline lstset lstinputlisting usetikzlibrary pgfplotsset tikzset tikz geometry graphicspath selectlanguage vskip rule " +
    "gls Gls glspl Glspl ac acs acl acp acrshort acrlong acrfull si num ang ce ensuremath usetheme usecolortheme usefonttheme setmainfont " +
    "setsansfont setmonofont newacronym ProvidesPackage ProvidesClass NeedsTeXFormat DeclareOption ExecuteOptions listfiles captionsetup " +
    "resizebox scalebox rotatebox cline cmidrule theoremstyle newif inst nolinkurl setcitestyle"),
  ...count(2, "newcommand renewcommand providecommand DeclareMathOperator setlength addtolength setcounter addtocounter SI qty foreignlanguage " +
    "PassOptionsToPackage PassOptionsToClass newglossaryentry newcolumntype raisebox multicolumn foreach inputminted " +
    "DeclareRobustCommand newcounter numberwithin settowidth"),
  ...count(3, "newenvironment renewenvironment definecolor NewDocumentCommand RenewDocumentCommand titleformat lstdefinelanguage"),
]);
/** Their [argument] is prose. */
const PROSE_OPTION = /^(?:item|caption|title|chapter|part|(?:sub)*section|(?:sub)?paragraph|begin)$/;

/** A word with an accent or a break written as a command: na\"ive, caf\'{e}, hy\-phen. Its letters alone aren't the word. */
const ACCENTED = /(?:[\p{L}\p{M}]*(?:\\["'`^~=.](?:\{\\?\p{L}?\}|\\?\p{L})|\\[cvuHkrdbt]\{\p{L}\}|\{\\[a-zA-Z"'`^~=.]+ ?\{?\p{L}?\}?\}|\\-|\\(?:ss|ae|oe|AE|OE|aa|AA|o|O|l|L|i|j)(?:\{\}|(?![A-Za-z]) ?)))+[\p{L}\p{M}]*/uy;

/**
 * States: "" in prose; "…" + text: hidden until that text; "{" + arguments left + "," + open
 * brackets: in arguments; "[" + arguments left: in an [option].
 */
function latex(comments: boolean): Scanner {
  return (line, state) => {
    const r = new Reader(line);
    // Maths and arguments end with the paragraph, so one forgotten $ or } doesn't hide the rest.
    if (!line.trim()) return [line, state[0] === "…" && state !== "…$" ? state : ""];
    /** Go through the options and arguments after a command. */
    const args = (left: number, option: boolean) => {
      state = "";
      r.pass(/<[\d,+\-|a-z:]*>/y); // slides, in Beamer
      while (!option) {
        if (r.pass(/\s*\[[^\][]*(?:\[[^\]]*\][^\][]*)*\]/y)) continue;
        if (!r.match(/\s*\[/y)) break;
        r.skip();
        state = `[${left}`;
        return;
      }
      if (left && r.pass(/\s*\{/y)) state = `{${left},1`;
    };
    while (!r.done) {
      if (state[0] === "…") {
        const end = state.slice(1);
        if (line.startsWith(end, r.at)) {
          r.skip(end.length);
          state = "";
        } else if (r.char === "%" && end[0] !== "\\") r.skip();
        else r.skip(r.char === "\\" ? 2 : 1);
      } else if (state[0] === "{") {
        let [left, open] = state.slice(1).split(",").map(Number);
        if (r.char === "%") {
          r.skip();
          break;
        }
        if (r.char === "{") open++;
        else if (r.char === "}") open--;
        r.skip(r.char === "\\" ? 2 : 1);
        if (open) state = `{${left},${open}`;
        else args(left - 1, left === 1);
      } else if (state[0] === "[") {
        if (r.pass(/[^\]]*\]/y)) args(Number(state.slice(1)), false);
        else r.skip();
      } else if (r.char === "%") {
        r.skip(1);
        if (comments) r.keep(line.length);
        else r.skip();
      } else if (r.pass(ACCENTED)) continue;
      else if (r.char === "$") {
        const sign = r.match(/\$\$?/y)![0];
        r.skip(sign.length);
        state = `…${sign}`;
      } else if (r.char === "\\") {
        const env = r.pass(/\\begin\s*\{([^}]*)\}/y);
        const name = env?.[1] ?? r.match(/\\([A-Za-z@]+)/y)?.[1];
        if (env) {
          if (NOT_PROSE.has(name!.replace("*", ""))) state = `…\\end{${name}}`;
          else args(ENV_ARGUMENTS.get(name!) ?? 0, false);
        } else if (r.pass(/\\[([]/y)) state = line[r.at - 1] === "(" ? "…\\)" : "…\\]";
        else if (r.pass(/\\(?:verb|lstinline)\*?([^A-Za-z\s*{[]).*?\1/y) || r.pass(/\\end\s*\{[^}]*\}/y) || r.pass(/\\\\\*?(?:\[[^\]]*\])?/y)) continue;
        else if (name) {
          r.pass(/\\[A-Za-z@]+\*?/y);
          // \newcommand\name{…}, without brackets around the name.
          const bare = /^(?:def|let|(?:re)?newcommand|providecommand)$/.test(name) && r.pass(/\s*\\[A-Za-z@]+[#\d]*/y);
          args(bare || /ref$|cite/i.test(name) ? 1 : ARGUMENTS.get(name) ?? 0, PROSE_OPTION.test(name));
        } else r.skip(2);
      } else r.keep(r.match(/[\p{L}\p{M}\p{N}]+/uy)?.[0].length ?? 1);
    }
    return [r.prose, state];
  };
}

/** The fields of a BibTeX entry that are sentences. States: "" and the closing sign with the open brackets, such as "}1". */
function bibtex(): Scanner {
  const prose = latex(false);
  return (line, state) => {
    const r = new Reader(line);
    while (!r.done) {
      if (!state) {
        const field = r.pass(/\b(?:title|booktitle|shorttitle|subtitle|abstract|note|annote|annotation)\s*=\s*([{"])/iy);
        if (field) state = field[1] === "{" ? "}1" : '"0';
        else r.skip(r.match(/\w+/y)?.[0].length ?? 1);
        continue;
      }
      let open = Number(state.slice(1));
      let end = r.at;
      for (; end < line.length; end++) {
        const c = line[end];
        if (c === "\\") end++;
        else if (c === "{") open++;
        else if (c === "}" && --open === 0 && state[0] === "}") break;
        else if (c === '"' && state[0] === '"' && open <= 0) break;
      }
      // "{B}ayesian" is one word, whose capital has to stay.
      const text = hide(line.slice(r.at, end), /[\p{L}\p{M}]*\{[^{}\s]*\}[\p{L}\p{M}]+|[\p{L}\p{M}]+\{[^{}\s]*\}/gu);
      r.prose += prose(text, "")[0];
      r.at = Math.min(end, line.length);
      state = end < line.length ? "" : state[0] + open;
      if (!state) r.skip(1);
    }
    return [r.prose, state];
  };
}

// ---------- Markdown ----------

const FENCE = /^(?:\s|>|[-*+]\s|\d+[.)]\s)*(`{3,}|~{3,})(.*)$/;

/**
 * States: "start" of the file; "front" after a first line "---"; "" in a paragraph; "blank" after an empty line; "list"; "code" that is
 * indented; "…" + a sign: hidden until a line with that sign; "<" + text: hidden until that text.
 */
function markdown(): Scanner {
  return (line, state) => {
    if (state === "start") {
      if (/^\+{3}\s*$/.test(line)) return [spaces(line.length), "…+++"];
      if (/^---\s*$/.test(line)) return [spaces(line.length), "front"];
      state = "blank";
    }
    // Without a name below it, "---" was only a line across the page.
    if (state === "front") state = /^(?:[\w"' -]{1,40}:(?:\s|$)|#|---)/.test(line) ? "…---" : "blank";
    if (state[0] === "…") {
      const sign = state.slice(1);
      const end = line.trim().replace(/^[>\s]+/, "");
      const closed = sign[0] === "`" || sign[0] === "~" ? end.length >= sign.length && !end.replaceAll(sign[0], "")
        : sign === "$$" ? end.endsWith(sign) : end === sign || (sign === "---" && end === "...");
      return [spaces(line.length), closed ? "blank" : state];
    }
    if (state === "<>" && !line.trim()) state = "blank";
    if (state[0] !== "<") {
      if (!line.trim()) return [line, state === "list" || state === "code" ? state : "blank"];
      const fence = FENCE.exec(line);
      if (fence && !(fence[1][0] === "`" && fence[2].includes("`"))) return [spaces(line.length), `…${fence[1]}`];
      if (/^\s*\$\$/.test(line) && !/\$\$[\s\S]*\$\$/.test(line)) return [spaces(line.length), "…$$"];
      if (/^(?: {4}|\t)/.test(line) && (state === "blank" || state === "code")) return [spaces(line.length), "code"];
      // Where a link's address or a footnote is defined; a footnote's text is prose.
      if (/^ {0,3}\[[^\]^][^\]]*\]:/.test(line)) return [spaces(line.length), ""];
      state = /^\s*(?:[-*+]|\d+[.)])\s/.test(line) || (state === "list" && /^\s/.test(line)) ? "list" : "";
    }
    const r = new Reader(line);
    const back = state[0] === "<" ? "" : state;
    while (!r.done) {
      if (state[0] === "<") {
        const at = line.toLowerCase().indexOf(state.slice(1), r.at);
        if (at < 0) r.skip();
        else {
          r.skip(at + state.length - 1 - r.at);
          state = back;
        }
        continue;
      }
      const code = r.match(/`+/y)?.[0];
      if (code) {
        // Ends at as many backticks as it starts with.
        const end = new RegExp(`(?:^|[^\`])${code}(?!\`)`, "g");
        end.lastIndex = r.at + code.length;
        const m = end.exec(line);
        r.skip(m ? m.index + m[0].length - r.at : code.length);
      } else if (r.char === "\\") {
        if (!r.pass(/\\\(.*?\\\)|\\\[.*?\\\]/y)) r.skip(2);
      } else if (r.pass(/<!--/y)) state = "<-->";
      else if (r.match(/<(?:style|script|pre|svg)\b/iy)) state = `<</${r.match(/<(\w+)/y)![1].toLowerCase()}>`;
      else if (r.pass(/<(code|kbd)\b[^>]*>.*?<\/\1>/iy) || r.pass(/<\/?[a-z][^<>]*>/iy)) continue;
      // A tag that goes on in the next line.
      else if (r.pass(/<[a-z][\w-]*(?:\s+[\w:@-]+\s*=.*)?\s*$/iy)) state = "<>";
      else if (!r.pass(/\$\$[^$]+\$\$|\$(?:\\.|[^\s$\\])(?:(?:\\.|[^$\\])*?(?:\\.|[^\s$\\]))?\$(?!\d)/y) // maths
        && !r.pass(/\]\((?:[^()\\]|\\.|\([^()]*\))*\)|\]\[[^\]]*\]|\[\^[^\]]*\]:?/y) // where a link goes, a footnote's name
        && !r.pass(/&#?\w+;|:[\w+-]+:/y)) { // characters by name
        r.keep(r.match(/[\p{L}\p{M}\p{N}]+/uy)?.[0].length ?? 1);
      }
    }
    // _emphasis_, but not a_name.
    const prose = r.prose.replace(/(^|[^\p{L}\p{N}_])(_+)/gu, (_, before, sign) => before + spaces(sign.length)).replace(/_+(?![\p{L}\p{N}_])/gu, (m) => spaces(m.length));
    return [prose, state];
  };
}

// ---------- Comments in code ----------

const C_LIKE = ["//", "/*", "*/"];
const HASH = ["#"];
/** Language to the signs of its comments: until the end of the line, or from one sign to the other. */
const COMMENTS: Record<string, string[]> = {
  ...Object.fromEntries(("c cpp csharp java javascript typescript rust go kotlin swift dart php scala scss less objective-c " +
    "protobuf solidity apex").split(" ").map((id) => [id, C_LIKE])),
  ...Object.fromEntries("python shell ruby perl r yaml dockerfile elixir graphql tcl julia toml powershell".split(" ").map((id) => [id, HASH])),
  css: ["", "/*", "*/"],
  sql: ["--", "/*", "*/"],
  lua: ["--", "--[[", "]]"],
  html: ["", "<!--", "-->"],
  xml: ["", "<!--", "-->"],
  clojure: [";"],
  scheme: [";"],
  ini: [";"],
};
/** Strings that go on over lines; comment signs in them mean nothing. */
const LONG_STRINGS: Record<string, string[]> = { python: ['"""', "'''"], javascript: ["`"], typescript: ["`"], go: ["`"] };

/** States: "" in code; "*" in a comment; "…" + sign: in a string until that sign; "!" + sign: the same, but it is a docstring. */
function code(language: string): Scanner {
  const [lineSign, open = "", close = ""] = COMMENTS[language];
  const strings = LONG_STRINGS[language] ?? [];
  return (line, state) => {
    const r = new Reader(line);
    if (line.startsWith("#!")) return [spaces(line.length), state];
    const until = (end: string, show: boolean) => {
      const at = line.indexOf(end, r.at);
      if (show) r.keep((at < 0 ? line.length : at) - r.at);
      else r.skip((at < 0 ? line.length : at) - r.at);
      if (at < 0) return;
      r.skip(end.length);
      state = "";
    };
    while (!r.done) {
      const long = strings.find((s) => line.startsWith(s, r.at));
      if (state === "*") until(close, true);
      else if (state) until(state.slice(1), state[0] === "!");
      else if (open && line.startsWith(open, r.at)) {
        r.skip(open.length);
        state = "*";
      } else if (lineSign && line.startsWith(lineSign, r.at) && (lineSign !== "#" || r.at === 0 || /\s/.test(line[r.at - 1]))) {
        r.skip(lineSign.length);
        r.keep(line.length);
      } else if (long) {
        state = (language === "python" && !line.slice(0, r.at).trim() ? "!" : "…") + long;
        r.skip(long.length);
      } else if (!r.pass(/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'/y)) r.skip(1);
    }
    // `code`, names of parameters and calls().
    return [hide(r.prose, /`[^`]*`|@param\s+(?:\{[^}]*\}\s*)?\S+|[\w.]+\(\)?/g), state];
  };
}

// ---------- Which text is checked how ----------

const PLAIN: Scanner = (line, state) => [line, state];

/** How to read a file, or null when there is nothing to check in it. */
export function scannerFor(language: string, path: string, comments: boolean): { scan: Scanner; start: string } | null {
  const found = find(language, path, comments);
  return found && { ...found, scan: (line, state) => (line.length > MAX_LINE ? [spaces(line.length), state] : found.scan(line, state)) };
}

function find(language: string, path: string, comments: boolean): { scan: Scanner; start: string } | null {
  const name = basename(path);
  if (language === "markdown") return { scan: markdown(), start: /\.ipynb$/i.test(path) ? "blank" : "start" };
  if (language === "latex" && !/\.(sty|cls|code\.tex)$/i.test(name)) return { scan: latex(comments), start: "" };
  if (language === "bibtex") return { scan: bibtex(), start: "" };
  // Many other files have no language of their own, and are no prose.
  if (language === "plaintext") {
    const prose = /\.(txt|text)$/i.test(name) ? !/^(cmakelists|requirements.*|constraints.*|robots)\.txt$/i.test(name)
      : /^(readme|license|licence|copying|changelog|changes|news|contributing|authors|todo|notes)$/i.test(name);
    return prose ? { scan: PLAIN, start: "" } : null;
  }
  return comments && language in COMMENTS ? { scan: code(language), start: "" } : null;
}

/** Addresses, paths, file names, mentions and tags, which any text can have. */
const NAMES = new RegExp([
  /\b[a-z][a-z\d+.-]*:\/\/[^\s<>"]+/,
  /\bwww\.[^\s<>"]+/,
  /[\w.+-]+@[\w-]+(?:\.[\w-]+)+/,
  /(?:\b|[~.]{0,2}\/)[\w./~-]*[\w-]\.[a-z][a-z\d]{0,4}\b(?:\/[^\s<>"]*)?/,
  /(?:^|[\s("'[])~?\/[\w./~-]+/,
  /[@#][\w-]+/,
].map((p) => p.source).join("|"), "g");
/** Longer ones are data, and would take the patterns too long. */
const MAX_LINE = 20_000;
const NO_WORD = /\S{200,}/g;
/** Languages that put no spaces between words. */
const NO_SPACES = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}\p{Script=Lao}\p{Script=Khmer}\p{Script=Myanmar}]/u;

/** "pre-" and the like are no words by themselves. */
const PREFIX = /^(?:anti|auto|co|de|eco|ex|inter|intra|macro|micro|mid|mini|multi|neo|non|post|pre|pro|pseudo|quasi|re|semi|sub|super|ultra|un)-/i;

/** The words of a line of prose that are worth checking. */
export function wordsIn(prose: string): Word[] {
  const out: Word[] = [];
  if (!/\p{L}/u.test(prose)) return out;
  const line = hide(hide(prose, NO_WORD), NAMES);
  for (const m of line.matchAll(/[\p{L}\p{M}\p{N}_@]+(?:['’·][\p{L}\p{M}\p{N}_@]+)*(?:-[\p{L}\p{M}\p{N}_@]+(?:['’·][\p{L}\p{M}\p{N}_@]+)*)*/gu)) {
    let start = m.index;
    for (const text of m[0].split("-")) {
      if (worthChecking(text) && !PREFIX.test(line.slice(start))) {
        out.push({ text, start, end: start + text.length, ...(text !== m[0] && { whole: m[0] }) });
      }
      start += text.length + 1;
    }
  }
  return out;
}

function worthChecking(text: string): boolean {
  if (text.length < 2 || text.length > 100 || /[\p{N}_@]/u.test(text)) return false;
  // NASA, PDFs, camelCase, LaTeX.
  return !/^\p{Lu}{2,}(?:['’]?s)?$|\p{Ll}\p{Lu}|\p{Lu}{2,}\p{Ll}/u.test(text) && !NO_SPACES.test(text);
}
