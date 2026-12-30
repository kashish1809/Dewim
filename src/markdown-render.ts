// Markdown rendering, loaded with the first preview or notebook. Files are untrusted:
// everything goes through DOMPurify, nothing loads from the network, and links never navigate.

import "katex/dist/katex.min.css";
import DOMPurify from "dompurify";
import katex from "katex";
import { Marked } from "marked";
import { loadMonaco, M } from "./monaco";
import { call } from "./api";
import type { Entries } from "./results";
import { h, type App } from "./types";

let app: App | null = null;
export const useApp = (a: App) => void (app = a);

const IMAGE_TYPES: Record<string, string> = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
  webp: "image/webp", bmp: "image/bmp", avif: "image/avif", svg: "image/svg+xml",
};

// ---------- Safe HTML ----------

/**
 * Turn untrusted HTML into safe nodes. It is parsed in an inert document, where
 * images don't load and scripts don't run, and cleaned before it gets here.
 */
export function safeHtml(html: string, baseDir: string | null): DocumentFragment {
  const clean = DOMPurify.sanitize(html, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ["style", "form", "button", "textarea", "select", "option", "video", "audio", "source", "track", "picture", "map", "area", "dialog", "template"],
    FORBID_ATTR: ["style", "srcset", "background", "poster", "id", "name", "usemap", "action", "popover", "popovertarget"],
  });
  const doc = new DOMParser().parseFromString(clean, "text/html");
  doc.querySelectorAll("[class]").forEach((el) => {
    // Classes could borrow the app's own styles; only code languages are useful.
    const lang = el.localName === "code" ? /(?:^|\s)(language-[\w+#.-]+)/.exec(el.className)?.[1] : null;
    if (lang) el.className = lang;
    else el.removeAttribute("class");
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

function resolve(ref: string, baseDir: string | null): string | null {
  let path = ref.replace(/[?#].*$/, "");
  try {
    path = decodeURIComponent(path);
  } catch {
    // Not percent-encoded: use it as written.
  }
  if (!path || path.startsWith("//")) return null;
  return path.startsWith("/") ? path : baseDir && `${baseDir}/${path}`;
}

function image(el: HTMLImageElement, baseDir: string | null): Node {
  const src = el.getAttribute("src") ?? "";
  const alt = el.alt;
  if (/^data:image\/(png|jpeg|gif|webp);base64,[\w+/=\s]*$/i.test(src)) return h("img", { src, alt });
  if (/^([a-z][a-z\d+.-]*:|\/\/)/i.test(src)) {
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
function link(a: HTMLAnchorElement, baseDir: string | null) {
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
    } else if (/^([a-z][a-z\d+.-]*:|\/\/)/i.test(href)) {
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
  ],
});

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
    img.setAttribute("src", r.image!.split("/").map(encodeURIComponent).join("/"));
    img.alt = name;
    span.replaceWith(image(img, null));
  } else span.replaceWith(r.text);
}

/** Render Markdown to a safe element. Relative images and links start at baseDir. */
export function renderMarkdown(text: string, baseDir: string | null, entries: Entries | null = null): HTMLElement {
  formulas = [];
  results = entries;
  const el = h("div", { class: "markdown" });
  el.append(safeHtml(marked.parse(text.replace(/^---\n[\s\S]*?\n---\n/, "")) as string, baseDir));
  el.querySelectorAll<HTMLElement>("span[data-formula]").forEach((span) => {
    const f = formulas[Number(span.dataset.formula)];
    if (!f) return;
    try {
      katex.render(f.tex, span, { displayMode: f.display, throwOnError: false, trust: false, maxSize: 50 });
    } catch {
      span.textContent = f.tex;
    }
  });
  if (entries) el.querySelectorAll<HTMLElement>("span[data-result]").forEach((span) => showResult(span, entries));
  el.querySelectorAll<HTMLElement>("pre > code[class]").forEach((code) => highlight(code, code.className.slice(9)));
  return el;
}

async function highlight(code: HTMLElement, name: string) {
  await loadMonaco();
  const lang = M.languages.getLanguages().find((l) =>
    [l.id, ...(l.aliases ?? []), ...(l.extensions ?? []).map((e) => e.slice(1))].some((n) => n.toLowerCase() === name.toLowerCase()));
  if (!lang) return;
  const html = await M.editor.colorize((code.textContent ?? "").replace(/\n$/, ""), lang.id, {});
  code.replaceChildren(DOMPurify.sanitize(html, { ALLOWED_TAGS: ["span", "br"], ALLOWED_ATTR: ["class"], RETURN_DOM_FRAGMENT: true }) ?? "");
}
