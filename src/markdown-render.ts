// Markdown rendering, loaded with the first preview or notebook. Files are untrusted:
// everything goes through DOMPurify, nothing loads from the network, and links never navigate.

import "katex/dist/katex.min.css";
import DOMPurify from "dompurify";
import katex from "katex";
import { Marked } from "marked";
import { loadMonaco, M } from "./monaco";
import { call } from "./api";
import { dirname, foreign, isAbsolute, join, onWindows, same, slashes } from "./paths";
import type { Entries } from "./results";
import { h, type App } from "./types";
import * as notes from "./markdown-notes";

let app: App | null = null;
export const useApp = (a: App) => void (app = a);

const IMAGE_TYPES: Record<string, string> = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
  webp: "image/webp", bmp: "image/bmp", avif: "image/avif", svg: "image/svg+xml",
};

// ---------- Safe HTML ----------

/** Where relative images and links start. With false, the text may not lead to any file. */
type BaseDir = string | null | false;

const TEXT_STYLES = ["color", "background-color", "font-family", "font-size", "font-style", "font-weight", "text-align", "text-decoration", "white-space"];

/** C:/a or C:\a, also when encoded, which looks like an address with the scheme "c". */
const DRIVE = /^[a-z]:(?:[\\/]|%5c|%2f)/i;
const isAddress = (ref: string) => /^([a-z][a-z\d+.-]*:|\/\/)/i.test(ref) && !(onWindows && DRIVE.test(ref));

// image() and link() take over every src and href, so a path can stay until then.
if (onWindows) {
  DOMPurify.addHook("uponSanitizeAttribute", (_, attribute) => {
    if (["src", "href"].includes(attribute.attrName) && DRIVE.test(attribute.attrValue)) attribute.forceKeepAttr = true;
  });
}

/**
 * Turn untrusted HTML into safe nodes. It is parsed in an inert document, where
 * images don't load and scripts don't run, and cleaned before it gets here.
 * `colours` keeps the styles that only change how text looks.
 */
