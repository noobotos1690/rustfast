//! Integration test against the real virtual display driver.
//!
//! Requires the virtual-display-rs driver installed AND test-signing enabled
//! (`bcdedit /set testsigning on` + reboot) — see README.md.
//!
//! Ignored by default: run with `cargo test -p virtual-display -- --ignored`.

#![cfg(windows)]

use std::time::Duration;

use virtual_display::VirtualDisplayManager;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};

fn display_count() -> i32 {
    unsafe { GetSystemMetrics(SM_CMONITORS) }
}

#[tokio::test]
#[ignore = "requires the virtual display driver installed and testsigning on"]
async fn create_and_destroy_1080p60_monitor() {
    let before = display_count();

    let mut mgr = VirtualDisplayManager::connect()
        .await
        .expect("failed to connect to virtual display driver");

    let id = mgr
        .create_monitor("rustfast-test", 1920, 1080, 60)
        .await
        .expect("create_monitor failed");

    // The driver applies modes asynchronously; poll for the new display.
    let mut after = before;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        after = display_count();
        if after == before + 1 {
            break;
        }
    }
    assert_eq!(after, before + 1, "expected one additional display");

    mgr.destroy_monitor(id).await.expect("destroy_monitor failed");

    let mut restored = after;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        restored = display_count();
        if restored == before {
            break;
        }
    }
    assert_eq!(restored, before, "display count did not return to baseline");
}
