// Checks the LSP client with real language servers and real Monaco in Chrome.
//   npm run build && node tests/lsp.mjs [server...]
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { chromium } from "playwright-core";

const PORT = 1473;
const LIMIT = 130_000; // for all steps of one server
const PARAMETER_COLOR = "rgb(232, 180, 154)"; // "parameter" in src/theme.ts

/**
 * One small project per server: `main` calls the function `name` with 4 as its
 * parameter `side`, assigns a text to a number, and has a line "// here" for typing.
 */
const PROJECTS = {
  "rust-analyzer": {
    name: "square_area",
    main: "src/main.rs",
    other: "src/shapes.rs",
    files: {
      "Cargo.toml": '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n',
      "src/main.rs": 'mod shapes;\n\nfn main() {\n    let wrong: u32 = "text";\n    let  spaced=1;\n    let area = shapes::square_area(4);\n    println!("{} {} {}", wrong, spaced, area);\n    // here\n}\n',
      "src/shapes.rs": "pub fn square_area(side: u32) -> u32 {\n    side * side\n}\n",
    },
    error: /mismatched types|expected u32/,
    hover: /fn square_area\(side: u32\) -> u32/,
    typed: "shapes::squ",
    rename: "area_of_square",
    formatted: "let spaced = 1;",
    shown: /let spaced\s*(:\s*i32)?\s*= 1;/, // with the type hint inside the line
  },
  clangd: {
    name: "square_area",
    main: "main.cpp",
    other: "shapes.h",
    files: {
      "compile_flags.txt": "-std=c++17\n",
      "main.cpp": '#include "shapes.h"\n\nint main() {\n  int wrong = "text";\n  int  spaced=1;\n  return wrong + spaced + square_area(4);\n  // here\n}\n',
      "shapes.h": "#pragma once\n\ninline int square_area(int side) { return side * side; }\n",
    },
    error: /cannot initialize a variable of type 'int'/i,
    hover: /square_area[\s\S]*int side/,
    typed: "squ",
    formatted: "int spaced = 1;",
  },
  basedpyright: {
    name: "square_area",
    main: "main.py",
    other: "shapes.py",
    files: {
      "main.py": 'import shapes\n\nwrong: int = "text"\nprint(wrong, shapes.square_area(4))\n# here\n',
      "shapes.py": "def square_area(side: int) -> int:\n    return side * side\n",
    },
    error: /"str" is not assignable to|"Literal\['text'\]"/,
    hover: /square_area\(side: int\) -> int/,
    typed: "shapes.squ",
    // Another program takes the function away: the server only knows if we tell it.
    outside: { "shapes.py": "def nothing() -> None: ...\n", error: /"square_area" is not a known attribute/ },
  },
  "typescript-language-server": {
    name: "squareArea",
    main: "main.ts",
    other: "shapes.ts",
    files: {
      "tsconfig.json": '{ "compilerOptions": { "strict": true, "module": "esnext", "moduleResolution": "bundler", "target": "es2022" }, "include": ["*.ts"] }\n',
      "main.ts": 'import * as shapes from "./shapes";\n\nconst wrong: number = "text";\nconst  spaced=1;\nconsole.log(wrong, spaced, shapes.squareArea(4));\n// here\n',
      "shapes.ts": "export function squareArea(side: number): number {\n  return side * side;\n}\n",
    },
    error: /Type 'string' is not assignable to type 'number'/,
    hover: /squareArea\(side: number\): number/,
    typed: "shapes.squ",
    rename: "areaOfSquare",
    formatted: "const spaced = 1;",
  },
};

const temp = mkdtempSync(join(tmpdir(), "dewim-lsp-"));
const backend = spawn("cargo", ["run", "-q", "--manifest-path", "core/Cargo.toml", "--example", "devserver", "--", "dist", String(PORT)], {
  stdio: ["ignore", "pipe", "inherit"],
  env: { ...process.env, XDG_CONFIG_HOME: join(temp, ".config") },
});
await new Promise((ready, fail) => {
  backend.stdout.once("data", ready);
  backend.once("exit", () => fail(new Error("The backend did not start.")));
});
const browser = await chromium.launch({ channel: process.env.DEWIM_BROWSER || "chrome" }); // DEWIM_BROWSER=chromium: Playwright's own

