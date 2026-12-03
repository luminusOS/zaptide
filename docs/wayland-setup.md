# Private Wayland test setup

The display-dependent sidebar tests use synthetic data in a private headless
Mutter session. Start a Mutter RemoteDesktop session and send a Shift
(`0xffe1`) press and release before injecting pointer events. Keep that session
alive while testing popovers and activate the application window before sending
navigation keys.

In Mutter 51.1 headless, a grabbed popup can encounter a pointer serial that
does not match the keyboard serial. The keyboard popup check then accesses
`key_down_serials`, which is not initialized until a virtual keyboard has been
created by a keyboard event. The Shift events initialize that device. This is
a private compositor fixture issue, not evidence of a ZapTide crash.
