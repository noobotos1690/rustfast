//! GUI client crate.
//!
//! SCAFFOLD: wires the workspace crates together behind a small session
//! facade. A concrete GUI toolkit (eframe/egui is the usual choice for
//! Rust desktop apps) is intentionally not pulled in yet — add it when the
//! first real screen lands.

use std::net::{SocketAddr, UdpSocket};
pub mod input;
pub mod rtsp;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use file_transfer::{remote_fs::SshTransfer, resumable::LibfwTransfer, RemoteTarget, SshCredentials, TransferEngine};
use streaming::{primary_capture, ScreenCapture};
use virtual_display::{DisplayMode, VirtualDisplayManager};

/// Errors surfaced by the client session facade.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("capture error: {0}")]
    Capture(#[from] streaming::CaptureError),
    #[error("encoder error: {0}")]
    Encoder(#[from] streaming::EncoderError),
    #[error("transfer error: {0}")]
    Transfer(#[from] file_transfer::TransferError),
    #[error("virtual display error: {0}")]
    VirtualDisplay(#[from] virtual_display::VirtualDisplayError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Which transport a session uses for file transfer.
#[derive(Debug, Clone)]
pub enum TransferBackend {
    /// libfw resumable HTTP (peer must run a libfw server).
    Libfw { url: String, token: String },
    /// SFTP via remotefs-rs.
    Sftp { host: String, creds: SshCredentials },
}

/// A connected remote-desktop session.
///
/// Owns the capture source, encoder and transfer engine for one peer.
pub struct RemoteSession {
    /// Local screen capture (host side) — `None` in viewer-only mode.
    pub capture: Option<Box<dyn ScreenCapture>>,
    /// File transfer engine.
    pub transfers: Box<dyn TransferEngine>,
    /// Virtual display manager (headless host side).
    pub displays: Option<VirtualDisplayManager>,
}

impl RemoteSession {
    /// Set up a host-side session: capture primary display, libfw transfers,
    /// and virtual display management.
    pub async fn host_session(libfw_url: &str, libfw_token: &str) -> Result<Self, ClientError> {
        let capture = primary_capture().ok();
        let transfers = Box::new(LibfwTransfer::new(
            libfw_url.to_string(),
            libfw_token.to_string(),
            Default::default(),
        ));
        let displays = VirtualDisplayManager::connect().await.ok();
        Ok(Self {
            capture,
            transfers,
            displays,
        })
    }

    /// Set up a viewer-side session with SFTP file transfer only.
    pub fn viewer_session(host: &str, creds: SshCredentials) -> Self {
        Self {
            capture: None,
            transfers: Box::new(SshTransfer::new(host, creds)),
            displays: None,
        }
    }

    /// Grab the next captured frame and push it through the encoder.
    ///
    /// Returns encoded H.264 packets; wire them to the transport layer.
    pub fn encode_frame(
        &mut self,
        encoder: &mut streaming::H264Encoder,
    ) -> Result<Vec<streaming::EncodedFrame>, ClientError> {
        let Some(capture) = self.capture.as_mut() else {
            return Ok(Vec::new());
        };
        let frame = capture.next_frame(std::time::Duration::from_millis(16))?;
        Ok(encoder.encode(&frame)?)
    }

    /// Convenience: download `remote` to a local path.
    pub async fn fetch(&self, remote: &RemoteTarget, local: &PathBuf) -> Result<u64, ClientError> {
        Ok(self.transfers.download(remote, local).await?)
    }

    /// Convenience: create a 1080p60 virtual monitor and commit it.
    pub async fn add_headless_display(&mut self, name: &str) -> Result<(), ClientError> {
        if let Some(displays) = self.displays.as_mut() {
            displays.add_monitor(name, vec![DisplayMode::hd1080()])?;
            displays.commit().await?;
        }
        Ok(())
    }
}

/// One decoded video frame (RGBA, tightly packed rows).
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    /// RGBA8 bytes, `width * 4` bytes per row.
    pub rgba: Vec<u8>,
}

/// Viewer-side video receive loop: HELLO the host, then decode H.264 datagrams
/// into RGBA frames, handing each to `on_frame`.
///
/// Re-sends HELLO every 500 ms until the first datagram arrives, and treats
/// receive errors as transient — Windows reports `WSAECONNRESET` on UDP
/// sockets that sent into a closed port, which must not tear the loop down.
pub fn udp_video_decode_loop(
    sock: UdpSocket,
    host: SocketAddr,
    stop: Arc<AtomicBool>,
    mut on_frame: impl FnMut(DecodedFrame),
) {
    use ffmpeg_next::codec;
    use ffmpeg_next::format::Pixel as FfPixel;
    use ffmpeg_next::software::scaling::{self, Flags as ScaleFlags};
    use ffmpeg_next::util::frame;

    let _ = ffmpeg_next::init();
    let Some(codec) = codec::decoder::find_by_name("h264") else {
        return;
    };
    let ctx = codec::context::Context::new_with_codec(codec);
    let Ok(mut dec) = ctx.decoder().open() else {
        return;
    };
    let mut scaler: Option<scaling::Context> = None;
    let mut buf = vec![0u8; 1 << 20];
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));

    let mut got_data = false;
    let mut last_hello = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if !got_data && last_hello.elapsed() >= Duration::from_millis(500) {
            let _ = sock.send_to(b"HELLO", host);
            last_hello = Instant::now();
        }
        match sock.recv(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                got_data = true;
                let mut pkt = ffmpeg_next::Packet::copy(&buf[..n]);
                pkt.set_stream(0);
                if dec.send_packet(&pkt).is_err() {
                    continue;
                }
                loop {
                    let mut f = frame::Video::empty();
                    match dec.receive_frame(&mut f) {
                        Ok(()) => {
                            let (w, h) = (f.width(), f.height());
                            if w == 0 || h == 0 {
                                break;
                            }
                            if scaler.is_none() {
                                scaler = scaling::Context::get(
                                    f.format(),
                                    w,
                                    h,
                                    FfPixel::RGBA,
                                    w,
                                    h,
                                    ScaleFlags::BILINEAR,
                                )
                                .ok();
                            }
                            let Some(sc) = scaler.as_mut() else { break };
                            let mut out = frame::Video::new(FfPixel::RGBA, w, h);
                            if sc.run(&f, &mut out).is_err() {
                                break;
                            }
                            let stride = out.stride(0) as usize;
                            let row = w as usize * 4;
                            let mut rgba = vec![0u8; row * h as usize];
                            let data = out.data(0);
                            for y in 0..h as usize {
                                rgba[y * row..y * row + row]
                                    .copy_from_slice(&data[y * stride..y * stride + row]);
                            }
                            on_frame(DecodedFrame {
                                width: w,
                                height: h,
                                rgba,
                            });
                        }
                        Err(_) => break, // EAGAIN: decoder buffer drained
                    }
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                // Read-timeout poll: keeps the stop flag responsive.
            }
            Err(_) => {
                // ConnectionReset (HELLO hit a closed port) or other transient
                // error — resume HELLOs until data flows again.
                got_data = false;
            }
        }
    }
}

