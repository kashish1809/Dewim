"""Dewim's debugger for Python. Needs only the standard library.

Speaks the Debug Adapter Protocol on stdin and stdout (see core/src/debug.rs),
and runs the program in this same process under bdb. The program's output
reaches the client as output events, and its input comes from "dewimInput"
requests. Started as: python -c BOOT, with this file's text first on stdin.
"""

import sys

STARTED_WITH = set(sys.modules)

import bdb
import builtins
import codecs
import json
import linecache
import os
import queue
import re
import reprlib
import select
import threading
import time
import tokenize
import traceback

ME = "<dewim-debug>"
WINDOWS = os.name == "nt"
MAX_CHILDREN = 300
RUNNERS = re.compile(r"[\\/](_pytest|pytest|pluggy|unittest)[\\/]|^<frozen")

# ---------- The channel to the client ----------

# The program gets fds 0, 1 and 2; the protocol keeps copies of the originals.
_in = os.fdopen(os.dup(0), "rb", buffering=0)
_out = os.fdopen(os.dup(1), "wb", buffering=0)
_send_lock = threading.Lock()
_seq = 0


def send(msg):
    global _seq
    with _send_lock:
        _seq += 1
        msg["seq"] = _seq
        body = json.dumps(msg).encode()
        data = b"Content-Length: %d\r\n\r\n" % len(body) + body
        while data:
            data = data[_out.write(data):]


def event(name, body=None):
    send({"type": "event", "event": name, "body": body or {}})


def respond(req, body=None, error=None):
    msg = {"type": "response", "request_seq": req["seq"], "command": req["command"], "success": error is None}
    if error is not None:
        msg["message"] = error
    if body is not None:
        msg["body"] = body
    send(msg)


def read():
    """The next message, or None at the end of input."""
    head = b""
    while not head.endswith(b"\r\n\r\n"):
        c = _in.read(1)
        if not c:
            return None
        head += c
    length = 0
    for line in head.decode("ascii", "replace").split("\r\n"):
        name, _, value = line.partition(":")
        if name.strip().lower() == "content-length":
            length = int(value)
    body = b""
    while len(body) < length:
        chunk = _in.read(length - len(body))
        if not chunk:
            return None
        body += chunk
    return json.loads(body)


# ---------- The program's input and output ----------


def _pipe_to(fd):
    r, w = os.pipe()
    os.dup2(w, fd)
    os.close(w)
    if not WINDOWS:
        os.set_blocking(r, False)
    return r


_outputs = {_pipe_to(1): "stdout", _pipe_to(2): "stderr"}
_decoders = {fd: codecs.getincrementaldecoder("utf-8")("replace") for fd in _outputs}
_input_r, _input_w = os.pipe()
os.dup2(_input_r, 0)
os.close(_input_r)
sys.stdin = open(0, encoding="utf-8", errors="replace", closefd=False)
sys.stdout = open(1, "w", buffering=1, encoding="utf-8", errors="backslashreplace", newline="\n", closefd=False)
sys.stderr = open(2, "w", buffering=1, encoding="utf-8", errors="backslashreplace", newline="\n", closefd=False)
_drain_lock = threading.Lock()


class Follower:
    """Sends what comes out of a pipe, on Windows, where nothing tells whether a pipe is empty. So a
    thread waits for more, and a mark written into the pipe shows when it has read all before it."""

    def __init__(self, pipe, into, category):
        self.pipe, self.into, self.category = pipe, into, category
        self.mark, self.seen = b"\0dewim-" + os.urandom(8).hex().encode() + b"\0", threading.Event()
        threading.Thread(target=self.follow, daemon=True).start()

    def follow(self):
        rest = b""
        while data := os.read(self.pipe, 65536):
            data, rest = rest + data, b""
            marked = self.mark in data
            if marked:
                data = data.replace(self.mark, b"")
            else:
                # Half a mark or half a line end waits for the rest of it.
                cut = data.rfind(b"\0")
                if 0 <= cut and len(data) - cut < len(self.mark):
                    data, rest = data[:cut], data[cut:]
                elif data.endswith(b"\r"):
                    data, rest = data[:-1], b"\r"
            text = _decoders[self.pipe].decode(data).replace("\r\n", "\n")
            if text:
                event("output", {"category": self.category, "output": text})
            if marked:
                self.seen.set()

    def drain(self):
        self.seen.clear()
        try:
            os.write(self.into, self.mark)
        except OSError:  # the program has closed it
            return
        self.seen.wait(2)


