import uuid

import comm


class BaseComm:
    def __init__(self, target_name="comm", data=None, metadata=None, buffers=None, comm_id=None, primary=True,
                 target_module=None, **_):
        self.comm_id = comm_id or uuid.uuid4().hex
        self.target_name, self.target_module = target_name, target_module
        self._msg_callback = None
        self._closed = True
        if primary:
            self.open(data, metadata, buffers)
        else:
            self._closed = False

    def open(self, data=None, metadata=None, buffers=None):
        manager = comm.get_comm_manager()
        manager.register_comm(self)
        try:
            self.publish_msg("comm_open", data=data, metadata=metadata, buffers=buffers,
                             target_name=self.target_name, target_module=self.target_module)
            self._closed = False
        except Exception:
            manager.unregister_comm(self)
            raise

    def send(self, data=None, metadata=None, buffers=None):
        self.publish_msg("comm_msg", data=data, metadata=metadata, buffers=buffers)

    def close(self, data=None, metadata=None, buffers=None, deleting=False):
        if self._closed:
            return
        self._closed = True
        self.publish_msg("comm_close", data=data, metadata=metadata, buffers=buffers)
        if not deleting:
            comm.get_comm_manager().unregister_comm(self)

    def __del__(self):
        try:
            self.close(deleting=True)
        except Exception:
            pass

    def on_msg(self, callback):
        self._msg_callback = callback

    def handle_msg(self, msg):
        if self._msg_callback:
            from IPython import get_ipython
            shell = get_ipython()
            if shell:
                shell.events.trigger("pre_execute")
            self._msg_callback(msg)
            if shell:
                shell.events.trigger("post_execute")


class CommManager:
    def __init__(self):
        self.comms, self.targets = {}, {}

    def register_target(self, name, f):
        self.targets[name] = f

    def register_comm(self, comm):
        self.comms[comm.comm_id] = comm
        return comm.comm_id

    def unregister_comm(self, comm):
        self.comms.pop(comm.comm_id)
