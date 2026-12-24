import type { PDFDocumentProxy } from "pdfjs-dist/legacy/build/pdf.mjs";

/** The text of one page and where each piece of it stands. */
export interface PageText {
  text: string;
  /** In the order of the text layer's elements. x and y are in points from the top left. */
  items: { start: number; length: number; x: number; y: number }[];
}

export interface Hit {
  page: number; // from 0
  start: number;
  end: number;
}

export async function readText(doc: PDFDocumentProxy, index: number): Promise<PageText> {
  const page = await doc.getPage(index + 1);
  const viewport = page.getViewport({ scale: 1 });
  const out: PageText = { text: "", items: [] };
  for (const item of (await page.getTextContent()).items) {
    if (!("str" in item)) continue; // a marked content tag
    const [x, y] = viewport.convertToViewportPoint(item.transform[4], item.transform[5]);
    out.items.push({ start: out.text.length, length: item.str.length, x, y });
    out.text += item.str + (item.hasEOL ? "\n" : "");
  }
  return out;
}

/** Ignores case, and lets a space in the query match a line break. */
export function findIn(text: string, query: string): [number, number][] {
  const words = query.trim().split(/\s+/).map((w) => w.replace(/[.*+?^${}()|[\]\\/]/g, "\\$&"));
  if (!words[0]) return [];
  return [...text.matchAll(new RegExp(words.join("\\s+"), "giu"))].map((m) => [m.index, m.index + m[0].length]);
}

/** The item that holds this place in the text. */
export function itemAt(page: PageText, at: number) {
  return page.items.filter((i) => i.start <= at).at(-1) ?? page.items[0];
}

/** Boxes around a match on a drawn page. `spans` are the elements of its text layer. */
export function hitRects(page: PageText, spans: HTMLElement[], start: number, end: number): DOMRect[] {
  const rects: DOMRect[] = [];
  page.items.forEach((item, i) => {
    const from = Math.max(0, start - item.start);
    const to = Math.min(item.length, end - item.start);
    const node = spans[i]?.firstChild;
    if (from >= to || !(node instanceof Text) || to > node.length) return;
    const range = document.createRange();
    range.setStart(node, from);
    range.setEnd(node, to);
    rects.push(...range.getClientRects());
  });
  return rects;
}