_followers = [Follower(pipe, into, category) for into, (pipe, category) in enumerate(_outputs.items(), 1)] if WINDOWS else []


def flush():
    for f in (sys.stdout, sys.stderr):
        try:
            f.flush()
        except Exception:
            pass


def drain():
    """Send all output so far, so that it arrives before what follows it."""
    flush()
    with _drain_lock:
        if WINDOWS:
            for follower in _followers:
                follower.drain()
            return
        for fd, category in _outputs.items():
            data = b""
            while True:
                try:
                    chunk = os.read(fd, 65536)
                except BlockingIOError:
                    break
                if not chunk:
                    break
                data += chunk
            text = _decoders[fd].decode(data)
            if text:
                event("output", {"category": category, "output": text})


def pump():
    while WINDOWS:
        time.sleep(0.2)
        flush()
    while True:
        try:
            select.select(list(_outputs), [], [], 0.2)
        except OSError:
            return
        drain()


# ---------- Showing values ----------

_repr = reprlib.Repr()
_repr.maxstring = 200
_repr.maxother = 200
_repr.maxlong = 200


def show(value):
    try:
        return _repr.repr(value)
    except Exception as e:
        return f"<{type(value).__name__}: repr failed: {e}>"


def children(value):
    """(name, child) pairs of something that can be opened, or None."""
    try:
        if isinstance(value, dict) or type(value).__name__ == "FrameLocalsProxy":
            return [(k if isinstance(k, str) else show(k), v) for k, v in list(value.items())[:MAX_CHILDREN]]
        if isinstance(value, (list, tuple)):
            return [(str(i), v) for i, v in enumerate(value[:MAX_CHILDREN])]
        if isinstance(value, (set, frozenset)):
            return [(str(i), v) for i, v in enumerate(list(value)[:MAX_CHILDREN])]
        if isinstance(value, (str, bytes, int, float, complex, bool, type(None))):
            return None
        attrs = getattr(value, "__dict__", None)
        if isinstance(attrs, dict) or type(attrs).__name__ == "mappingproxy":
            return [(k, v) for k, v in list(attrs.items())[:MAX_CHILDREN] if not (k.startswith("__") and k.endswith("__"))]
    except Exception:
        pass
    return None


# ---------- Breakpoints ----------


class Point:
    """A breakpoint, with what decides whether it stops the program."""

    def __init__(self, asked, old=None):
        self.asked = asked
        self.condition = (asked.get("condition") or "").strip()
        self.code = compile(self.condition, "<condition>", "eval") if self.condition else None
        try:
            self.first = int(asked.get("hitCondition") or 1)
        except ValueError:
            raise ValueError("The hit count isn't a whole number.") from None
        # Every second part is an expression.
        self.message = re.split("{(.*?)}", asked["logMessage"]) if asked.get("logMessage") else None
        # Setting the breakpoints of a file again doesn't start the count again.
        self.hits = old.hits if old else 0
        self.problem = None

    def hit(self, frame):
        """Whether to stop here. Writes the message of a log point."""
        self.problem = None
        if self.code:
            try:
                if not eval(self.code, frame.f_globals, frame.f_locals):
                    return False
            except Exception as e:
                # Stopping shows what is wrong; going on would hide it.
                self.problem = f"The condition \"{self.condition}\" failed: {type(e).__name__}: {e}"
                return True
        self.hits += 1
        if self.hits < self.first:
            return False
        if self.message is None:
            return True
        text = "".join(self.value(part, frame) if i % 2 else part for i, part in enumerate(self.message))
        drain()
        event("output", {"category": "console", "output": text + "\n"})
        return False

    @staticmethod
    def value(expression, frame):
        try:
            value = eval(expression.strip(), frame.f_globals, frame.f_locals)
            return value if isinstance(value, str) else show(value)
        except Exception as e:
            return f"<{type(e).__name__}: {e}>"


