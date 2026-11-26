//! Windows screen capture via DXGI Desktop Duplication.
//!
//! Modeled on rustdesk's `scrap::dxgi`: a D3D11 device drives an
//! `IDXGIOutputDuplication` on the target output; each acquired desktop
//! texture is copied into a CPU-readable staging texture and returned as a
//! tightly packed BGRA buffer.
//!
//! Frame acquisition is split behind the [`Acquire`] trait so unit tests can
//! mock it; [`DxgiCapture::next_frame`] is a thin adapter over
//! [`frame_from_acquired`].

use std::mem::MaybeUninit;
use std::time::Duration;

use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIDevice, IDXGIAdapter, IDXGIFactory, IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication,
    IDXGIResource,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use crate::capture::{CaptureError, Frame, PixelFormat, ScreenCapture};

/// A frame copied out of the staging texture, before repacking.
pub(crate) struct Acquired {
    pub data: Vec<u8>,
    /// Bytes per row in `data` (may exceed `width * bytes_per_pixel`).
    pub pitch: usize,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

/// Source of acquired frames; real DXGI duplication or a test mock.
pub(crate) trait Acquire {
    fn acquire(&mut self, timeout: Duration) -> Result<Acquired, CaptureError>;
}

/// Description of one DXGI output (monitor) on the system.
#[derive(Debug, Clone)]
pub struct OutputInfo {
    /// `\\.\DISPLAYn` device name, matching `DXGI_OUTPUT_DESC.DeviceName`.
    pub device_name: String,
    /// Adapter (GPU) description, e.g. "NVIDIA GeForce GTX 1050 Ti".
    pub adapter_name: String,
    pub width: u32,
    pub height: u32,
}

/// DXGI Desktop Duplication capture for a single output.
pub struct DxgiCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    format: PixelFormat,
    output_index: usize,
    last_acquire_wait: Duration,
}

impl DxgiCapture {
    /// Open the primary display (output 0 of the default adapter).
    pub fn primary() -> Result<Self, CaptureError> {
        Self::for_output(0)
    }

    /// Enumerate every DXGI output across all adapters.
    pub fn outputs() -> Result<Vec<OutputInfo>, CaptureError> {
        ensure_com()?;
        let factory: IDXGIFactory =
            unsafe { CreateDXGIFactory() }.map_err(|e| CaptureError::Backend(format!("dxgi factory: {e}")))?;
        let mut out = Vec::new();
        for ai in 0.. {
            let adapter: IDXGIAdapter = match unsafe { factory.EnumAdapters(ai) } {
                Ok(a) => a,
                Err(_) => break,
            };
            let adapter_name = wide_to_string(&unsafe { adapter.GetDesc() }
                .map(|d| d.Description)
                .unwrap_or([0; 128]));
            for oi in 0.. {
                let output: IDXGIOutput = match unsafe { adapter.EnumOutputs(oi) } {
                    Ok(o) => o,
                    Err(_) => break,
                };
                if let Ok(desc) = unsafe { output.GetDesc() } {
                    let r = desc.DesktopCoordinates;
                    out.push(OutputInfo {
                        device_name: wide_to_string(&desc.DeviceName),
                        adapter_name: adapter_name.clone(),
                        width: (r.right - r.left) as u32,
                        height: (r.bottom - r.top) as u32,
                    });
                }
            }
        }
        Ok(out)
    }

