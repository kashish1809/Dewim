from .core.interactiveshell import InteractiveShell

version_info = (9, 0, 0)


def get_ipython():
    if InteractiveShell.initialized():
        return InteractiveShell.instance()
