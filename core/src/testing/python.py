"""Finds and runs Python tests for Dewim, with pytest if it is installed and
unittest if not. Needs only the standard library.

What to do comes as JSON on standard input, or as an argument while debugging:
{"do": "find" | "run", "files": [...], "items": [[file, [name, ...]], ...] | null}.
What it finds goes as lines of JSON to the pipe DEWIM_TEST_FD, or on Windows to the file
with this name (see core/src/testing.rs).
"""

import inspect  # and what it loads, before the project's folder is searched for modules
import json
import os
import re
import sys
import traceback

HERE = os.getcwd()


def say(**message):
    if channel is not None:
        channel.write(json.dumps(message) + "\n")
        channel.flush()


def def_line(function):
    """The line of a function's or class's own name, below its decorators."""
    try:
        lines, first = inspect.getsourcelines(inspect.unwrap(function))
    except (OSError, TypeError, ValueError):
        return None
    for i, line in enumerate(lines):
        if re.match(r"\s*(async\s+def|def|class)\b", line):
            return (first or 1) + i
    return first


def place_in(text, file):
    """The last line of `file` that a traceback names, in Python's or pytest's words."""
    found = None
    for m in re.finditer(r'File "(.+?)", line (\d+)|^(?:E\s+)?(\S.*?):(\d+): ', text, re.M):
        path = os.path.join(HERE, m[1] or m[3])
        if os.path.normpath(path) == file:
            found = [file, int(m[2] or m[4])]
    return found


# ---------- pytest ----------


def split_id(config, nodeid):
    """A test's file and names: "a.py::Class::test_x[1::2]" gives Class, test_x and [1::2]."""
    base, bracket, rest = nodeid.partition("[")
    path, *names = base.split("::")
    if not names:  # the bracket belongs to the file's name
        path, *names = nodeid.split("::")
        bracket = ""
    file = os.path.normpath(os.path.join(str(config.rootpath), path))
    return file, [n for n in names if n != "()"] + ([bracket + rest] if bracket else [])


class Plugin:
    def __init__(self, config=None):
        self.config = config
        self.states = {}

    def pytest_configure(self, config):
        self.config = config

    def pytest_collection_finish(self, session):
        groups = set()
        for item in session.items if session.config.option.collectonly else []:
            file, names = split_id(self.config, item.nodeid)
            for node in item.listchain():
                cls = getattr(node, "cls", None)
                key = (file, node.name)
                if cls is not None and node is not item and key not in groups and node.name in names:
                    groups.add(key)
                    say(file=file, names=names[: names.index(node.name) + 1], line=def_line(cls), group=True)
            path, line, _ = item.reportinfo()
            function = getattr(item, "function", None)
            line = def_line(function) if function else None if line is None else line + 1
            # A test that comes from a base class in another file has no line here.
            here = os.path.normpath(os.path.join(HERE, str(path))) == file
            if names[-1].startswith("[") and (file, *names[:-1]) not in groups:
                groups.add((file, *names[:-1]))
                say(file=file, names=names[:-1], line=line if here else None, group=True)
            say(file=file, names=names, line=line if here else None)

    def pytest_collectreport(self, report):
        if report.failed:
            file, _ = split_id(self.config, report.nodeid)
            text = str(report.longrepr)
            why = [line[1:].strip() for line in text.splitlines() if line.startswith("E ")]
            say(file=file, names=[], state="failed", message="\n".join(why) or text.strip(), at=place_in(text, file))

    def pytest_runtest_logstart(self, nodeid, location):
        file, names = split_id(self.config, nodeid)
        say(file=file, names=names, state="running")

    def pytest_runtest_logreport(self, report):
        file, names = split_id(self.config, report.nodeid)
        state = self.states.setdefault(report.nodeid, {"state": "passed", "message": "", "at": None, "ms": 0})
        state["ms"] += report.duration * 1000
        if report.failed:
            state["state"] = "failed"
            message, at = self.failure(report, file)
            if report.when in ("setup", "teardown"):
                message = f"In the {report.when}: {message}"
            state["message"] = "\n".join(filter(None, [state["message"], message]))
            state["at"] = state["at"] or at
        elif report.skipped and state["state"] == "passed":
            state["state"] = "skipped"
            expected = getattr(report, "wasxfail", None)
            if expected is not None:
                state["message"] = f"Failed, as expected. {expected}".strip()
            elif isinstance(report.longrepr, tuple):
                state["message"] = report.longrepr[2].removeprefix("Skipped: ")
        # Anything else is a crash of the process that ran it.
        if report.when == "teardown" or report.when not in ("setup", "call"):
            say(file=file, names=names, **self.states.pop(report.nodeid))

    @staticmethod
    def failure(report, file):
        why = report.longrepr
        text = str(why)
        crash = getattr(why, "reprcrash", None)
        at = None
        for entry in getattr(getattr(why, "reprtraceback", None), "reprentries", []):
            place = getattr(entry, "reprfileloc", None)
            # The line in the test itself says more than one deep inside a library.
            if place and os.path.normpath(os.path.join(HERE, str(place.path))) == file:
                at = [file, place.lineno]
        if at is None:
            at = place_in(text, file) or (crash and [os.path.normpath(os.path.join(HERE, str(crash.path))), crash.lineno])
        lines = [line for line in text.splitlines() if line.strip()]
        return crash.message if crash else lines[-1] if lines else "It failed without a message.", at


