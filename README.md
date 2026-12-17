<p align="center"><img src="docs/logo.svg" width="120" alt="DuoSense logo"></p>

# DuoSense

Use your phone's camera and microphone as a webcam and mic for your computer, over your local Wi-Fi.
No cloud, no account, no subscription, no telemetry. MIT licensed.

> **Status: in development (phase 1 of 4).** Phone → desktop streaming with live preview works and is tested on Windows.
> Virtual camera / microphone output, macOS and Linux support, and installers are being built next.
> A full guide arrives with the first release.

- **Phone:** any recent Android (Chrome) or iPhone (Safari). Nothing to install, it is a web page.
- **Desktop:** Windows, macOS, Linux. A desktop app (`duosense`) and a terminal app (`duosense-cli`).

## Build from source

Requirements: [Rust](https://rustup.rs) (stable), CMake, a C compiler (Visual Studio Build Tools on Windows), Node.js (desktop app only).

```sh
# terminal app
cargo run -p duosense-cli --release

# desktop app
cd apps/desktop && npm install && npx tauri dev
```

## License

MIT © 2026 Muddasir Faiyaj. See [LICENSE](LICENSE).
