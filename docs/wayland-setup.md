# Private Wayland test setup

Run input tests from the repository root under Sway. The wrapper starts a
1600×1000 headless output with software rendering and a private session bus.
It creates a virtual pointer before starting GTK. `wtype` sends keystrokes,
`swaymsg` moves the pointer and focuses fixture windows, and `grim` captures
only the private output.

```sh
.github/tests/run-input-tests cargo test --locked --lib \
  application::motion::tests::wheel_input_stops_an_active_glide -- --ignored --exact
```

For display-only checks, `.github/tests/run-wayland COMMAND` runs the command
under headless Mutter. Neither wrapper requires a graphical login.
