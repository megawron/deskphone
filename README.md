<div align="center">
  <img src="data/icons/hicolor/scalable/apps/com.martingawron.Deskphone.svg" width="128" height="128" alt="Deskphone app icon" />
  <h3>Deskphone</h3>
  <p>A modern SIP and PBX softphone for GNOME</p>
  <p>
    <a href="https://deskphone.martingawron.com">Website</a> &middot;
    <a href="https://github.com/megawron/deskphone/issues">Issues</a> &middot;
    <a href="LICENSE">GPL-3.0-or-later</a> &middot;
    <a href="CODE_OF_CONDUCT.md">Code of Conduct</a>
  </p>
</div>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="website/screenshots/deskphone-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="website/screenshots/deskphone-light.png" />
    <img src="website/screenshots/deskphone-light.png" width="680" alt="Deskphone main window showing call journal, speed dial, and dialer" />
  </picture>
</p>

**Deskphone** is a native Linux softphone built for GNOME. Originally created as a Linux replacement for SwyxWare / Enreach, it also works with standard SIP servers (such as FRITZ!Box) and Asterisk / FreePBX — without Wine, browser wrappers, or proprietary clients.

## Features

- **Clean GNOME Design:** Adaptive layout with a call journal (All, Missed, Incoming, Outgoing), searchable contacts, voicemail access, and automatic light, dark, and high-contrast styling.
- **HD Voice & Rust Engine:** Built-in calling with Opus (48 kHz), G.722 (16 kHz), and G.711 fallback, per-device audio selection, and DTMF keypad tones.
- **Two Lines & Call Transfers:** Hold, instant swap, attended merge, and quick transfers via drag-and-drop or the row menu.
- **Desktop Integration:** Optional read-only GNOME Contacts & Online Accounts sync, safe `tel:` / `sip:` link handling, system keyring storage, background notifications, and Flatpak support across Linux desktops.

## Supported Phone Systems

| Provider | What's included |
| --- | --- |
| **SwyxWare / Enreach** | Calls, live colleague status, speed dials, group pickup, call forwarding, voicemail list, avatars, chat |
| **Standard SIP** (FRITZ!Box, etc.) | Registration, calls, hold, transfer, DTMF, custom voicemail number, GNOME Contacts caller ID |
| **Asterisk / FreePBX** | Registration, calls, hold, blind & attended transfer, DTMF, group pickup |

*Note: Deskphone currently uses SIP over UDP (IPv4); TLS/SIPS, SRTP, and STUN/ICE are not yet implemented. Provider-specific features are hidden automatically when unsupported.*

Want to add another phone system (e.g. STARFACE, innovaphone, 3CX)? See the [Provider Development Guide](docs/PROVIDER_DEVELOPMENT.md).

## Building & Running

### Dependencies

- Rust toolchain (`rustc` and `cargo`, edition 2024)
- GTK 4 (`>= 4.16`) and Libadwaita (`>= 1.8`) development libraries
- ALSA development headers (`libasound2-dev` or `alsa-lib-devel`)
- Optional: `meson`, `ninja`, `gettext`, and `flatpak-builder`

### Cargo

```bash
git clone https://github.com/megawron/deskphone.git
cd deskphone

# Build and run Deskphone
cargo run --release --bin deskphone

# Launch in demo mode with sample data
cargo run --bin deskphone -- --demo
```

### Meson

```bash
meson setup _build --prefix=/usr/local
meson compile -C _build
meson test -C _build
meson install -C _build
```

### Flatpak

```bash
flatpak-builder --user --install --force-clean _flatpak-build com.martingawron.Deskphone.json
flatpak run com.martingawron.Deskphone
```

## Contributing

Bug reports, pull requests, and translations are welcome on [GitHub Issues](https://github.com/megawron/deskphone/issues).

- **Translations:** Written in English with a German (`de`) translation. Copy [po/deskphone.pot](po/deskphone.pot) to `po/<lang>.po`, add `<lang>` to [po/LINGUAS](po/LINGUAS), and open a PR.
- **Architecture & Embedding:** See [docs/PROVIDER_DEVELOPMENT.md](docs/PROVIDER_DEVELOPMENT.md) and [docs/FRONTEND_INTEGRATION.md](docs/FRONTEND_INTEGRATION.md).
- **Local Testbed:** Offline Asterisk and Swyx mock containers are available under `docker/docker-compose.yml`.

This project follows the [GNOME Code of Conduct](CODE_OF_CONDUCT.md).

## License

Free software licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE) for details.
