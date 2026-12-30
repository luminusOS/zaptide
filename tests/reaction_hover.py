"""Run with .github/tests/run-wayland --input python3 tests/reaction_hover.py /path/to/demo."""

from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from PIL import Image

INPUT = Path(__file__).resolve().parents[1] / '.github/tests/wayland-input.py'


def wait_for(predicate, message, timeout=1):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(.01)
    raise AssertionError(message)


class Display:
    def demo_is_mapped(self, pid):
        return subprocess.run([INPUT, 'mapped', '', str(pid), '0'],
                              stderr=subprocess.DEVNULL).returncode == 0

    def screenshot(self):
        data = subprocess.check_output([INPUT, 'capture', '', '-'])
        return Image.open(BytesIO(data)).convert('RGB')

    def crop(self, x, y, width, height):
        return self.screenshot().crop((x, y, x + width, y + height)).convert('RGBA').tobytes()

    def move(self, x, y):
        subprocess.run([INPUT, 'move', '', str(x), str(y)], check=True)

    def click(self):
        subprocess.run([INPUT, 'click'], check=True)

    def type_text(self):
        for _ in range(8):
            subprocess.run([INPUT, 'm'], check=True)


def difference(a, b):
    return sum(1 for i in range(0, len(a), 4)
               if sum(abs(a[i + j] - b[i + j]) for j in range(3)) > 60)


def incoming_bubble(screen):
    x, y = 500, 330
    background = screen.getpixel((360, y))
    if screen.getpixel((x, y)) == background:
        raise AssertionError('expected an incoming message under the pointer')
    left = next(i for i in range(x, 360, -1) if screen.getpixel((i, y)) == background)
    top = next(i for i in range(y, 0, -1) if screen.getpixel((x, i)) == background)
    return left + 1, top + 1