let failed = 0;
const report = (title, err) => {
  failed++;
  const text = String(err.message ?? err).replace(/\x1b\[\d+m/g, "").split("\n").slice(0, 4).join(" ");
  console.log(`::error title=${title}::${text.replace(/%/g, "%25")}`);
};

async function testServer(server, p) {
  const dir = join(temp, server);
  const file = (name) => join(dir, name);
  const onDisk = (name) => readFileSync(file(name), "utf8");
  const write = (files) => {
    for (const [name, text] of Object.entries(files)) {
      mkdirSync(dirname(file(name)), { recursive: true });
      writeFileSync(file(name), text);
    }
  };
  write(p.files);
  // Its own context, so nothing is left from the server before.
  const context = await browser.newContext({ viewport: { width: 1300, height: 800 } });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  const scriptErrors = new Set();
  page.on("pageerror", (e) => e.message !== "Canceled" && scriptErrors.add(e.message));
  const end = Date.now() + LIMIT;
  let name = p.name;

  const texts = async (selector) => (await page.locator(`${selector}:visible`).allInnerTexts()).join("\n").replace(/\u00a0/g, " ");
  async function until(what, test, limit = 20_000) {
    const stop = Math.min(Date.now() + limit, end);
    do {
      if (await test()) return;
      await page.waitForTimeout(150);
    } while (Date.now() < stop);
    throw new Error(`Timed out waiting for ${what}`);
  }
  /** Do something again until it works: servers answer nothing while they are still loading. */
  const retry = (what, act, test, limit = 40_000) =>
    until(what, async () => {
      if (await test()) return true; // it came late
      await page.keyboard.press("Escape");
      await act();
      return until(what, test, 3000).then(() => true, () => false);
    }, limit);
  async function step(title, run) {
    try {
      await run();
      console.log(`ok    ${server}: ${title}`);
      return true;
    } catch (err) {
      const seen = `messages: ${await texts("#toasts")}; status: ${await texts("#status")}; problems: ${(await texts(".lsp-problems")).slice(0, 300)}`;
      report(`${server}: ${title}`, `${String(err.message ?? err).split("\n")[0]}; ${seen.replace(/\n/g, " / ")}`);
      return false;
    }
  }
  /** Put the cursor at the first or last place of a text, counted in the saved file. */
  async function goTo(text, last = false) {
    const source = onDisk(p.main);
    const at = last ? source.lastIndexOf(text) : source.indexOf(text);
    if (at < 0) throw new Error(`"${text}" is not in ${p.main}: ${source}`);
    const before = source.slice(0, at).split("\n");
    const [line, column] = [before.length, before.at(-1).length + 1];
    await page.locator("#editor textarea").first().focus();
    await page.keyboard.press("Control+g");
    await page.locator(".quick-input-widget input:visible").first().fill(`:${line}:${column}`);
    await page.keyboard.press("Enter");
    await until("the cursor", async () => (await texts("#status-pos")) === `Line ${line}, column ${column}`, 5000);
  }
  const save = async () => {
    await page.keyboard.press("Control+Alt+s");
    await page.locator(".tab.dirty").first().waitFor({ state: "detached" });
  };

  await page.goto(`http://127.0.0.1:${PORT}/`);
  await page.evaluate(([root, path]) => (localStorage.session = JSON.stringify({ root, files: [path], active: path })), [dir, file(p.main)]);
  await page.reload();

  const started = await step("starts in a trusted folder", async () => {
    await page.locator(".tab.active", { hasText: basename(p.main) }).waitFor();
    await page.waitForTimeout(1000);
    const early = (await texts("#toasts")) + (await texts("#status-text"));
    if (early) throw new Error(`message before the folder is trusted: ${early}`);
    await page.locator("dialog.trust button[value=yes]").click();
    await page.keyboard.press("Control+Shift+m");
    await page.locator(".lsp-problem").first().waitFor({ timeout: 90_000 });
  });
  if (!started) return void (await context.close());

  await step("error marker", async () => {
    await until("the error in the problems panel", async () =>
      (await page.locator(".lsp-problem", { hasText: p.error }).filter({ hasText: "Error" }).count()) > 0, 60_000);
    await page.locator("#editor .squiggly-error").first().waitFor();
    await page.locator(".lsp-problem", { hasText: p.error }).first().click();
    const line = onDisk(p.main).split("\n").findIndex((l) => l.includes("wrong")) + 1;
    await until("the jump to the error", async () => (await texts("#status-pos")).startsWith(`Line ${line},`), 5000);
    await page.locator("#bottom-close").click();
  });

  await step("hover", async () => {
    await goTo(name, true);
    await retry("the hover text", async () => {
      await page.keyboard.press("Control+k");
      await page.keyboard.press("Control+i");
    }, async () => p.hover.test(await texts(".monaco-hover")));
    await page.keyboard.press("Escape");
  });

  await step("inlay hints", () =>
    until("the parameter name", async () => /side[:=]\s*4/.test(await texts("#editor .view-lines"))));

  await step("completion", async () => {
    await goTo("here");
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
    await page.keyboard.insertText(p.typed);
    try {
      // Monaco itself suggests words of the file, marked as text.
      await retry("the suggestion", () => page.keyboard.press("Control+Space"), async () =>
        (await texts(".suggest-widget .monaco-list-row:not(:has(.codicon-symbol-text))")).includes(name));
    } finally {
      await page.keyboard.press("Escape");
      for (let i = 0; i < 20 && (await page.locator(".tab.dirty").count()); i++) await page.keyboard.press("Control+z");
    }
    if (await page.locator(".tab.dirty").count()) throw new Error("undo did not bring the text back");
  });

  if (p.outside) {
    await step("notices changes by other programs", async () => {
      const { error, ...files } = p.outside;
      const changed = () => page.evaluate(() => window.dispatchEvent(new Event("files-changed")));
      const shown = () => page.locator(".lsp-problem", { hasText: error }).count();
      await page.keyboard.press("Control+Shift+m");
      write(files);
      await changed();
      await until("the new error", async () => (await shown()) > 0);
      write(Object.fromEntries(Object.keys(files).map((f) => [f, p.files[f]])));
      await changed();
      await until("the error to go", async () => (await shown()) === 0);
      await page.locator("#bottom-close").click();
    });
  }

  if (p.rename) {
    await step("rename across files", async () => {
      await goTo(name, true);
      await retry("the rename box", () => page.keyboard.press("F2"), () => page.locator(".rename-box input").first().isVisible());
      await page.locator(".rename-box input").first().fill(p.rename);
      await page.keyboard.press("Enter");
      await until(`${p.other} to change`, () => onDisk(p.other).includes(p.rename) && !onDisk(p.other).includes(name));
      await save();
      if (!onDisk(p.main).includes(p.rename) || onDisk(p.main).includes(name)) throw new Error(`${p.main} is now ${onDisk(p.main)}`);
    });
    if (onDisk(p.main).includes(p.rename)) name = p.rename;
  }

  if (p.formatted) {
    await step("formatting", async () => {
      await page.locator("#editor textarea").first().focus();
      await retry("the formatted text", () => page.keyboard.press("Shift+Alt+F"), async () =>
        p.shown ? p.shown.test(await texts("#editor .view-lines")) : (await texts("#editor .view-lines")).includes(p.formatted));
      await save();
      if (!onDisk(p.main).includes(p.formatted)) throw new Error(`${p.main} is now ${onDisk(p.main)}`);
    });
  }

  const defined = () => {
    const before = onDisk(p.other).split(name)[0].split("\n");
    return `Line ${before.length}, column ${before.at(-1).length + 1}`;
  };
  const jumped = async () => (await texts(".tab.active")).includes(basename(p.other)) && (await texts("#status-pos")) === defined();

  await step("go to definition", async () => {
    await goTo(name, true);
    await retry("the jump", () => page.keyboard.press("F12"), jumped);
  });

  // Only the server can tell that `side` is a parameter.
  await step("semantic colours", () =>
    until("the parameter's colour", () =>
      page.evaluate((color) =>
        [...document.querySelectorAll("#editor .view-line span")].some((s) => !s.children.length && s.textContent.trim() === "side" && getComputedStyle(s).color === color),
      PARAMETER_COLOR)));

  await step("project symbols", async () => {
    await page.locator(".tab", { hasText: basename(p.main) }).locator("button").first().click();
    await page.keyboard.press("Control+t");
    await page.locator(".palette-box input").fill(name);
    const row = page.locator(".palette-item", { hasText: name }).filter({ hasText: basename(p.other) }).first();
    await row.waitFor();
    await row.click();
    await until("the jump", async () => (await texts(".tab.active")).includes(basename(p.other)));
  });

  await step("no script errors", async () => {
    if (scriptErrors.size) throw new Error([...scriptErrors].join(" | "));
  });
  await context.close();
}

const wanted = process.argv.slice(2);
for (const [server, project] of Object.entries(PROJECTS)) {
  if (wanted.length && !wanted.includes(server)) continue;
  await testServer(server, project).catch((err) => report(server, err));
}
await browser.close();
backend.kill();
process.exit(failed ? 1 : 0);
