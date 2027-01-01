// Paths. The backend sends them with / between the names on every system (core/src/os.rs), and
// so does everything here. On Windows they start with a drive, as in C:/Users/me, or with a
// share, as in //server/share/x, and capital and small letters are the same.

export const onWindows = /Windows/.test(navigator.userAgent);

const RESERVED = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$/i;

/** The functions for a system. The page uses those for its own, which are exported below. */
export function pathsFor(windows: boolean) {
  /** A path someone typed, or that another program gave, with / between its names. On Linux \ is a letter like any other. */
  const slashes = (path: string) => (windows ? path.replaceAll("\\", "/") : path);

  /** What nothing goes above: "/", "C:/" or "//server/share". Empty for a path that starts at some folder. */
  const top = (path: string) => {
    if (!windows) return path.startsWith("/") ? "/" : "";
    const start = /^(?:[a-z]:(?=\/|$)|\/\/[^/]+\/[^/]+|\/)/i.exec(slashes(path))?.[0] ?? "";
    return start.endsWith(":") ? `${start}/` : start;
  };
  const isAbsolute = (path: string) => top(path) !== "";

  /** Without the slashes at its end, but never less than the top. */
  const trim = (path: string) => {
    const start = top(path);
    return start + slashes(path).slice(start.length).replace(/\/+$/, "");
  };

  /** A whole path from outside the page, such as a dialog's, in the form that the page uses. */
  const clean = (path: string) => (windows ? trim(path).replace(/^[a-z]:/, (drive) => drive.toUpperCase()) : path);

  /** The folder something is in. A name alone stays as it is. */
  const dirname = (path: string) => {
    const whole = trim(path);
    const start = top(whole);
    const at = whole.lastIndexOf("/");
    return at < 0 ? whole : at < start.length ? start : whole.slice(0, at);
  };

  /** The last name of a path. The top has none, so it stands for itself. */
  const basename = (path: string) => {
    const whole = trim(path);
    return whole.slice(top(whole).length).split("/").pop() || whole;
  };

  const join = (folder: string, name: string) => (folder.endsWith("/") ? folder : `${folder}/`) + name;

  /** An absolute path without "." and "..". */
  const normalize = (path: string) => {
    const start = top(path);
    const out: string[] = [];
    for (const part of slashes(path).slice(start.length).split("/")) {
      if (part === "..") out.pop();
      else if (part && part !== ".") out.push(part);
    }
    return join(start, out.join("/")).replace(/^(\/\/[^/]+\/[^/]+)\/$/, "$1");
  };

  /** The same for every way to write a path, for comparing and as the key of a map. */
  const key = (path: string) => (windows ? slashes(path).toLowerCase() : path);
  const same = (a: string | null | undefined, b: string | null | undefined) =>
    a === b || (windows && !!a && !!b && key(a) === key(b));

  const within = (folder: string) => key(join(trim(folder), ""));
  const below = (folder: string, path: string) => key(path).startsWith(within(folder));
  /** Whether a path is this folder or something in it. */
  const inside = (folder: string, path: string) => same(folder, path) || below(folder, path);
  /** The path from a folder on. One that isn't in the folder stays whole. */
  const relative = (folder: string, path: string) => (below(folder, path) ? path.slice(within(folder).length) : path);

  /**
   * Whether a path leads to another computer that the open folder isn't on. Windows signs in there as
   * soon as someone looks, so such a path in the text of a file must not be read by itself.
   */
  const foreign = (root: string | null | undefined, path: string) => slashes(path).startsWith("//") && !(windows && root && inside(root, path));

  /** A path for other programs, as from "Copy path". */
  const native = (path: string) => (windows ? path.replaceAll("/", "\\") : path);

  /**
   * Why a new file or folder can't have this name, which may have folders before it, or "".
   * `typing`: more may follow, so only a character that is wrong anywhere counts.
   */
  const nameProblem = (name: string, typing = false) => {
    if (!windows) return "";
    for (const part of slashes(name).split("/")) {
      if (/[<>:"|?*\0-\x1f]/.test(part)) return 'On Windows a name can\'t have any of these: < > : " | ? *';
      if (typing || part === "." || part === "..") continue;
      if (/[. ]$/.test(part)) return "On Windows a name can't end with a dot or a space.";
      if (RESERVED.test(part)) return `Windows keeps the name ${part} for itself.`;
    }
    return "";
  };

  /** The path of a file's address, which Monaco has taken apart. It would write c:\x for C:/x. */
  const pathOf = (uri: { authority: string; path: string; fsPath: string }) =>
    !windows ? uri.fsPath : clean(uri.authority ? `//${uri.authority}${uri.path}` : uri.path.replace(/^\/(?=[a-z]:)/i, ""));

  /** A file's address for other programs: file:///C:/a%20b, where Monaco writes file:///c%3A/a%20b. */
  const address = (uri: { toString(): string }) =>
    !windows ? uri.toString() : uri.toString().replace(/^(file:\/\/\/)([a-z])%3A/i, (_, start, drive) => `${start}${drive.toUpperCase()}:`);

  return { slashes, top, isAbsolute, trim, clean, dirname, basename, join, normalize, key, same, inside, relative, foreign, native, nameProblem, pathOf, address };
}

export const { slashes, top, isAbsolute, trim, clean, dirname, basename, join, normalize, key, same, inside, relative, foreign, native, nameProblem, pathOf, address } = pathsFor(onWindows);
