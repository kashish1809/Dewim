// Opens a folder on "another computer" with the real ssh and sshfs: another user on this one.
//   npm run build && node tests/ssh.mjs far@localhost
// Needs a key that signs in there, sudo without a password, and git, python3 and ripgrep.
// If the computer isn't in known_hosts yet, the test answers ssh's question in the terminal.
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const host = process.argv[2] ?? "far@localhost";
const user = host.split("@")[0];
const PORT = 1421;
const ssh = (script) => execFileSync("sudo", ["-u", user, "-H", "sh", "-c", script], { encoding: "utf8", cwd: "/" });
const project = `${ssh('printf %s "$HOME"')}/it's a project`;
const quoted = `'${project.replaceAll("'", "'\\''")}'`;
ssh(`mkdir -p ${quoted} && cd ${quoted} && printf 'one\\n' > a.txt && printf 'import getpass, os\\nprint("run by", getpass.getuser(), os.getcwd())\\n' > run.py &&
  git init -q -b main . && git add -A && git -c user.name=t -c user.email=t@example.com commit -qm first`);
const read = (name) => ssh(`cat ${quoted}/${name}`);

const dir = mkdtempSync(join(tmpdir(), "dewim-ssh-"));
const runtime = join(realpathSync(dir), "run");
mkdirSync(runtime, { mode: 0o700 });
const mount = join(runtime, "dewim/ssh", host, "fs");
const mounted = () => readFileSync("/proc/self/mountinfo", "utf8").includes(` ${mount} `);

const server = spawn("cargo", ["run", "-q", "--manifest-path", "core/Cargo.toml", "--example", "devserver", "--", "dist", String(PORT)], {
  stdio: ["ignore", "pipe", "inherit"],
  env: { ...process.env, XDG_CONFIG_HOME: join(dir, "config"), XDG_STATE_HOME: join(dir, "state"), XDG_RUNTIME_DIR: runtime },
});
await new Promise((ready) => server.stdout.once("data", ready));

const browser = await chromium.launch({ channel: process.env.DEWIM_BROWSER || "chrome" }); // DEWIM_BROWSER=chromium: Playwright's own
const page = await browser.newPage({ viewport: { width: 1300, height: 800 } });
page.setDefaultTimeout(20000);

let failed = 0;
async function check(name, run) {
  try {
    await run();
    console.log(`ok    ${name}`);
  } catch (err) {
    failed++;
    const text = String(err.message ?? err).split("\n").slice(0, 4).join(" ").replace(/\x1b\[\d+m/g, "");
    const toasts = (await page.locator(".toast").allInnerTexts()).join(" | ");
    console.log(`::error title=${name}::${text} ${toasts}`);
    writeFileSync(`ssh-${failed}.png`, await page.screenshot());
  }
}
async function until(what, test, seconds = 20) {
  for (let i = 0; i < seconds * 10; i++) {
    if (await test()) return;
    await page.waitForTimeout(100);
  }
  throw new Error(`Timed out waiting for ${what}`);
}
const command = async (title) => {
  await page.keyboard.press("Control+Shift+p");
  await page.keyboard.type(title);
  await page.keyboard.press("Enter");
};
const terminal = async () => (await page.locator(".terminal-screen:visible .xterm-rows").innerText().catch(() => "")).replaceAll("\u00a0", " ");
const node = (name) => page.locator(".files .node", { has: page.getByText(name, { exact: true }) });
const remote = page.locator("#status-remote");

await page.goto(`http://127.0.0.1:${PORT}/`);

await check("Connects, and chooses a folder", async () => {
  await page.locator("#welcome").getByRole("button", { name: "Open folder over SSH" }).click();
  await page.locator("dialog input").fill(host);
  await page.keyboard.press("Enter");
  const row = page.locator("dialog .row", { hasText: "it's a project" });
  await until("the folders", async () => (await row.count()) || (await terminal()).includes("continue connecting"), 60);
  if (!(await row.count())) {
    await page.locator(".terminal-screen:visible .xterm-screen").click();
    await page.keyboard.type("yes\n");
  }
  await row.click();
  await until("the folder's path", async () => (await page.locator("dialog input").inputValue()) === project);
  await page.keyboard.press("Enter");
  await page.locator("dialog.trust button[value=yes]").click();
  await node("a.txt").waitFor();
  if (!mounted()) throw new Error("nothing is mounted");
});

await check("Edits and saves", async () => {
  await node("a.txt").click();
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("two");
  await page.keyboard.press("Control+s");
  await until("the save", () => read("a.txt").includes("two"));
});

await check("Git sees the change", async () => {
  await page.locator("#rail button[title=Git]").click();
  await page.locator("#side-body:visible", { hasText: "a.txt" }).waitFor();
  await page.locator("#status-branch", { hasText: "main" }).waitFor();
  await page.locator("#rail button[title=Files]").click();
});

await check("The terminal opens there", async () => {
  await command("new terminal");
  await page.locator(".terminal-screen:visible .xterm-screen").click();
  await page.waitForTimeout(1500);
  await page.keyboard.type("clear; whoami; hostname; pwd\n");
  await until("its output", async () => new RegExp(`(^|\\n)\\s*${user}\\s`).test(await terminal()) && (await terminal()).includes(project));
});

await check("F5 runs there", async () => {
  await node("run.py").click();
  await page.locator(".tab.active", { hasText: "run.py" }).waitFor();
  await page.keyboard.press("F5");
  await until("its output", async () => (await terminal()).includes(`run by ${user} ${project}`));
  await page.locator(".run-result", { hasText: "Finished" }).waitFor();
});

await check("Searches there", async () => {
  await page.keyboard.press("Control+Shift+f");
  await page.locator("#side-body input:visible").first().fill("getuser");
  await page.keyboard.press("Enter");
  await page.locator("#side-body :visible", { hasText: "run.py" }).first().waitFor();
  await page.locator("#rail button[title=Files]").click();
});

await check("Runs no program of a plugin or a test here", async () => {
  for (const cmd of ["plugins.run", "testing.run"]) {
    const answer = await page.evaluate(([cmd, root]) =>
      fetch("/call", { method: "POST", headers: { "X-Dewim": "1" }, body: JSON.stringify({ cmd, args: { root, id: "x", program: "id" } }) }).then((r) => r.text()), [cmd, mount + project]);
    if (!answer.includes("only in folders on this computer")) throw new Error(`${cmd}: ${answer}`);
  }
});

await check("Changes made there show up", async () => {
  await node("a.txt").click();
  ssh(`cd ${quoted} && echo 'from there' > a.txt && echo > new.txt`);
  await node("new.txt").waitFor({ timeout: 30000 });
  await page.locator("#editor .view-line", { hasText: "from there" }).waitFor();
});

await check("Reconnects after the connection is cut", async () => {
  // Every sshd process of that user, so the shared connection too.
  execFileSync("sudo", ["sh", "-c", 'pkill -KILL -u "$1" sshd || pkill -KILL -f "^sshd.*: $1"', "sh", user]);
  await page.waitForTimeout(2000);
  await until("the connection", async () => (await remote.innerText()).trim() === host, 60);
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("after");
  await until("a save", async () => {
    await page.keyboard.press("Control+s");
    await page.waitForTimeout(1000);
    return read("a.txt").includes("after");
  });
});

await check("Disconnecting unmounts", async () => {
  await remote.click();
  await page.getByRole("menuitem", { name: "Disconnect" }).click();
  await page.locator("#status-remote", { hasText: "not connected" }).waitFor();
  await until("the unmount", () => !mounted());
});

await browser.close();
server.kill();
process.exit(failed ? 1 : 0);
