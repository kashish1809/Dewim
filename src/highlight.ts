// Monaco's own highlighters leave functions, types and constants in the colour
// of plain text for most languages. Language servers know them all, but not
// everybody has one for each language, so this tells them apart by how they look.

import * as monaco from "monaco-editor";

interface Grammar {
  ignoreCase?: boolean;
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

/** Has to run before the first file opens. */
export function sharpenHighlighters() {
  type Language = monaco.languages.ILanguageExtensionPoint & { loader?: () => Promise<{ language: Grammar }> };
  for (const { id, loader } of monaco.languages.getLanguages() as Language[]) {
    if (!loader) continue;
    monaco.languages.registerTokensProviderFactory(id, {
      create: async () => sharpen((await loader()).language) as unknown as monaco.languages.IMonarchLanguage,
    });
  }
}