/// Decoded audio chunk (interleaved s16 PCM).
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub pcm: Vec<i16>,
}

/// Multi-stream receive loops for a negotiated GameStream session (Step 2).
/// Spawns video (H.264→RGBA), audio (Opus→PCM), and control (raw packets)
/// threads against `host:ports`. ENet reliability for control is NOT yet
/// implemented — packets arrive as raw UDP datagrams.
pub fn stream_decode_loop(
    host: SocketAddr,
    ports: rtsp::StreamPorts,
    stop: Arc<AtomicBool>,
    mut on_frame: impl FnMut(DecodedFrame) + Send + 'static,
    mut on_audio: impl FnMut(DecodedAudio) + Send + 'static,
    mut on_control: impl FnMut(Vec<u8>) + Send + 'static,
) {
    use std::net::UdpSocket;

    let video_stop = stop.clone();
    let host_v = host;
    std::thread::spawn(move || {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            udp_video_decode_loop(sock, SocketAddr::new(host_v.ip(), ports.video), video_stop, on_frame);
        }
    });

    let audio_stop = stop.clone();
    let host_a = host;
    std::thread::spawn(move || {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            opus_decode_loop(sock, SocketAddr::new(host_a.ip(), ports.audio), audio_stop, on_audio);
        }
    });

    let control_stop = stop;
    std::thread::spawn(move || {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            control_recv_loop(sock, SocketAddr::new(host.ip(), ports.control), control_stop, on_control);
        }
    });
}

/// Opus → s16 PCM decode loop (audio track).
fn opus_decode_loop(
    sock: UdpSocket,
    _host: SocketAddr,
    stop: Arc<AtomicBool>,
    mut on_audio: impl FnMut(DecodedAudio),
) {
    use ffmpeg_next::codec;
    use ffmpeg_next::util::frame;

    let _ = ffmpeg_next::init();
    let Some(c) = codec::decoder::find_by_name("libopus").or_else(|| codec::decoder::find_by_name("opus")) else {
        return;
    };
    let ctx = codec::context::Context::new_with_codec(c);
    let Ok(mut dec) = ctx.decoder().open() else { return };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    let mut buf = vec![0u8; 1 << 16];
    loop {
        if stop.load(Ordering::SeqCst) { return; }
        match sock.recv(&mut buf) {
            Ok(0) | Err(_) => continue,
            Ok(n) => {
                let mut pkt = ffmpeg_next::Packet::copy(&buf[..n]);
                pkt.set_stream(0);
                if dec.send_packet(&pkt).is_err() { continue; }
                loop {
                    let mut f = frame::Audio::empty();
                    match dec.receive_frame(&mut f) {
                        Ok(()) => {
                            let ch = f.channels() as usize;
                            let n_samples = f.samples() * ch;
                            let data = f.data(0);
                            let mut pcm = Vec::with_capacity(n_samples);
                            for i in 0..n_samples {
                                let s = i16::from_ne_bytes([data[i * 2], data[i * 2 + 1]]);
                                pcm.push(s);
                            }
                            on_audio(DecodedAudio {
                                sample_rate: f.rate(),
                                channels: f.channels(),
                                pcm,
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    }
}

/// Raw control-channel receiver — forwards datagrams (ENet payloads once
/// the ENet layer lands; today these are Sunshine control packets).
fn control_recv_loop(
    sock: UdpSocket,
    host: SocketAddr,
    stop: Arc<AtomicBool>,
    mut on_control: impl FnMut(Vec<u8>),
) {
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    let mut buf = vec![0u8; 1 << 16];
    loop {
        if stop.load(Ordering::SeqCst) { return; }
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => on_control(buf[..n].to_vec()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => {}
        }
        let _ = host;
    }
}
