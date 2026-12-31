// Notebook widgets and the variable table with the real packages: ipywidgets,
// tqdm, matplotlib, pandas, polars and anywidget, installed with pip.
//   npm run build && node tests/widgets.mjs
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const dir = mkdtempSync(join(tmpdir(), "dewim-widgets-"));
// Notebooks use the virtual environment next to them.
execFileSync("python3", ["-m", "venv", join(dir, ".venv")], { stdio: "inherit" });
execFileSync(join(dir, ".venv/bin/pip"), ["install", "-q", "ipywidgets", "tqdm", "matplotlib", "pandas", "polars", "anywidget"], { stdio: "inherit" });
writeFileSync(join(dir, "up.txt"), "héllo\n");

const cells = {
  setup: `import datetime, gc, time
import ipywidgets as w, matplotlib.pyplot as plt, numpy as np, pandas as pd, polars as pl
from IPython.display import display, HTML, clear_output
from tqdm.notebook import tqdm
print("ipywidgets", w.__version__, "pandas", pd.__version__, "polars", pl.__version__)`,
  all: `options = dict(options=["one", "two", "three"])
every = [k() for k in (w.IntSlider, w.FloatSlider, w.FloatLogSlider, w.IntRangeSlider, w.FloatRangeSlider, w.IntText, w.FloatText, w.BoundedIntText,
  w.BoundedFloatText, w.Text, w.Textarea, w.Password, w.Checkbox, w.ToggleButton, w.Valid, w.Button, w.DatePicker, w.TimePicker, w.DatetimePicker,
  w.NaiveDatetimePicker, w.ColorPicker, w.FloatProgress, w.IntProgress, w.Label, w.HTML, w.HTMLMath, w.Output, w.Play, w.FileUpload)]
every += [k(**options) for k in (w.Combobox, w.Dropdown, w.RadioButtons, w.Select, w.SelectMultiple, w.ToggleButtons, w.SelectionSlider)]
every += [w.SelectionRangeSlider(index=(0, 1), **options), w.Image(value=b"x"), w.GridBox([w.Label("in a grid")]), w.Stack([w.Label("a"), w.Label("b")], selected_index=1)]
tab = w.Tab([w.VBox(every), w.Accordion([w.Text("inside")], titles=("Part",))], titles=("First", "Second")); tab`,
  slider: `speed = w.IntSlider(20, description="Speed", layout=w.Layout(width="500px")); seen = []
speed.observe(lambda c: seen.append(c["new"]), "value")
name = w.Text(description="Name"); pick = w.Dropdown(options=[("One", 1), ("Two", 2)], description="Pick"); day = w.DatePicker(description="Day")
other = w.IntText(description="Other"); w.link((speed, "value"), (other, "value")); up = w.FileUpload()
w.VBox([speed, name, pick, day, other, up])`,
  slider_probe: `print(speed.value, name.value, pick.value, day.value, other.value, seen[-1:], [(f["name"], bytes(f["content"]).decode()) for f in up.value])`,
  interact: `@w.interact(n=(1, 9), word=["a", "b"])
def draw(n, word):
    if n == 9: raise ValueError("too much")
    print(word * n)
    plt.plot([1, n])`,
  button: `button = w.Button(description="Press"); out = w.Output()
def press(b):
    with out: print("pressed")
button.on_click(press); button.on_click(lambda b: {}["missing"])
display(button, out)`,
  button_probe: `out.append_stdout("more"); print(out.outputs[0]["text"].strip(), len(out.outputs))`,
  output: `level = w.IntSlider(3, 0, 5, description="Level")
display(level, w.interactive_output(lambda x: print("level", x), {"x": level}))`,
  tqdm: `for i in tqdm(range(40), desc="Outer"):
    for j in tqdm(range(2), desc="Inner", leave=False): time.sleep(0.01)`,
  play: `play = w.Play(interval=20, max=15); shown = w.IntProgress(max=15, description="Shown"); w.jslink((play, "value"), (shown, "value")); w.HBox([play, shown])`,
  play_probe: `print(play.value, shown.value)`,
  foreign: `import anywidget, traitlets
class Counter(anywidget.AnyWidget):
    _esm = "export default { render({ el }) { document.title = 'bad' } }"
    value = traitlets.Int(0).tag(sync=True)
Counter()`,
  tables: `frame = pd.DataFrame({"city": [f"City {i % 7}" for i in range(1000)], "people": np.arange(1000) * 1.5})
poles = pl.DataFrame({"city": [f"City {i % 7}" for i in range(1000)], "people": np.arange(1000) * 1.5})
handle = display(HTML("<b>first</b>"), display_id=True); handle.update(HTML("<b>second</b>"))`,
  leaks: `gc.collect(); print(len(w.widgets.widget._instances))`,
};
const names = Object.keys(cells);
const book = join(dir, "w.ipynb");
writeFileSync(book, JSON.stringify({
  cells: names.map((n) => ({ cell_type: "code", execution_count: null, metadata: {}, outputs: [], source: cells[n] })),
  metadata: {}, nbformat: 4, nbformat_minor: 4,
}));