# ---------- The debugger ----------


class Debugger(bdb.Bdb):
    def __init__(self):
        super().__init__()
        self.main = None
        self.stop_on_entry = False
        self.waiting = True
        self.started = False
        self.stopped = False
        self.pause_asked = False
        self.frames = []
        self.refs = {}
        self.requests = queue.Queue()
        self.pending = None
        self.pending_lock = threading.Lock()
        self.points = {}
        self.point = None

    # Breakpoints arrive on the reader thread; the program's thread applies them.

    def want(self, args):
        path = self.canonic(os.path.abspath(args.get("source", {}).get("path", "")))
        wanted, answer = {}, []
        linecache.checkcache(path)
        for b in args.get("breakpoints", []):
            line = int(b["line"])
            problem = None
            if not linecache.getline(path, line).strip():
                problem = "There's no code on this line."
            else:
                try:
                    wanted[line] = Point(b, self.points.get((path, line)))
                except SyntaxError as e:
                    problem = f"The condition isn't valid Python: {e.msg}"
                except ValueError as e:
                    problem = str(e)
            answer.append({"verified": not problem, "line": line, **({"message": problem} if problem else {})})
        with self.pending_lock:
            if self.pending is None:
                self.pending = {}
            self.pending[path] = wanted
        # A function that runs already is only followed if its file had a breakpoint when it was called.
        if self.started and not self.stopped:
            frame = sys._current_frames().get(threading.main_thread().ident)
            while frame is not None:
                if self.canonic(frame.f_code.co_filename) == path:
                    frame.f_trace = self.trace_dispatch
                frame = frame.f_back
        return answer

    def apply_pending(self, frame=None):
        with self.pending_lock:
            pending, self.pending = self.pending, None
        for path, wanted in (pending or {}).items():
            self.clear_all_file_breaks(path)
            self.points = {at: p for at, p in self.points.items() if at[0] != path}
            for line, point in wanted.items():
                self.set_break(path, line)
                self.points[path, line] = point
        while frame is not None and frame is not self.botframe:
            if self.break_anywhere(frame):
                frame.f_trace = self.trace_dispatch
            frame = frame.f_back

    def trace_dispatch(self, frame, event_name, arg):
        if self.pending is not None:
            self.apply_pending(frame)
        return super().trace_dispatch(frame, event_name, arg)

    def dispatch_line(self, frame):
        # Looked at on every pass, so that counts and messages are right while stepping too.
        point = self.points.get((self.canonic(frame.f_code.co_filename), frame.f_lineno))
        self.point = point if point and point.hit(frame) else None
        return super().dispatch_line(frame)

    def break_here(self, frame):
        return self.point is not None

    def set_continue(self):
        # Unlike bdb's, keeps tracing on, so breakpoints added later still work.
        self._set_stopinfo(self.botframe, None, -1)

    def ask_pause(self):
        self.pause_asked = True
        self._set_stopinfo(None, None)

    def user_line(self, frame):
        filename = frame.f_code.co_filename
        if filename.startswith("<dewim") and not (self.waiting and filename == self.main):
            return
        reason = "step"
        if self.waiting:
            if self.canonic(filename) != self.main or frame.f_lineno <= 0:
                return
            self.waiting = False
            if not self.stop_on_entry and not self.point:
                self.set_continue()
                return
            reason = "entry"
        if self.pause_asked:
            reason = "pause"
        elif self.point:
            reason = "breakpoint"
            if self.point.problem:
                event("output", {"category": "stderr", "output": self.point.problem + "\n"})
        self.pause_asked = False
        self.interaction(self.stack_of(frame), reason)

    def stack_of(self, frame):
        out = []
        while frame is not None and frame is not self.botframe:
            if not frame.f_code.co_filename.startswith("<dewim"):
                out.append((frame, frame.f_lineno))
            frame = frame.f_back
        # Below a test is only what runs the tests.
        while self.main == "<dewim-test>" and len(out) > 1 and RUNNERS.search(out[-1][0].f_code.co_filename):
            out.pop()
        return out

    def interaction(self, frames, reason, text=None, post_mortem=False):
        """Wait for the client while the program is paused at frames[0]."""
        drain()
        self.frames = frames
        self.refs = {}
        self.stopped = True
        body = {"reason": reason, "threadId": 1, "allThreadsStopped": True}
        if text:
            body["text"] = body["description"] = text
        event("stopped", body)
        top = frames[0][0]
        while True:
            req = self.requests.get()
            cmd = req["command"]
            args = req.get("arguments") or {}
            resume = {"continue": self.set_continue, "next": lambda: self.set_next(top),
                      "stepIn": self.set_step, "stepOut": lambda: self.set_return(top)}.get(cmd)
            if resume:
                if not post_mortem:
                    resume()
                self.stopped = False
                self.frames, self.refs = [], {}
                respond(req, {"allThreadsContinued": True} if cmd == "continue" else None)
                return
            try:
                respond(req, self.answer(cmd, args))
            except Exception as e:
                respond(req, error=str(e) or type(e).__name__)

    def answer(self, cmd, args):
        if cmd == "stackTrace":
            frames = []
            for i, (frame, line) in enumerate(self.frames):
                code = frame.f_code
                name = getattr(code, "co_qualname", code.co_name)
                item = {"id": i + 1, "name": "module" if name == "<module>" else name, "line": line, "column": 1}
                if not code.co_filename.startswith("<"):
                    path = code.co_filename.replace("\\", "/") if WINDOWS else code.co_filename
                    item["source"] = {"path": path, "name": os.path.basename(path)}
                else:
                    item["presentationHint"] = "subtle"
                frames.append(item)
            return {"stackFrames": frames, "totalFrames": len(frames)}
        if cmd == "scopes":
            frame = self.frame(args.get("frameId"))
            scopes = []
            if frame.f_code.co_name != "<module>":
                scopes.append({"name": "Locals", "variablesReference": self.ref(frame.f_locals), "expensive": False})
            g = {k: v for k, v in frame.f_globals.items() if not (k.startswith("__") and k.endswith("__"))}
            scopes.append({"name": "Globals", "variablesReference": self.ref(g), "expensive": False})
            return {"scopes": scopes}
        if cmd == "variables":
            value = self.refs.get(args.get("variablesReference"))
            return {"variables": [self.variable(name, v) for name, v in (children(value) or [])]}
        if cmd == "evaluate":
            return self.evaluate(args)
        raise ValueError(f"Dewim's Python debugger doesn't support {cmd}.")

    def frame(self, frame_id):
        if not self.frames:
            raise ValueError("The program is running.")
        index = (frame_id or 1) - 1
        if not 0 <= index < len(self.frames):
            raise ValueError("That frame is gone.")
        return self.frames[index][0]

    def ref(self, value):
        n = len(self.refs) + 1
        self.refs[n] = value
        return n

    def variable(self, name, value):
        return {"name": name, "value": show(value), "type": type(value).__name__,
                "variablesReference": self.ref(value) if children(value) else 0}

    def evaluate(self, args):
        frame = self.frame(args.get("frameId"))
        text = args.get("expression", "")
        try:
            code = compile(text, "<console>", "eval")
        except SyntaxError:
            if args.get("context") != "repl":
                raise
            exec(compile(text, "<console>", "exec"), frame.f_globals, frame.f_locals)
            drain()
            return {"result": "", "variablesReference": 0}
        value = eval(code, frame.f_globals, frame.f_locals)
        drain()
        if value is None and args.get("context") == "repl":
            return {"result": "", "variablesReference": 0}  # as Python's own prompt shows it
        v = self.variable("", value)
        return {"result": v["value"], "type": v["type"], "variablesReference": v["variablesReference"]}


