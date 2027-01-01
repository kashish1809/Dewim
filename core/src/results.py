"""Puts numbers, tables and figures from Python into LaTeX and Markdown reports.

    import dewim
    dewim.value("accuracy", 0.93, "{:.1%}")
    dewim.table("scores", [{"model": "A", "f1": 0.91}, {"model": "B", "f1": 0.88}])
    dewim.figure("loss", plt)          # or the path of an image

A report shows them by name: \\result{accuracy} in LaTeX, after
\\input{results/values.tex} in the preamble, and {{accuracy}} in Markdown.

Everything goes to plain files in the project's results folder. dewim.json
holds all of it; values.tex and the .tex, .md and image files are made from it.
Another language can write dewim.json itself. Then this makes the rest:

    python dewim.py path/to/results

The results folder is the nearest one with a dewim.json, at or above the program;
then "results" beside the nearest .git; then "results" beside the program.

Needs only Python 3.8 or newer. This file can be copied into any project.
"""

import hashlib
import io
import json
import linecache
import os
import re
import sys
import threading
import time
from contextlib import contextmanager

try:
    import fcntl
except ImportError:  # not on Windows
    fcntl = None

__all__ = ["value", "table", "figure"]

NAME = re.compile(r"[A-Za-z0-9](?:\w|[.-](?=[A-Za-z0-9]))*", re.ASCII)
IMAGES = (".pdf", ".png", ".jpg", ".jpeg", ".svg")
_thread_lock = threading.RLock()


def value(name, value, fmt=None):
    """Save a number or a text. `fmt` is how to write it, such as "{:.1%}" or ".3f". Returns the value."""
    plain = _plain(value)
    number = plain if _is_number(plain) and abs(plain) < float("inf") else None
    _save(name, {"type": "value", "text": _text(plain, fmt), "value": number})
    return value


def table(name, data, columns=None, fmt=None):
    """Save a table: a pandas DataFrame, a list of dicts, a dict of columns, or a list of rows with `columns`.

    `fmt` is how to write numbers with decimals, such as "{:.2f}", or a dict of these by column.
    """
    if hasattr(data, "itertuples"):
        # The index only when it says something, not when it just counts the rows.
        index = [] if type(data.index).__name__ == "RangeIndex" else [n or "" for n in data.index.names]
        data = data.reset_index() if index else data
        head = [" ".join(map(str, c)) if isinstance(c, tuple) else c for c in data.columns]
        head[:len(index)] = index
        rows = list(data.itertuples(index=False, name=None))
    elif isinstance(data, dict):
        head = list(data)
        if len({len(c) for c in data.values()}) > 1:
            raise ValueError("The columns of a table must be equally long.")
        rows = list(zip(*data.values()))
    else:
        head, rows = list(columns or []), list(data)
        if rows and all(isinstance(r, dict) for r in rows):
            head = list(dict.fromkeys(k for r in rows for k in r))
            rows = [[r.get(k) for k in head] for r in rows]
    if columns and head != list(columns):
        picked = [head.index(c) for c in columns]
        head, rows = list(columns), [[r[i] for i in picked] for r in rows]
    rows = [[_plain(v) for v in r] for r in rows]
    width = len(head) or max(map(len, rows), default=0)
    if any(len(r) != width for r in rows):
        raise ValueError("The rows of a table must be as long as its heading.")

    def write(i, v):
        if isinstance(fmt, dict):
            return _text(v, fmt.get(head[i]))
        return _text(v, fmt if isinstance(v, float) else None)

    right = [any(_is_number(r[i]) for r in rows) and all(_is_number(r[i]) or r[i] in ("", None) for r in rows) for i in range(width)]
    rows = [["" if v is None else write(i, v) for i, v in enumerate(r)] for r in rows]
    _save(name, {"type": "table", "columns": [str(c) for c in head], "rows": rows, "right": right})


