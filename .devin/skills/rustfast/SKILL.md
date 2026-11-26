# RustFast — Unified Rust Remote Desktop

> **Status: still in development.** Core pipeline works locally; not production-ready.

Workspace for a RustDesk-style remote desktop: screen capture → H.264 encode →
UDP transport → decode/render, plus file transfer, virtual displays, and a
single-binary host/client GUI.

## Crates

| Crate | Purpose | Status |
|---|---|---|
| `streaming` | `ScreenCapture` trait, DXGI Desktop Duplication (Windows), PipeWire/X11 stubs (Linux), `H264Encoder` via ffmpeg-next | Working (Windows) |
| `file-transfer` | `libfw-client` resumable HTTP uploads, `remotefs-ssh` SFTP/SCP fallback | Working (needs server/SSH peer) |
| `virtual-display` | Wraps vendored `virtual-display-rs` `driver-ipc` for dynamic Windows monitors | Code ready; driver install pending reboot/testsigning |
| `client-gui` | egui single-binary host+client, UDP H.264 transport, ffmpeg decode → texture | Working (view-only, no input, no auth) |
| `latency-test` | Diagnostic bench: capture/encode pipeline, `--probe-only`, `--list-outputs`, `--diagnose-virtual-display`, `--force-encoder` | Working |

## Build / test (Windows)

Requires: MSVC Build Tools (vcvars64), vendored FFmpeg 8.1 dev files, NASM.

```bat
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
set "PATH=O:\Desktop\Devin Test\Rustfast\third_party\nasm\nasm-2.16.03;%PATH%"
set "PATH=O:\Desktop\Devin Test\Rustfast\third_party\ffmpeg\btbn-81\ffmpeg-n8.1-latest-win64-gpl-shared-8.1\bin;%PATH%"
cargo check --workspace
cargo test -p streaming
cargo build --release -p client-gui
```

FFmpeg DLLs must be on PATH at runtime (the Inno installer bundles them).

## Key facts

- **FFmpeg is pinned to BtbN n8.1** (`third_party/ffmpeg/btbn-81/`): FFmpeg 9.x requires
  NVENC API 13.1 / NVIDIA driver ≥610; GTX 10-series (Pascal) is stuck on the 580
  legacy branch, so 8.1 is required for NVENC on this hardware.
- `.cargo/config.toml` sets `FFMPEG_DIR` to an absolute local path — adjust per machine.
- `third_party/virtual-display-rs` is vendored (only `rust/driver-ipc` is used);
  `third_party/ffmpeg` and `third_party/nasm` are NOT in git — re-download per
  `install-vdd.ps1` / README notes.
- Virtual display driver: run `install-vdd.ps1` **elevated**; may need
  `bcdedit /set testsigning on` + reboot.
- GUI transport is UDP H.264 Annex-B, no encryption/auth/jitter buffer/input yet.

## Skills used in this project

- `devin-cli` — looked up Devin MCP/skill configuration format.
- `rust-anything` — installed (`cargo install rust-anything`) and registered as
  user-scope MCP server (`rust-anything mcp` in `%APPDATA%\devin\mcp_config.json`)
  plus skill at `~/.agents/skills/rust-anything/` for verified app-porting work.
