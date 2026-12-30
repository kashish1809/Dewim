import uuid

from IPython.core.interactiveshell import InteractiveShell


class DisplayHandle:
    def __init__(self, display_id):
        self.display_id = display_id

    def update(self, obj, **kwargs):
        display(obj, display_id=self.display_id, update=True, **kwargs)


class HTML:
    def __init__(self, data):
        self.data = data

    def _repr_html_(self):
        return self.data


def display(*objs, metadata=None, transient=None, display_id=None, raw=False, clear=False, **kwargs):
    if not InteractiveShell.initialized():
        print(*objs)
        return
    shell, transient = InteractiveShell.instance(), dict(transient or {})
    if clear:
        clear_output(wait=True)
    if display_id:
        transient["display_id"] = display_id = uuid.uuid4().hex if display_id is True else display_id
    if transient:
        kwargs["transient"] = transient
    for obj in objs:
        data, md = (obj, metadata) if raw else shell.display_formatter.format(obj)
        if data:
            shell.display_pub.publish(data=data, metadata=md, **kwargs)
    return DisplayHandle(display_id) if display_id else None


def clear_output(wait=False):
    if InteractiveShell.initialized():
        InteractiveShell.instance().display_pub.clear_output(wait)
    else:
        print("\033[2K\r", end="")