def figure(name, figure):
    """Save a figure: matplotlib.pyplot or one of its figures, a Pillow image, or the path of a PDF, PNG, JPEG or SVG file."""
    images, source = {}, None
    if isinstance(figure, (str, os.PathLike)):
        source = os.path.realpath(figure)
        ext = os.path.splitext(source)[1].lower()
        if ext not in IMAGES:
            raise ValueError("A figure file must be one of " + ", ".join(IMAGES) + ".")
        with open(source, "rb") as f:
            images[ext] = f.read()
    elif hasattr(figure, "savefig"):
        # A PDF stays sharp in LaTeX, and a PNG shows in Markdown. Without a date, equal figures give equal files.
        for ext, options in ((".pdf", {"metadata": {"CreationDate": None}}), (".png", {"dpi": 200})):
            out = io.BytesIO()
            figure.savefig(out, format=ext[1:], bbox_inches="tight", **options)
            images[ext] = out.getvalue()
    elif hasattr(figure, "save"):
        out = io.BytesIO()
        figure.save(out, format="PNG")
        images[".png"] = out.getvalue()
    else:
        raise TypeError("A figure must be matplotlib.pyplot, a figure or the path of an image.")
    _save(name, {"type": "figure", "files": [f"{name}{ext}" for ext in images]}, dict(zip((f"{name}{ext}" for ext in images), images.values())), source)


# ---------- Values ----------

def _plain(v):
    """A NumPy number as an ordinary one."""
    return v.item() if hasattr(v, "item") and getattr(v, "size", 1) == 1 else v


