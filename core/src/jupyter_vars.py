# The variable table and its viewer. Describing a value never runs the user's
# own code: values are read through the methods of the built-in types and of
# numpy, pandas and polars, never through a custom __repr__, __len__ or property.
import array, collections, enum, itertools, operator, re

VARS_MAX = 2000         # rows in the table
COPY_MAX = 100_000      # cells copied from a grid
SORT_MAX = 5_000_000    # rows a grid sorts or filters
PAGE_TEXT = 100_000     # characters of text sent at once
VARS_SECONDS = 5        # for one value
TABLE_SECONDS = 1       # for the table, which is read after every cell
HIDDEN = (types.ModuleType, type, types.FunctionType, types.BuiltinFunctionType, types.MethodType,
          type(operator.itemgetter(0)), type(len.__call__))
PLAIN = {"datetime", "decimal", "fractions", "pathlib", "uuid", "re", "ipaddress", "zoneinfo"}
SCALARS = {"Timestamp", "Timedelta", "Period", "Interval", "NaTType", "NAType"}
OPS = {"<": operator.lt, "<=": operator.le, ">": operator.gt, ">=": operator.ge,
       "=": operator.eq, "==": operator.eq, "!=": operator.ne}

type_name = type.__dict__["__name__"].__get__
type_dict = type.__dict__["__dict__"].__get__
type_mro = type.__dict__["__mro__"].__get__
type_module = type.__dict__["__module__"].__get__


def package(t):
    module = type_module(t)
    return module.partition(".")[0] if type(module) is str else ""


def of(obj, module, *names):
    """Whether obj is one of a library's own types, without importing the library."""
    lib = sys.modules.get(module)
    kinds = tuple(k for k in (getattr(lib, n, None) for n in names) if isinstance(k, type))
    return issubclass(type(obj), kinds)


def exact(t):
    """Whether t is a plain value type of the standard library, whose repr is short and safe."""
    return package(t) in PLAIN and getattr(sys.modules.get(type_module(t)), type_name(t), None) is t


def fields(obj):
    """An object's own attributes, read without running properties."""
    out = {}
    for cls in reversed(type_mro(type(obj))):
        for name, slot in type_dict(cls).items():
            if name == "__dict__" and type(slot) is types.GetSetDescriptorType:
                attrs = slot.__get__(obj)
                if issubclass(type(attrs), dict):
                    out.update((k, v) for k, v in dict.items(attrs) if type(k) is str)
            elif type(slot) is types.MemberDescriptorType and not name.startswith("__"):
                try:
                    out[name] = slot.__get__(obj)
                except AttributeError:
                    pass  # a slot without a value
    traits = out.get("_trait_values")  # where traitlets, and so every widget, keeps them
    return dict(traits) if type(traits) is dict else out


def sequence(obj):
    """An iterator over a list, tuple, set or deque, or None."""
    for kind in (list, tuple, set, frozenset, collections.deque):
        if issubclass(type(obj), kind):
            return kind.__iter__(obj)


def length(obj):
    for kind in (list, tuple, dict, set, frozenset, collections.deque, str, bytes, bytearray):
        if issubclass(type(obj), kind):
            return kind.__len__(obj)


def names_of(obj):
    """The field names of a named tuple."""
    names = type_dict(type(obj)).get("_fields") if issubclass(type(obj), tuple) else None
    return names if type(names) is tuple and len(names) == length(obj) else None


class Full(Exception):
    pass


