#!/usr/bin/env python3
import json
import os
from pathlib import Path
import subprocess
import sys


def windows(node):
    if node.get("app_id"):
        yield node
    for child in node["nodes"] + node["floating_nodes"]:
        yield from windows(child)


def sway(command):
    subprocess.run(["swaymsg", "-q", command], check=True)


def main(action, title="", *coordinates):
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    socket = Path(os.environ["SWAYSOCK"])
    if (os.getenv("ZAPTIDE_TEST_PRIVATE_WAYLAND") != "1" or
            socket.parent != runtime or not socket.is_socket() or
            not (runtime / "sway.conf").is_file()):
        sys.exit("Run with .github/tests/run-input-tests")
    if action == "reset":
        tree = json.loads(subprocess.check_output(["swaymsg", "-t", "get_tree", "-r"]))
        if any(windows(tree)):
            sys.exit("Previous test left a window on the private display")
        sway("seat seat0 cursor release button1")
        sway("seat seat0 cursor set 0 0")
        return
    if title:
        tree = json.loads(subprocess.check_output(["swaymsg", "-t", "get_tree", "-r"]))
        window = next(node for node in windows(tree) if node["name"] == title)
        target = f'[con_id={window["id"]}]'
        if action == "focus":
            sway(f"{target} focus")
            return
    if action == "capture":
        region = []
        if title:
            bounds = window["rect"]
            region = ["-g", "{x},{y} {width}x{height}".format(**bounds)]
        subprocess.run(["grim", *region, coordinates[0]], check=True)
        return
    if coordinates:
        x, y = (round(float(value)) for value in coordinates)
        if action == "resize":
            sway(f"{target} resize set width {x} px height {y} px")
            return
        if action == "position":
            sway(f"{target} move position {x} {y}")
            return
        if title:
            x += window["rect"]["x"]
            y += window["rect"]["y"]
        sway(f"seat seat0 cursor set {x} {y}")
    if action == "move":
        return
    buttons = {"click": 1, "press": 1, "release": 1, "wheel-up": 4, "wheel-down": 5}
    if action in buttons:
        for event in ("press", "release"):
            if action not in ("press", "release") or action == event:
                sway(f"seat seat0 cursor {event} button{buttons[action]}")
        return
    if title and not window["focused"]:
        sway(f"{target} focus")
    modifiers = ["-M", "shift"] if action.startswith("Shift+") else []
    subprocess.run(["wtype", *modifiers, "-k", action.removeprefix("Shift+")], check=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
