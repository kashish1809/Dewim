// CSV and TSV text to rows and back (RFC 4180). Rows nobody edited are written
// exactly as they were read, so a small edit gives a small diff.

export interface Row {
  cells: string[];
  /** The original text without its line ending; null once edited. */
  raw: string | null;
  /** The row's own line ending; "" means the file's usual one. */
  eol: string;
}

export interface Csv {
  rows: Row[];
  delimiter: string;
  eol: string;
  bom: boolean;
  /** The file ends with a line ending. */
  trailing: boolean;
}

export const newRow = (cells: string[]): Row => ({ cells, raw: null, eol: "" });

function parseRows(text: string, delimiter: string): Row[] {
  const rows: Row[] = [];
  const n = text.length;
  let i = 0;
  while (i < n) {
    const start = i;
    const cells: string[] = [];
    for (;;) {
      let cell = "";
      if (text[i] === '"') {
        i++;
        for (;;) {
          const q = text.indexOf('"', i);
          if (q < 0) {
            // Never closed: the rest of the file belongs to this cell.
            cell += text.slice(i);
            i = n;
            break;
          }
          cell += text.slice(i, q);
          i = q + 1;
          if (text[i] !== '"') break;
          cell += '"';
          i++;
        }
      }
      const from = i;
      while (i < n && text[i] !== delimiter && text[i] !== "\n" && text[i] !== "\r") i++;
      cells.push(cell + text.slice(from, i));
      if (i >= n || text[i] !== delimiter) break;
      i++;
    }
    const eol = i >= n ? "" : text.startsWith("\r\n", i) ? "\r\n" : text[i];
    rows.push({ cells, raw: text.slice(start, i), eol });
    i += eol.length;
  }
  return rows;
}

/** The delimiter that splits the first rows most evenly. */
function detect(text: string): string {
  let best = ",";
  let bestScore = 0;
  for (const d of [",", ";", "\t"]) {
    const rows = parseRows(text.slice(0, 50_000), d).slice(0, 50);
    const width = rows[0]?.cells.length ?? 0;
    if (width < 2) continue;
    const score = rows.filter((r) => r.cells.length === width).length / rows.length + width / 10_000;
    if (score > bestScore) [best, bestScore] = [d, score];
  }
  return best;
}

export function parseCsv(input: string, delimiter?: string): Csv {
  const bom = input.startsWith("\uFEFF");
  const text = bom ? input.slice(1) : input;
  const d = delimiter ?? detect(text);
  const rows = parseRows(text, d);
  return {
    rows,
    delimiter: d,
    eol: rows[0]?.eol || "\n",
    bom,
    trailing: !rows.length || rows[rows.length - 1].eol !== "",
  };
}

export function writeCsv(csv: Csv): string {
  const special = new RegExp(`["\\r\\n${csv.delimiter}]`);
  const line = (row: Row) => {
    if (row.raw !== null) return row.raw;
    // A lone empty cell would otherwise vanish at the end of the file.
    if (row.cells.length === 1 && row.cells[0] === "") return '""';
    return row.cells.map((c) => (special.test(c) ? `"${c.replaceAll('"', '""')}"` : c)).join(csv.delimiter);
  };
  const last = csv.rows.length - 1;
  return (csv.bom ? "\uFEFF" : "") + csv.rows.map((r, i) => line(r) + (i < last || csv.trailing ? r.eol || csv.eol : "")).join("");
}
