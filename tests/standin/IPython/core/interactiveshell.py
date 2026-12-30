class InteractiveShell:
    @classmethod
    def initialized(cls):
        return False

    @classmethod
    def instance(cls):
        raise RuntimeError("The stand-in has no shell of its own.")
