import signal
import sys

from pywayland.client import Display
from protocols.wlr_virtual_pointer_unstable_v1 import ZwlrVirtualPointerManagerV1


with Display() as display:
    registry = display.get_registry()
    managers = []

    def bind(registry, name, interface, version):
        if interface == ZwlrVirtualPointerManagerV1.name:
            managers.append(registry.bind(name, ZwlrVirtualPointerManagerV1, 1))

    registry.dispatcher["global"] = bind
    display.roundtrip()
    pointer = managers[0].create_virtual_pointer(None)
    display.roundtrip()
    with open(sys.argv[1], "w"):
        pass
    signal.pause()
