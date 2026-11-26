//! Virtual display management.
//!
//! Wraps the user-mode API of
//! [virtual-display-rs](https://github.com/MolotovCherry/virtual-display-rs)
//! (vendored under `third_party/`, crate `driver-ipc`). The driver must be
//! installed on the host; this crate talks to it over the driver's IPC
//! channel to create, update and destroy virtual monitors.
//!
//! NOTE: driver-ipc keeps its error types in private modules, so errors are
//! surfaced as strings here.

use driver_ipc::{DriverClient, Id, Monitor, Mode};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VirtualDisplayError {
    #[error("driver IPC error: {0}")]
    Driver(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("no monitor id available")]
    NoFreeId,
}

/// A monitor mode (resolution + supported refresh rates).
#[derive(Debug, Clone)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_rates: Vec<u32>,
}

impl DisplayMode {
    pub fn new(width: u32, height: u32, refresh_rates: Vec<u32>) -> Self {
        Self {
            width,
            height,
            refresh_rates,
        }
    }

    /// 1080p @ 60Hz — sensible default for a headless remote session.
    pub fn hd1080() -> Self {
        Self::new(1920, 1080, vec![60])
    }

    fn to_driver(&self) -> Mode {
        Mode {
            width: self.width,
            height: self.height,
            refresh_rates: self.refresh_rates.clone(),
        }
    }
}

/// Handle to the virtual display driver.
///
/// Mutating calls stage changes locally; [`Self::commit`] pushes the staged
/// monitor set to the driver.
pub struct VirtualDisplayManager {
    client: DriverClient,
}

impl VirtualDisplayManager {
    /// Connect to the installed driver.
    pub async fn connect() -> Result<Self, VirtualDisplayError> {
        let client = DriverClient::new()
            .await
            .map_err(|e| VirtualDisplayError::Driver(e.to_string()))?;
        Ok(Self { client })
    }

    /// Connect to a named driver instance (multi-instance setups).
    pub async fn connect_named(name: &str) -> Result<Self, VirtualDisplayError> {
        let client = DriverClient::new_with(name)
            .await
            .map_err(|e| VirtualDisplayError::Driver(e.to_string()))?;
        Ok(Self { client })
    }

    /// Create a new virtual monitor with `name` and `modes`.
    ///
    /// Returns the assigned monitor [`Id`]. The monitor is enabled
    /// immediately; call [`Self::commit`] to push state to the driver.
    pub fn add_monitor(
        &mut self,
        name: impl Into<String>,
        modes: Vec<DisplayMode>,
    ) -> Result<Id, VirtualDisplayError> {
        let id = self.client.new_id(None).ok_or(VirtualDisplayError::NoFreeId)?;
        let monitor = Monitor {
            id,
            name: Some(name.into()),
            enabled: true,
            modes: modes.iter().map(DisplayMode::to_driver).collect(),
        };
        self.client
            .add(monitor)
            .map_err(|e| VirtualDisplayError::Driver(e.to_string()))?;
        Ok(id)
    }

    /// Add a display mode to an existing monitor.
    pub fn add_mode(&mut self, id: Id, mode: DisplayMode) -> Result<(), VirtualDisplayError> {
        self.client
            .add_mode(id, mode.to_driver())
            .map_err(|e| VirtualDisplayError::Driver(e.to_string()))?;
        Ok(())
    }

    /// Remove modes/monitors by id.
    pub fn remove_monitors(&mut self, ids: &[Id]) {
        self.client.remove(ids);
    }

    /// Remove every managed monitor.
    pub fn remove_all(&mut self) {
        self.client.remove_all();
    }

    /// Enable or disable monitors without removing them.
    pub fn set_enabled(&mut self, ids: &[Id], enabled: bool) {
        self.client.set_enabled(ids, enabled);
    }

    /// Push the staged monitor set to the driver.
    pub async fn commit(&mut self) -> Result<(), VirtualDisplayError> {
        self.client
            .notify()
            .await
            .map_err(|e| VirtualDisplayError::Driver(e.to_string()))?;
        Ok(())
    }

    /// Persist the current monitor layout (survives reboot/driver restart).
    pub fn persist(&self) -> Result<(), VirtualDisplayError> {
        self.client
            .persist()
            .map_err(|e| VirtualDisplayError::Driver(e.to_string()))?;
        Ok(())
    }

    /// List monitors currently known to the driver.
    pub fn monitors(&self) -> &[Monitor] {
        self.client.monitors()
    }

    /// Look up a monitor by driver id.
    pub fn find_monitor(&self, id: Id) -> Option<&Monitor> {
        self.client.find_monitor(id)
    }

