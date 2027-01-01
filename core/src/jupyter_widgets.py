# Widgets (ipywidgets) and IPython's display functions, without Jupyter. The
# libraries are the user's own and unchanged: when one is first imported, the
# few places where it talks to Jupyter are pointed at this kernel instead.
import importlib, importlib.util, weakref

VIEW = "application/vnd.jupyter.widget-view+json"
WIDGET_CAP = 64_000_000  # bytes of files and images in one message

# Python keeps a widget for as long as the notebook shows it or a variable needs
# it. Jupyter keeps them all, so there every run of a cell leaves some behind.
comms = weakref.WeakValueDictionary()
places = {}  # cell -> Place


class Place:
    """Somewhere output goes: a cell or, with a comm, an Output widget."""

    def __init__(self, comm=None):
        self.comm = comm
        self.held, self.old, self.links = {}, {}, {}  # widgets kept alive because they are shown here
        self.wait = False                             # clear when the next output comes
        self.outputs = None                           # what an Output widget shows

    def hold(self, comm, link=False):
        (self.links if link and not self.comm else self.held)[comm.comm_id] = comm

    def clear(self, wait):
        self.old, self.held = {**self.old, **self.held}, {}
        self.wait = wait
        if not wait:
            self.cleared()

    def cleared(self):
        self.old, self.wait, self.outputs = {}, False, []

    def add(self, out):
        """Keep the Output widget's `outputs` right for Python, too."""
        last = self.outputs[-1] if self.outputs else {}
        if out["output_type"] == "stream" and last.get("name") == out["name"]:
            self.outputs[-1] = {**last, "text": last["text"] + out["text"]}
        else:
            self.outputs.append(out)


def owner(comm):
    """The widget that a comm belongs to."""
    return getattr(getattr(comm, "_msg_callback", None), "__self__", None)


def capture(comm, on):
    """An Output widget starts or stops taking the output."""
    S.into[:] = [p for p in S.into if p.comm is not comm]
    place = comm.place
    if on:
        place.outputs = list(getattr(owner(comm), "outputs", ()))
        S.into.append(place)
    elif place.outputs is not None:
        outputs, place.outputs = place.outputs, None
        deliver(comm, {"method": "update", "state": {"outputs": json.loads(dumps(outputs))}})


def deliver(comm, data, buffers=()):
    comm.handle_msg({"header": {"msg_type": "comm_msg", "msg_id": S.cell}, "parent_header": {}, "metadata": {},
                     "content": {"comm_id": comm.comm_id, "data": data}, "buffers": list(buffers)})


def publish(comm, kind, data, buffers):
    """Send a comm's message to the window."""
    if comm.target_name != "jupyter.widget":
        return  # another library's own channel, which nothing here listens to
    state = data.get("state") or {}
    if data.get("method") == "echo_update":
        return  # tells other windows what one window did, and there is only one
    if kind == "msg" and data.get("method") == "update" and not buffers and "msg_id" not in state:
        # Progress bars change far more often than anyone can see: send only the latest.
        S.update(comm.comm_id, state)
        return
    if sum(memoryview(b).nbytes for b in buffers) > WIDGET_CAP:
        raise ValueError(f"This widget holds more than {WIDGET_CAP // 1_000_000} MB, which is too much to show.")
    S.flush()
    S.send({"event": "comm", "kind": kind, "comm": comm.comm_id, "data": data,
            "buffers": [base64.b64encode(b).decode() for b in buffers]})
    if kind == "open" and state.get("_model_name") in ("LinkModel", "DirectionalLinkModel"):
        S.place.hold(comm, link=True)  # links work without being shown
    if kind == "close":
        S.into[:] = [p for p in S.into if p.comm is not comm]
    elif kind == "msg" and "msg_id" in state:
        capture(comm, bool(state["msg_id"]))


def on_comm(req):
    global running
    comm, ok = comms.get(req["comm"]), True
    S.start(req.get("cell") or S.cell)
    try:
        if comm:
            running = True
            deliver(comm, req["data"], [memoryview(base64.b64decode(b)) for b in req.get("buffers", ())])
            show_figures()
            running = False
    except BaseException as e:
        running = False
        report(e)
    finish()
    S.send({"event": "comm", "kind": "done", "comm": req["comm"]})


def forget(cell):
    """A cell runs again or is gone, and so are the widgets it showed."""
    place = places.pop(cell.split(":")[0], None)
    held = {**place.held, **place.old, **place.links} if place else {}
    if "_" in ns and any(owner(c) is ns["_"] for c in held.values() if owner(c)):
        del ns["_"]
    return bool(held)


# ---------- What IPython's own functions need ----------