def _is_number(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def _text(v, fmt=None):
    if fmt is not None:
        return fmt.format(v) if "{" in fmt else format(v, fmt)
    return f"{v:.4g}" if isinstance(v, float) else str(v)


# ---------- Who made it ----------

def _hash(data):
    """A short fingerprint of source code, to notice later that it has changed."""
    return hashlib.sha256(data).hexdigest()[:16]


def _source(path):
    try:
        with open(path, "rb") as f:
            return _hash(f.read())
    except OSError:
        return None


def _main_file():
    path = getattr(sys.modules.get("__main__"), "__file__", None)
    # Not a tool such as pytest, which runs the user's program.
    ours = path and path.endswith(".py") and os.path.isfile(path) and not {"site-packages", "dist-packages"} & set(os.path.normpath(path).split(os.sep))
    return os.path.realpath(path) if ours else None


# Taken now, as the file may be edited while a long program runs.
_sources = {path: _source(path) for path in [_main_file()] if path}


def _notebook():
    return os.environ.get("DEWIM_NOTEBOOK") or os.environ.get("JPY_SESSION_NAME")


def _folder():
    program = _main_file() or _notebook()  # a cell may have changed the current folder
    start = os.path.dirname(os.path.realpath(program)) if program and os.path.isfile(program) else os.path.realpath(os.getcwd())
    home = os.path.realpath(os.path.expanduser("~"))
    above, folder = [], start
    while folder != home and os.path.dirname(folder) != folder:
        above.append(folder)
        folder = os.path.dirname(folder)
    for mark in ("results/dewim.json", ".git"):
        for folder in above:
            if os.path.exists(os.path.join(folder, mark)):
                return os.path.join(folder, "results")
    return os.path.join(start, "results")


def _made_by(project):
    """The file that makes a result, named from the project folder, and fingerprints of its code."""
    frame = sys._getframe()
    while frame and frame.f_code.co_filename == __file__:
        frame = frame.f_back
    caller = frame.f_code.co_filename if frame else ""
    notebook = _notebook()
    if notebook and (caller.startswith("<cell") or "ipykernel" in caller):
        name = _inside(notebook, project)
        return name, {name: _hash("".join(linecache.getlines(caller)).encode())} if name else {}
    code = {}
    for path in (_main_file(), os.path.realpath(caller) if os.path.isfile(caller) else None):
        name = path and _inside(path, project)
        if name:
            code[name] = _sources.setdefault(path, _source(path))
    return next(iter(code), None), code


def _inside(path, project):
    try:
        name = os.path.relpath(os.path.realpath(path), project)
    except ValueError:  # another drive on Windows
        return None
    return None if name.split(os.sep)[0] == ".." else name.replace(os.sep, "/")


# ---------- Files ----------

@contextmanager
def _locked(folder):
    """One program at a time. The lock is on the folder itself, and ends with the program."""
    with _thread_lock:
        if os.name == "nt":
            with _mutex(folder):
                yield
            return
        if not fcntl:
            yield
            return
        fd = os.open(folder, os.O_RDONLY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            yield
        finally:
            os.close(fd)


@contextmanager
def _mutex(folder):
    """Windows can't lock a folder, so there the lock is an object of the system, named after the folder."""
    import ctypes
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateMutexW.restype = ctypes.c_void_p
    kernel32.CreateMutexW.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_wchar_p]
    kernel32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
    kernel32.ReleaseMutex.argtypes = kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
    mutex = kernel32.CreateMutexW(None, False, "dewim-" + _hash(os.path.normcase(os.path.realpath(folder)).encode()))
    if not mutex:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        # In short waits, so that Ctrl+C still works. 258 says that the time is up.
        while kernel32.WaitForSingleObject(mutex, 200) == 258:
            pass
        try:
            yield
        finally:
            kernel32.ReleaseMutex(mutex)
    finally:
        kernel32.CloseHandle(mutex)


def _read(folder):
    path = os.path.join(folder, "dewim.json")
    try:
        with open(path, encoding="utf-8") as f:
            entries = json.load(f)
    except FileNotFoundError:
        return {}
    except ValueError as e:
        raise ValueError(f"{path} isn't valid JSON ({e}). Fix or delete it.") from None
    if not isinstance(entries, dict) or not all(isinstance(e, dict) for e in entries.values()):
        raise ValueError(f"{path} doesn't hold results. Fix or delete it.")
    return entries


def _write(path, data):
    """Write all or nothing, and leave a file that is right already alone."""
    try:
        with open(path, "rb") as f:
            if f.read() == data:
                return
    except OSError:
        pass
    new = os.path.join(os.path.dirname(path), f".{os.path.basename(path)}.{os.getpid()}.new")
    try:
        with open(new, "wb") as f:
            f.write(data)
        _replace(new, path)
    except BaseException:
        if os.path.exists(new):
            os.remove(new)
        raise


def _replace(new, path):
    for wait in range(1, 20):
        try:
            return os.replace(new, path)
        except PermissionError:
            if os.name != "nt":
                raise
            time.sleep(wait / 100)  # another program reads the old file just now, which Windows doesn't let go of
    os.replace(new, path)


def _save(name, entry, images={}, source=None):
    if not isinstance(name, str) or not NAME.fullmatch(name):
        raise ValueError(f"{name!r} can't be the name of a result. Use letters, digits and _, with single dots or dashes between them.")
    if name.lower() == "values":
        raise ValueError("A result can't be called values, as values.tex holds all of them.")
    folder = _folder()
    os.makedirs(folder, exist_ok=True)
    entry["from"], entry["code"] = _made_by(os.path.dirname(folder))
    entry["time"] = int(time.time())
    with _locked(folder):
        entries = _read(folder)
        old = set(_files(entries.get(name, {})))
        entries[name] = entry
        texts = _texts(entries)
        for file in images:
            path = os.path.join(folder, file)
            if file not in old and os.path.lexists(path) and os.path.realpath(path) != source:
                raise _taken(path)
        _check(folder, texts)
        for file, data in images.items():
            _write(os.path.join(folder, file), data)
        lines = [f"  {json.dumps(k)}: {json.dumps(v, ensure_ascii=False)}" for k, v in sorted(entries.items())]
        _write(os.path.join(folder, "dewim.json"), ("{\n" + ",\n".join(lines) + "\n}\n").encode())
        _write_texts(folder, texts)


def _taken(path):
    return FileExistsError(f"{path} already exists and wasn't made by dewim. Move it, or choose another name for the result.")


def _check(folder, texts):
    """Never replace a file that somebody wrote by hand."""
    for file in texts:
        path = os.path.join(folder, file)
        if os.path.lexists(path):
            with open(path, "rb") as f:
                if MARK.encode() not in f.readline():
                    raise _taken(path)


def _write_texts(folder, texts):
    for file, text in texts.items():
        _write(os.path.join(folder, file), text.encode())
    os.utime(os.path.join(folder, "values.tex"))  # not older than dewim.json, so Dewim knows that it is up to date


def build(folder):
    """Make values.tex and the tables from the dewim.json in `folder`."""
    with _locked(folder):
        texts = _texts(_read(folder))
        _check(folder, texts)
        _write_texts(folder, texts)


# ---------- LaTeX and Markdown ----------

MARK = "Made by dewim from dewim.json. Changes here are lost."
TEX = {"\\": r"\textbackslash{}", "{": r"\{", "}": r"\}", "$": r"\$", "&": r"\&", "#": r"\#", "%": r"\%", "_": r"\_",
       "^": r"\textasciicircum{}", "~": r"\textasciitilde{}", "<": r"\textless{}", ">": r"\textgreater{}", "|": r"\textbar{}", '"': "''"}

START = r"""%% %s
%% In the preamble: \input{results/values.tex}   In the text: \result{name}
\providecommand\resultsdir{results/}
\providecommand\result{}
\renewcommand\result[1]{\ifcsname dewim@#1\endcsname\csname dewim@#1\endcsname\else\dewimmissing{#1}\fi}
\protected\def\dewimmissing#1{\textbf{[no result: \texttt{\detokenize{#1}}]}\PackageWarning{dewim}{There is no result called \detokenize{#1}}}
""" % MARK


def _tex(text):
    return "".join(TEX.get(c, c) for c in " ".join(str(text).split()))


def _markdown(text):
    return re.sub(r"([\\`*_\[\]<>|$~^#])", r"\\\1", " ".join(str(text).split()))


def _files(entry):
    """The images of a figure that are in the results folder itself."""
    files = entry.get("files") if entry.get("type") == "figure" else None
    return [f for f in files or [] if isinstance(f, str) and re.fullmatch(r"[\w-][\w.-]*", f, re.ASCII)]


def _texts(entries):
    """The text files that belong to these results."""
    texts, lines = {}, []
    if any(e.get("type") == "figure" for e in entries.values()):
        lines.append(r"\ifdefined\includegraphics\else\RequirePackage{graphicx}\fi")
    for name, entry in sorted(entries.items()):
        if not NAME.fullmatch(name) or name.lower() == "values":
            continue
        kind = entry.get("type")
        if kind == "table":
            head, rows = [entry.get(k) if isinstance(entry.get(k), list) else [] for k in ("columns", "rows")]
            rows = [r for r in rows if isinstance(r, list)]
            width = max(map(len, [head, *rows]), default=0)
            if not width:
                continue
            right = entry.get("right") if isinstance(entry.get("right"), list) else []
            right = [i < len(right) and right[i] is True for i in range(width)]
            fill = lambda r, how: [how(c) for c in r] + [""] * (width - len(r))
            row = lambda r: " & ".join(fill(r, _tex)) + r" \\"
            texts[f"{name}.tex"] = "\n".join([
                f"% {MARK}", r"\begin{tabular}{%s}" % "".join("r" if r else "l" for r in right), r"\hline",
                *([row(head), r"\hline"] if head else []), *map(row, rows), r"\hline", r"\end{tabular}%", ""])
            row = lambda r: "| " + " | ".join(fill(r, _markdown)) + " |"
            texts[f"{name}.md"] = "\n".join([
                f"<!-- {MARK} -->", "", row(head), "|" + "|".join("--:" if r else "---" for r in right) + "|", *map(row, rows), ""])
            body = r"\input{\resultsdir %s.tex}" % name
        elif kind == "figure":
            files = {os.path.splitext(f)[1].lower(): f for f in _files(entry)}
            file = next((files[e] for e in (".pdf", ".png", ".jpg", ".jpeg") if e in files), None)
            if not file:
                continue
            body = r"\includegraphics[width=\linewidth]{\resultsdir %s}" % file
        else:
            text = entry.get("text", entry.get("value"))
            if text is None:
                continue
            body = _tex(text)
        lines.append(r"\expandafter\def\csname dewim@%s\endcsname{%s}" % (name, body))
    texts["values.tex"] = START + "\n".join(lines) + "\n"
    return texts


if __name__ == "__main__":
    try:
        build(sys.argv[1] if len(sys.argv) > 1 else "results")
    except (OSError, ValueError) as e:
        sys.exit(str(e))