class Writer:
    """Writes a value as text until there is no more room."""

    def __init__(self, room, depth):
        self.parts, self.room, self.depth, self.inside = [], room, depth, set()

    def add(self, text):
        if len(text) > self.room:
            self.parts.append(text[:self.room] + "…")
            raise Full
        self.parts.append(text)
        self.room -= len(text)

    def items(self, obj, start, end, items):
        if id(obj) in self.inside or len(self.inside) >= self.depth:
            return self.add(f"{start}…{end}")
        self.inside.add(id(obj))
        self.add(start)
        for i, (name, value) in enumerate(items):
            if i:
                self.add(", ")
            if name is not None:
                self.add(name)
            self.value(value)
        self.add(end)
        self.inside.discard(id(obj))

    def value(self, obj):
        t = type(obj)
        if obj is None or obj is Ellipsis or obj is NotImplemented or t in (bool, float, complex, range):
            self.add(repr(obj))
        elif issubclass(t, enum.Enum):
            self.add(f"{type_name(t)}.{fields(obj).get('_name_')}")
        elif issubclass(t, str):
            text = repr(str.__getitem__(obj, slice(0, self.room + 1)))
            self.add(text)
        elif issubclass(t, (bytes, bytearray)):
            kind = bytes if issubclass(t, bytes) else bytearray
            self.add(repr(bytes(kind.__getitem__(obj, slice(0, self.room + 1)))))
        elif issubclass(t, int):
            bits = int.bit_length(obj)
            self.add(int.__repr__(obj) if bits < 10_000 else f"<whole number of {bits:,} bits>")
        elif issubclass(t, float):
            self.add(float.__repr__(obj))
        elif issubclass(t, type):
            self.add(f"<class {type_name(obj)}>")
        elif issubclass(t, HIDDEN):
            self.add(f"<{type_name(t)} {getattr(obj, '__name__', '')}>")
        elif of(obj, "numpy", "generic") or package(t) == "pandas" and type_name(t) in SCALARS or exact(t):
            self.add(str(obj) if package(t) != "re" else repr(obj))
        elif of(obj, "numpy", "ndarray"):
            a = plain_array(obj)
            if a.ndim:
                self.items(obj, "[", "]", ((None, v) for v in a.flat))
            else:
                self.value(a[()])
        elif of(obj, "pandas", "DataFrame") or of(obj, "polars", "DataFrame"):
            self.items(obj, "columns: ", "", ((None, Name(c)) for c in obj.columns))
        elif of(obj, "pandas", "Series", "Index"):
            self.items(obj, "[", "]", ((None, obj[i] if of(obj, "pandas", "Index") else obj.iloc[i]) for i in range(len(obj))))
        elif of(obj, "polars", "Series"):
            self.items(obj, "[", "]", ((None, v) for i in range(0, len(obj), 50) for v in obj.slice(i, 50).to_list()))
        elif issubclass(t, dict):
            self.items(obj, "{", "}", ((key(k) + ": ", v) for k, v in dict.items(obj)))
        elif t is Name:
            self.add(str(obj.name) if type(obj.name) in (str, int, float) else short(obj.name, 60))
        elif names_of(obj):
            self.items(obj, type_name(t) + "(", ")", ((str(n) + "=", v) for n, v in zip(names_of(obj), sequence(obj))))
        elif (values := sequence(obj)) is not None:
            start, end = ("(", ",)" if length(obj) == 1 else ")") if issubclass(t, tuple) else \
                ("{", "}") if issubclass(t, (set, frozenset)) else ("[", "]")
            self.items(obj, start, end, ((None, v) for v in values))
        elif of(obj, "ipywidgets", "Widget"):
            own = [(k + "=", v) for k, v in fields(obj).items() if k == "value"]
            self.items(obj, type_name(t) + "(", ")", own)
        else:
            own = [(k + "=", v) for k, v in fields(obj).items() if not k.startswith("_")]
            if own:
                self.items(obj, type_name(t) + "(", ")", own)
            else:
                self.add(f"<{type_name(t)} object>")


class Name:
    """A column's name, shown without quotes."""

    def __init__(self, name):
        self.name = name


def short(obj, room=120, depth=3):
    w = Writer(room, depth)
    try:
        w.value(obj)
    except Full:
        pass
    except Exception as e:
        w.parts.append(f"<can't be shown: {type_name(type(e))}>")
    return "".join(w.parts)


def key(k):
    return short(k, 60, 2)


def describe(obj):
    """What a row in the table and in the tree shows."""
    t = type(obj)
    kind, shape, unit, view = type_name(t), None, "", "text"
    try:
        if of(obj, "numpy", "ndarray"):
            array = plain_array(obj)
            kind, shape = f"{kind} {array.dtype}"[:80], list(array.shape)
            view = "grid" if array.ndim else "text"
        elif of(obj, "pandas", "DataFrame", "Series", "Index") or of(obj, "polars", "DataFrame", "Series"):
            shape, view = list(obj.shape), "grid"
            if len(shape) == 1:
                kind = f"{kind} {obj.dtype}"[:80]
        elif of(obj, "matplotlib.figure", "Figure"):
            view = "image"
        elif of(obj, "PIL.Image", "Image"):
            shape, view = list(obj.size), "image"
        elif (n := length(obj)) is not None:
            text = issubclass(t, (str, bytes, bytearray))
            shape, unit = [n], "characters" if issubclass(t, str) else "bytes" if text else "items"
            view = "text" if text else "tree"
        elif package(t) in ("torch", "tensorflow", "jax", "jaxlib", "scipy", "xarray"):
            found = getattr(obj, "shape", None)
            shape = [int(n) for n in found] if found is not None else None
        elif not issubclass(t, (int, float, complex, enum.Enum)) and not exact(t) and package(t) not in ("numpy", "pandas") and fields(obj):
            view = "tree"
    except Exception:
        pass  # a half-made object: its type and text are still right
    return {"type": kind, "shape": shape, "unit": unit, "value": short(obj) if view != "image" else "", "view": view}