export function safeHtml(html: string, baseDir: BaseDir, colours = false): DocumentFragment {
  const clean = DOMPurify.sanitize(html, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ["style", "form", "button", "textarea", "select", "option", "video", "audio", "source", "track", "picture", "map", "area", "dialog", "template"],
    FORBID_ATTR: [...(colours ? [] : ["style"]), "srcset", "background", "poster", "id", "name", "usemap", "action", "popover", "popovertarget"],
  });
  const doc = new DOMParser().parseFromString(clean, "text/html");
  doc.querySelectorAll("[class]").forEach((el) => {
    // Classes could borrow the app's own styles; only code languages are useful.
    const lang = el.localName === "code" ? /(?:^|\s)(language-[\w+#.-]+)/.exec(el.className)?.[1] : null;
    if (lang) el.className = lang;
    else el.removeAttribute("class");
  });
  doc.querySelectorAll<HTMLElement>("[style]").forEach((el) => {
    const kept = TEXT_STYLES.map((name) => [name, el.style.getPropertyValue(name)]).filter(([, v]) => v && !/url|image|var/i.test(v));
    el.removeAttribute("style");
    for (const [name, value] of kept) el.style.setProperty(name, value);
  });
  doc.querySelectorAll("input").forEach((el) => {
    if (el.type === "checkbox") el.disabled = true;
    else el.remove();
  });
  doc.querySelectorAll("a").forEach((el) => link(el, baseDir));
  doc.querySelectorAll("img").forEach((el) => el.replaceWith(image(el, baseDir)));
  const out = document.createDocumentFragment();
  out.append(...doc.body.childNodes);
  return out;
}

const images = new Map<string, Promise<string>>();
/** Read images again, as they may have changed. */
export const clearImages = () => images.clear();

function resolve(ref: string, baseDir: BaseDir): string | null {
  if (baseDir === false) return null;
  let path = ref.replace(/[?#].*$/, "");
  try {
    path = decodeURIComponent(path);
  } catch {
    // Not percent-encoded: use it as written.
  }
  path = slashes(path);
  if (!path || foreign(app?.root(), path)) return null;
  return isAbsolute(path) ? path : baseDir && join(baseDir, path);
}

/** A path as it goes in a src or href. One that starts with // would be taken for an address. */
const encoded = (path: string) => path.split("/").map(encodeURIComponent).join("/").replace(/^\/\//, "%2F/");

function image(el: HTMLImageElement, baseDir: BaseDir): Node {
  const src = el.getAttribute("src") ?? "";
  const alt = el.alt;
  if (/^data:image\/(png|jpeg|gif|webp);base64,[\w+/=\s]*$/i.test(src)) return h("img", { src, alt });
  if (isAddress(src)) {
    const a = h("a", {}, `Image: ${alt || src}`);
    a.setAttribute("href", src);
    link(a, baseDir);
    return a;
  }
  const path = resolve(src, baseDir);
  const type = IMAGE_TYPES[path?.split(".").pop()?.toLowerCase() ?? ""];
  if (!path || !type) return document.createTextNode(alt ? `[Image: ${alt}]` : "[Image]");
  const img = h("img", { alt, title: el.title });
  let data = images.get(path);
  if (!data) {
    if (images.size > 50) images.clear();
    images.set(path, (data = call<string>("files.read_base64", { path }).then((b) => `data:${type};base64,${b}`)));
  }
  data.then(
    (url) => (img.src = url),
    () => img.replaceWith(`[Image not found: ${src}]`),
  );
  return img;
}

const slug = (text: string) => text.trim().toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, "").replace(/\s/g, "-");

/** Links have no href, so no click, middle click or drag can move the window. */
function link(a: HTMLAnchorElement, baseDir: BaseDir) {
  const href = a.getAttribute("href") ?? "";
  for (const { name } of [...a.attributes]) a.removeAttribute(name);
  if (!href) return;
  a.className = "markdown-link";
  a.title = href;
  a.tabIndex = 0;
  a.setAttribute("role", "link");
  const go = async () => {
    if (href.startsWith("#")) {
      let target = href.slice(1);
      try { target = decodeURIComponent(target); } catch { /* use it as written */ }
      const heads = a.closest(".markdown")?.querySelectorAll("h1,h2,h3,h4,h5,h6") ?? [];
      [...heads].find((el) => slug(el.textContent ?? "") === target)?.scrollIntoView();
    } else if (isAddress(href)) {
      await navigator.clipboard.writeText(href);
      app?.toast("Link address copied");
    } else {
      const path = resolve(href, baseDir);
      if (path) await app?.openFile(path);
    }
  };
  const run = (e: Event) => {
    e.preventDefault();
    e.stopPropagation();
    go().catch((err) => app?.toast(String(err.message ?? err), "error"));
  };
  a.onclick = run;
  a.onkeydown = (e) => { if (e.key === "Enter") run(e); };
}

// ---------- Markdown ----------

let formulas: { tex: string; display: boolean }[] = [];
const formula = (tex: string, display: boolean) => `<span data-formula="${formulas.push({ tex, display }) - 1}"></span>`;

/** The results that {{name}} can show, while a text that may use them is rendered. */
let results: Entries | null = null;

const marked = new Marked({
  gfm: true,
  async: false,
  extensions: [
    {
      name: "mathBlock",
      level: "block",
      start: (src) => src.indexOf("$$"),
      tokenizer(src) {
        const m = /^ {0,3}\$\$([\s\S]+?)\$\$[ \t]*(?:\n|$)/.exec(src);
        return m ? { type: "mathBlock", raw: m[0], text: m[1] } : undefined;
      },
      renderer: (t) => `<p>${formula(t.text, true)}</p>`,
    },
    {
      name: "mathInline",
      level: "inline",
      start: (src) => src.indexOf("$"),
      tokenizer(src) {
        // As in Pandoc: no space inside the dollars and no digit after, so "$5 and $6" stays text.
        const m = /^\$\$([^$]+)\$\$/.exec(src) ?? /^\$((?:\\.|[^\s$\\])(?:(?:\\.|[^$\\\n])*?(?:\\.|[^\s$\\]))?)\$(?!\d)/.exec(src);
        return m ? { type: "mathInline", raw: m[0], text: m[1] } : undefined;
      },
      renderer: (t) => formula(t.text, t.raw.startsWith("$$")),
    },
    {
      name: "result",
      level: "inline",
      start: (src) => src.indexOf("{{"),
      tokenizer(src) {
        // The names that core/src/results.py allows.
        const m = results && /^\{\{([a-z\d](?:\w|[.-](?=[a-z\d]))*)\}\}/i.exec(src);
        return m ? { type: "result", raw: m[0], text: m[1] } : undefined;
      },
      renderer: (t) => `<span data-result="${t.text}"></span>`,
    },
    ...notes.extensions,
  ],
  walkTokens: notes.hideBlockIds,
});

function math(el: HTMLElement, tex: string, display: boolean) {
  try {
    katex.render(tex, el, { displayMode: display, throwOnError: false, trust: false, maxSize: 50 });
  } catch {
    el.textContent = tex;
  }
}

/** Draw the $maths$ in an element's text. */
export function typeset(el: HTMLElement) {
  const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  const texts: Text[] = [];
  while (walker.nextNode()) texts.push(walker.currentNode as Text);
  for (const node of texts) {
    // Text, then one formula in the place of how it was written: $$…$$, \[…\], $…$ or \(…\).
    const parts = node.data.split(/(?:\$\$([\s\S]+?)\$\$|\\\[([\s\S]+?)\\\]|\$([^$]+)\$|\\\(([\s\S]+?)\\\))/);
    if (parts.length === 1) continue;
    node.replaceWith(...parts.flatMap((part, i): (string | Node)[] => {
      if (i % 5 === 0) return [part];
      if (part === undefined) return [];
      const span = h("span", {});
      math(span, part, i % 5 < 3);
      return [span];
    }));
  }
}

/** Puts the result in place of its span. */
function showResult(span: HTMLElement, entries: Entries) {
  const name = span.dataset.result ?? "";
  const r = Object.hasOwn(entries, name) ? entries[name] : undefined;
  if (!r || (r.type === "figure" && !r.image)) {
    span.className = "result-missing";
    span.textContent = r ? `[no image for ${name}]` : `[no result: ${name}]`;
  } else if (r.type === "table") {
    const cells = (tag: "td" | "th", row: string[]) => h("tr", {}, ...row.map((c, i) => h(tag, r.right?.[i] ? { class: "result-number" } : {}, String(c))));
    const table = h("table", {}, r.columns?.length ? h("thead", {}, cells("th", r.columns)) : null, h("tbody", {}, ...(r.rows ?? []).map((row) => cells("td", row))));
    const p = span.parentElement;
    (p?.localName === "p" && p.childNodes.length === 1 ? p : span).replaceWith(table);
  } else if (r.type === "figure") {
    const img = new DOMParser().parseFromString("<img>", "text/html").querySelector("img")!; // inert, so it loads nothing by itself
    img.setAttribute("src", encoded(r.image!));
    img.alt = name;
    span.replaceWith(image(img, null));
  } else span.replaceWith(r.text);
}

/** Render Markdown to a safe element. Relative images and links start at baseDir. */
export function renderMarkdown(text: string, baseDir: BaseDir, entries: Entries | null = null): HTMLElement {
  // The preview shows the active note; other callers pass text that is no file of its own.
  const path = app?.activePath() ?? null;
  const from = path && typeof baseDir === "string" && /\.(md|markdown|mdown|mkd)$/i.test(path) && same(dirname(path), baseDir) ? path : null;
  return render(text, baseDir, entries, { root: typeof baseDir === "string" ? app?.root() ?? null : null, from, chain: [] });
}

function render(text: string, baseDir: BaseDir, entries: Entries | null, ctx: notes.NoteContext): HTMLElement {
  formulas = [];
  results = entries;
  notes.reset(ctx);
  const el = h("div", { class: "markdown" });
  const body = marked.parse(text.replace(/^---\n[\s\S]*?\n---\n/, "")) as string;
  el.append(safeHtml(body + notes.footnoteHtml((t) => marked.parseInline(t) as string), baseDir));
  el.querySelectorAll<HTMLElement>("span[data-formula]").forEach((span) => {
    const f = formulas[Number(span.dataset.formula)];
    if (f) math(span, f.tex, f.display);
  });
  if (entries) el.querySelectorAll<HTMLElement>("span[data-result]").forEach((span) => showResult(span, entries));
  el.querySelectorAll<HTMLElement>("pre > code[class]").forEach((code) => {
    const name = code.className.slice(9);
    if (name.toLowerCase() === "mermaid") diagram(code.parentElement!);
    else highlight(code, name);
  });
  notes.finish(el, app, ctx, baseDir, (sub, inner) => render(sub, inner.from ? dirname(inner.from) : baseDir, null, inner), (src, alt) => {
    const img = new DOMParser().parseFromString("<img>", "text/html").querySelector("img")!; // inert, so it loads nothing by itself
    img.setAttribute("src", encoded(src));
    img.alt = alt;
    return image(img, baseDir);
  });
  return el;
}

// ---------- Diagrams ----------

type Drawing = { url: string; width: number; height: number } | { error: string };

let mermaid: Promise<typeof import("mermaid")> | undefined;
/** Finished drawings, so typing elsewhere in the text doesn't draw them again. */
const drawings = new Map<string, Drawing>();
/** The code block each diagram on screen was drawn from. */
const sources = new WeakMap<Element, HTMLElement>();
let drawn = 0;

/** Draw a diagram as an image of its own: there it can't run or load anything, and its styles can't reach the page. */
async function draw(source: string, light: boolean): Promise<Drawing> {
  try {
    // Mermaid is big, so it loads with the first diagram.
    const { render } = await (mermaid ??= import("mermaid").then((mod) => {
      mod.initialize({ startOnLoad: false, securityLevel: "strict" });
      return mod;
    }));
    const { svg, width, height } = await render(`diagram-${++drawn}`, source, {
      // Written out, as the page's variables don't reach into an image.
      config: { theme: light ? "default" : "dark", output: { cssVariables: false } },
    });
    const el = DOMPurify.sanitize(svg, {
      USE_PROFILES: { svg: true, svgFilters: true },
      FORBID_TAGS: ["foreignObject", "script", "image"],
      FORBID_ATTR: ["href", "xlink:href"],
      RETURN_DOM_FRAGMENT: true,
    })?.querySelector("svg");
    if (!el) throw new Error("The diagram is empty.");
    el.setAttribute("width", String(width));
    el.setAttribute("height", String(height));
    return { url: `data:image/svg+xml,${encodeURIComponent(new XMLSerializer().serializeToString(el))}`, width, height };
  } catch (err) {
    return { error: mistake(err) };
  }
}

/** What is wrong with a diagram, in one line. */
function mistake(err: unknown): string {
  const { code, line, shortMessage, message } = err as { code?: string; line?: number; shortMessage?: string; message?: string };
  if (code === "UNSUPPORTED_DIAGRAM") return "Mermaid doesn't know this type of diagram.";
  const text = (shortMessage ?? message ?? String(err)).split("\n")[0];
  return line ? `Line ${line}: ${text}` : text;
}

/** Show a diagram in place of its code block, or what is wrong with it below the block. */
function diagram(pre: HTMLElement) {
  const source = pre.textContent ?? "";
  const light = document.documentElement.dataset.theme === "light";
  const key = `${light ? "light" : "dark"} ${source}`;
  const show = (d: Drawing) => {
    if ("error" in d) return pre.after(h("p", { class: "diagram-error" }, d.error));
    const img = h("img", { class: "diagram", src: d.url, width: d.width, height: d.height, alt: source });
    sources.set(img, pre);
    pre.replaceWith(img);
  };
  const known = drawings.get(key);
  if (known) return show(known);
  draw(source, light).then((d) => {
    if (drawings.size > 50) drawings.clear();
    drawings.set(key, d);
    show(d);
  });
}

// Diagrams have the colours of the theme they were drawn in.
new MutationObserver(() => {
  document.querySelectorAll("img.diagram").forEach((img) => {
    const pre = sources.get(img);
    if (!pre) return;
    img.replaceWith(pre);
    diagram(pre);
  });
}).observe(document.documentElement, { attributeFilter: ["data-theme"] });

async function highlight(code: HTMLElement, name: string) {
  await loadMonaco();
  const lang = M.languages.getLanguages().find((l) =>
    [l.id, ...(l.aliases ?? []), ...(l.extensions ?? []).map((e) => e.slice(1))].some((n) => n.toLowerCase() === name.toLowerCase()));
  if (!lang) return;
  const html = await M.editor.colorize((code.textContent ?? "").replace(/\n$/, ""), lang.id, {});
  code.replaceChildren(DOMPurify.sanitize(html, { ALLOWED_TAGS: ["span", "br"], ALLOWED_ATTR: ["class"], RETURN_DOM_FRAGMENT: true }) ?? "");
}
