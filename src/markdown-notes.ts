// Notes syntax in the Markdown preview: [[links]], ![[embeds]], ==highlights==,
// callouts, #tags, task boxes that change the file, and footnotes. The extensions
// only leave data attributes in the HTML; finish() turns them into elements after
// the HTML is cleaned, so classes and handlers never come from the file.

import type { Token, TokenizerAndRendererExtension } from "marked";
import { call } from "./api";
import { createNote, createPath } from "./notes-editor";
import { h, type App } from "./types";

/** Where a text being rendered sits among the notes. */
export interface NoteContext {
  root: string | null;
  /** The note being shown, when it is a file. */
  from: string | null;
  /** The notes that embed this one, outermost first. */
  chain: string[];
}

type Item = { kind: "link"; link: string; text: string } | { kind: "embed"; link: string } | { kind: "tag"; tag: string };

let items: Item[] = [];
let footnotes = new Map<string, string>();
let footnoteOrder: string[] = [];
/** Whether [[links]] can lead anywhere; without a folder they stay text. */
let linking = false;

export function reset(ctx: NoteContext) {
  items = [];
  footnotes = new Map();
  footnoteOrder = [];
  linking = !!ctx.root;
}

const escape = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const item = (it: Item, inner = "") => `<span data-note="${items.push(it) - 1}">${inner}</span>`;

/** What a [[link]] shows: its alias, else the note and heading it points at. */
function label(link: string): string {
  const [target, alias] = link.split("|", 2);
  if (alias?.trim()) return alias.trim();
  const [note, sub = ""] = target.split("#", 2);
  const part = sub.replace(/^\^/, "");
  return note.trim() ? (part ? `${note.trim()} > ${part}` : note.trim()) : part;
}

/** A line without the id of its block, ` ^id`: links point at it, but it is not for reading. */
const withoutId = (line: string) => (linking ? line.replace(/ \^[A-Za-z\d-]+\s*$/, "") : line);

/** Hide the block ids that end the lines of a paragraph, heading or list item. Code and maths are other tokens, so they keep theirs. */
export function hideBlockIds(token: Token) {
  if (!linking || !/^(paragraph|heading|text)$/.test(token.type) || !("tokens" in token)) return;
  token.tokens?.forEach((t, i, all) => {
    if (t.type !== "text") return;
    const text: string = t.text;
    const ends = !all[i + 1] || all[i + 1].type === "br";
    t.text = text.replace(/ \^[A-Za-z\d-]+[ \t]*$/gm, (id, at: number) => (ends || at + id.length < text.length ? "" : id));
  });
}

const CALLOUTS = ["note", "tip", "info", "warning", "danger", "success", "question", "quote", "example", "bug", "failure", "abstract", "todo"];

