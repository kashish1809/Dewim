// Monaco's own highlighters leave functions, types and constants in the colour
// of plain text for most languages. Language servers know them all, but not
// everybody has one for each language, so this tells them apart by how they look.

import type * as monaco from "monaco-editor";
import { M } from "./monaco";

interface Grammar {
  ignoreCase?: boolean;
  keywords?: string[];
  tokenizer: Record<string, unknown[]>;
}

/** name( is a call, ALL_CAPS a constant, and Capitalised a type. */
const LOOKS: [string, (name: string) => string][] = [
  ["function", (name) => `(?:${name})(?=\\s*\\()`],
  ["constant", (name) => `(?=[A-Z][A-Z0-9_]+\\b)(?:${name})`],
  ["type.identifier", (name) => `(?=[A-Z]\\w*[a-z])(?:${name})`],
];

/** The rule for names, once for each of the looks. Nothing for other rules. */
function sharper(rule: unknown): unknown[] {
  if (!Array.isArray(rule)) return [];
  const [regex, action, ...rest] = rule;
  const name = regex instanceof RegExp ? regex.source : regex;
  const usual = action?.cases?.["@default"];
  if (typeof name !== "string" || name.startsWith("^") || (usual?.token ?? usual) !== "identifier") return [];
  return LOOKS.map(([token, look]) =>
    // Keywords stay keywords: only what is left over after them changes.
    [look(name), { ...action, cases: { ...action.cases, "@default": usual.token ? { ...usual, token } : token } }, ...rest]);
}

export function sharpen<G extends Grammar>(grammar: G): G {
  // Where case doesn't matter, as in SQL, the looks say nothing.
  if (grammar.ignoreCase) return grammar;
  const tokenizer = Object.fromEntries(
    Object.entries(grammar.tokenizer).map(([state, rules]) => [state, rules.flatMap((rule) => [...sharper(rule), rule])]));
  return { ...grammar, tokenizer };
}

/** Monaco counts all of Python's built-in functions and types as keywords. */
function python(grammar: Grammar): Grammar {
  const keywords = ("False None True and as assert async await break class continue def del elif else except finally for from global " +
    "if import in is lambda nonlocal not or pass raise return try while with yield").split(" ");
  const types = /(?:int|float|complex|str|bytes|bytearray|bool|list|tuple|dict|set|frozenset|object)\b/;
  return { ...grammar, keywords, tokenizer: { ...grammar.tokenizer, root: [[types, "type"], ...grammar.tokenizer.root] } };
}

/** Monaco takes [[note]] for a link in single brackets, with one bracket too many after it. */
function markdown(grammar: Grammar): Grammar {
  const link = [/!?\[\[[^[\]]+\]\]/, "string.link"];
  const { root, linecontent } = grammar.tokenizer;
  return { ...grammar, tokenizer: { ...grammar.tokenizer,
    linecontent: [link, ...linecontent],
    // A heading is one piece otherwise, with the links in it. The first rule leaves it at the next line.
    root: [[/^\s{0,3}#+\s(?=.*\[\[)/, "keyword", "@heading"], ...root],
    heading: [[/^/, "@rematch", "@pop"], link, [/`[^`]*`|[^![`]+|./, "keyword"]],
  } };
}

const FIXES: Record<string, (grammar: Grammar) => Grammar> = { python, markdown };

/** Has to run before the first file opens. */
export function sharpenHighlighters() {
  type Language = monaco.languages.ILanguageExtensionPoint & { loader?: () => Promise<{ language: Grammar }> };
  for (const { id, loader } of M.languages.getLanguages() as Language[]) {
    if (!loader) continue;
    M.languages.registerTokensProviderFactory(id, {
      create: async () => {
        const { language } = await loader();
        return sharpen(FIXES[id]?.(language) ?? language) as unknown as monaco.languages.IMonarchLanguage;
      },
    });
  }
}
