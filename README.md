<div align="center">

<img src="data/icons/zaptide.svg" alt="ZapTide logo" width="128" height="128" />

# ZapTide

A native WhatsApp companion for Linux, built with Rust, GTK4 and libadwaita.

[Download](https://github.com/luminusOS/zaptide/releases/latest) · [User guide](https://wiki.luminusos.org/zaptide/guide/) · [Report a bug](https://github.com/luminusOS/zaptide/issues)

[![Get it on FlatPark](https://flatpark.org/badges/get-it-on-flatpark.svg)](https://flatpark.org/apps/org.luminusos.ZapTide/)

</div>

ZapTide links to your phone through [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust),
without a browser engine. Messages stay in a local, encrypted archive.

![ZapTide in dark mode with the chat list beside a conversation showing a quoted reply and a heart reaction](packaging/screenshots/screenshot.png)

> [!WARNING]
> ZapTide is unofficial and is not affiliated with WhatsApp or Meta. Using an
> unofficial client may violate WhatsApp's terms and put your account at risk.

## Features

- Messages, voice notes, polls, stickers and attachments.
- Multiple accounts with separate history and settings.
- Chat search, starred messages and link previews.
- Desktop notifications, synced read status and call history.
- Light, dark and custom themes.

Voice and video calls are experimental. Calls against a phone have not been
verified; see [call limitations](https://wiki.luminusos.org/zaptide/calls/) before relying on them.
Group calls, status posts, communities and group administration are not supported.

## Install

Install the Flatpak from the Luminus repository, which keeps ZapTide updated
with the rest of your Flatpak apps. Runtimes come from Flathub, which Flatpak
adds if it is missing:

```sh
flatpak install --user --from https://flatpak.luminusos.org/stable/org.luminusos.ZapTide.flatpakref
flatpak run org.luminusos.ZapTide
```

Release candidates use the testing channel:
`https://flatpak.luminusos.org/testing/org.luminusos.ZapTide.flatpakref`.

> [!IMPORTANT]
> Before 1.0 the Flatpak was called `dev.luminusos.ZapTide`. Do not install the
> new ID next to it: run `flatpak update`, which offers to replace the old ID
> and moves your chats, keys and settings along. This needs ZapTide 0.9.0 to
> have been opened once, so it hands your archive keys over. A Flatpak bundle
> from GitHub must move to the repository first:
>
> ```sh
> flatpak remote-add --user --if-not-exists luminus https://flatpak.luminusos.org/stable/luminus-stable.flatpakrepo
> flatpak install --user --reinstall luminus dev.luminusos.ZapTide//stable
> flatpak run dev.luminusos.ZapTide
> ```
>
> Quit it, then run `flatpak update`. Permissions you granted to the old ID,
> such as camera access, are asked again. Going back to a version before 1.0
> afterwards is not supported.

Flatpak bundles and AppImages for x86_64 or aarch64 (ARM64) are also on the
[releases page](https://github.com/luminusOS/zaptide/releases/latest). Native
distribution packages are not available.

For AppImage, save the download as `zaptide.AppImage`:

```sh
chmod +x ./zaptide.AppImage
./zaptide.AppImage
```

Open WhatsApp on your phone and scan the QR code from **Linked devices**, or
link with your phone number. History may take a few minutes to arrive.

> [!IMPORTANT]
> Backups need the archive and its keyring credential. `archive.db` alone cannot
> be decrypted. Downloads and settings are not encrypted. Read
> [data and backups](https://wiki.luminusos.org/zaptide/data/) before moving or deleting files.
> ZapTide removes disappearing messages with a known deadline from the local
> archive. See [disappearing messages](https://wiki.luminusos.org/zaptide/messages/#view-once-pins-and-disappearing-messages)
> for limits on cleanup and kept messages.

## Documentation

Read the [user guide](https://wiki.luminusos.org/zaptide/guide/) on the Luminus wiki for updates, preferences, media and
known limitations. For source builds, dependencies and development checks, see
[CONTRIBUTING.md](CONTRIBUTING.md) and [PACKAGING.md](PACKAGING.md).
[ARCHITECTURE.md](ARCHITECTURE.md) describes the code; [AGENTS.md](AGENTS.md)
sets the rules for coding agents; [MAINTAINERS.md](MAINTAINERS.md) lists active
maintainers and how to join them. Report vulnerabilities through
[SECURITY.md](SECURITY.md).

ZapTide is a [LuminusOS](https://luminusos.org) hard fork of
[ZapFast](https://github.com/crmne/zapfast), distributed under
[GPL-3.0-or-later](LICENSE). Original code © Carmine Paolino remains covered
by its [MIT notice](LICENSE-MIT).
