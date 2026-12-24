// Line icons for the side rail, drawn on a 20 by 20 grid.

const PATHS: Record<string, string> = {
  files: "M7 5.5V3h6.5L17 6.5V14h-4 M3 6h6.5L13 9.5V17H3z",
  search: "M3.5 8.5a5 5 0 1 0 10 0a5 5 0 1 0-10 0 M12.2 12.2L17 17",
  git: "M4 4.5a1.75 1.75 0 1 0 3.5 0a1.75 1.75 0 1 0-3.5 0 M4 15.5a1.75 1.75 0 1 0 3.5 0a1.75 1.75 0 1 0-3.5 0 M12.5 7a1.75 1.75 0 1 0 3.5 0a1.75 1.75 0 1 0-3.5 0 M5.75 6.25v7.5 M14.25 8.75c0 3-8.5 1.5-8.5 4.5",
  outline: "M3 5h14 M6 9h11 M6 13h11 M9 17h8",
};

/** The icon with this name, or null. */
export function icon(name: string): SVGSVGElement | null {
  if (!PATHS[name]) return null;
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  const attrs = { viewBox: "0 0 20 20", width: "20", height: "20", fill: "none", stroke: "currentColor", "stroke-width": "1.4", "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" };
  for (const [k, v] of Object.entries(attrs)) svg.setAttribute(k, v);
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", PATHS[name]);
  svg.append(path);
  return svg;
}