def with_pytest(ask):
    import pytest

    args = []
    if ask["do"] == "find":
        args = ["--collect-only", "-q", "-p", "no:cacheprovider", *ask.get("only", [])]
    elif ask["items"] is not None:
        args = [f"{file}::{'::'.join(names)}".replace("::[", "[") if names else file for file, names in ask["items"]]
    if channel is None:
        import importlib.util

        # The debugger follows only this process, and shows what is printed.
        args = ["-s", *(["-n0"] if importlib.util.find_spec("xdist") else []), *args]
    sys.argv = ["pytest", *args]
    return int(pytest.main(args, plugins=[Plugin()]))


# ---------- unittest ----------


def load(loader, file):
    """The test cases of a file, imported by the name its packages give it."""
    import importlib
    import unittest

    top, name = os.path.split(file[:-3])
    while os.path.isfile(os.path.join(top, "__init__.py")):
        top, package = os.path.split(top)
        name = f"{package}.{name}"
    if top not in sys.path:
        sys.path.insert(0, top)
    module = importlib.import_module(name)
    if os.path.realpath(module.__file__ or "") != os.path.realpath(file):
        raise ImportError(f"{module.__file__} has the same name. Give one of the files another name.")
    todo, out = [loader.loadTestsFromModule(module)], []
    while todo:
        test = todo.pop(0)
        if isinstance(test, unittest.BaseTestSuite):
            todo[:0] = list(test)
        else:
            out.append(test)
    return out


def names_of(test):
    method = getattr(test, "_testMethodName", None)
    return [type(test).__name__, method] if method else [test.id()]


def error_at(error, file):
    """The last line of `file` in an error's traceback, or else the last one of all."""
    if isinstance(error, SyntaxError) and error.filename and error.lineno:
        return [os.path.abspath(error.filename), error.lineno]
    places = [[os.path.abspath(f.filename), f.lineno] for f in traceback.extract_tb(error.__traceback__)]
    places = [p for p in places if f"{os.sep}unittest{os.sep}" not in p[0] and os.path.isfile(p[0])]
    return next((p for p in reversed(places) if p[0] == file), places[-1] if places else None)


def describe(error):
    return f"{type(error).__name__}: {error}".removesuffix(": ")


