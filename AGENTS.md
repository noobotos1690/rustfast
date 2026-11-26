# Project: Unified Rust Remote Desktop
## Architecture
- Workspace with crates: `streaming-engine`, `file-transfer`, `virtual-display`, `gui-client`.
## Key Dependencies
- Streaming: Base on `rustdesk/rustdesk` architecture (use its core capture/encode logic).
- File Transfer: Use `remotefs-rs` for protocol abstraction and `libfw` for resumable HTTP transfers.
- Virtual Display: Integrate `virtual-display-rs` (Win10+) or `LuminalVGD` (Win11+) as a submodule or dependency.
## Constraints
- Do not attempt to reverse-engineer Parsec or AnyDesk protocols.
- Use `tokio` for async networking. All screen capture must be zero-copy where possible.