class Events:
    def __init__(self):
        self.callbacks = {}

    def register(self, event, f):
        if f not in self.callbacks.setdefault(event, []):
            self.callbacks[event].append(f)

    def unregister(self, event, f):
        self.callbacks.get(event, []).remove(f)

    def trigger(self, event, *args):
        for f in list(self.callbacks.get(event, [])):
            f(*args)


class Shell:
    """The parts of IPython's shell and Jupyter's kernel that display() and widgets use."""
    config = {"IPKernelApp": {}}  # how libraries recognise a notebook

    def __init__(self):
        self.user_ns, self.events = ns, Events()
        self.kernel = self.display_pub = self.display_formatter = self

    def get_parent(self, channel=None):
        return {"header": {"msg_id": S.cell}}

    _parent_header = property(get_parent)

    def format(self, obj, include=None, exclude=None):
        return bundle(obj), {}

    def publish(self, data, metadata=None, source=None, *, transient=None, update=False, **_):
        out = {"output_type": "update_display_data" if update else "display_data", "data": data, "metadata": metadata or {}}
        S.output({**out, "transient": transient} if transient else out)

    def clear_output(self, wait=False):
        S.clear(wait)

    def showtraceback(self, exc_tuple=None, **_):
        report((exc_tuple or sys.exc_info())[1])

    def run_line_magic(self, name, line, **_):
        magic(f"{name} {line}")

    def enable_gui(self, gui=None):
        pass


# ---------- Hooks that run when a library has been imported ----------

def use_comms(mod):
    class Comm(mod.base_comm.BaseComm):
        def __init__(self, *args, **kwargs):
            self.place = Place(self)
            super().__init__(*args, **kwargs)

        def publish_msg(self, msg_type, data=None, metadata=None, buffers=None, **_):
            publish(self, msg_type[5:], data or {}, buffers or [])

    class Manager(mod.base_comm.CommManager):
        def __init__(self):
            super().__init__()
            self.comms = comms

        def unregister_comm(self, comm):
            self.comms.pop(comm.comm_id, None)

    manager = Manager()
    mod.create_comm, mod.get_comm_manager = Comm, lambda: manager


def use_shell(mod):
    shell = Shell()
    mod.InteractiveShell.initialized = classmethod(lambda cls: True)
    mod.InteractiveShell.instance = classmethod(lambda cls, *_, **__: shell)


def check_version(mod):
    if int(getattr(mod, "__version__", "8").split(".")[0]) < 8:
        print(f"Widgets need ipywidgets 8 or newer here, and this is {mod.__version__}. {how_to_install()}", file=sys.stderr)


def use_weak_widgets(mod):
    if isinstance(getattr(mod, "_instances", None), dict):
        mod._instances = weakref.WeakValueDictionary(mod._instances)


def use_figures(mod):
    mod.show_inline_matplotlib_plots = show_figures


def use_show(mod):
    mod.show = show_figures


class Hooks:
    """Runs a function on a module right after it was imported."""
    hooks = {"comm": use_comms, "IPython.core.interactiveshell": use_shell, "ipywidgets": check_version,
             "ipywidgets.widgets.widget": use_weak_widgets, "ipywidgets.widgets.interaction": use_figures,
             "matplotlib.pyplot": use_show}

    @classmethod
    def find_spec(cls, name, path=None, target=None):
        hook = cls.hooks.get(name)
        if not hook:
            return None
        for finder in sys.meta_path:
            find = getattr(finder, "find_spec", None) if finder is not cls else None
            spec = find(name, path, target) if find else None
            if spec and spec.loader:
                cls.wrap(spec.loader, name, hook)
                return spec

    @staticmethod
    def wrap(loader, name, hook):
        load = getattr(loader, "exec_module", None)

        def exec_module(mod):
            load(mod)
            if mod.__name__ != name:
                return  # one loader can serve several modules, as for a zip file
            try:
                hook(mod)
            except Exception as e:  # another version can be made differently, and must still import
                print(f"Dewim doesn't know this version of {name}, so some of its output may not show. ({type(e).__name__}: {e})", file=sys.stderr)
        if load:
            try:
                loader.exec_module = exec_module
            except AttributeError:
                pass  # a loader that can't be changed


def how_to_install():
    if WINDOWS or sys.prefix != sys.base_prefix:
        return "Run this in a cell: %pip install --upgrade ipywidgets"
    return "Install it with: sudo pacman -S --needed python-ipywidgets, then restart Python."


def hint(e):
    """How to get ipywidgets, for the error that says it's missing."""
    if isinstance(e, ImportError) and "ipywidgets" in f"{e.name} {e}" and "ipywidgets" not in sys.modules \
            and not importlib.util.find_spec("ipywidgets"):
        return ["", f"Widgets need the ipywidgets package. {how_to_install()}"]
    return []


sys.meta_path.insert(0, Hooks)
