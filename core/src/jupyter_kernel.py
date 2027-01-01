# Dewim's notebook kernel: runs cells with only the standard library. The
# variable table is in jupyter_vars.py and widgets are in jupyter_widgets.py;
# jupyter.rs runs all three as one program.
# Requests and replies are JSON lines on private copies of fds 0 and 1; the
# public fds are replaced, so nothing a cell prints can corrupt the protocol.
import sys
sys.path[:] = [p for p in sys.path if p]  # don't import our own modules from the notebook's folder
import ast, asyncio, base64, builtins, contextlib, gc, inspect, io, json, linecache, math, numbers, os, queue
import shlex, signal, subprocess, threading, time, traceback, types, warnings

TEXT_CAP = 2_000_000    # characters of text output per cell
DATA_CAP = 20_000_000   # characters of one rich output (images, HTML)
FLAGS = ast.PyCF_ALLOW_TOP_LEVEL_AWAIT
WINDOWS = os.name == "nt"

requests = os.fdopen(os.dup(0), "r", encoding="utf-8")
reply_fd = os.dup(1)
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
if WINDOWS:
    # This program has a console without a window, which it shares with the programs that cells start.
    # They write UTF-8 then, and get its Ctrl+C, also if whatever started Dewim had turned that off.
    import ctypes
    console = ctypes.WinDLL("kernel32")
    console.SetConsoleCP(65001)
    console.SetConsoleOutputCP(65001)
    console.SetConsoleCtrlHandler(None, False)
else:
    os.setsid()  # own process group, so an interrupt also reaches child programs


def plain(obj):
    """What JSON doesn't know, as something it does."""
    if isinstance(obj, numbers.Integral):
        return int(obj)
    if isinstance(obj, numbers.Real):
        return float(obj)
    if isinstance(obj, (bytes, bytearray, memoryview)):
        return base64.b64encode(obj).decode()
    if hasattr(obj, "isoformat"):
        return obj.isoformat()
    if hasattr(obj, "tolist"):
        return obj.tolist()
    if hasattr(obj, "__iter__"):
        return list(obj)
    raise TypeError(f"{type(obj).__name__} can't be sent to the notebook")


def finite(obj):
    """JSON has no NaN or infinity."""
    if isinstance(obj, dict):
        return {k: finite(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple)):
        return [finite(v) for v in obj]
    return None if isinstance(obj, numbers.Real) and not math.isfinite(obj) else obj


def dumps(obj):
    try:
        return json.dumps(obj, default=plain, allow_nan=False)
    except ValueError:
        return json.dumps(finite(obj), default=plain, allow_nan=False)


class Sender:
    """Sends events, joining small prints and quick widget updates into one message."""

    def __init__(self):
        self.lock = threading.RLock()
        self.cell, self.name, self.parts = "", None, []
        self.size = self.used = 0
        self.into = []     # the Output widgets that take the output now, the innermost last
        self.states = {}   # changed widgets that weren't sent yet: comm id -> name -> JSON
        self.waiting, self.writing = [], False
        self.busy = self.pending = False  # Ctrl+C must not cut a message in half

    def start(self, cell):
        self.cell, self.used, self.into = cell, 0, []

    @property
    def place(self):
        return self.into[-1] if self.into else places.setdefault(self.cell.split(":")[0], Place())

    def send(self, msg):
        main = threading.current_thread() is threading.main_thread()
        outer = main and not self.busy
        if outer:
            self.busy = True
        try:
            line = msg if isinstance(msg, str) else dumps(msg)
            with self.lock:
                self.waiting.append((line + "\n").encode())
                # Python may throw away a widget while a line is being written, and the
                # widget says so from right here: its line waits for the end of this one.
                if not self.writing:
                    self.writing = True
                    try:
                        while self.waiting:
                            data = self.waiting.pop(0)
                            while data:
                                data = data[os.write(reply_fd, data):]
                    finally:
                        self.writing = False
        finally:
            if outer:
                self.busy = False
        if outer and self.pending:
            self.pending = False
            raise KeyboardInterrupt

    def output(self, out):
        self.flush()
        self.show(out)

    def show(self, out):
        place = self.place
        old, clear, msg = place.old, place.wait, {"event": "output", "cell": self.cell, "output": out}
        if clear:
            msg["clear"] = True
            place.cleared()
        if place.comm:
            msg["to"] = place.comm.comm_id
            if out["output_type"] != "update_display_data":
                place.add(out)
        self.send(msg)  # before `old` is let go of, so nothing disappears too early

    def clear(self, wait):
        self.flush()
        place = self.place
        place.clear(wait)
        self.used = 0
        if not wait:
            self.send({"event": "clear", "cell": self.cell, "to": place.comm and place.comm.comm_id})

    def update(self, comm_id, state):
        """Changes of a widget, sent with the next flush."""
        state = {k: dumps(v) for k, v in state.items()}
        with self.lock:
            self.states.setdefault(comm_id, {}).update(state)

    def stream(self, name, text):
        if not text:
            return
        with self.lock:
            if self.used >= TEXT_CAP:
                return
            self.used += len(text)
            if self.used >= TEXT_CAP:
                text = text[:max(0, len(text) - (self.used - TEXT_CAP))] + "\n[Output is too long, the rest is hidden]\n"
            if name != self.name:
                self.flush()
                self.name = name
            self.parts.append(text)
            self.size += len(text)
            if self.size > 16384:
                self.flush()

    def flush(self):
        with self.lock:
            if self.parts:
                text, self.parts, self.size = "".join(self.parts), [], 0
                self.show({"output_type": "stream", "name": self.name, "text": text})
            states, self.states = self.states, {}
            for comm_id, state in states.items():
                body = ",".join(f"{json.dumps(name)}:{value}" for name, value in state.items())
                self.send(f'{{"event":"comm","kind":"msg","comm":{json.dumps(comm_id)},"data":{{"method":"update","state":{{{body}}}}}}}')