def run_scenario(display, binary, demo_dir, scenario):
    with tempfile.TemporaryDirectory(prefix='reaction-hover-', dir=demo_dir) as output:
        env = os.environ.copy()
        env['ZAPTIDE_DEMO_DIR'] = output
        env['ZAPTIDE_DEMO_INTERACTIVE'] = '1'
        env['XDG_CONFIG_HOME'] = output
        gtk_config = Path(output) / 'gtk-4.0'
        gtk_config.mkdir()
        (gtk_config / 'settings.ini').write_text('[Settings]\ngtk-enable-animations=false\n')
        display.move(1200, 800)
        process = subprocess.Popen([binary], env=env)
        try:
            wait_for(lambda: display.demo_is_mapped(process.pid),
                     'demo window not mapped at expected size', 4)
            time.sleep(2.3)
            if process.poll() is not None:
                raise AssertionError(f'demo exited early: {process.returncode}')
            if scenario == 'quick':
                display.move(500, 735)
                display.click()
                time.sleep(.1)
            left, top = incoming_bubble(display.screenshot())
            bar = (left, top - 48, 252, 40)
            original = display.crop(*bar)
            def visible():
                return difference(original, display.crop(*bar)) > 1000
            display.move(left + 84, top + 25)
            wait_for(visible, 'reaction bar did not appear')
            display.move(left + 84, top - 4)
            time.sleep(.7)
            if not visible():
                raise AssertionError('reaction bar disappeared while parked in the gap')
            display.move(left + 84, top - 28)
            end = time.monotonic() + .7
            while time.monotonic() < end:
                if not visible():
                    raise AssertionError('reaction bar disappeared while hovered')
                time.sleep(.02)
            if scenario == 'hover':
                display.move(left + 84, top - 4)
                time.sleep(.08)
                display.move(left + 84, top - 28)
                time.sleep(.4)
                if not visible():
                    raise AssertionError('reaction bar disappeared after re-entry')
                display.move(500, 735)
                wait_for(lambda: not visible(), 'reaction bar did not hide after leaving')
            elif scenario == 'quick':
                display.move(left + 57, top - 28)
                time.sleep(.08)
                display.click()
                wait_for(lambda: not visible(), 'quick reaction did not hide bar')
                settings = Path(output) / 'zaptide' / 'settings.json'
                wait_for(settings.is_file, 'quick reaction did not save recent reactions')
                if json.loads(settings.read_text())['recent_reactions'][:1] != ['❤️']:
                    raise AssertionError('quick reaction did not update recent reactions')
                before = display.crop(470, 718, 200, 30)
                display.type_text()
                time.sleep(.2)
                if difference(before, display.crop(470, 718, 200, 30)) <= 100:
                    raise AssertionError('composer did not accept keyboard input after reaction')
            else:
                display.move(left + 237, top - 28)
                time.sleep(.08)
                screen_before = display.screenshot()
                display.click()
                def chooser():
                    result = subprocess.run([INPUT, 'popup', '', str(process.pid), '0'],
                                            capture_output=True, text=True)
                    if result.returncode == 0:
                        bounds = tuple(map(int, result.stdout.split()))
                        if bounds[2] - bounds[0] > 260 and bounds[3] - bounds[1] > 200:
                            return bounds
                wait_for(chooser, 'More Reactions did not open the chooser')
                popup = chooser()
                x, y, right, bottom = popup
                if x == 0 or y == 0 or right == screen_before.width or bottom == screen_before.height:
                    raise AssertionError('chooser reaches the output edge')
                left, top, width = x + 10, y + 70, right - x - 20
                original = screen_before.crop((left, top, left + width, top + 100)).convert('RGBA').tobytes()
                def rendered():
                    return difference(original, display.crop(left, top, width, 100)) > 1000
                wait_for(rendered, 'chooser content did not render')
                end = time.monotonic() + .5
                while time.monotonic() < end:
                    observed = chooser()
                    if process.poll() is not None or observed != popup or not rendered():
                        raise AssertionError(f'chooser stability: expected {popup}, observed {observed}, '
                                             f'process status {process.poll()}')
                    time.sleep(.02)
                screen = display.screenshot()
                face = None
                for py in range(y + 65, bottom - 45):
                    for px in range(x + 15, right - 15):
                        red, green, blue = screen.getpixel((px, py))
                        if (red > 190 and green > 125 and red >= green > blue + 75
                                and screen_before.getpixel((px, py)) != (red, green, blue)):
                            face = (px, py)
                            break
                    if face:
                        break
                if not face:
                    raise AssertionError(f'no rendered smiley found inside chooser {popup}')
                display.move(*face)
                display.click()
                settings = Path(output) / 'zaptide' / 'settings.json'
                wait_for(settings.is_file, 'chooser selection did not save a reaction')
                if not json.loads(settings.read_text()).get('recent_reactions'):
                    raise AssertionError('chooser selection did not record a reaction')
            print(f'PASS {scenario}', flush=True)
        finally:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=5)


def main():
    if len(sys.argv) != 2:
        raise SystemExit(f'Usage: {sys.argv[0]} /absolute/path/to/zaptide-demo')
    binary = Path(sys.argv[1])
    demo_dir = os.environ.get('ZAPTIDE_DEMO_DIR', '')
    required = ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME',
                'XDG_STATE_HOME', 'XDG_RUNTIME_DIR', 'WAYLAND_DISPLAY', 'DBUS_SESSION_BUS_ADDRESS')
    missing = [key for key in required if not os.environ.get(key)]
    if not binary.is_absolute() or not binary.is_file() or not os.access(binary, os.X_OK):
        raise SystemExit('Supply an absolute path to an executable synthetic demo binary')
    if not demo_dir or not Path(demo_dir).is_dir():
        raise SystemExit('ZAPTIDE_DEMO_DIR must name a writable private directory')
    if missing:
        raise SystemExit(f'Private display/session environment missing: {missing}')
    display = Display()
    for scenario in ('hover', 'quick', 'more'):
        run_scenario(display, str(binary), demo_dir, scenario)



if __name__ == '__main__':
    main()
