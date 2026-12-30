"""Widget: a Python object with traits that are kept the same in the window, over a comm."""
from contextlib import contextmanager
from json import dumps, loads

import comm
from IPython import get_ipython

__all__ = ["Widget", "Layout", "link", "jslink", "jsdlink"]
_instances = {}


def _to_json(value):
    if isinstance(value, Widget):
        return "IPY_MODEL_" + value.model_id
    if isinstance(value, (list, tuple)):
        return [_to_json(v) for v in value]
    if isinstance(value, dict):
        return {k: _to_json(v) for k, v in value.items()}
    return value


def _take_buffers(value, path, paths, buffers):
    if isinstance(value, (bytes, bytearray, memoryview)):
        paths.append(path)
        buffers.append(value)
        return None
    if isinstance(value, dict):
        return {k: _take_buffers(v, [*path, k], paths, buffers) for k, v in value.items()}
    if isinstance(value, list):
        return [_take_buffers(v, [*path, i], paths, buffers) for i, v in enumerate(value)]
    return value


def _show_traceback():
    shell = get_ipython()
    if shell:
        shell.showtraceback()


class Widget:
    traits = {"_model_module": "@jupyter-widgets/controls", "_model_name": "", "_view_name": None, "_model_module_version": "2.0.0"}

    def __init__(self, *args, **values):
        values.update(zip(("value", "min", "max"), args))
        self.comm, self._locked, self._observers, self._clicks, self._holding = None, {}, [], [], None
        self._trait_values = {}
        for cls in reversed(type(self).__mro__):
            for name, value in cls.__dict__.get("traits", {}).items():
                self._trait_values[name] = value() if callable(value) else value
        self._trait_values.update({k: self.check(k, v) for k, v in values.items()})
        state, paths, buffers = self._state()
        self.comm = comm.create_comm(target_name="jupyter.widget", data={"state": state, "buffer_paths": paths},
                                     buffers=buffers, metadata={"version": "2.1.0"})
        self.comm.on_msg(self._handle_msg)
        _instances[self.model_id] = self

    @property
    def model_id(self):
        return self.comm and self.comm.comm_id

    def check(self, name, value):
        return tuple(value) if isinstance(value, list) else value

    def _state(self, key=None):
        paths, buffers = [], []
        state = _to_json({key: self._trait_values[key]} if key else self._trait_values)
        return _take_buffers(state, [], paths, buffers), paths, buffers

    def __getattr__(self, name):
        try:
            return self.__dict__["_trait_values"][name]
        except KeyError:
            raise AttributeError(name) from None

    def __setattr__(self, name, value):
        if name not in self.__dict__.get("_trait_values", {}):
            return super().__setattr__(name, value)
        old, new = self._trait_values[name], self.check(name, value)
        if type(old) is type(new) and old == new:
            return
        self._trait_values[name] = new
        if self._holding is not None:
            self._holding.append((name, old))
        else:
            self._changed(name, old)

    def _changed(self, name, old):
        if self.comm:
            state, paths, buffers = self._state(name)
            if name not in self._locked or loads(dumps(state[name])) != self._locked[name]:
                self._send({"method": "update", "state": state, "buffer_paths": paths}, buffers)
        for f, names in list(self._observers):
            if name in names:
                f({"name": name, "old": old, "new": self._trait_values[name], "owner": self, "type": "change"})

    def observe(self, f, names="value"):
        self._observers.append((f, [names] if isinstance(names, str) else names))

    def _send(self, msg, buffers=None):
        if self.comm is not None:
            self.comm.send(data=msg, buffers=buffers)

    def send(self, content, buffers=None):
        self._send({"method": "custom", "content": content}, buffers)

    @contextmanager
    def _lock(self, state):
        self._locked, self._holding = state, []
        try:
            yield
        finally:
            held, self._holding = self._holding, None
            try:
                for name, old in held:
                    self._changed(name, old)
            finally:
                self._locked = {}

    def _handle_msg(self, msg):
        data = msg["content"]["data"]
        try:
            if data["method"] == "update":
                state = data["state"]
                for path, buffer in zip(data.get("buffer_paths", []), msg["buffers"]):
                    at = state
                    for step in path[:-1]:
                        at = at[step]
                    at[path[-1]] = buffer
                self._send({"method": "echo_update", "state": {k: v for k, v in state.items() if k != "value" or not msg["buffers"]}, "buffer_paths": []})
                with self._lock(state):
                    for name, value in state.items():
                        setattr(self, name, self.from_json(name, value))
            elif data["method"] == "custom":
                for f in self._clicks:
                    try:
                        f(self)
                    except Exception:
                        _show_traceback()
        except Exception:
            _show_traceback()

    def from_json(self, name, value):
        return value

    def close(self):
        if self.comm is not None:
            _instances.pop(self.model_id, None)
            self.comm.close()
            self.comm = None
            self._repr_mimebundle_ = None

    def __del__(self):
        if self.__dict__.get("comm"):
            self.close()

    def __repr__(self):
        return f"{type(self).__name__}({', '.join(f'{k}={v!r}' for k, v in self._trait_values.items() if k in ('value', 'children'))})"

    def _repr_mimebundle_(self, **kwargs):
        text = repr(self)
        data = {"text/plain": text if len(text) <= 110 else text[:110] + "…"}
        if self._view_name is not None:
            data["application/vnd.jupyter.widget-view+json"] = {"version_major": 2, "version_minor": 0, "model_id": self.model_id}
        return data


class Layout(Widget):
    traits = {"_model_module": "@jupyter-widgets/base", "_model_name": "LayoutModel"}


class Style(Widget):
    traits = {"_model_name": "StyleModel"}


class _Link(Widget):
    traits = {"_model_name": "DirectionalLinkModel", "source": None, "target": None}


class _TwoWayLink(_Link):
    traits = {"_model_name": "LinkModel"}


def jsdlink(source, target):
    return _Link(source=source, target=target)


def jslink(a, b):
    return _TwoWayLink(source=a, target=b)


def link(a, b):
    setattr(*b, getattr(*a))
    a[0].observe(lambda change: setattr(*b, change["new"]), a[1])
    b[0].observe(lambda change: setattr(*a, change["new"]), b[1])
