from IPython import get_ipython
from IPython.display import clear_output, display

from .controls import *
from .controls import VBox
from .widget import Widget


def show_inline_matplotlib_plots():
    pass  # the real one looks for ipykernel's matplotlib backend


def interactive_output(f, controls):
    out = Output()

    def observer(change):
        kwargs = {k: v.value for k, v in controls.items()}
        show_inline_matplotlib_plots()
        with out:
            clear_output(wait=True)
            f(**kwargs)
            show_inline_matplotlib_plots()
    for w in controls.values():
        w.observe(observer, "value")
    observer(None)
    return out


def _widget(name, value):
    if isinstance(value, Widget):
        value.description = value.description or name
        return value
    if isinstance(value, bool):
        return Checkbox(value=value, description=name)
    if isinstance(value, str):
        return Text(value=value, description=name)
    if isinstance(value, int):
        return IntSlider(value=value, min=-value, max=3 * value, description=name)
    if isinstance(value, tuple):
        return IntSlider(value=(value[0] + value[1]) // 2, min=value[0], max=value[1], description=name)
    return Dropdown(options=value, description=name)


class interactive(VBox):
    def __init__(self, f, **kwargs):
        controls = {k: _widget(k, v) for k, v in kwargs.items()}
        out = Output()
        super().__init__([*controls.values(), out])
        self.__dict__.update(f=f, controls=controls, out=out, result=None)
        for w in controls.values():
            w.observe(self.update, "value")
        self.update()

    def update(self, *_):
        try:
            show_inline_matplotlib_plots()
            with self.out:
                clear_output(wait=True)
                self.__dict__["result"] = self.f(**{k: w.value for k, w in self.controls.items()})
                show_inline_matplotlib_plots()
                if self.result is not None:
                    display(self.result)
        except Exception:
            shell = get_ipython()
            if shell:
                shell.showtraceback()


def interact(f=None, **kwargs):
    if f is None:
        return lambda f: interact(f, **kwargs)
    w = interactive(f, **kwargs)
    f.widget = w
    display(w)
    return f
