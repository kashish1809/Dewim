import datetime
import sys

from IPython import get_ipython
from IPython.core.interactiveshell import InteractiveShell
from IPython.display import clear_output

from .widget import Layout, Style, Widget

__all__ = ["Output"]


class DOMWidget(Widget):
    traits = {"layout": Layout, "style": Style, "tooltip": None, "description": "", "disabled": False}

    def __init__(self, *args, **values):
        for name, kind in (("layout", Layout), ("style", Style)):
            if isinstance(values.get(name), dict):
                values[name] = kind(**values[name])
        super().__init__(*args, **values)


def control(name, view=True, model=None, **traits):
    traits = {"_model_name": (model or name) + "Model", "_view_name": (model or name) + "View" if view else None, **traits}
    globals()[name] = type(name, (DOMWidget,), {"traits": traits})
    __all__.append(name)


NUMBER = {"continuous_update": True, "orientation": "horizontal", "readout": True}
TEXT = {"value": "", "placeholder": "​", "continuous_update": True}
for name, traits in {
    "IntSlider": {"value": 0, "min": 0, "max": 100, "step": 1, "readout_format": "d", **NUMBER},
    "FloatSlider": {"value": 0.0, "min": 0.0, "max": 10.0, "step": 0.1, "readout_format": ".2f", **NUMBER},
    "FloatLogSlider": {"value": 1.0, "min": 0.0, "max": 4.0, "step": 0.1, "base": 10.0, "readout_format": ".3g", **NUMBER},
    "IntRangeSlider": {"value": (25, 75), "min": 0, "max": 100, "step": 1, "readout_format": "d", **NUMBER},
    "FloatRangeSlider": {"value": (2.0, 6.0), "min": 0.0, "max": 10.0, "step": 0.1, "readout_format": ".2f", **NUMBER},
    "IntText": {"value": 0, "step": 1, "continuous_update": False},
    "FloatText": {"value": 0.0, "step": None, "continuous_update": False},
    "BoundedIntText": {"value": 0, "min": 0, "max": 100, "step": 1, "continuous_update": False},
    "BoundedFloatText": {"value": 0.0, "min": 0.0, "max": 100.0, "step": None, "continuous_update": False},
    "Text": TEXT, "Textarea": {**TEXT, "rows": None}, "Password": TEXT,
    "Combobox": {**TEXT, "options": (), "ensure_option": False},
    "Label": TEXT, "HTML": TEXT, "HTMLMath": TEXT,
    "Checkbox": {"value": False, "indent": True},
    "ToggleButton": {"value": False, "button_style": "", "icon": ""},
    "Valid": {"value": False, "readout": "Invalid"},
    "Button": {"button_style": "", "icon": ""},
    "ColorPicker": {"value": "black", "concise": False},
    "IntProgress": {"value": 0, "min": 0, "max": 100, "bar_style": "", "orientation": "horizontal"},
    "FloatProgress": {"value": 0.0, "min": 0.0, "max": 100.0, "bar_style": "", "orientation": "horizontal"},
    "Play": {"value": 0, "min": 0, "max": 100, "step": 1, "interval": 100, "playing": False, "repeat": False, "show_repeat": True},
    "Image": {"value": b"", "format": "png", "width": "", "height": ""},
    "Audio": {"value": b"", "format": "mp3"},
}.items():
    control(name, **traits)
for name in ("Box", "HBox", "VBox", "GridBox"):
    control(name, children=(), box_style="")
for name in ("Accordion", "Tab", "Stack"):
    control(name, children=(), titles=(), selected_index=None if name == "Accordion" else 0)
Button.on_click = lambda self, f: self._clicks.append(f)
for name in ("Datetime", "NaiveDatetime"):
    control(name + "Picker", model=name, value=None, min=None, max=None)
control("AnyWidget", _model_module="anywidget", model="Any")


def _box_init(self, children=(), **values):
    DOMWidget.__init__(self, children=tuple(children), **values)


for box in (Box, HBox, VBox, GridBox, Accordion, Tab, Stack):
    box.__init__ = _box_init