def with_unittest(ask):
    import time
    import unittest

    loader = unittest.TestLoader()
    find = ask["do"] == "find"
    wanted = {}
    for file, names in ask.get("items") or []:
        wanted.setdefault(file, []).append(names)
    chosen, files = [], {}
    for file in wanted or ask.get("only") or ask["files"]:
        try:
            tests = load(loader, file)
        except (Exception, SystemExit) as e:
            say(file=file, names=[], state="failed", message=describe(e), at=error_at(e, file))
            continue
        seen = set()
        for test in tests:
            names = names_of(test)
            if find:
                method = getattr(type(test), names[-1], None)
                here = lambda what: what is not None and getattr(what, "__module__", None) == type(test).__module__
                if names[0] not in seen and len(names) > 1:
                    seen.add(names[0])
                    say(file=file, names=names[:1], line=def_line(type(test)), group=True)
                say(file=file, names=names, line=def_line(method) if here(method) else None)
            elif not wanted or any(names[: len(w)] == w for w in wanted[file]):
                files[id(test)] = file
                chosen.append(test)
    if find:
        return 0

    class Result(unittest.TextTestResult):
        def startTest(self, test):
            super().startTest(test)
            self.now = {"state": "passed", "message": "", "at": None}
            self.began = time.perf_counter()
            say(file=files.get(id(test), ""), names=names_of(test), state="running")

        def stopTest(self, test):
            super().stopTest(test)
            say(file=files.get(id(test), ""), names=names_of(test), ms=(time.perf_counter() - self.began) * 1000, **self.now)
            self.now = None

        def note(self, test, state, message, error=None):
            """A result of a test, or of the set-up of its class or module, which has no test."""
            now = getattr(self, "now", None)
            if now is None:
                m = re.match(r"(setUp|tearDown)(Class|Module) \((?:.*\.)?(\w+)\)", str(test))
                for file, name in {(files[id(t)], type(t).__name__ if m and m[2] == "Class" else None) for t in chosen
                                   if m and m[3] == (type(t).__name__ if m[2] == "Class" else type(t).__module__.split(".")[-1])}:
                    text = message if state == "skipped" else f"In {m[1]}{m[2]}: {message}"
                    say(file=file, names=[name] if name else [], state=state, message=text, at=error and error_at(error, file))
                return
            if now["state"] != "failed" or state == "failed":
                now["state"] = state
                now["message"] = "\n".join(filter(None, [now["message"], message]))
                now["at"] = now["at"] or (error and error_at(error, files.get(id(test), "")))

        def addError(self, test, err):
            super().addError(test, err)
            self.note(test, "failed", describe(err[1]), err[1])

        def addFailure(self, test, err):
            super().addFailure(test, err)
            self.note(test, "failed", describe(err[1]), err[1])

        def addSubTest(self, test, subtest, err):
            super().addSubTest(test, subtest, err)
            if err is not None:
                about = subtest._subDescription()
                files.setdefault(id(subtest), files.get(id(test), ""))
                self.note(test, "failed", f"{about} {describe(err[1])}", err[1])

        def addSkip(self, test, reason):
            super().addSkip(test, reason)
            self.note(test, "skipped", reason)

        def addExpectedFailure(self, test, err):
            super().addExpectedFailure(test, err)
            self.note(test, "skipped", "Failed, as expected.")

        def addUnexpectedSuccess(self, test):
            super().addUnexpectedSuccess(test)
            self.note(test, "failed", "It passed, but was expected to fail.")

    runner = unittest.TextTestRunner(resultclass=Result, verbosity=2)
    return 0 if runner.run(unittest.TestSuite(chosen)).wasSuccessful() else 1


def main():
    global channel
    import importlib.util

    if len(sys.argv) > 1:
        channel, ask = None, json.loads(sys.argv[1])
    else:
        where = os.environ.pop("DEWIM_TEST_FD")
        channel = os.fdopen(int(where), "w", encoding="utf-8") if where.isdigit() else open(where, "a", encoding="utf-8")
        ask = json.loads(sys.stdin.buffer.read())
    if os.name == "nt":  # Dewim writes paths with /, and Python compares them as text
        for key in ("files", "only"):
            ask[key] = [os.path.normpath(file) for file in ask.get(key) or []]
        ask["items"] = ask.get("items") and [[os.path.normpath(file), names] for file, names in ask["items"]]
    # As with "python -m": the project's folder comes first.
    if HERE not in sys.path:
        sys.path.insert(0, HERE)
    sys.exit(with_pytest(ask) if importlib.util.find_spec("pytest") else with_unittest(ask))


main()