dbg = Debugger()
# Asked on the program's thread; any other request is answered by the reader.
ON_MAIN = {"initialize", "launch", "configurationDone", "stackTrace", "scopes", "variables",
           "evaluate", "continue", "next", "stepIn", "stepOut"}
CAPABILITIES = {"supportsConfigurationDoneRequest": True, "supportsConditionalBreakpoints": True,
                "supportsHitConditionalBreakpoints": True, "supportsLogPoints": True,
                "supportsEvaluateForHovers": True, "supportsTerminateRequest": True}


def reader():
    while True:
        msg = read()
        if msg is None:
            os._exit(0)
        if msg.get("type") != "request":
            continue
        cmd = msg["command"]
        args = msg.get("arguments") or {}
        try:
            if cmd == "setBreakpoints":
                respond(msg, {"breakpoints": dbg.want(args)})
            elif cmd == "threads":
                respond(msg, {"threads": [{"id": 1, "name": "MainThread"}]})
            elif cmd == "pause":
                dbg.ask_pause()
                respond(msg)
            elif cmd == "dewimInput":
                os.write(_input_w, args.get("text", "").encode())
                respond(msg)
            elif cmd in ("disconnect", "terminate"):
                drain()
                respond(msg)
                event("terminated")
                os._exit(0)
            elif cmd in ON_MAIN:
                if dbg.started and not dbg.stopped:
                    if cmd == "continue":
                        respond(msg, {"allThreadsContinued": True})
                    else:
                        respond(msg, error="The program is running.")
                else:
                    dbg.requests.put(msg)
            else:
                respond(msg, error=f"Dewim's Python debugger doesn't support {cmd}.")
        except Exception as e:
            respond(msg, error=str(e) or type(e).__name__)