    /// Open the output whose `DeviceName` matches `\\.\DISPLAYn`.
    pub fn for_device(device_name: &str) -> Result<Self, CaptureError> {
        ensure_com()?;
        let factory: IDXGIFactory =
            unsafe { CreateDXGIFactory() }.map_err(|e| CaptureError::Backend(format!("dxgi factory: {e}")))?;
        for ai in 0.. {
            let adapter: IDXGIAdapter = match unsafe { factory.EnumAdapters(ai) } {
                Ok(a) => a,
                Err(_) => break,
            };
            for oi in 0.. {
                let output: IDXGIOutput = match unsafe { adapter.EnumOutputs(oi) } {
                    Ok(o) => o,
                    Err(_) => break,
                };
                let desc = match unsafe { output.GetDesc() } {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                // Compare on the final path segment so `\\.\DISPLAY1`,
                // `\.\DISPLAY1` and bare `DISPLAY1` all match.
                let want = device_name.rsplit('\\').next().unwrap_or(device_name);
                let got = wide_to_string(&desc.DeviceName);
                let got = got.rsplit('\\').next().unwrap_or(&got);
                if got.eq_ignore_ascii_case(want) {
                    let (width, height) = output_size(&output)?;
                    // Prefer a device bound to the output's own adapter;
                    // fall back to the default-adapter device (covers the
                    // common single-GPU case where they coincide).
                    let (device, context, duplication) =
                        match create_d3d11_device_on(Some(&adapter))
                            .and_then(|(d, c)| {
                                duplicate_output(&output, &d).map(|dup| (d, c, dup))
                            }) {
                            Ok(t) => t,
                            Err(_) => {
                                let (d, c) = create_d3d11_device()?;
                                let dup = duplicate_output(&output, &d)?;
                                (d, c, dup)
                            }
                        };
                    return Ok(Self {
                        device,
                        context,
                        duplication,
                        staging: None,
                        width,
                        height,
                        format: PixelFormat::Bgra,
                        output_index: oi as usize,
                        last_acquire_wait: Duration::ZERO,
                    });
                }
            }
        }
        Err(CaptureError::DisplayNotFound)
    }

    /// Time spent blocked in `AcquireNextFrame` on the last `next_frame` call.
    pub fn last_acquire_wait(&self) -> Duration {
        self.last_acquire_wait
    }

    /// Open the display at `output_index` (0 = primary).
    pub fn for_output(output_index: usize) -> Result<Self, CaptureError> {
        ensure_com()?;
        let (device, context) = create_d3d11_device()?;
        let output = enum_output(&device, output_index)?;
        let (width, height) = output_size(&output)?;
        let duplication = duplicate_output(&output, &device)?;
        Ok(Self {
            device,
            context,
            duplication,
            staging: None,
            width,
            height,
            format: PixelFormat::Bgra,
            output_index,
            last_acquire_wait: Duration::ZERO,
        })
    }

    /// Recreate the duplication object after `DXGI_ERROR_ACCESS_LOST`
    /// (mode change, secure desktop, driver restart).
    fn reinitialize(&mut self) -> Result<(), CaptureError> {
        let output = enum_output(&self.device, self.output_index)?;
        self.duplication = duplicate_output(&output, &self.device)?;
        self.staging = None;
        Ok(())
    }

    /// Acquire one desktop frame into a CPU-readable buffer.
    fn acquire_dxgi(&mut self, timeout: Duration) -> Result<Acquired, CaptureError> {
        let mut frame_info = MaybeUninit::<DXGI_OUTDUPL_FRAME_INFO>::uninit();
        let mut resource: Option<IDXGIResource> = None;

        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        let t_acquire = std::time::Instant::now();
        let result = unsafe {
            self.duplication.AcquireNextFrame(
                timeout_ms,
                frame_info.as_mut_ptr(),
                &mut resource,
            )
        };
        self.last_acquire_wait = t_acquire.elapsed();

        match result {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                return Err(CaptureError::Timeout);
            }
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                self.reinitialize()?;
                return Err(CaptureError::Backend("duplication access lost".into()));
            }
            Err(e) => return Err(CaptureError::Backend(format!("AcquireNextFrame: {e}"))),
        }

        let resource = resource.ok_or_else(|| CaptureError::Backend("no frame resource".into()))?;
        let texture: ID3D11Texture2D = resource
            .cast()
            .map_err(|_| CaptureError::Backend("frame is not a texture".into()))?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        self.ensure_staging(&desc)?;
        let staging = self.staging.as_ref().unwrap();

