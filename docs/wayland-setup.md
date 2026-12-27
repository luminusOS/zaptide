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

For display-only checks, `.github/tests/run-wayland COMMAND` runs the command
under headless Mutter without the plugin. Neither mode requires a graphical login.
