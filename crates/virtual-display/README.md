# virtual-display

Wrapper around the [virtual-display-rs](https://github.com/MolotovCherry/virtual-display-rs)
driver IPC API (`driver-ipc`, vendored under `third_party/`). Creates, updates and
destroys virtual monitors on Windows 10+.

## Driver prerequisite

The `virtual-display-driver` kernel driver must be installed on the host
(see the upstream repo's `installer/` directory).

**Test-signing:** the driver is not WHQL/attestation signed, so Windows only
loads it in test-signing mode. Before the driver will start:

```bat
bcdedit /set testsigning on
:: reboot required
```

You will see a "Test Mode" watermark on the desktop while this is enabled.
Disable afterwards with `bcdedit /set testsigning off` if desired.

## Integration test

`tests/virtual_display.rs` creates a real 1920x1080@60 virtual monitor,
asserts `GetSystemMetrics(SM_CMONITORS)` increases by one, then destroys it.
It is `#[ignore]`d by default and requires the driver + test-signing:

```bat
cargo test -p virtual-display -- --ignored
```