        unsafe {
            self.context.CopyResource(staging, &texture);
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| CaptureError::Backend(format!("Map: {e}")))?;
        }

        let row_bytes = desc.Width as usize * format_bytes(desc.Format)?;
        let pitch = mapped.RowPitch as usize;
        let height = desc.Height as usize;
        let src = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, pitch * height) };

        let mut data = Vec::with_capacity(row_bytes * height);
        for y in 0..height {
            data.extend_from_slice(&src[y * pitch..y * pitch + row_bytes]);
        }

        unsafe {
            self.context.Unmap(staging, 0);
            let _ = self.duplication.ReleaseFrame();
        }

        Ok(Acquired {
            data,
            pitch: row_bytes,
            width: desc.Width,
            height: desc.Height,
            format: pixel_format_for(desc.Format).unwrap_or(PixelFormat::Bgra),
        })
    }

    fn ensure_staging(&mut self, desc: &D3D11_TEXTURE2D_DESC) -> Result<(), CaptureError> {
        let needs_new = match &self.staging {
            None => true,
            Some(t) => {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                unsafe { t.GetDesc(&mut d) };
                d.Width != desc.Width || d.Height != desc.Height || d.Format != desc.Format
            }
        };
        if !needs_new {
            return Ok(());
        }

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe {
            self.device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .map_err(|e| CaptureError::Backend(format!("CreateTexture2D: {e}")))?;
        }
        self.staging = staging;
        self.width = desc.Width;
        self.height = desc.Height;
        self.format = pixel_format_for(desc.Format).unwrap_or(PixelFormat::Bgra);
        Ok(())
    }
}

impl Acquire for DxgiCapture {
    fn acquire(&mut self, timeout: Duration) -> Result<Acquired, CaptureError> {
        self.acquire_dxgi(timeout)
    }
}

impl ScreenCapture for DxgiCapture {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Frame, CaptureError> {
        let acquired = self.acquire(timeout)?;
        Ok(frame_from_acquired(acquired))
    }

    fn close(&mut self) -> Result<(), CaptureError> {
        // COM objects release on drop; dropping the duplication explicitly
        // frees the desktop image promptly.
        self.staging = None;
        Ok(())
    }
}

/// Convert an [`Acquired`] buffer into a tightly packed [`Frame`].
///
/// `pitch` may exceed `width * bytes_per_pixel` (driver row alignment), so
/// rows are repacked.
pub(crate) fn frame_from_acquired(acquired: Acquired) -> Frame {
    let bpp = acquired.format.bytes_per_pixel() as usize;
    let row_bytes = acquired.width as usize * bpp;
    let height = acquired.height as usize;
    let mut data = Vec::with_capacity(row_bytes * height);
    for y in 0..height {
        let start = y * acquired.pitch;
        data.extend_from_slice(&acquired.data[start..start + row_bytes]);
    }
    Frame {
        width: acquired.width,
        height: acquired.height,
        stride: row_bytes as u32,
        format: acquired.format,
        data,
        timestamp_us: 0,
    }
}

fn ensure_com() -> Result<(), CaptureError> {
    // S_FALSE (already initialized) and RPC_E_CHANGED_MODE are fine.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    Ok(())
}

fn create_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    create_d3d11_device_on(None)
}

fn create_d3d11_device_on(
    adapter: Option<&IDXGIAdapter>,
) -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let mut device = None;
    let mut context = None;
    unsafe {
        // When an explicit adapter is supplied, D3D11 requires
        // D3D_DRIVER_TYPE_UNKNOWN.
        let driver_type = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        D3D11CreateDevice(
            adapter,
            driver_type,
            HMODULE::default(),
            windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| CaptureError::Backend(format!("D3D11CreateDevice: {e}")))?;
    }
    match (device, context) {
        (Some(d), Some(c)) => Ok((d, c)),
        _ => Err(CaptureError::Backend("D3D11 device creation failed".into())),
    }
}

fn enum_output(device: &ID3D11Device, index: usize) -> Result<IDXGIOutput, CaptureError> {
    let dxgi_device: IDXGIDevice = device
        .cast()
        .map_err(|e| CaptureError::Backend(format!("IDXGIDevice: {e}")))?;
    let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter() }
        .map_err(|e| CaptureError::Backend(format!("GetAdapter: {e}")))?;
    unsafe { adapter.EnumOutputs(index as u32) }
        .map_err(|_| CaptureError::DisplayNotFound)
}

fn output_size(output: &IDXGIOutput) -> Result<(u32, u32), CaptureError> {
    let desc = unsafe { output.GetDesc() }
        .map_err(|e| CaptureError::Backend(format!("GetDesc: {e}")))?;
    let r = desc.DesktopCoordinates;
    Ok(((r.right - r.left) as u32, (r.bottom - r.top) as u32))
}

