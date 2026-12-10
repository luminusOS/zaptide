#!/usr/bin/env python3
import os
from pathlib import Path
import shlex
import socket
import sys


def main(action, title="", *coordinates):
    if (os.getenv("ZAPTIDE_TEST_PRIVATE_WAYLAND") != "1"
            or os.getenv("WAYLAND_DISPLAY") != "zaptide-test" or os.getenv("DISPLAY")):
        sys.exit("Run with .github/tests/run-wayland --input")
    point = ["-", "-"]
    if action != "capture" and coordinates:
        point = [str(round(float(value))) for value in coordinates]
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(5)
        client.connect(str(Path(os.environ["XDG_RUNTIME_DIR"]) / "input.sock"))
        client.sendall((shlex.join([action, title, *point]) + "\n").encode())
        with client.makefile("rb") as stream:
            reply = stream.read()
    if action == "capture" and reply.startswith(b"\x89PNG\r\n\x1a\n"):
        if coordinates[0] == "-":
            sys.stdout.buffer.write(reply)
        else:
            Path(coordinates[0]).write_bytes(reply)
    elif action == "popup" and reply:
        print(reply.decode("ascii"))
    elif reply != b"ok":
        sys.exit(f"Mutter input command failed: {action} {title}")


if __name__ == "__main__":
    main(*sys.argv[1:])
