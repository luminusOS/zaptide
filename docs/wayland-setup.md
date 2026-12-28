# Private Wayland test setup

Run graphical tests from the repository root under Mutter. The wrapper starts a
1600×1000 headless output with software rendering and a private session bus.
For input tests, `--input` builds and loads a test plugin using the Fedora 45
`mutter-devel` headers. The plugin creates a virtual keyboard, pointer and
touchscreen before GTK starts, positions fixture windows, and captures the
private output.

```sh
.github/tests/run-wayland --input cargo test --locked --lib \
  application::motion::tests::wheel_input_stops_an_active_glide -- --ignored --exact
```

`--monitor WIDTHxHEIGHT`, before `--input` if both are used, gives the output another
size. A maximized window then has the room of a phone:

```sh
.github/tests/run-wayland --monitor 360x473 cargo test --locked --lib \
  phone_window::every_page_fits_the_display_of_a_phone -- --ignored
```

For display-only checks, `.github/tests/run-wayland COMMAND` runs the command
under headless Mutter without the plugin. Neither mode requires a graphical login.

## Try the app in a phone shell

`.github/tests/run-phone COMMAND` runs a command in [Phosh](https://phosh.mobi), on a
360×720 display inside a window of the current desktop, with its on-screen keyboard.
In a Fedora 45 toolbox that already builds ZapTide, install the shell and start the
offline demo:

```sh
sudo dnf install --setopt=install_weak_deps=False \
  phosh phoc stevia mutter-devkit xdg-desktop-portal-gtk dbus-daemon
cargo build --locked --features demo
.github/tests/run-phone cargo run --locked --features demo
```

- Input → Emulate touch, in the menu of the window, turns the mouse into a finger:
  drag to scroll, hold for a context menu, type on the on-screen keyboard.
- `--monitor 720x360`, before the command, turns the phone sideways. Other sizes work
  too.
- Settings and data are thrown away at the end, and the phone cannot reach the system
  services of the computer, such as its network.
- Closing the window or pressing Ctrl+C in the terminal ends the session.