const server = spawn("cargo", ["run", "-q", "--manifest-path", "core/Cargo.toml", "--example", "devserver", "--", "dist", "1422"], {
  stdio: ["ignore", "pipe", "inherit"],
  env: { ...process.env, XDG_CONFIG_HOME: join(dir, ".config") },
});
await new Promise((ready) => server.stdout.once("data", ready));
const browser = await chromium.launch({ channel: process.env.DEWIM_BROWSER || "chrome" }); // DEWIM_BROWSER=chromium: Playwright's own
const page = await browser.newPage({ viewport: { width: 1300, height: 900 } });
page.setDefaultTimeout(10000);
const problems = [];
page.on("pageerror", (e) => e.message !== "Canceled" && problems.push(e.message));

let failed = 0;
async function check(name, test) {
  try {
    await test();
    console.log(`ok    ${name}`);
  } catch (err) {
    failed++;
    console.log(`::error title=${name}::${String(err.message ?? err).split("\n").slice(0, 4).join(" ").replace(/\x1b\[\d+m/g, "")}`);
  }
}
async function until(what, test) {
  for (let i = 0; i < 600; i++) { // the first import of everything is slow
    if (await test()) return;
    await page.waitForTimeout(100);
  }
  throw new Error(`Timed out waiting for ${what}`);
}
const cell = (name) => page.locator(".notebook-cell").nth(names.indexOf(name));
const outputs = (name) => cell(name).locator(".notebook-main > .notebook-outputs");
async function run(name) {
  const count = cell(name).locator(".notebook-count");
  const before = await count.innerText();
  await cell(name).focus();
  await page.keyboard.press("Control+Enter");
  await until(`cell "${name}"`, async () => { const now = await count.innerText(); return now !== before && /\[\d/.test(now); });
  const text = await outputs(name).innerText();
  if (/^Traceback/m.test(text)) throw new Error(`cell "${name}" failed: ${text.slice(-300)}`);
  return text.trim();
}
const row = (name, label) => cell(name).locator(".widget-row", { has: page.locator(".widget-label", { hasText: label }) });
const equal = (a, b) => { if (a !== b) throw new Error(`${JSON.stringify(a)} instead of ${JSON.stringify(b)}`); };

await page.goto("http://127.0.0.1:1422/");
await page.evaluate((root) => (localStorage.session = JSON.stringify({ root, files: [] })), dir);
await page.reload();
const trust = page.locator("dialog.trust button[value=no]");
await trust.click();
await page.locator(`.files .node[title="${book}"]`).click();
await page.locator(".notebook-cell").first().waitFor();

await check("The packages load", async () => console.log(`      ${await run("setup")}`));

await check("Every control is drawn", async () => {
  await run("all");
  const notes = await cell("all").locator(".notebook-note").allInnerTexts();
  if (notes.length) throw new Error(notes.join(" "));
  await cell("all").locator(".widget-text", { hasText: "in a grid" }).waitFor();
  await cell("all").getByRole("tab", { name: "Second" }).click();
  await cell("all").getByRole("button", { name: "Part" }).waitFor();
});

await check("Controls and Python agree", async () => {
  await run("slider");
  await row("slider", "Speed").locator("input[type=range]").focus();
  for (let i = 0; i < 30; i++) await page.keyboard.press("ArrowRight");
  await until("the linked field", async () => (await row("slider", "Other").locator("input").inputValue()) === "50");
  await row("slider", "Name").locator("input").fill("Zoë");
  await row("slider", "Pick").locator("select").selectOption("Two");
  await row("slider", "Day").locator("input").fill("2024-02-29");
  await cell("slider").locator("input[type=file]").setInputFiles(join(dir, "up.txt"));
  await cell("slider").getByText("(1)").waitFor();
  equal(await run("slider_probe"), "50 Zoë 2 2024-02-29 50 [50] [('up.txt', 'héllo\\n')]");
});

await check("interact shows text, figures and errors", async () => {
  await run("interact");
  const out = cell("interact").locator(".widget-output");
  await out.getByText("aaaaa").waitFor();
  await out.locator("img").waitFor();
  await cell("interact").locator("select").selectOption("b");
  await out.getByText("bbbbb").waitFor();
  await out.locator("img").waitFor(); // the new one, in place of the old one
  await cell("interact").locator("input[type=range]").focus();
  await page.keyboard.press("End");
  await out.getByText("ValueError: too much").waitFor();
  equal(await outputs("interact").locator("> .notebook-error").count(), 0);
});

await check("Buttons call Python, and errors show in the cell", async () => {
  await run("button");
  await cell("button").getByRole("button", { name: "Press" }).click();
  await cell("button").locator(".widget-output", { hasText: "pressed" }).waitFor();
  await cell("button").locator(".notebook-error", { hasText: "KeyError: 'missing'" }).waitFor();
  equal(await run("button_probe"), "pressed 2");
  await cell("button").locator(".widget-output", { hasText: "more" }).waitFor();
});

await check("interactive_output follows its control", async () => {
  await run("output");
  await cell("output").getByText("level 3").waitFor();
  await cell("output").locator("input[type=range]").focus();
  await page.keyboard.press("End");
  await cell("output").getByText("level 5").waitFor();
  equal(await cell("output").getByText(/^level \d/).count(), 1);
});

await check("tqdm.notebook moves while the cell runs", async () => {
  const seen = new Set();
  const watch = setInterval(() => cell("tqdm").locator(".widget-progress").first().getAttribute("aria-valuenow", { timeout: 200 }).then((v) => seen.add(v), () => {}), 40);
  await run("tqdm");
  clearInterval(watch);
  if (seen.size < 5) throw new Error(`only ${seen.size} steps were seen`);
  await cell("tqdm").getByText(/40\/40/).waitFor();
  equal(await cell("tqdm").locator(".widget-progress").count(), 1); // the inner bars are gone
});

await check("Play and jslink", async () => {
  await run("play");
  await cell("play").getByTitle("Play", { exact: true }).click();
  await until("the end", async () => (await row("play", "Shown").locator("[role=progressbar]").getAttribute("aria-valuenow")) === "15");
  await cell("play").getByTitle("Play", { exact: true }).waitFor();
  equal(await run("play_probe"), "15 15");
});

await check("Widgets with their own JavaScript get a note", async () => {
  await run("foreign");
  await cell("foreign").getByText("comes from anywidget").waitFor();
  if ((await page.title()) === "bad") throw new Error("its script ran");
});

await check("The variable table opens pandas and polars tables", async () => {
  await run("tables");
  await outputs("tables").getByText("second").waitFor();
  await page.locator(".notebook-bar").getByRole("button", { name: "Variables" }).click();
  const panel = page.locator(".notebook-vars");
  for (const name of ["frame", "poles"]) {
    await panel.locator(`[data-key="${name}"]`).click();
    await panel.getByText("Rows 1–100 of 1,000").waitFor();
    await panel.getByRole("button", { name: "people" }).click();
    await panel.getByRole("button", { name: "people" }).click();
    const first = panel.locator(".notebook-grid tbody tr").first();
    await until(`${name} sorted`, async () => (await first.innerText()).includes("1498.5"));
    await panel.getByLabel("Filter city").fill("city 3");
    await panel.getByText("filtered from 1,000").waitFor();
    await panel.getByLabel("Filter people").fill("< 30");
    await until(`${name} filtered`, async () => (await panel.locator(".notebook-grid tbody tr").count()) === 3);
    await panel.getByTitle("Back to all variables").click();
  }
});

await check("Running cells again leaves no widgets behind", async () => {
  for (const name of ["slider", "interact", "play"]) await run(name);
  const before = Number(await run("leaks"));
  for (let i = 0; i < 3; i++) for (const name of ["slider", "interact", "play"]) await run(name);
  const after = Number(await run("leaks"));
  if (!(before > 0) || after > before + 2) throw new Error(`${before} widgets became ${after}`);
});

await check("Saved widgets have text for other programs, and for later", async () => {
  await page.keyboard.press("Control+s");
  const view = "application/vnd.jupyter.widget-view+json";
  await until("the save", () => readFileSync(book, "utf8").includes(view));
  const shown = JSON.parse(readFileSync(book, "utf8")).cells.flatMap((c) => c.outputs).filter((o) => o.data?.[view]);
  if (!shown.every((o) => o.data["text/plain"])) throw new Error("some have no text");
  await page.locator(".notebook-bar").getByRole("button", { name: "Restart" }).click();
  await cell("slider").getByText("Run the cell to use it").waitFor();
  equal(await page.locator(".widget").count(), 0);
});

await check("No script errors", async () => {
  if (problems.length) throw new Error([...new Set(problems)].join(" | "));
});

await browser.close();
server.kill();
process.exit(failed ? 1 : 0);