def table():
    rows, cut = [], False
    try:
        for name, value in list(ns.items()):
            if type(name) is not str or name.startswith("_") or start_ns.get(name, S) is value or issubclass(type(value), HIDDEN):
                continue
            if len(rows) == VARS_MAX:
                cut = True
                break
            rows.append({"name": name, **describe(value)})
    except KeyboardInterrupt:  # out of time: show what there is
        cut = True
    return {"rows": rows, "cut": cut}


# ---------- Finding a value: the variable's name, then the number of a child each time ----------

def children(obj):
    """(label, value) of each part of a value."""
    if of(obj, "numpy", "ndarray") or of(obj, "pandas", "DataFrame", "Series", "Index") or of(obj, "polars", "DataFrame", "Series"):
        return iter(())
    if issubclass(type(obj), dict):
        return ((key(k), v) for k, v in dict.items(obj))
    if names := names_of(obj):
        return zip(map(str, names), sequence(obj))
    values = sequence(obj)
    if values is not None:
        return ((str(i), v) for i, v in enumerate(values))
    return iter(fields(obj).items())


def find(path):
    name, *steps = path
    if name not in ns:
        raise LookupError(f"{name} no longer exists.")
    obj = ns[name]
    for n in steps:
        for _, obj in itertools.islice(children(obj), n, n + 1):
            break
        else:
            raise LookupError("That part no longer exists.")
    return obj


# ---------- Grids ----------

def plain_array(a):
    np = sys.modules["numpy"]
    return a if type(a) is np.ndarray else np.ndarray.view(a, np.ndarray)


def cell(v, room=200):
    """A grid cell: text, or {"missing": …} for a value that isn't there."""
    if v is None or type(v) is float and v != v or type(v).__name__ in ("NaTType", "NAType"):
        return {"missing": "None" if v is None else "NaN" if type(v) is float else str(v)}
    if issubclass(type(v), str):
        text = str.__getitem__(v, slice(0, room + 1))
        return text if len(text) <= room else text[:room] + "…"
    if of(v, "numpy", "generic") and v.dtype.kind in "biufc":
        return cell(v.item()) if v.dtype.itemsize <= 8 else str(v)
    return short(v, room)


def cell_text(v):
    c = cell(v)
    return c["missing"] if type(c) is dict else c


def as_number(v):
    try:
        return float(cell_text(v))
    except ValueError:
        return math.nan


def comparable(kind, op, value):
    """Whether a column with this kind of dtype can be compared with a value itself, not as text."""
    if type(value) is str:
        return kind == "M"
    return kind in "iufc" or kind == "O" and op not in (operator.eq, operator.ne)


class ArrayGrid:
    """A numpy array: its last two axes, or the fields of a structured one."""

    def __init__(self, array, at):
        a = plain_array(array)
        self.lead = list(a.shape[:-2])
        self.at = [min(max(0, i), n - 1) for i, n in zip((at or []) + [0] * a.ndim, self.lead)]
        self.a = a[tuple(self.at)] if self.lead and all(self.lead) else a.reshape(0, 0) if self.lead else a
        self.names = self.a.dtype.names if self.a.ndim == 1 else None
        self.rows = self.a.shape[0]
        self.width = len(self.names) if self.names else self.a.shape[1] if self.a.ndim == 2 else 1

    def column(self, j):
        return self.a[self.names[j]] if self.names else self.a[:, j] if self.a.ndim == 2 else self.a

    def head(self, j):
        kind = self.column(j).dtype
        return self.names[j] if self.names else str(j) if self.a.ndim == 2 else "value", str(kind), kind.kind in "iufc"

    def index(self, rows):
        return [str(i) for i in rows]

    def values(self, j, rows=None):
        c = self.column(j) if rows is None else self.column(j)[rows]
        return c.tolist() if c.dtype.kind in "biufcU" else list(c)

    def order(self, j, down):
        np, c = sys.modules["numpy"], self.column(j)
        if c.ndim > 1:
            raise TypeError
        order = np.argsort(c, kind="stable")
        if down:
            order = order[::-1]
        if c.dtype.kind in "fcmM":  # missing values go last both ways
            missing = np.isnat(c[order]) if c.dtype.kind in "mM" else np.isnan(c[order])
            order = np.concatenate([order[~missing], order[missing]])
        return order.tolist()

    def compare(self, j, op, value):
        c = self.column(j)
        if not comparable(c.dtype.kind, op, value):
            raise TypeError
        return op(c, sys.modules["numpy"].datetime64(value) if type(value) is str else value).tolist()


