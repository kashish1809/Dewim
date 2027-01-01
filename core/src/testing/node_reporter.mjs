// A reporter for Node's own test runner that tells Dewim how each test went, as
// lines of JSON to the pipe DEWIM_TEST_FD, or on Windows to the file with this name
// (see core/src/testing.rs).
import { appendFileSync } from "node:fs";
import { resolve } from "node:path";

const place = process.env.DEWIM_TEST_FD;
const to = /^\d+$/.test(place) ? Number(place) : place;
const say = (message) => appendFileSync(to, `${JSON.stringify(message)}\n`);

export default async function* (events) {
  const open = new Map(); // by file, the names of the tests that are open, from the outside in
  const errors = new Map(); // by file, what it wrote to standard error
  for await (const { type, data } of events) {
    if (!data?.file) continue;
    const file = resolve(data.file);
    if (type === "test:stderr") errors.set(file, ((errors.get(file) ?? "") + data.message).slice(-20000));
    if (!/^test:(start|pass|fail)$/.test(type)) continue;
    const names = open.get(file) ?? [];
    open.set(file, names);
    names.length = Math.min(names.length, data.nesting);
    names[data.nesting] = data.name;
    const error = data.details?.error;
    // A file that couldn't be loaded, or that crashed, is reported as a test with its name.
    const whole = data.nesting === 0 && resolve(data.name) === file;
    const about = { file, names: whole ? [] : [...names], line: data.line };
    if (type === "test:start") {
      if (!whole) say({ ...about, state: "running" });
      continue;
    }
    if (whole && type === "test:pass") continue;
    const cause = error?.cause;
    const inside = error?.failureType === "subtestsFailed";
    say({
      ...about,
      state: type === "test:fail" ? "failed" : data.skip !== undefined || data.todo !== undefined ? "skipped" : "passed",
      ms: data.details?.duration_ms,
      message: whole ? errors.get(file) || String(cause ?? error)
        : inside ? ""
        : error ? String(cause?.message ?? cause ?? error.message)
        : typeof data.skip === "string" ? data.skip : "",
      stack: whole ? errors.get(file) : inside ? "" : String(cause?.stack ?? ""),
    });
  }
  yield "";
}