class DatePicker(DOMWidget):
    traits = {"_model_name": "DatePickerModel", "_view_name": "DatePickerView", "value": None, "min": None, "max": None, "step": 1}

    def _state(self, key=None):
        state, paths, buffers = super()._state(key)
        for k in ("value", "min", "max"):
            if d := state.get(k):
                state[k] = {"year": d.year, "month": d.month - 1, "date": d.day}
        return state, paths, buffers

    def from_json(self, name, value):
        return datetime.date(value["year"], value["month"] + 1, value["date"]) if name == "value" and value else value


class TimePicker(DOMWidget):
    traits = {"_model_name": "TimeModel", "_view_name": "TimeView", "value": None, "min": None, "max": None, "step": 60}

    def _state(self, key=None):
        state, paths, buffers = super()._state(key)
        if t := state.get("value"):
            state["value"] = {"hours": t.hour, "minutes": t.minute, "seconds": t.second, "milliseconds": 0}
        return state, paths, buffers

    def from_json(self, name, value):
        return datetime.time(value["hours"], value["minutes"], value["seconds"]) if name == "value" and value else value


class FileUpload(DOMWidget):
    traits = {"_model_name": "FileUploadModel", "_view_name": "FileUploadView", "value": (), "accept": "", "multiple": False,
              "button_style": "", "icon": "upload", "error": ""}


class _Selection(DOMWidget):
    traits = {"_options_labels": (), "index": None}

    def __init__(self, options=(), value=None, **values):
        pairs = [o if isinstance(o, tuple) else (str(o), o) for o in options]
        self.__dict__["_options"] = [v for _, v in pairs]
        many = self._many
        index = values.pop("index", None) or tuple(self._options.index(v) for v in value or ()) if many else self._options.index(value) if value is not None else values.pop("index", 0 if self._first else None)
        super().__init__(_options_labels=tuple(k for k, _ in pairs), index=index, **values)

    _many, _first = False, True

    def observe(self, f, names="value"):
        super().observe(lambda change: f({**change, "name": "value", "new": self.value}) if names == "value" else f(change),
                        "index" if names == "value" else names)

    @property
    def value(self):
        if self._many:
            return tuple(self._options[i] for i in self.index)
        return None if self.index is None else self._options[self.index]


for name, traits, many, first in (
    ("Dropdown", {}, False, True), ("RadioButtons", {"orientation": "vertical"}, False, True), ("Select", {"rows": 5}, False, True),
    ("SelectMultiple", {"rows": 5}, True, False), ("ToggleButtons", {"tooltips": (), "icons": (), "button_style": ""}, False, True),
    ("SelectionSlider", {**NUMBER}, False, True), ("SelectionRangeSlider", {**NUMBER}, True, False),
):
    globals()[name] = type(name, (_Selection,), {
        "traits": {"_model_name": name + "Model", "_view_name": name + "View", **traits}, "_many": many, "_first": first})
    __all__.append(name)
__all__ += ["DatePicker", "TimePicker", "FileUpload"]


class Output(DOMWidget):
    traits = {"_model_module": "@jupyter-widgets/output", "_model_name": "OutputModel", "_view_name": "OutputView",
              "msg_id": "", "outputs": ()}
    _depth = 0

    def _flush(self):
        sys.stdout.flush()
        sys.stderr.flush()

    def clear_output(self, *args, **kwargs):
        with self:
            clear_output(*args, **kwargs)

    def __enter__(self):
        self._flush()
        shell = get_ipython()
        if shell and shell.kernel:
            self.msg_id = shell.kernel.get_parent()["header"]["msg_id"]
            self.__dict__["_depth"] = self._depth + 1

    def __exit__(self, etype, evalue, tb):
        shell = None
        if etype is not None:
            shell = get_ipython()
            if shell:
                shell.showtraceback((etype, evalue, tb), tb_offset=0)
        self._flush()
        self.__dict__["_depth"] = self._depth - 1
        if self._depth == 0:
            self.msg_id = ""
        return True if shell else None

    def append_stdout(self, text):
        self.outputs += ({"output_type": "stream", "name": "stdout", "text": text},)

    def append_display_data(self, obj):
        data, metadata = InteractiveShell.instance().display_formatter.format(obj)
        self.outputs += ({"output_type": "display_data", "data": data, "metadata": metadata},)