S = Sender()


class Out(io.TextIOBase):
    encoding, errors = "utf-8", "replace"

    def __init__(self, name, fd):
        self.name, self.fd = name, fd
        self.buffer = open(fd, "wb", 0, closefd=False)

    def write(self, text):
        if not isinstance(text, str):
            raise TypeError(f"write() argument must be str, not {type(text).__name__}")
        S.stream(self.name, text)
        return len(text)

    def flush(self):
        S.flush()

    def writable(self):
        return True

    def isatty(self):
        return False

    def fileno(self):
        return self.fd


class Capture:
    """Collects what child programs and C code write straight to a file descriptor."""

    def __init__(self, name, fd):
        self.name, self.fd = name, fd
        self.mark, self.seen = b"\0dewim-" + os.urandom(8).hex().encode() + b"\0", threading.Event()
        self.r, w = os.pipe()
        os.dup2(w, fd)
        os.close(w)
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        rest = b""
        while data := os.read(self.r, 65536):
            data = rest + data
            rest = b""
            if self.mark in data:
                data = data.replace(self.mark, b"")
                S.stream(self.name, self.text(data))
                self.seen.set()
                continue
            # Hold back a cut-off marker or character until the rest arrives.
            cut = data.rfind(b"\0")
            if 0 <= cut and len(data) - cut < len(self.mark):
                data, rest = data[:cut], data[cut:]
            elif WINDOWS and data.endswith(b"\r"):
                data, rest = data[:-1], b"\r"
            S.stream(self.name, self.text(data))

    @staticmethod
    def text(data):
        text = data.decode("utf-8", "replace")
        return text.replace("\r\n", "\n") if WINDOWS else text

    def drain(self):
        self.seen.clear()
        os.write(self.fd, self.mark)
        self.seen.wait(2)


def flusher():
    while True:
        time.sleep(0.05)
        S.flush()


def no_input(*_):
    raise RuntimeError("Cells can't ask for keyboard input here. Set the value in the code instead.")


class In(io.TextIOBase):
    read = readline = __next__ = no_input

    def fileno(self):
        return 0


REPRS = {"_repr_html_": "text/html", "_repr_markdown_": "text/markdown", "_repr_latex_": "text/latex",
         "_repr_svg_": "image/svg+xml", "_repr_png_": "image/png", "_repr_jpeg_": "image/jpeg"}


def method(obj, name):
    """An object's method, or None, also when asking for it fails."""
    try:
        found = getattr(obj, name, None)
        return found if callable(found) else None
    except Exception:
        return None


def bundle(obj):
    """What to show for an object, by mime type. Empty when it has shown itself."""
    data = {}
    if not isinstance(obj, type):
        # An object that has any method you ask for isn't really made to be shown.
        special = method(obj, "_ipython_canary_method_should_not_exist_") is None
        if special and (show := method(obj, "_ipython_display_")):
            show()
            return {}
        if special and method(obj, "_repr_mimebundle_"):
            try:
                data = obj._repr_mimebundle_(include=None, exclude=None) or {}
                data = dict(data[0] if isinstance(data, tuple) else data)
            except Exception:
                data = {}
            view = data.get(VIEW)
            if comm := isinstance(view, dict) and comms.get(view.get("model_id")):
                S.place.hold(comm)
        for name, mime in REPRS.items():
            if mime not in data:
                try:
                    data[mime] = getattr(obj, name)()
                except Exception:
                    pass
        for mime, value in list(data.items()):
            if isinstance(value, tuple):
                value = value[0]
            if isinstance(value, bytes):
                value = base64.b64encode(value).decode()
            if value is None or mime in REPRS.values() and not isinstance(value, str):
                del data[mime]
            elif isinstance(value, str) and len(value) > DATA_CAP:
                del data[mime]
                data["text/plain"] = f"[{mime} output is too large to show]"
            else:
                data[mime] = value
    if "text/plain" not in data:
        text = repr(obj)
        data["text/plain"] = text if len(text) <= TEXT_CAP else text[:TEXT_CAP] + "\n[Output is too long, the rest is hidden]"
    return data


