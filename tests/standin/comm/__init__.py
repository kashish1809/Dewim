from .base_comm import BaseComm, CommManager


class DummyComm(BaseComm):
    def publish_msg(self, msg_type, data=None, metadata=None, buffers=None, **keys):
        pass


_manager = CommManager()
create_comm = DummyComm


def get_comm_manager():
    return _manager
