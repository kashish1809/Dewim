// Runs the active file in the terminal panel, and shows how long it took and
// how much memory it used.

import { onWindows } from "./paths";

/** Files that can be run; core/src/run.rs knows how. */
export const RUNNABLE = onWindows
  ? /\.(py|m?js|cjs|m?ts|c|cc|cpp|cxx|rs|go|java|sh|bash|ps1|bat|cmd|rb|php|lua|pl|r|jl|hs|zig)$/i
  : /\.(py|m?js|cjs|m?ts|c|cc|cpp|cxx|rs|go|java|sh|bash|zsh|fish|rb|php|lua|pl|r|jl|hs|zig)$/i;

export interface Plan {
  /** Null when the file doesn't compile; `log` says why. */
  cmd: string[] | null;
  cwd: string;
  /** Variables that the program gets on top of the usual ones. */
  env?: Record<string, string>;
  compiled_ms: number | null;
  log: string;
}

/** Something that runs in a terminal tab of its own: a file, or a named command. */
export interface Job {
  /** The same job run again takes the same tab. */
  key: string;
  name: string;
  /** The file it runs, if it runs one. */
  file?: string;
  icon(): SVGElement;
  /** Find out how to run it, compiling it if needed. */
  prepare(): Promise<Plan>;
  /** Stop preparing. */
  cancel?(): void;
}

export interface Usage {
  ms: number;
  /** This and the memory are missing for programs on another computer. */
  cpu_ms?: number;
  /** Null when it ended before it could be seen. */
  peak_kb?: number | null;
}

/** 0.84 ms, 12.3 ms, 1.24 s, 2 min 5 s */
export function duration(ms: number): string {
  if (ms < 1) return `${ms.toFixed(2)} ms`;
  if (ms < 100) return `${ms.toFixed(1)} ms`;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)} s`;
  return `${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`;
}

/** 640 KB, 8.4 MB, 1.25 GB */
export function size(bytes: number): string {
  if (bytes < 1024 ** 2) return `${Math.round(bytes / 1024)} KB`;
  if (bytes < 100 * 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  if (bytes < 1024 ** 3) return `${Math.round(bytes / 1024 ** 2)} MB`;
  if (bytes < 100 * 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  return `${Math.round(bytes / 1024 ** 3)} GB`;
}