def display(*objs, **_):
    for obj in objs:
        if data := bundle(obj):
            S.output({"output_type": "display_data", "data": data, "metadata": {}})


def show_figures(*_, **__):
    plt = sys.modules.get("matplotlib.pyplot")
    if not plt or not hasattr(plt, "get_fignums"):
        return
    try:
        for n in plt.get_fignums():
            buf, fig = io.BytesIO(), plt.figure(n)
            fig.savefig(buf, format="png", bbox_inches="tight")
            S.output({"output_type": "display_data", "metadata": {},
                      "data": {"image/png": base64.b64encode(buf.getvalue()).decode(), "text/plain": repr(fig)}})
    finally:
        plt.close("all")  # also after a formula that can't be drawn, or every later cell would fail for it


def shell(cmd):
    S.flush()
    if WINDOWS:
        wait_for(subprocess.Popen(cmd, shell=isinstance(cmd, str), stdin=subprocess.DEVNULL))
    else:
        subprocess.run(cmd, shell=isinstance(cmd, str), stdin=subprocess.DEVNULL)
    for c in captures:
        c.drain()


def wait_for(program):
    """Wait in short steps, because on Windows nothing interrupts one long wait for a program."""
    try:
        while program.poll() is None:
            with contextlib.suppress(subprocess.TimeoutExpired):
                program.wait(0.1)
    except KeyboardInterrupt:
        # The program got the same Ctrl+C. If that doesn't end it, this does.
        try:
            program.wait(1)
        except subprocess.TimeoutExpired:
            end_tree(program.pid)
        raise