export const extensions: TokenizerAndRendererExtension[] = [
  {
    name: "noteEmbed",
    level: "inline",
    start: (src) => src.indexOf("![["),
    tokenizer(src) {
      const m = /^!\[\[([^[\]\n]+)\]\]/.exec(src);
      return m ? { type: "noteEmbed", raw: m[0], text: m[1] } : undefined;
    },
    renderer: (t) => (linking ? item({ kind: "embed", link: t.text }) : escape(label(t.text))),
  },
  {
    name: "wikilink",
    level: "inline",
    start: (src) => src.indexOf("[["),
    tokenizer(src) {
      const m = /^\[\[([^[\]\n]+)\]\]/.exec(src);
      return m ? { type: "wikilink", raw: m[0], text: m[1] } : undefined;
    },
    renderer: (t) => (linking ? item({ kind: "link", link: t.text, text: label(t.text) }) : escape(label(t.text))),
  },
  {
    name: "highlight",
    level: "inline",
    start: (src) => src.indexOf("=="),
    tokenizer(src) {
      const m = /^==(?=\S)([^\n]*?\S)==(?!=)/.exec(src);
      return m ? { type: "highlight", raw: m[0], text: m[1], tokens: this.lexer.inlineTokens(m[1]) } : undefined;
    },
    renderer(t) {
      return `<mark>${this.parser.parseInline(t.tokens ?? [])}</mark>`;
    },
  },
  {
    name: "callout",
    level: "block",
    start: (src) => /^ {0,3}> ?\[!/m.exec(src)?.index,
    tokenizer(src) {
      const m = /^(?: {0,3}>[^\n]*(?:\n|$))+/.exec(src);
      const head = m && /^ {0,3}> ?\[!([\w-]+)\]([+-]?)[ \t]*([^\n]*)/.exec(m[0]);
      if (!m || !head) return;
      const body = m[0].split("\n").slice(1).map((line) => line.replace(/^ {0,3}> ?/, "")).join("\n");
      const kind = head[1].toLowerCase();
      const title = withoutId(` ${head[3]}`).trim() || kind.charAt(0).toUpperCase() + kind.slice(1);
      return {
        type: "callout",
        raw: m[0],
        kind: CALLOUTS.includes(kind) ? kind : "note",
        fold: head[2],
        title,
        titleTokens: this.lexer.inline(title),
        tokens: this.lexer.blockTokens(body, []),
      };
    },
    renderer(t) {
      const fold = t.fold === "-" ? "closed" : t.fold === "+" ? "open" : "";
      return `<div data-callout="${t.kind}" data-fold="${fold}"><div data-callout-title="">${this.parser.parseInline(t.titleTokens)}</div><div data-callout-body="">${this.parser.parse(t.tokens ?? [])}</div></div>`;
    },
  },
  {
    name: "noteTag",
    level: "inline",
    start: (src) => src.search(/#[^\s#]/),
    tokenizer(src, tokens) {
      const prev = tokens.at(-1);
      if (prev && !/[\s(]$/.test(prev.raw)) return;
      const m = /^#([\p{L}\p{N}_/-]+)/u.exec(src);
      return m && /[^\d/]/.test(m[1]) ? { type: "noteTag", raw: m[0], text: m[1] } : undefined;
    },
    renderer: (t) => (linking ? item({ kind: "tag", tag: t.text }, escape(t.raw)) : escape(t.raw)),
  },
  {
    name: "footnoteDef",
    level: "block",
    start: (src) => /^\[\^[^\]\s]+\]:/m.exec(src)?.index,
    tokenizer(src) {
      const m = /^\[\^([^\]\s]+)\]:[ \t]*([^\n]*(?:\n(?: {2,}|\t)[^\n]*)*)(?:\n+|$)/.exec(src);
      if (!m) return;
      if (!footnotes.has(m[1])) footnotes.set(m[1], withoutId(m[2]).replace(/\n\s+/g, " "));
      return { type: "footnoteDef", raw: m[0] };
    },
    renderer: () => "",
  },
  {
    name: "footnoteRef",
    level: "inline",
    start: (src) => src.indexOf("[^"),
    tokenizer(src) {
      const m = /^\[\^([^\]\s]+)\](?!:)/.exec(src);
      return m && footnotes.has(m[1]) ? { type: "footnoteRef", raw: m[0], text: m[1] } : undefined;
    },
    renderer(t) {
      let n = footnoteOrder.indexOf(t.text);
      if (n < 0) n = footnoteOrder.push(t.text) - 1;
      return `<sup data-fnref="${n}"></sup>`;
    },
  },
];

/** The footnotes the text used, as HTML to add after it. */
export function footnoteHtml(inline: (text: string) => string): string {
  if (!footnoteOrder.length) return "";
  // Footnotes may cite others, which then join the end of the list.
  const out: string[] = [];
  for (let i = 0; i < footnoteOrder.length; i++) out.push(`<li data-fn="${i}">${inline(footnotes.get(footnoteOrder[i]) ?? "")}</li>`);
  return `<section data-footnotes=""><ol>${out.join("")}</ol></section>`;
}

// ---------- Elements ----------

const dirname = (path: string) => path.replace(/[\\/][^\\/]*$/, "") || "/";
const IMAGE = /\.(png|jpe?g|gif|webp|bmp|avif|svg)$/i;

type Resolved = { path: string | null; line: number | null };

