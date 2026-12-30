// Types for Dewim plugins, version 1 of the plugin API. docs/plugins.md explains how it all works.
// Put this line at the top of main.js to get completions:
//   /// <reference path="./dewim-plugin.d.ts" />

/** Everything a plugin can do. Calls answer with a promise, which rejects with an Error that says why. */
declare const dewim: {
  /** The version of the plugin API. */
  readonly version: 1;
  /** The plugin's id, from plugin.json. */
  readonly id: string;
  /** The name of the open folder, or null. */
  folder(): Promise<string | null>;

  /** Run something when it happens. "change" and "selection" come once typing or moving has paused. */
  on(event: "open" | "active" | "change" | "save", run: (file: DewimFile | null) => unknown): void;
  on(event: "selection", run: () => unknown): void;
  /** Another folder was opened; `name` is its name. Plugins with files:read, files:write or run start again instead. */
  on(event: "folder", run: (name: string) => unknown): void;
  /** The user changed one of the plugin's settings. */
  on(event: "setting", run: (change: { key: string; value: string | number | boolean }) => unknown): void;

  readonly commands: {
    /**
     * Add a command to the command palette. One that is in plugin.json needs only its id here,
     * and starts the plugin when it is used. `keys` is Ctrl+Alt with a letter or digit, such as "Ctrl+Alt+L".
     */
    register(command: { id: string; title?: string; keys?: string }, run: () => unknown): Promise<void>;
  };

  /** The code editor that is in use. Null, or an error, when a PDF, a notebook, Neovim or nothing is. */
  readonly editor: {
    document(): Promise<(DewimFile & { text: string; version: string }) | null>;
    selection(): Promise<(DewimRange & { text: string; version: string }) | null>;
    /** Replace the whole text. Undo takes it back. Fails when anything changed since `version`. */
    setText(text: string, version: string): Promise<void>;
    /** Replace the text that `selection()` gave. Fails when anything changed since `version`. */
    setSelection(text: string, version: string): Promise<void>;
    /** Put text at the cursor, or in place of the selection. */
    insert(text: string): Promise<void>;
    /** Colour parts of the text, in place of what the plugin coloured before. An empty list takes it away. */
    highlight(ranges: (DewimRange & { style?: "info" | "ok" | "warning" | "error"; hover?: string })[], version: string): Promise<void>;
    /** Underline problems, in place of those the plugin showed before. */
    problems(problems: (DewimRange & { message: string; severity?: "error" | "warning" | "info" })[], version: string): Promise<void>;
  };

  readonly status: {
    /** Show the plugin's text in the status bar; an empty text takes it away. A click runs one of its commands. */
    set(text: string, options?: { title?: string; command?: string }): Promise<void>;
  };

  readonly ui: {
    notify(text: string, kind?: "info" | "error"): Promise<void>;
    ask(question: string, options?: { ok?: string }): Promise<boolean>;
    /** Null when cancelled. */
    askText(question: string, options?: { value?: string; ok?: string }): Promise<string | null>;
    /** Choose from a list: the place of the choice, starting at 0, or null when cancelled. */
    pick(question: string, items: string[]): Promise<number | null>;
  };

  /** A panel at the right, described as data. Fields keep what the user typed when the content is replaced. */
  readonly panel: {
    show(panel: { title?: string; content: DewimElement[] }): Promise<void>;
    /** Replace the content if the panel is still open. False when the user closed it. */
    update(content: DewimElement[]): Promise<boolean>;
    close(): Promise<void>;
  };

  readonly completions: {
    /** `languages` are Monaco's ids, such as "python"; leave them out for all. Answer within a second. */
    register(
      options: { languages?: string[]; triggers?: string[] },
      run: (at: DewimFile & { line: number; col: number; before: string; word: string }) => DewimCompletion[] | null | Promise<DewimCompletion[] | null>,
    ): Promise<void>;
  };

  readonly formatters: {
    /** Return the new text. Shift+Alt+F uses it. */
    register(
      options: { languages: string[] },
      run: (file: DewimFile & { text: string; tabSize: number; spaces: boolean }) => string | null | Promise<string | null>,
    ): Promise<void>;
  };

  /** The settings that plugin.json declares. The user changes them in Settings. */
  readonly settings: { get(key: string): Promise<string | number | boolean> };

  /** Data that stays, up to 1 MB: anything that JSON can hold. */
  readonly storage: {
    /** Null when there is nothing. */
    get(key: string): Promise<any>;
    set(key: string, value: unknown): Promise<void>;
    delete(key: string): Promise<void>;
    keys(): Promise<string[]>;
  };

  /** Files in the open folder, by their path from there. Not .git, and no links that lead out. */
  readonly files: {
    /** Needs files:read. What .gitignore leaves out isn't listed. */
    list(): Promise<string[]>;
    /** Needs files:read. The text on disk, up to 4 MB. */
    read(path: string): Promise<string>;
    /** Needs files:write. The file's folder has to be there. */
    write(path: string, text: string): Promise<void>;
    /** Needs files:read. Open a file in a tab. */
    open(path: string, line?: number, col?: number): Promise<void>;
  };

  /**
   * Needs run, and a folder the user trusts. Runs one of the "programs" of plugin.json in the open folder, without a shell.
   * At most 2 MB of output and `seconds` (30 unless given, 300 at most).
   */
  run(program: string, args?: string[], options?: { input?: string; seconds?: number }): Promise<{ code: number | null; stdout: string; stderr: string }>;

  /** Needs network. Only https, and only the "hosts" of plugin.json. Redirects aren't followed. */
  fetch(
    url: string,
    options?: { method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE"; headers?: Record<string, string>; body?: string },
  ): Promise<{ status: number; type: string | null; redirect: string | null; text: string }>;

  /** Needs clipboard. */
  readonly clipboard: { read(): Promise<string>; write(text: string): Promise<void> };
};

interface DewimFile {
  /** From the open folder, or null for a file outside it. */
  path: string | null;
  name: string;
  /** Monaco's id, such as "python", when the file is open as text. */
  language: string | null;
}

/** Lines and columns start at 1. The end is just behind the last character. */
interface DewimRange {
  line: number;
  col: number;
  endLine: number;
  endCol: number;
}

interface DewimCompletion {
  label: string;
  /** What to insert, if that isn't the label. */
  insert?: string;
  detail?: string;
}

/** What the user put in the panel's fields, by their id. */
type DewimValues = Record<string, string | boolean>;

type DewimElement =
  | { type: "heading"; text: string }
  | { type: "text"; text: string; muted?: boolean }
  /** Pictures and links to files aren't shown. */
  | { type: "markdown"; text: string }
  /** Items with `run` can be pressed. */
  | { type: "list"; items: { text: string; detail?: string; run?: (values: DewimValues) => unknown }[] }
  | { type: "table"; columns: string[]; rows: (string | number)[][] }
  | { type: "button"; text: string; primary?: boolean; run: (values: DewimValues) => unknown }
  | {
      type: "input";
      id: string;
      label: string;
      kind?: "text" | "checkbox" | "choice";
      value?: string | boolean;
      options?: string[];
      /** When the user has changed it. */
      run?: (values: DewimValues) => unknown;
    };