def end_tree(pid):
    """End a program and all it started, on Windows."""
    taskkill = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "taskkill.exe")
    subprocess.run([taskkill, "/T", "/F", "/PID", str(pid)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def words(text):
    """The words of a command, as shlex.split gives them. On Windows a backslash is part of a path."""
    lexer = shlex.shlex(text, posix=True)
    lexer.whitespace_split, lexer.commenters = True, ""
    if WINDOWS:
        lexer.escape = ""
    return list(lexer)


def magic(line):
    name, _, rest = line.partition(" ")
    rest = rest.strip()
    if name == "pip":
        shell([sys.executable, "-m", "pip", *words(rest)])
        importlib.invalidate_caches()
    elif name == "cd":
        os.chdir(os.path.expanduser(rest or "~"))
        print(os.getcwd())
    elif name != "matplotlib":  # figures are always shown inline
        raise RuntimeError(f"%{name} is an IPython command, which isn't supported here. "
                           "Only %pip, %cd, %matplotlib and !command work.")


def parse(code, name):
    """Parse a cell, turning !command and %magic lines into calls only when it isn't plain Python."""
    if code.lstrip().startswith("%%"):
        raise RuntimeError(f"{code.split()[0]} cells aren't supported here.")
    try:
        return compile(code, name, "exec", FLAGS | ast.PyCF_ONLY_AST)
    except SyntaxError:
        lines = code.split("\n")
        for i, line in enumerate(lines):
            text = line.lstrip()
            if text[:1] in ("!", "%"):
                call = "__dewim_shell__" if text[0] == "!" else "__dewim_magic__"
                lines[i] = line[:len(line) - len(text)] + f"{call}({text[1:].strip()!r})"
        if lines == code.split("\n"):
            raise
        return compile("\n".join(lines), name, "exec", FLAGS | ast.PyCF_ONLY_AST)


loop = None


def evaluate(code):
    global loop
    if not code.co_flags & inspect.CO_COROUTINE:
        return eval(code, ns)
    loop = loop or asyncio.new_event_loop()
    asyncio.set_event_loop(loop)
    task = loop.create_task(eval(code, ns))
    try:
        return loop.run_until_complete(task)
    except KeyboardInterrupt:
        task.cancel()
        loop.run_until_complete(asyncio.gather(task, return_exceptions=True))
        raise


def run(code, count):
    name = f"<cell {count}>"
    linecache.cache[name] = (len(code), None, code.splitlines(True), name)
    tree = parse(code, name)
    last = tree.body.pop() if tree.body and isinstance(tree.body[-1], ast.Expr) else None
    evaluate(compile(tree, name, "exec", FLAGS))
    if last:
        value = evaluate(compile(ast.Expression(last.value), name, "eval", FLAGS))
        if value is not None and not code.rstrip().endswith(";"):
            ns["_"] = value
            if data := bundle(value):
                S.output({"output_type": "execute_result", "execution_count": count, "data": data, "metadata": {}})


def report(e):
    try:
        S.output(describe_error(e))
    except Exception:  # the error's own code fails, too
        S.output({"output_type": "error", "ename": type_name(type(e)), "evalue": "", "traceback": [f"{type_name(type(e))}: this error can't be shown"]})


def describe_error(e):
    tb = e.__traceback__
    while tb and not tb.tb_frame.f_code.co_filename.startswith("<cell"):
        tb = tb.tb_next  # start at the cell, not at the code that runs it
    err = traceback.TracebackException(type(e), e, tb)
    err.stack = traceback.StackSummary.from_list([f for f in err.stack if f.filename != "<dewim>"])
    lines = "".join(err.format()).rstrip("\n").split("\n")
    return {"output_type": "error", "ename": type(e).__name__, "evalue": str(e)[:10000],
            "traceback": [line[:2000] for line in lines[-500:]] + hint(e)}


running = False
interrupts = 0  # that have arrived


def on_interrupt(*_):
    global interrupts
    interrupts += 1
    if not running:
        return
    if S.busy:
        S.pending = True
    else:
        raise KeyboardInterrupt


def interrupt():
    """Ctrl+C for this program and those its cells started. Only Windows needs this: elsewhere Dewim sends a signal."""
    before = interrupts
    with contextlib.suppress(OSError):
        os.kill(0, signal.CTRL_C_EVENT)
    time.sleep(0.2)
    # Without a console it goes nowhere. If the main thread is only busy, a second one changes nothing.
    if interrupts == before:
        interrupt_main()


def interrupt_main():
    """Ctrl+C for the main thread alone, also while it sleeps."""
    if WINDOWS:
        signal.raise_signal(signal.SIGINT)  # there the handler is called right here, and wakes the main thread
    else:
        signal.pthread_kill(threading.main_thread().ident, signal.SIGINT)


def read_requests():
    for line in requests:
        req = json.loads(line)
        if WINDOWS and "interrupt" in req:
            interrupt()
        else:
            todo.put(req)
    # The app is gone, so stop everything we started.
    if WINDOWS:
        end_tree(os.getpid())
        os._exit(1)
    os.killpg(0, signal.SIGKILL)


def in_child():
    sys.stdout, sys.stderr = (open(fd, "w", buffering=1, closefd=False) for fd in (1, 2))


main = types.ModuleType("__main__")
sys.modules["__main__"] = main
ns = main.__dict__
ns.update(__builtins__=builtins, display=display, __dewim_shell__=shell, __dewim_magic__=magic)
builtins.input = no_input
os.environ["MPLBACKEND"] = "Agg"
os.environ.setdefault("PYTHONUNBUFFERED", "1")
warnings.filterwarnings("ignore", message=".*non-interactive.*cannot be shown.*")
warnings.filterwarnings("ignore", message=".*multi-threaded, use of fork.*")  # the threads are ours
captures = [Capture("stdout", 1), Capture("stderr", 2)]
sys.stdin, sys.stdout, sys.stderr = In(), Out("stdout", 1), Out("stderr", 2)
if not WINDOWS:  # which has no fork
    os.register_at_fork(after_in_child=in_child)
signal.signal(signal.SIGINT, on_interrupt)
sys.path.insert(0, os.getcwd())
sys.argv = [""]
todo = queue.Queue()
start_ns = dict(ns)  # names that aren't the user's
count = 0


def finish():
    for c in captures:
        c.drain()
    S.flush()


def run_cell(req):
    global count, running
    count += 1
    shown = forget(req["cell"])
    S.start(req["cell"])
    ok, start = True, time.perf_counter()
    try:
        running = True
        run(req["code"], count)
        show_figures()
        running = False
    except BaseException as e:
        running, ok = False, False
        report(e)
    ms = (time.perf_counter() - start) * 1000
    finish()
    S.send({"event": "done", "cell": req["cell"], "count": count, "ok": ok, "ms": round(ms, 3)})
    if shown:
        gc.collect()  # the widgets from the cell's last run


def serve():
    global order_cache
    for target in (flusher, read_requests):
        threading.Thread(target=target, daemon=True).start()
    S.send({"event": "ready", "version": sys.version.split()[0]})
    while True:
        req = todo.get()
        if "vars" in req:
            on_vars(req)
            continue
        order_cache = (None, None)  # the data may change now
        if "code" in req:
            run_cell(req)
        elif "comm" in req:
            on_comm(req)
        elif forget(req["forget"]):
            gc.collect()
