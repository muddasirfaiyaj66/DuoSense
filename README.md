<p align="center"><img src="docs/logo.svg" width="120" alt="DuoSense logo"></p>

<h1 align="center">DuoSense</h1>

<p align="center">Use your phone's camera and microphone as a webcam and mic for your computer, over your own Wi-Fi.<br>
No cloud, no account, no subscription, no telemetry. Open source (MIT).</p>

---

- **Phone side:** a web page. Open it in Chrome (Android) or Safari (iPhone). Nothing to install.
- **Computer side:** a desktop app for Windows, macOS and Linux, plus a terminal app (`duosense-cli`).
- **Works with** any app that can pick a camera and microphone: Zoom, Google Meet, Teams, Discord, OBS, browsers.

## Features

- Front/back camera switch, 720p or 1080p, 30 or 60 fps
- Mute, camera off, mirror, rotate
- Live preview on the computer, connection status, latency display
- QR-code pairing. You approve every new phone, and paired phones reconnect by themselves.
- Keeps the phone screen awake while streaming
- **Echo cancellation:** removes the sound your computer plays (the other people on the call, music) from the phone's microphone
- Clear messages for the common problems: different Wi-Fi, firewall, permission denied, missing driver, phone screen locked
- Everything stays on your local network. Video and audio go straight from the phone to the computer (WebRTC, encrypted).
- In-app updates from GitHub Releases

## Install

