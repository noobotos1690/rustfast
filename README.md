# RustFast

A unified remote desktop workspace in Rust — screen capture, low-latency H.264
encoding, file transfer, virtual displays, and a single-binary host/client GUI,
modeled on RustDesk's architecture.

> **This project is still in development.** The capture→encode→transport→decode
> loop runs locally over UDP, but there is no encryption, authentication,
> signaling, input forwarding, or production hardening yet. Do not expose it
> beyond a trusted LAN.

## Crates

- **`streaming`** — `ScreenCapture` trait; Windows DXGI Desktop Duplication
  (BGRA frames), Linux PipeWire/X11 backends; `H264Encoder` via `ffmpeg-next`
  with NVENC/QSV/AMF probing and libx264 fallback.
- **`file-transfer`** — resumable uploads via `libfw-client`; SFTP/SCP fallback
  via `remotefs-rs`.
- **`virtual-display`** — wrapper around `virtual-display-rs` driver IPC to
  create/destroy Windows virtual monitors.
- **`client-gui`** — egui app usable as both host and viewer in one binary;
  hosts capture+encode+UDP stream, viewers decode and render the remote screen.
- **`latency-test`** — diagnostic binary for capture/encode latency,
  encoder probing, DXGI output listing, and virtual-display diagnostics.

## Requirements (Windows)

- MSVC Build Tools (Visual Studio 2022)
- NASM (vendored at `third_party/nasm/`)
- FFmpeg 8.1 shared dev build (BtbN `n8.1` — pinned because FFmpeg 9.x requires
  NVIDIA driver ≥610, unavailable on Pascal/GTX 10-series)
- `.cargo/config.toml` points `FFMPEG_DIR` at the local FFmpeg tree — adjust it
  for your machine. `third_party/ffmpeg` and `third_party/nasm` are gitignored;
  only `third_party/virtual-display-rs/rust/driver-ipc` is vendored in-repo.

## Quick start

```bat
cargo check --workspace
cargo test -p streaming
cargo build --release -p client-gui
```

Run `target\release\client-gui.exe` (with the FFmpeg `bin/` dir on PATH, or use
the Inno Setup installer which bundles the DLLs). Host mode shares the screen;
Client mode connects to a peer address and displays the stream.

## Installer

`installer.iss` (Inno Setup 6) builds `installer_output\RustFast-Setup-0.1.0.exe`
with the app and FFmpeg DLLs.

## Virtual display driver

`install-vdd.ps1` (run elevated) downloads the latest `virtual-display-rs`
release, installs its certificate, and runs the MSI silently. The driver may
require `bcdedit /set testsigning on` and a reboot before the IPC pipe
`\\.\pipe\virtualdisplaydriver` appears.

## Streaming via Sunshine + Moonlight (recommended path)

`rustfast` does not reimplement the GameStream protocol. It launches the
installed **Moonlight** client against a stock **Sunshine** host:

- **Host**: install [Sunshine](https://github.com/LizardByte/Sunshine), open
  the Web UI at `https://localhost:47990` and pair once with a PIN.
- **Client**: install Moonlight Game Streaming, join the same Tailscale
  tailnet, then run:

  ```bat
  cargo run -p client-gui --bin rustfast-stream -- 100.x.y.z --bitrate 30 --fps 60 --app Desktop
  # --bitrate is Mbps (1-500); Moonlight receives Kbps (30 -> 30000)
  ```

  Flags wrap `moonlight stream` (`--fps`, `--app`, `--height 720|1080`,
  `--moonlight <path>`). `--bitrate` is Mbps here but Kbps for Moonlight —
  the launcher converts (valid range 500-500000 Kbps).

- **Tailscale**: use the host's `100.x.y.z` address — no app-level tunnel
  config needed. Verify the path first:

  ```bat
  cargo run -p client-gui --bin tailscale-check -- 100.x.y.z
  cargo run -p client-gui --bin relay-check -- 100.x.y.z
  ```

  `relay-check` reports the Tailscale path type plus reachability of
  Sunshine's TCP ports (47984/47989/48010) and best-effort UDP sends
  (47998/47999/48000 — a sent packet does NOT prove the port is open).
  It is a diagnostic aid only; exit code is non-zero if any TCP port is
  unreachable or the path can't be classified.

  Direct P2P is preferred but cannot be forced; if only DERP is available try
  UPnP/NAT-PMP, UDP 41641 inbound, IPv6, then a peer relay.

### Sunshine ports (defaults)

| Port | Proto | Purpose |
|---|---|---|
| 47984 | TCP | HTTPS pairing/control |
| 47989 | TCP | HTTP control |
| 48010 | TCP | RTSP session setup |
| 47998 | UDP | Video |
| 47999 | UDP | Control (ENet) |
| 48000 | UDP | Audio |
| 47990 | TCP | Web UI |

### Experimental: custom UDP path

`udp_video_decode_loop` + `examples/loopback-stream.rs` remain for local
capture→encode→decode experiments. They are NOT Sunshine-compatible and are
kept only as a diagnostic/loopback tool.

## Status / roadmap

Working: DXGI capture, NVENC encode (~6.4 ms @1080p), custom UDP loopback
(experimental), libfw + SFTP transfer wrappers, latency diagnostics,
Moonlight launcher, Tailscale path checker.

Missing: native GameStream protocol (deliberately delegated to stock
Sunshine+Moonlight due to GPL-3.0 licensing), virtual-display driver
deployment, input forwarding in the custom path.
