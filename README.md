<div align="center">
  <img src="data/icons/hicolor/scalable/apps/com.martingawron.Deskphone.svg" width="128" height="128" alt="Deskphone app icon" />
  <h3>Deskphone</h3>
  <p>A simple SIP deskphone for GNOME.</p>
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

**Deskphone** brings your office phone to GNOME for clear, encrypted SIP calls.

## Highlights

- **Clear & Encrypted:** HD audio, call encryption, and separate ringtone output.
- **Up to Four Lines:** Hold, swap, merge, and transfer up to four simultaneous calls from the main window.
- **Live Status & Speed Dial:** Live colleague status and one-click call pickup.
- **All in One Place:** Call history, contacts, and voicemail.

## Supported Systems

- **Standard SIP:** Works with Asterisk / FreePBX, FRITZ!Box, and any SIP server.
- **Extended Features (SwyxWare):** Adds call forwarding, team chat, and profile pictures.
- **More Providers:** Custom integrations are welcome - see the [Provider Guide](docs/PROVIDER_DEVELOPMENT.md).

## Installation

Deskphone is coming to **Flathub** soon.

<!-- Uncomment once live on Flathub:
<a href="https://flathub.org/apps/com.martingawron.Deskphone">
  <img width="200" alt="Get it on Flathub" src="https://flathub.org/api/badge?locale=en" />
</a>
-->

<details>
<summary>Building from source &amp; technical details</summary>

- **Stack:** Rust, GTK 4 (`>= 4.16`), Libadwaita (`>= 1.8`), system keyring.
- **Protocols:** SIP (UDP/TCP/TLS), SDES-SRTP, RFC 4235 BLF, IPv6, DNS-SRV, STUN.
- **Audio:** Opus (48 kHz) and G.722 (16 kHz) HD Voice, G.711 fallback, RFC 4733 DTMF.

```bash
git clone https://github.com/megawron/deskphone.git
cd deskphone
cargo run --release --bin deskphone
```

Run with `--demo` to try Deskphone offline with sample data.

</details>

## Contributing

Issues, pull requests, and translations ([po/deskphone.pot](po/deskphone.pot)) are welcome on [GitHub](https://github.com/megawron/deskphone/issues).

Licensed under **GPL-3.0-or-later** - follows the [GNOME Code of Conduct](CODE_OF_CONDUCT.md).