    /// Create a virtual monitor at `width`x`height`@`refresh_hz` and commit
    /// it to the driver in one call. Returns the assigned monitor [`Id`] and
    /// the Windows `DISPLAY_DEVICE.DeviceName` (`\\.\DISPLAYn`) that the new
    /// monitor was attached as — usable to target it with DXGI capture.
    pub async fn create_monitor(
        &mut self,
        name: impl Into<String>,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<CreatedMonitor, VirtualDisplayError> {
        let before = attached_monitor_names();
        let id = self.add_monitor(name, vec![DisplayMode::new(width, height, vec![refresh_hz])])?;
        self.commit().await?;

        // The driver attaches the monitor asynchronously; poll for the new
        // DISPLAY_DEVICE entry (usually appears within a second or two).
        let mut device_name = None;
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let now = attached_monitor_names();
            if let Some(new) = now.iter().find(|n| !before.contains(n)) {
                device_name = Some(new.clone());
                break;
            }
        }
        Ok(CreatedMonitor { id, device_name })
    }

    /// Destroy the monitor with `id` and commit the change to the driver.
    pub async fn destroy_monitor(&mut self, id: Id) -> Result<(), VirtualDisplayError> {
        self.remove_monitors(&[id]);
        self.commit().await
    }
}

/// Result of [`VirtualDisplayManager::create_monitor`].
#[derive(Debug, Clone)]
pub struct CreatedMonitor {
    /// Driver-assigned monitor id (for `remove_monitors`/`destroy_monitor`).
    pub id: Id,
    /// Windows `DISPLAY_DEVICE.DeviceName` (`\.\DISPLAYn`) the monitor was
    /// attached as, if it appeared in time. `None` on non-Windows or if the
    /// driver took longer than ~5s to attach.
    pub device_name: Option<String>,
}

/// `DeviceName`s (`\.\DISPLAYn`) of all monitors currently attached to the
/// desktop, across all display adapters.
#[cfg(windows)]
pub fn attached_monitor_names() -> Vec<String> {
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
    };
    use windows::core::PCWSTR;

    fn wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    let mut names = Vec::new();
    // Walk adapters, then their monitors (idevnum indexes monitors).
    for ai in 0.. {
        let mut adapter = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), ai, &mut adapter, 0) }.as_bool() {
            break;
        }
        for mi in 0.. {
            let mut mon = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            let adapter_name = PCWSTR(adapter.DeviceName.as_ptr());
            if !unsafe { EnumDisplayDevicesW(adapter_name, mi, &mut mon, 0) }.as_bool() {
                break;
            }
            if mon.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0 {
                names.push(wide(&mon.DeviceName));
            }
        }
    }
    names
}

#[cfg(not(windows))]
pub fn attached_monitor_names() -> Vec<String> {
    Vec::new()
}

/// Detailed info about one `DISPLAY_DEVICE` entry (adapter or monitor).
#[derive(Debug, Clone)]
pub struct DisplayDeviceInfo {
    /// `DeviceName`, e.g. `\.\DISPLAY1` for monitors.
    pub name: String,
    /// `DeviceString`, e.g. adapter or monitor description.
    pub description: String,
    /// Raw `StateFlags`.
    pub state_flags: u32,
    /// True for monitor entries (second-level enumeration), false for adapters.
    pub is_monitor: bool,
    pub attached_to_desktop: bool,
    pub mirroring_driver: bool,
    pub primary_device: bool,
}

/// Enumerate all display adapters and their monitors with state flags.
#[cfg(windows)]
pub fn display_devices() -> Vec<DisplayDeviceInfo> {
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
        DISPLAY_DEVICE_MIRRORING_DRIVER, DISPLAY_DEVICE_PRIMARY_DEVICE,
    };
    use windows::core::PCWSTR;

    fn wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
    fn info(dd: &DISPLAY_DEVICEW, is_monitor: bool) -> DisplayDeviceInfo {
        DisplayDeviceInfo {
            name: wide(&dd.DeviceName),
            description: wide(&dd.DeviceString),
            state_flags: dd.StateFlags,
            is_monitor,
            attached_to_desktop: dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0,
            mirroring_driver: dd.StateFlags & DISPLAY_DEVICE_MIRRORING_DRIVER != 0,
            primary_device: dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0,
        }
    }

    let mut out = Vec::new();
    for ai in 0.. {
        let mut adapter = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), ai, &mut adapter, 0) }.as_bool() {
            break;
        }
        out.push(info(&adapter, false));
        for mi in 0.. {
            let mut mon = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            let adapter_name = PCWSTR(adapter.DeviceName.as_ptr());
            if !unsafe { EnumDisplayDevicesW(adapter_name, mi, &mut mon, 0) }.as_bool() {
                break;
            }
            out.push(info(&mon, true));
        }
    }
    out
}

#[cfg(not(windows))]
pub fn display_devices() -> Vec<DisplayDeviceInfo> {
    Vec::new()
}