/** Turn the data the extensions left into elements. `render` draws an embedded note. */
export function finish(
  el: HTMLElement,
  app: App | null,
  ctx: NoteContext,
  baseDir: string | null | false,
  render: (text: string, ctx: NoteContext) => HTMLElement,
  image: (src: string, alt: string) => Node,
) {
  const mine = items;
  const cache = new Map<string, Promise<Resolved>>();
  const resolve = (link: string) => {
    const target = link.split("|")[0];
    let p = cache.get(target);
    if (!p) cache.set(target, (p = call<Resolved>("notes.resolve", { root: ctx.root, link: target, from: ctx.from ?? undefined })));
    return p;
  };
  const fail = (err: unknown) => app?.toast(String((err as Error)?.message ?? err), "error");

  el.querySelectorAll<HTMLElement>("span[data-note]").forEach((span) => {
    const it = mine[Number(span.dataset.note)];
    if (!it) return span.remove();
    if (it.kind === "tag") {
      const tag = h("span", { class: "tag", tabIndex: 0, role: "button" }, `#${it.tag}`);
      const go = (e: Event) => {
        e.preventDefault();
        e.stopPropagation();
        window.dispatchEvent(new CustomEvent("dewim-notes-tag", { detail: it.tag }));
      };
      tag.onclick = go;
      tag.onkeydown = (e) => { if (e.key === "Enter") go(e); };
      span.replaceWith(tag);
    } else if (it.kind === "link") {
      const a = h("a", { class: "wikilink", tabIndex: 0, role: "link", title: it.link.split("|")[0] }, it.text);
      resolve(it.link).then((r) => { if (!r.path) a.classList.add("missing"); }, () => a.classList.add("missing"));
      const go = async () => {
        const r = await resolve(it.link);
        if (r.path) return app?.openFile(r.path, r.line ?? undefined);
        const target = it.link.split("|")[0].split("#")[0].trim();
        if (!target || !ctx.root) return;
        cache.delete(it.link.split("|")[0]);
        await createNote(createPath(ctx.root, ctx.from ?? `${typeof baseDir === "string" ? baseDir : ctx.root}/`, target));
      };
      const run = (e: Event) => {
        e.preventDefault();
        e.stopPropagation();
        go().catch(fail);
      };
      a.onclick = run;
      a.onkeydown = (e) => { if (e.key === "Enter") run(e); };
      span.replaceWith(a);
    } else {
      const target = it.link.split("|")[0];
      const file = target.split("#")[0];
      // Pasted images are in a folder of their own, not next to the note.
      if (IMAGE.test(file)) return void resolve(file).then((r) => r.path, () => null).then((path) => span.replaceWith(image(path ?? file, file)));
      const box = h("div", { class: "embed" }, h("div", { class: "embed-title" }, label(it.link)));
      place(box, span);
      embed(box, target, resolve, ctx, render).catch((err) => box.append(h("p", { class: "embed-missing" }, String(err?.message ?? err))));
    }
  });

  el.querySelectorAll<HTMLElement>("div[data-callout]").forEach((div) => {
    const kind = div.dataset.callout ?? "note";
    const fold = div.dataset.fold;
    const title = div.querySelector<HTMLElement>(":scope > div[data-callout-title]");
    const body = div.querySelector<HTMLElement>(":scope > div[data-callout-body]");
    const content = h("div", { class: "callout-content" }, ...(body ? [...body.childNodes] : []));
    const head = h(fold ? "summary" : "div", { class: "callout-title" }, ...(title ? [...title.childNodes] : []));
    const box = fold ? h("details", { class: `callout callout-${kind}`, open: fold === "open" }, head, content) : h("div", { class: `callout callout-${kind}` }, head, content);
    div.replaceWith(box);
  });

  const notes = el.querySelector<HTMLElement>("section[data-footnotes]");
  if (notes) {
    notes.replaceWith(h("section", { class: "footnotes" }, h("hr", {}), ...notes.childNodes));
    const jump = (from: HTMLElement, to: string) => {
      const run = (e: Event) => {
        e.preventDefault();
        e.stopPropagation();
        el.querySelector(to)?.scrollIntoView({ block: "center" });
      };
      from.onclick = run;
      from.onkeydown = (e) => { if (e.key === "Enter") run(e); };
    };
    el.querySelectorAll<HTMLElement>("sup[data-fnref]").forEach((sup) => {
      const n = Number(sup.dataset.fnref);
      const a = h("a", { class: "footnote-ref", tabIndex: 0, role: "link" }, String(n + 1));
      sup.replaceChildren(a);
      jump(a, `li[data-fn="${n}"]`);
    });
    el.querySelectorAll<HTMLElement>("li[data-fn]").forEach((li) => {
      const back = h("a", { class: "footnote-back", tabIndex: 0, role: "link", title: "Back" }, "\u21a9");
      li.append(" ", back);
      jump(back, `sup[data-fnref="${li.dataset.fn}"]`);
    });
  } else el.querySelectorAll("sup[data-fnref]").forEach((sup) => sup.remove());

  if (app && ctx.from && !ctx.chain.length) tasks(el, app, ctx.from);
}