fn duplicate_output(
    output: &IDXGIOutput,
    device: &ID3D11Device,
) -> Result<IDXGIOutputDuplication, CaptureError> {
    let output1: IDXGIOutput1 = output
        .cast()
        .map_err(|e| CaptureError::Backend(format!("IDXGIOutput1: {e}")))?;
    unsafe { output1.DuplicateOutput(device) }
        .map_err(|e| CaptureError::Backend(format!("DuplicateOutput: {e}")))
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn pixel_format_for(format: DXGI_FORMAT) -> Option<PixelFormat> {
    Some(match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => PixelFormat::Bgra,
        DXGI_FORMAT_R8G8B8A8_UNORM => PixelFormat::Rgba,
        _ => return None,
    })
}

fn format_bytes(format: DXGI_FORMAT) -> Result<usize, CaptureError> {
    match format {
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM => Ok(4),
        other => Err(CaptureError::Backend(format!("unsupported dxgi format {other:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mock acquisition: a synthetic BGRA frame with a padded pitch.
    struct MockAcquire {
        acquired: Option<Acquired>,
    }

    impl Acquire for MockAcquire {
        fn acquire(&mut self, _timeout: Duration) -> Result<Acquired, CaptureError> {
            self.acquired.take().ok_or(CaptureError::Timeout)
        }
    }

    /// Build a synthetic BGRA image `w`x`h` where each pixel encodes
    /// `(x, y, 0x80, 0xFF)` in B,G,R,A order, with `pitch` row stride.
    fn synthetic_bgra(w: u32, h: u32, pitch: usize) -> Vec<u8> {
        let mut data = vec![0u8; pitch * h as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let px = [x as u8, y as u8, 0x80, 0xFF]; // B,G,R,A
                let off = y * pitch + x * 4;
                data[off..off + 4].copy_from_slice(&px);
            }
        }
        data
    }

    fn pixel(data: &[u8], stride: usize, x: usize, y: usize) -> [u8; 4] {
        let off = y * stride + x * 4;
        [data[off], data[off + 1], data[off + 2], data[off + 3]]
    }

    #[test]
    fn frame_from_acquired_repacks_padded_rows() {
        let (w, h) = (4u32, 3u32);
        let pitch = w as usize * 4 + 8; // driver-style padded stride
        let data = synthetic_bgra(w, h, pitch);

        let frame = frame_from_acquired(Acquired {
            data,
            pitch,
            width: w,
            height: h,
            format: PixelFormat::Bgra,
        });

        assert_eq!(frame.width, w);
        assert_eq!(frame.height, h);
        assert_eq!(frame.format, PixelFormat::Bgra);
        // Tightly packed now: stride == width * 4.
        assert_eq!(frame.stride as usize, w as usize * 4);
        assert_eq!(frame.data.len(), w as usize * 4 * h as usize);
        // Corner and interior pixels survive the repack.
        assert_eq!(pixel(&frame.data, frame.stride as usize, 0, 0), [0, 0, 0x80, 0xFF]);
        assert_eq!(pixel(&frame.data, frame.stride as usize, 3, 2), [3, 2, 0x80, 0xFF]);
        assert_eq!(pixel(&frame.data, frame.stride as usize, 2, 1), [2, 1, 0x80, 0xFF]);
    }

    #[test]
    fn mock_acquire_drives_frame_pipeline() {
        let (w, h) = (2u32, 2u32);
        let pitch = w as usize * 4;
        let mut mock = MockAcquire {
            acquired: Some(Acquired {
                data: synthetic_bgra(w, h, pitch),
                pitch,
                width: w,
                height: h,
                format: PixelFormat::Bgra,
            }),
        };

        // Same path `next_frame` takes, minus the DXGI acquire.
        let acquired = mock.acquire(Duration::from_millis(1)).unwrap();
        let frame = frame_from_acquired(acquired);
        assert_eq!(frame.data.len(), 16);
        assert_eq!(pixel(&frame.data, 8, 1, 1), [1, 1, 0x80, 0xFF]);

        // Second acquire reports timeout like a real duplication would.
        assert!(matches!(
            mock.acquire(Duration::from_millis(1)),
            Err(CaptureError::Timeout)
        ));
    }
}