Download the latest release from the **[Releases page](https://github.com/muddasirfaiyaj66/DuoSense/releases/latest)**.

| OS | File | Notes |
|---|---|---|
| Windows 10/11 | `DuoSense_x.y.z_x64-setup.exe` | Setup offers to install the two drivers for you (see below). Windows SmartScreen may warn because the app is not code-signed: click *More info → Run anyway*. |
| macOS 11+ | `DuoSense_x.y.z_aarch64.dmg` (Apple Silicon) or `_x64.dmg` (Intel) | Not notarized: the first time, right-click the app and choose **Open**. |
| Debian / Ubuntu | `DuoSense_x.y.z_amd64.deb` | Installs and loads the v4l2loopback camera driver. |
| Fedora / other | `.rpm` or `.AppImage` | Install v4l2loopback yourself (see below). |
| Terminal only | `duosense-cli-vx.y.z-<os>.zip / .tar.gz` | Same engine, no window. |

### Drivers: what makes the phone show up in other apps

DuoSense feeds a *virtual camera* and a *virtual microphone*. Both are free drivers made by other projects. DuoSense does not bundle them (their licenses don't allow it, or they are kernel modules), but it installs or sets them up for you where it can.

| | Camera | Microphone | Automatic? |
|---|---|---|---|
| **Windows** | OBS Virtual Camera (comes with [OBS Studio](https://obsproject.com); OBS does not need to be running) | [VB-CABLE](https://vb-audio.com/Cable/) by VB-Audio (donationware) | **Yes.** Setup asks once and then downloads both from their official sites. You can also click **Install** in the app's *Use it in your apps* panel. Each download's digital signature is checked before it runs. Restart Windows once after VB-CABLE is installed. |
| **macOS** | Not available yet. Workaround: in OBS, capture the DuoSense preview window and start OBS's Virtual Camera. | [BlackHole 2ch](https://existential.audio/blackhole/): `brew install blackhole-2ch` | No. The app shows the steps. |
| **Linux** | v4l2loopback | Nothing to install: DuoSense creates a "DuoSense Mic" source in PulseAudio / PipeWire | **.deb: yes.** Other distros: install `v4l2loopback` and run `sudo modprobe v4l2loopback devices=1 exclusive_caps=1 card_label="DuoSense Camera"` |

In your video app, pick:

- **Camera:** "OBS Virtual Camera" (Windows), or "DuoSense Camera" (Linux)
- **Microphone:** "CABLE Output (VB-Audio Virtual Cable)" (Windows), "BlackHole 2ch" (macOS), or "DuoSense Mic" (Linux)

## Use it

1. Start DuoSense on the computer. It shows a QR code.
2. Connect the phone to the **same Wi-Fi** as the computer.
3. Scan the QR code with the phone's camera. The page opens in the browser.
4. The first time, the phone warns that the connection is "not private". This is expected: the certificate was made by your own computer, not by a public authority. Choose *Advanced → Proceed*. To remove the warning for good, follow the *Stop the warning for good* steps in the app. They install your computer's own certificate on the phone, and that certificate only works for local network addresses.
5. Tap **Start**, allow the camera and microphone, then click **Allow** on the computer.
6. Select the DuoSense camera and microphone in your video app.

The phone reconnects on its own when Wi-Fi drops or you come back to the page. Keep the page open and the screen on while streaming: iPhones and most Android phones stop the camera when the screen locks or you switch apps. No web page can prevent that.

### Echo

If the people on your call hear themselves, the phone's microphone is picking up your computer's speakers. **Echo cancel** (Audio controls, on by default) removes it:

- On **Windows** it removes everything the computer plays.
- On **macOS and Linux** it removes only DuoSense's own *Listen here* playback, so use headphones there.

Headphones always remove echo completely.

### Terminal app

```sh
duosense-cli                 # shows the QR code in the terminal, asks y/n for new phones
duosense-cli --fps 60 --camera-size 1920x1080
duosense-cli --listen        # also play the phone's audio on this computer
duosense-cli --no-camera --no-mic --json   # preview/stats only, JSON events for scripts
duosense-cli devices         # paired phones;  duosense-cli forget <id>
```

While it runs, type `m` (mirror), `r` (rotate), `f` (flip camera), `720` / `1080`, `30fps` / `60fps`, `l` (listen), `s` (stats), `ca` (certificate steps) or `q` (quit). Run `duosense-cli --help` for everything.

## Updates

The desktop app checks GitHub Releases when it starts and every 6 hours.

- With **Install updates automatically** on (the default), it downloads the new version, waits until no phone is streaming, installs it and restarts.
- Otherwise it shows an **Update now** button.

Updates are signed: the app only installs a build that was signed with the project's release key.

## Security and privacy

- Nothing leaves your network. There are no DuoSense servers, and no STUN/TURN or analytics.
- The computer only accepts connections from private and local addresses (10.x, 172.16–31.x, 192.168.x, link-local, loopback).
- Pairing uses a one-time 128-bit token inside the QR code. It expires after 5 minutes or one use, and you approve each new phone on the computer.
- Paired phones keep a secret that the computer stores only as a SHA-256 hash, and you can remove a phone at any time.
- The page and signaling use HTTPS/WSS with a certificate made on your computer. The optional local certificate authority is limited by X.509 name constraints to private IP addresses and `localhost`, so it cannot be used to impersonate real websites.
- Media is WebRTC (DTLS-SRTP encrypted) and goes directly between phone and computer.

## Network

- One port, **47823**, carries both TCP (the page and signaling) and UDP (media).
- On first start, Windows asks whether DuoSense may use the network. Allow **Private networks**.
- If the phone says it cannot reach the computer, check that both are on the same Wi-Fi, that the network is not a guest network with client isolation, and that the firewall allows port 47823.

## What is tested and what is not

To be honest about the state of each platform:

| | Status |
|---|---|
| Windows 11: streaming, preview, virtual camera (OBS 32), pairing, reconnect, 30/60 fps, certificate trust, echo cancellation (unit tests) | Tested (automated end-to-end test with a simulated phone, plus a real Android phone) |
| Windows: VB-CABLE microphone, end to end (phone audio → echo canceller → VB-CABLE → "CABLE Output"), in-app driver install | Tested |
| Windows installer's driver prompt (NSIS hook), auto-update from a real release | Built and checked, but not yet run end to end (needs the first published release) |
| iPhone / Safari | Written for, **not yet tested on a real iPhone** |
| macOS | Builds and passes unit tests in CI. **Not tested on a real Mac.** No virtual camera yet. |
| Linux | Builds and passes unit tests in CI. v4l2loopback and PulseAudio paths **not tested on real hardware yet.** |
| Latency | About 70–140 ms estimated on a normal Wi-Fi network (an estimate from round-trip time and frame timing, not a camera-to-screen measurement) |
| USB mode | Not built yet (planned) |

Bug reports from macOS, Linux and iPhone users are especially welcome.

## Build from source

Requirements:

- [Rust](https://rustup.rs) (stable)
- CMake
- a C/C++ compiler: Visual Studio Build Tools on Windows, Xcode Command Line Tools on macOS, `build-essential` on Linux
- Node.js 20+ (desktop app only)
- Linux only: `libwebkit2gtk-4.1-dev libasound2-dev librsvg2-dev`

```sh
cargo test --workspace --exclude duosense-desktop

# terminal app
cargo run -p duosense-cli --release

# desktop app
cd apps/desktop && npm install && npx tauri dev
```

End-to-end test: a headless browser with a fake camera plays the phone.

```sh
cargo build -p duosense-cli
cd tests/e2e && npm install && node fake-phone.mjs --check-camera
```

### Project layout

```
crates/core     server, pairing, certificates, WebRTC, H.264/Opus decoding (shared by both apps)
crates/vcam     virtual camera outputs (OBS shared memory on Windows, v4l2loopback on Linux)
crates/vmic     audio outputs (VB-CABLE / BlackHole / PulseAudio) and echo cancellation
apps/cli        terminal app
apps/desktop    Tauri desktop app (Rust + plain HTML/JS UI)
web/phone       the phone page (embedded into the binaries)
tests/e2e       fake-phone end-to-end test
```

### Releasing

1. Bump `version` in the root `Cargo.toml`.
2. Commit, then `git tag vX.Y.Z && git push origin vX.Y.Z`.
3. The *Release* workflow builds every platform and publishes the release with `latest.json`, which installed apps use to update.

The workflow needs the repository secret `TAURI_SIGNING_PRIVATE_KEY`, the updater signing key. Its public half is in `apps/desktop/src-tauri/tauri.conf.json`. Keep the private key safe: without it, installed copies cannot be updated.

## Third-party software

- [OpenH264](https://github.com/cisco/openh264) is compiled from source. Cisco's patent license covers only Cisco's own prebuilt binaries, so check the H.264 patent situation where you live if you redistribute builds.
- Opus, webrtc-rs, Tauri, rustls, and the AEC3 echo canceller ([`aec3`](https://crates.io/crates/aec3), a Rust port of WebRTC's AEC3) are under their own open-source licenses.
- VB-CABLE, OBS Studio, BlackHole and v4l2loopback are separate projects. They are not included, and DuoSense only downloads them from their official sources when you ask it to.

## License

MIT © 2026 Muddasir Faiyaj. See [LICENSE](LICENSE).