/** Put an embed where its span is. A box can't be inside a paragraph, so the paragraph ends before it and goes on after it. */
function place(box: HTMLElement, span: HTMLElement) {
  const before = span.closest<HTMLElement>("p, h1, h2, h3, h4, h5, h6");
  if (!before) return span.replaceWith(box);
  const range = document.createRange();
  range.setStartAfter(span);
  range.setEnd(before, before.childNodes.length);
  const after = before.cloneNode(false) as HTMLElement;
  after.append(range.extractContents());
  span.remove();
  if (after.firstChild?.nodeName === "BR") after.firstChild.remove();
  before.classList.add("embed-before");
  after.classList.add("embed-after");
  // Often only the full stop of the sentence is left.
  if (/^[\p{P}\s]*$/u.test(after.textContent ?? "")) after.classList.add("embed-end");
  before.after(box, after);
  for (const part of [before, after]) if (!part.textContent?.trim() && !part.querySelector("img, input")) part.remove();
}

async function embed(
  box: HTMLElement,
  target: string,
  resolve: (link: string) => Promise<Resolved>,
  ctx: NoteContext,
  render: (text: string, ctx: NoteContext) => HTMLElement,
) {
  const r = await resolve(target);
  if (!r.path) return void box.append(h("p", { class: "embed-missing" }, "Not found"));
  const chain = [...ctx.chain, ctx.from ?? ""];
  if (ctx.chain.length >= 3 || chain.includes(r.path)) return void box.append(h("p", { class: "embed-missing" }, "Embedded too deep"));
  const all = (await call<string>("files.read", { path: r.path })).split("\n");
  // The line from resolve counts the frontmatter, which is not shown.
  const skip = all[0] === "---" ? all.indexOf("---", 1) + 1 : 0;
  const lines = all.slice(skip);
  const sub = target.split("#")[1];
  let part = lines.join("\n");
  const at = r.line ? r.line - 1 - skip : -1;
  if (sub && at >= 0 && at < lines.length) {
    if (sub.startsWith("^")) part = lines[at].replace(/\s\^[\w-]+\s*$/, "");
    else {
      const level = /^#+/.exec(lines[at])?.[0].length ?? 6;
      let end = at + 1;
      while (end < lines.length && !((/^(#{1,6})\s/.exec(lines[end])?.[1].length ?? 7) <= level)) end++;
      part = lines.slice(at, end).join("\n");
    }
  }
  box.append(render(part, { root: ctx.root, from: r.path, chain }));
}

// ---------- Tasks ----------

const TASK = /^((?:[ \t]*>)*[ \t]*(?:[-*+]|\d{1,9}[.)])[ \t]+\[)([ xX])(\](?=[ \t]+\S))/;

/** The lines with a task box, outside code. */
function taskLines(lines: string[]): number[] {
  const out: number[] = [];
  let fence: string | null = null;
  lines.forEach((line, i) => {
    const f = /^\s*(?:>\s*)*(`{3,}|~{3,})/.exec(line)?.[1];
    if (f && (!fence || (f[0] === fence[0] && f.length >= fence.length))) fence = fence ? null : f;
    else if (!fence && TASK.test(line)) out.push(i);
  });
  return out;
}

/** Let the boxes of a note's tasks tick its text. */
function tasks(el: HTMLElement, app: App, path: string) {
  const boxes = [...el.querySelectorAll<HTMLInputElement>("input[type=checkbox]")].filter((b) => !b.closest(".embed, .footnotes"));
  const source = app.openFiles().find((f) => f.path === path)?.text() ?? app.activeText();
  if (!boxes.length || source === null || taskLines(source.split("\n")).length !== boxes.length) return;
  boxes.forEach((box, i) => {
    box.disabled = false;
    box.onclick = (e) => e.stopPropagation();
    box.onchange = () => {
      toggle(app, path, i, box.checked).catch((err) => {
        box.checked = !box.checked;
        app.toast(String(err?.message ?? err), "error");
      });
    };
  });
}

async function toggle(app: App, path: string, index: number, done: boolean) {
  const flip = (text: string) => {
    const end = text.includes("\r\n") ? "\r\n" : "\n";
    const lines = text.split(end);
    const at = taskLines(lines)[index];
    if (at === undefined) throw new Error("The task moved; try again.");
    lines[at] = lines[at].replace(TASK, (_, a, _b, c) => `${a}${done ? "x" : " "}${c}`);
    return lines.join(end);
  };
  const open = app.openFiles().find((f) => f.path === path);
  if (open) return open.restore(flip(open.text()));
  const mtime = await call<number | null>("files.mtime", { path });
  const text = await call<string>("files.read", { path });
  await call("files.write", { path, text: flip(text), mtime });
}
