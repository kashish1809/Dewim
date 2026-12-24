import type { PDFDocumentProxy, PDFPageProxy } from "pdfjs-dist/legacy/build/pdf.mjs";
import { h } from "./types";

export interface Place {
  page: number; // from 0
  y: number; // points from the top of the page
}

/** Where a link inside the document leads, or null if that place doesn't exist. */
async function resolve(doc: PDFDocumentProxy, dest: string | unknown[]): Promise<Place | null> {
  const to = typeof dest === "string" ? await doc.getDestination(dest) : dest;
  if (!Array.isArray(to)) return null;
  const page = typeof to[0] === "number" ? to[0] : await doc.getPageIndex(to[0]);
  if (page < 0 || page >= doc.numPages) return null;
  const kind = (to[1] as { name?: string } | undefined)?.name ?? "";
  const top = kind === "XYZ" ? to[3] : kind === "FitH" || kind === "FitBH" ? to[2] : kind === "FitR" ? to[5] : null;
  if (typeof top !== "number") return { page, y: 0 };
  const viewport = (await doc.getPage(page + 1)).getViewport({ scale: 1 });
  return { page, y: Math.max(0, viewport.convertToViewportPoint(0, top)[1]) };
}

/** Buttons over the links of a page. They never navigate the window by themselves. */
export async function linkLayer(
  doc: PDFDocumentProxy, page: PDFPageProxy, go: (to: Place) => void, web: (url: string) => void,
): Promise<HTMLElement> {
  const layer = h("div", { class: "pdf-links" });
  const viewport = page.getViewport({ scale: 1 });
  for (const a of await page.getAnnotations()) {
    const url: string | undefined = a.url ?? a.unsafeUrl;
    if (a.subtype !== "Link" || !(url || a.dest)) continue;
    const label = url ? `Copy ${url}` : "Go to this place (Alt+Left to go back)";
    const link = h("button", {
      class: "pdf-link", title: label, "aria-label": label,
      onclick: async () => {
        if (url) return web(url);
        const to = await resolve(doc, a.dest).catch(() => null);
        if (to) go(to);
      },
    });
    const [x1, y1] = viewport.convertToViewportPoint(a.rect[0], a.rect[1]);
    const [x2, y2] = viewport.convertToViewportPoint(a.rect[2], a.rect[3]);
    link.style.left = `${(Math.min(x1, x2) / viewport.width) * 100}%`;
    link.style.top = `${(Math.min(y1, y2) / viewport.height) * 100}%`;
    link.style.width = `${(Math.abs(x2 - x1) / viewport.width) * 100}%`;
    link.style.height = `${(Math.abs(y2 - y1) / viewport.height) * 100}%`;
    layer.append(link);
  }
  return layer;
}