def handshake():
    """Answer the client until it has set breakpoints; returns the launch arguments."""
    launch = {}
    while True:
        req = dbg.requests.get()
        cmd = req["command"]
        if cmd == "initialize":
            respond(req, CAPABILITIES)
        elif cmd == "launch":
            launch = req.get("arguments") or {}
            respond(req)
            event("initialized")
        elif cmd == "configurationDone":
            respond(req)
            return launch
        else:
            respond(req, error="The program hasn't started yet.")


def main():
    threading.Thread(target=reader, daemon=True).start()
    threading.Thread(target=pump, daemon=True).start()
    launch = handshake()
    if launch.get("cwd"):
        os.chdir(launch["cwd"])
    if launch.get("code"):  # Dewim's own code, which runs a test
        path, source = "<dewim-test>", launch["code"]
    else:
        path = os.path.abspath(launch["program"])
        with tokenize.open(path) as f:
            source = f.read()

    # As if run with "python path": the program owns __main__.
    import __main__
    __main__.__dict__.clear()
    __main__.__dict__.update({"__name__": "__main__", "__file__": path, "__builtins__": builtins,
                              "__spec__": None, "__package__": None, "__loader__": None})
    sys.argv = [path, *launch.get("args", [])]
    folder = os.path.dirname(path)
    sys.path.insert(0, folder)
    # The program gets its own queue.py, for example, not the one loaded for the debugger.
    for name in set(sys.modules) - STARTED_WITH:
        if os.path.isfile(os.path.join(folder, f"{name}.py")):
            del sys.modules[name]
    dbg.main = dbg.canonic(path)
    dbg.stop_on_entry = bool(launch.get("stopOnEntry"))
    dbg.apply_pending()
    code = 0
    try:
        program = compile(source, path, "exec")
        dbg.started = True
        dbg.run(program, __main__.__dict__)
    except SystemExit as e:
        code = e.code if isinstance(e.code, int) else (0 if e.code is None else 1)
        if not isinstance(e.code, (int, type(None))):
            print(e.code, file=sys.stderr)
    except BaseException as e:
        sys.settrace(None)
        tb = e.__traceback__
        frames = []
        while tb is not None:
            name = tb.tb_frame.f_code.co_filename
            if not name.startswith("<dewim") and name != bdb.__file__:
                frames.append((tb.tb_frame, tb.tb_lineno))
            tb = tb.tb_next
        text = "".join(traceback.format_exception_only(type(e), e)).strip()
        if frames:
            dbg.started = True
            dbg.interaction(frames[::-1], "exception", text, post_mortem=True)
        shown = traceback.TracebackException.from_exception(e)
        shown.stack = traceback.StackSummary.from_list(
            [f for f in shown.stack if not f.filename.startswith("<dewim") and f.filename != bdb.__file__])
        sys.stderr.write("".join(shown.format()))
        code = 1
    sys.settrace(None)
    try:
        import atexit
        atexit._run_exitfuncs()
    except Exception:
        pass
    drain()
    event("exited", {"exitCode": code})
    event("terminated")
    os._exit(code)


main()
