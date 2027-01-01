// Writes a file back without losing what another program wrote to it meanwhile.

import { call } from "./api";
import { ask } from "./dialog";
import { basename } from "./paths";

/**
 * Save `text()` over the file that was last changed at `mtime` when it was loaded.
 * Returns when it was changed now, or false when nothing was written. If the file is
 * another one by now, a normal save asks and an auto save throws.
 */
export async function saveFile(path: string, text: () => string, mtime: number | null, auto = false): Promise<number | false> {
  const onDisk = await call<number | null>("files.mtime", { path });
  if (auto && onDisk === null) throw new Error("the file is gone. Save it yourself to write it again.");
  if (onDisk !== null && onDisk !== mtime) {
    if (auto) throw new Error("another program changed it. Save it yourself to choose what to keep.");
    if (!(await ask(`${basename(path)} was changed by another program. Overwrite it?`, "Overwrite"))) return false;
  }
  return call<number>("files.write", { path, text: text(), mtime: onDisk, auto });
}
