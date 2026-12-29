# ZapTide architecture

ZapTide uses Rust, GTK4, libadwaita and Blueprint. The WhatsApp protocol comes from
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust).
[AGENTS.md](AGENTS.md) sets agent policy;
[architecture contracts](docs/architecture-contracts.md) record the invariants
to preserve when changing a subsystem. Build and distribution details belong
in [PACKAGING.md](PACKAGING.md).

## Threads and ownership

The interface and protocol run on separate threads:

```mermaid
flowchart LR
    subgraph gtk["GTK thread"]
        app["application.rs<br/>(GTK4 + Blueprint)"]
    end
    subgraph tokio["Tokio thread"]
        worker["backend/worker.rs"]
        archive[("archive.rs<br/>SQLCipher")]
    end
    app -- Command --> worker
    worker -- Event --> app
    worker --> wa["whatsapp-rust"]
    worker --> archive
```

Widgets send `Input`s to the application's `update` loop. The worker owns the connection,
archive, downloads and profile pictures; each emitted event wakes the window
through `Waker`. The window shows one account while `application/shell/accounts.rs`
keeps inactive accounts updated through their own backends.

The worker converts protobufs into model types in `classify()` and
`parse_conversation()`. Views never handle protobufs. Chat IDs are canonical
strings: known privacy IDs (`@lid`) resolve to phone-number IDs.

## Layout

| Path | Responsibility |
| --- | --- |
| `src/application.rs`, `src/application/` | GTK4/Adwaita Blueprint window and view widgets, sidebar, transcript, composer, dialogs and accounts. `dispatch.rs` handles focused input; the root keeps the update entry point. |
| `src/backend.rs`, `src/backend/worker.rs` | Commands, events, shared worker state, batch invariants and orchestration. |
| `src/backend/worker/` | History, identity, downloads, outbound sends, calls and maintenance operations. |
| `src/archive.rs`, `src/archive/` | Encrypted SQLite archive, contacts, privacy-ID mappings, polls and receipts. |
| `src/model/` | Application types; `call.rs` contains the call state machine. |
| `src/native_media_widgets/`, `src/native_transcript.rs` | Message/media widgets and cross-message selection and copying. Viewer modules live in `native_media_widgets/viewer/`. |
| `src/calls/`, `src/voice.rs`, `src/audio.rs`, `src/services/media.rs` | Call devices, ringing, voice-note codec, waveform decoding and playback. |
| `src/native_*.rs` | GTK-facing integrations, including notifications, tray, portals, preferences and themes. |
| `src/portal.rs` | Shared Tokio runtime for ashpd calls; its session bus connection lives as long as the runtime. |
| `src/account.rs`, `src/paths.rs`, `src/settings.rs` | Account registry, data paths and saved settings. |
| `src/shared_resource.rs` | Independent resource counters and RAII permits with poisoned-mutex recovery. |
| `data/` | Blueprint UI templates (`data/ui/**/*.blp`, packaged into a GResource bundle by `build.rs`), CSS, desktop integration, icons, bundled themes/sounds (`data/assets/`) and translations (`data/po/`). |
| `packaging/`, `tests/` | Distribution build files and integration tests. |

## Themes and translations

`apply_theme` embeds `data/style.css` and `data/theme-defaults.css`.
`src/native_theme.rs` maps a palette to GTK CSS; only custom palettes and zoom
need runtime-generated values. Local JSON themes are scanned off the UI
thread, cached in settings and reloaded by filesystem notifications. Bundled
defaults share Spotifast palettes. `reload-themes` uses the single-instance
channel without opening a window.

UI strings use gettext through `src/i18n.rs`. Refresh `data/po/zaptide.pot` with
`xgettext`, merge languages in `data/po/LINGUAS` with `msgmerge`, and compile them
with `msgfmt` into `target/locale` for local runs (`ZAPTIDE_LOCALEDIR=target/locale`).
Flatpak installs catalogues under `/app/share/locale`.
AppImages bundle the catalogues under `usr/share/locale`. The shared language
preference takes effect before GTK starts. The system default follows the
desktop locale. Some strings still lack gettext calls.

Weekdays, months and date order are gettext strings too, so they follow the
interface language rather than the process locale. The 12-hour or 24-hour clock
comes from the desktop's settings portal (`application/shell/clock_format.rs`).
Without a value, times use 24 hours.

## Building

Use the pinned Rust toolchain with the native dependencies in
[PACKAGING.md](PACKAGING.md#build-dependencies). See
[CONTRIBUTING.md](CONTRIBUTING.md#verify-your-change) for the full validation
procedure (`cargo fmt`, Clippy, tests and rustdoc).