class PandasGrid:
    at, lead = [], []

    def __init__(self, data):
        self.d = data if of(data, "pandas", "DataFrame") else data.to_frame()
        self.rows, self.width = self.d.shape

    def head(self, j):
        kind = self.d.dtypes.iloc[j]
        name = self.d.columns[j]
        return short(Name(name), 80), str(kind)[:60], getattr(kind, "kind", "O") in "iufc"

    def index(self, rows):
        return [cell_text(v) for v in self.d.index.take(list(rows))]

    def values(self, j, rows=None):
        s = self.d.iloc[:, j]
        return (s if rows is None else s.iloc[list(rows)]).tolist()

    def order(self, j, down):
        s = self.d.iloc[:, j].reset_index(drop=True)
        return s.sort_values(ascending=not down, kind="stable", na_position="last").index.tolist()

    def compare(self, j, op, value):
        s = self.d.iloc[:, j]
        if not comparable(getattr(s.dtype, "kind", "O"), op, value):
            raise TypeError
        return (op(s, value) & s.notna()).fillna(False).tolist()


class PolarsGrid:
    at, lead = [], []

    def __init__(self, data):
        self.d = data if of(data, "polars", "DataFrame") else data.to_frame()
        self.rows, self.width = self.d.shape

    def head(self, j):
        kind = str(self.d.dtypes[j])
        return self.d.columns[j], kind[:60], bool(re.match(r"U?Int|Float|Decimal", kind))

    def index(self, rows):
        return [str(i) for i in rows]

    def values(self, j, rows=None):
        s = self.d.to_series(j)
        if rows is None:
            return s.to_list()
        if type(rows) is range:
            return s.slice(rows.start, len(rows)).to_list()
        return [s[i] for i in rows]

    def order(self, j, down):
        return self.d.to_series(j).arg_sort(descending=down, nulls_last=True).to_list()

    def compare(self, j, op, value):
        if type(value) is str or not self.head(j)[2]:
            raise TypeError
        return [bool(v) for v in op(self.d.to_series(j), value).to_list()]


def grid_of(obj, at):
    if of(obj, "numpy", "ndarray"):
        return ArrayGrid(obj, at)
    return PolarsGrid(obj) if of(obj, "polars", "DataFrame", "Series") else PandasGrid(obj)


def matching(grid, j, query):
    """Which rows a filter keeps: "> 5", "= Oslo", or text that the cell contains."""
    m = re.match(r"\s*(<=|>=|==|!=|=|<|>)\s*(.*\S)", query)
    if m:
        op, value = OPS[m[1]], m[2]
        try:
            number = float(value) if re.search(r"[.eEn]", value) else int(value)
        except ValueError:
            number = value
        for v in dict.fromkeys((number, value)):
            try:
                return grid.compare(j, op, v)
            except KeyboardInterrupt:
                raise
            except Exception:
                pass  # not something this column can be compared with, so compare its text
        if type(number) is str or op in (operator.eq, operator.ne):
            return [op(cell_text(v), value) for v in grid.values(j)]
        return [op(v, number) for v in map(as_number, grid.values(j))]
    query = query.strip().lower()
    return [query in cell_text(v).lower() for v in grid.values(j)]


order_cache = (None, None)  # the last sorted or filtered view: paging doesn't sort again


def positions(grid, path, req):
    """The rows to show, in order."""
    global order_cache
    sort, filters = req.get("sort"), {int(j): q for j, q in (req.get("filters") or {}).items() if q.strip() and int(j) < grid.width}
    if sort and not 0 <= sort[0] < grid.width:
        sort = None
    if not sort and not filters:
        return range(grid.rows)
    if grid.rows > SORT_MAX:
        raise ValueError(f"This has more than {SORT_MAX:,} rows, which is too many to sort or filter here.")
    wanted = json.dumps([path, grid.at, sort, sorted(filters.items())])
    if order_cache[0] == wanted:
        return order_cache[1]
    rows = range(grid.rows)
    if sort:
        try:
            rows = grid.order(*sort)
        except KeyboardInterrupt:
            raise
        except Exception:  # mixed types have no order of their own
            texts = [cell_text(v) for v in grid.values(sort[0])]
            rows = sorted(rows, key=texts.__getitem__, reverse=sort[1])
    for j, query in filters.items():
        keep = matching(grid, j, query)
        rows = [i for i in rows if keep[i]]
    rows = array.array("q", rows)
    order_cache = (wanted, rows)
    return rows


