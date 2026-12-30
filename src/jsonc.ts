// JSON with comments and trailing commas, as VS Code writes it. JSON.parse can't
// read those, and in WebKit it doesn't say where a mistake is.

const TOKEN = /"(?:[^"\\\n]|\\.)*"|[-+.\w]+/y;

export const parseJsonc = (text: string): unknown => parse(text).value;

/** Add members, such as `"name": 1`, to an object and leave the rest of the text as it is, comments too. */
export function addToJsonc(text: string, members: string[]): string {
  const { value, close, after, comma } = parse(text);
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const added = members.map((m) => m.replace(/^/gm, "\t").replace(/\n/g, eol)).join(`,${eol}`) + eol;
  if (value === null) return `${text.trimEnd()}${text.trim() ? eol : ""}{${eol}${added}}${eol}`;
  if (typeof value !== "object" || Array.isArray(value)) throw new Error("line 1: this must start with {");
  // The comma goes right behind the last member, before a comment that may follow it.
  const head = after === null ? text.slice(0, close) : text.slice(0, after) + (comma ? "" : ",") + text.slice(after, close);
  return head.trimEnd() + eol + added + text.slice(close);
}

function parse(text: string) {
  let at = 0;
  /** Of the outermost brackets: where they close, where the last member ends, and whether a comma follows it. */
  const outer = { close: 0, after: null as number | null, comma: false };
  const fail = (what: string, where = at): never => {
    throw new Error(`line ${text.slice(0, where).split("\n").length}: ${what}`);
  };
  /** Go to the next character that means something; "" at the end. */
  const next = () => {
    for (;;) {
      while (/[\s\uFEFF]/.test(text[at] ?? "")) at++;
      if (text.startsWith("//", at)) at = (text.indexOf("\n", at) + 1 || text.length + 1) - 1;
      else if (text.startsWith("/*", at)) {
        const end = text.indexOf("*/", at + 2);
        if (end < 0) fail("this comment has no end (*/)");
        at = end + 2;
      } else return text[at] ?? "";
    }
  };
  /** Text, a number, true, false or null: the same as in plain JSON. */
  const plain = () => {
    TOKEN.lastIndex = at;
    const [token] = TOKEN.exec(text) ?? [];
    if (!token) return fail(text[at] === '"' ? 'a closing " is missing' : `unexpected ${text[at]}`);
    try {
      const value: unknown = JSON.parse(token);
      at += token.length;
      return value;
    } catch {
      return fail(token[0] === '"' ? "this text has a character that needs a backslash, or a wrong backslash" : `unexpected ${token}`);
    }
  };
  /** What stands between two brackets, separated by commas. */
  const list = <T>(end: string, item: () => T): T[] => {
    const start = at++;
    const items: T[] = [];
    while (next() !== end) {
      if (at >= text.length) fail(`the bracket opened here has no closing ${end}`, start);
      items.push(item());
      const after = at;
      const comma = next() === ",";
      if (depth === 1) Object.assign(outer, { after, comma });
      if (comma) at++;
      else if (at < text.length && text[at] !== end) fail("a comma is missing after this", after);
    }
    if (depth === 1) outer.close = at;
    at++;
    return items;
  };
  let depth = 0;
  const value = (): unknown => {
    if (depth++ > 200) fail("too many brackets inside each other");
    const c = next();
    const v = c === "[" ? list("]", value)
      : c === "{" ? Object.fromEntries(list("}", () => {
        if (next() !== '"') fail('a name in " is missing');
        const name = plain() as string;
        if (next() !== ":") fail("a colon is missing after the name");
        at++;
        return [name, value()];
      }))
      : !c || "]},:".includes(c) ? fail("a value is missing") : plain();
    depth--;
    return v;
  };
  if (!next()) return { value: null, ...outer };
  const v = value();
  if (next()) fail("this is more than one value");
  return { value: v, ...outer };
}
