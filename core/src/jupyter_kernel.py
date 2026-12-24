# Dewim's notebook kernel: runs cells with only the standard library.
# Requests and replies are JSON lines on private copies of fds 0 and 1; the
# public fds are replaced, so nothing a cell prints can corrupt the protocol.
import sys
sys.path[:] = [p for p in sys.path if p]  # don't import our own modules from the notebook's folder
import ast, asyncio, base64, builtins, inspect, io, json, linecache, os, queue
import shlex, signal, subprocess, threading, time, traceback, types, warnings

TEXT_CAP = 2_000_000    # characters of text output per cell
DATA_CAP = 20_000_000   # characters of one rich output (images, HTML)
FLAGS = ast.PyCF_ALLOW_TOP_LEVEL_AWAIT

requests = os.fdopen(os.dup(0), "r", encoding="utf-8")
reply_fd = os.dup(1)
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
os.setsid()  # own process group, so an interrupt also reaches child programs


class Sender:
    """Sends events, joining small prints into one message."""

    def __init__(self):
        self.lock = threading.RLock()
        self.cell, self.name, self.parts = None, None, []
        self.size = self.used = 0
        self.busy = self.pending = False  # Ctrl+C must not cut a message in half

    def send(self, msg):
        main = threading.current_thread() is threading.main_thread()
        outer = main and not self.busy
        if outer:
            self.busy = True
        try:
            data = (json.dumps(msg) + "\n").encode()
            with self.lock:
                while data:
                    data = data[os.write(reply_fd, data):]
        finally:
            if outer:
                self.busy = False
        if outer and self.pending:
            self.pending = False
            raise KeyboardInterrupt

    def output(self, out):
        self.flush()
        self.send({"event": "output", "cell": self.cell, "output": out})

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
                self.send({"event": "output", "cell": self.cell,
                           "output": {"output_type": "stream", "name": self.name, "text": text}})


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
                S.stream(self.name, data.decode("utf-8", "replace"))
                self.seen.set()
                continue
            # Hold back a cut-off marker or character until the rest arrives.
            cut = data.rfind(b"\0")
            if 0 <= cut and len(data) - cut < len(self.mark):
                data, rest = data[:cut], data[cut:]
            S.stream(self.name, data.decode("utf-8", "replace"))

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


def bundle(obj):
    data = {}
    if not isinstance(obj, type):
        for method, mime in REPRS.items():
            try:
                value = getattr(obj, method)()
            except Exception:
                continue
            if isinstance(value, tuple):
                value = value[0]
            if isinstance(value, bytes):
                value = base64.b64encode(value).decode()
            if isinstance(value, str):
                if len(value) > DATA_CAP:
                    value, mime = f"[{mime} output is too large to show]", "text/plain"
                data[mime] = value
    if "text/plain" not in data:
        text = repr(obj)
        data["text/plain"] = text if len(text) <= TEXT_CAP else text[:TEXT_CAP] + "\n[Output is too long, the rest is hidden]"
    return data


def display(*objs, **_):
    for obj in objs:
        S.output({"output_type": "display_data", "data": bundle(obj), "metadata": {}})


def show_figures(*_, **__):
    plt = sys.modules.get("matplotlib.pyplot")
    if not plt or not hasattr(plt, "get_fignums"):
        return
    for n in plt.get_fignums():
        buf, fig = io.BytesIO(), plt.figure(n)
        fig.savefig(buf, format="png", bbox_inches="tight")
        S.output({"output_type": "display_data", "metadata": {},
                  "data": {"image/png": base64.b64encode(buf.getvalue()).decode(), "text/plain": repr(fig)}})
    plt.close("all")
    plt.show = show_figures


def shell(cmd):
    S.flush()
    subprocess.run(cmd, shell=isinstance(cmd, str), stdin=subprocess.DEVNULL)
    for c in captures:
        c.drain()


def magic(line):
    name, _, rest = line.partition(" ")
    rest = rest.strip()
    if name == "pip":
        shell([sys.executable, "-m", "pip", *shlex.split(rest)])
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
            S.output({"output_type": "execute_result", "execution_count": count,
                      "data": bundle(value), "metadata": {}})


def report(e):
    tb = e.__traceback__
    while tb and not tb.tb_frame.f_code.co_filename.startswith("<cell"):
        tb = tb.tb_next  # start at the cell, not at the code that runs it
    err = traceback.TracebackException(type(e), e, tb)
    err.stack = traceback.StackSummary.from_list([f for f in err.stack if f.filename != "<dewim>"])
    lines = "".join(err.format()).rstrip("\n").split("\n")
    S.output({"output_type": "error", "ename": type(e).__name__, "evalue": str(e)[:10000],
              "traceback": [line[:2000] for line in lines[-500:]]})


running = False


def on_interrupt(*_):
    if not running:
        return
    if S.busy:
        S.pending = True
    else:
        raise KeyboardInterrupt


def read_requests():
    for line in requests:
        todo.put(json.loads(line))
    os.killpg(0, signal.SIGKILL)  # the app is gone, so stop everything we started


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
os.register_at_fork(after_in_child=in_child)
signal.signal(signal.SIGINT, on_interrupt)
sys.path.insert(0, os.getcwd())
sys.argv = [""]
todo = queue.Queue()
for target in (flusher, read_requests):
    threading.Thread(target=target, daemon=True).start()
S.send({"event": "ready", "version": sys.version.split()[0]})

count = 0
while True:
    req = todo.get()
    count += 1
    S.cell, S.used, ok = req["cell"], 0, True
    start = time.perf_counter()
    try:
        running = True
        run(req["code"], count)
        show_figures()
        running = False
    except BaseException as e:
        running, ok = False, False
        report(e)
    ms = (time.perf_counter() - start) * 1000
    for c in captures:
        c.drain()
    S.flush()
    S.send({"event": "done", "cell": req["cell"], "count": count, "ok": ok, "ms": round(ms, 3)})