def grid_page(obj, path, req, limit, width, room=200):
    grid = grid_of(obj, req.get("at"))
    rows = positions(grid, path, req)
    offset = max(0, min(req.get("offset", 0), (len(rows) - 1) // limit * limit)) if len(rows) else 0
    left = max(0, min(req.get("left", 0), (grid.width - 1) // width * width)) if grid.width else 0
    page = rows[offset:offset + limit]
    page = page if type(page) is range else page.tolist()
    columns = range(left, min(grid.width, left + width))
    heads = [grid.head(j) for j in columns]
    parts = [[cell(v, room) for v in grid.values(j, page)] for j in columns]
    return {"rows": len(rows), "total": grid.rows, "width": grid.width, "offset": offset, "left": left,
            "lead": grid.lead, "at": grid.at, "index": grid.index(page),
            "columns": [{"name": str(n), "type": t, "number": bool(k)} for n, t, k in heads],
            "cells": [list(row) for row in zip(*parts)]}


def picture(obj):
    buf = io.BytesIO()
    if of(obj, "matplotlib.figure", "Figure"):
        obj.savefig(buf, format="png", bbox_inches="tight")
    else:
        copy = obj.copy()
        copy.thumbnail((2000, 2000))
        (copy if copy.mode in ("1", "L", "LA", "P", "RGB", "RGBA") else copy.convert("RGB")).save(buf, format="PNG")
    return base64.b64encode(buf.getvalue()).decode()


def open_var(req):
    path = req["path"]
    obj = find(path)
    info = describe(obj)
    offset = max(0, req.get("offset", 0))
    if info["view"] == "grid":
        info["grid"] = grid_page(obj, path, req, 100, 50)
    elif info["view"] == "tree":
        info["children"] = [{"label": label, **describe(v)} for label, v in itertools.islice(children(obj), offset, offset + 100)]
        info["count"] = length(obj) if length(obj) is not None else len(fields(obj))
    elif info["view"] == "image":
        info["image"] = picture(obj)
    elif issubclass(type(obj), str):
        info["text"], info["count"] = str.__getitem__(obj, slice(offset, offset + PAGE_TEXT)), length(obj)
    else:
        info["text"] = short(obj, PAGE_TEXT, 10)
    return info


def copy_var(req):
    path = req["path"]
    obj = find(path)
    if issubclass(type(obj), str):
        return {"text": str.__getitem__(obj, slice(0, DATA_CAP)), "cut": length(obj) > DATA_CAP}
    if describe(obj)["view"] != "grid":
        text = short(obj, TEXT_CAP, 50)
        return {"text": text, "cut": len(text) > TEXT_CAP}
    width = min(200, grid_of(obj, req.get("at")).width) or 1
    limit = COPY_MAX // width
    g = grid_page(obj, path, {**req, "offset": 0, "left": 0}, limit, width, PAGE_TEXT)
    line = lambda first, cells: "\t".join(re.sub(r"[\t\r\n]+", " ", c if type(c) is str else c["missing"]) for c in [first, *cells])
    lines = [line("", [c["name"] for c in g["columns"]])] + [line(i, r) for i, r in zip(g["index"], g["cells"])]
    return {"text": "\n".join(lines) + "\n", "cut": g["rows"] > limit or g["width"] > width}


def delete_var(req):
    global order_cache
    order_cache = (None, None)
    if ns.pop(req["name"], S) is S:
        raise LookupError(f"{req['name']} no longer exists.")


def on_vars(req):
    global running
    do, reply = req["vars"], {"event": "reply", "req": req["req"]}
    main = threading.main_thread().ident
    timer = threading.Timer(TABLE_SECONDS if do["do"] == "list" else VARS_SECONDS, lambda: signal.pthread_kill(main, signal.SIGINT))
    timer.daemon = True
    timer.start()
    try:
        running = True
        reply["result"] = {"list": lambda _: table(), "open": open_var, "copy": copy_var, "delete": delete_var}[do["do"]](do)
        running = False
    except LookupError as e:
        running, reply["error"] = False, str(e.args[0]) if e.args else "It no longer exists."
    except KeyboardInterrupt:
        running, reply["error"] = False, "This took too long to show, so it was stopped."
    except BaseException as e:
        running, reply["error"] = False, f"{type_name(type(e))}: {str(e)[:300]}"
    timer.cancel()
    timer.join()  # so that it can't stop the next cell instead
    S.send(reply)
