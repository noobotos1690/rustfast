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

## Status / roadmap

Working: DXGI capture, NVENC encode (~6.4 ms @1080p), UDP transport,
ffmpeg decode/render, libfw + SFTP transfer wrappers, latency diagnostics.

Missing: encryption/auth, signaling/ID-based pairing, input injection,
virtual-display driver deployment, reconnect/jitter handling.
