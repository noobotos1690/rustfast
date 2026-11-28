//! Loopback end-to-end check for the UDP video path:
//! a host thread (capture → H.264 encode → UDP send, HELLO-aware) against
//! the viewer decode loop from the library (HELLO → H.264 decode → RGBA).
//!
//! Run: cargo run --release -p client-gui --example loopback-stream
//! (the FFmpeg DLLs must be on PATH).

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use streaming::{primary_capture, EncoderConfig, H264Encoder, ScreenCapture};

const BIND_PORT: u16 = 45987;

fn main() {
    let stop = Arc::new(AtomicBool::new(false));
    let host = std::thread::spawn({
        let stop = stop.clone();
        move || host_loop(&stop)
    });
    // Let the host bind before the first HELLO goes out (the decode loop
    // retries HELLO anyway, but a clean bind avoids a ConnectionReset round).
    std::thread::sleep(Duration::from_millis(300));

    let decoded = Arc::new(AtomicUsize::new(0));
    let dims = Arc::new(Mutex::new(None));
    let viewer = std::thread::spawn({
        let stop = stop.clone();
        let decoded = decoded.clone();
        let dims = dims.clone();
        move || {
            let sock = UdpSocket::bind("127.0.0.1:0").expect("bind viewer socket");
            client_gui::udp_video_decode_loop(
                sock,
                format!("127.0.0.1:{BIND_PORT}").parse().unwrap(),
                stop,
                move |f| {
                    *dims.lock().unwrap() = Some((f.width, f.height));
                    decoded.fetch_add(1, Ordering::Relaxed);
                },
            );
        }
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        if decoded.load(Ordering::Relaxed) >= 30 {
            break;
        }
    }
    stop.store(true, Ordering::SeqCst);
    let _ = host.join();
    let _ = viewer.join();

    let n = decoded.load(Ordering::Relaxed);
    let dims = *dims.lock().unwrap();
    if n > 0 {
        if let Some((w, h)) = dims {
            println!("OK: decoded {n} frames of {w}x{h} over loopback UDP");
        }
    } else {
        eprintln!("FAIL: no frames decoded");
        std::process::exit(1);
    }
}

/// Minimal replica of the GUI host loop: capture, encode, UDP send.
fn host_loop(stop: &AtomicBool) {
    let mut session: Box<dyn ScreenCapture> = match primary_capture() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("host: no capture backend: {e}");
            return;
        }
    };
    let first = match session.next_frame(Duration::from_millis(500)) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("host: capture error: {e}");
            return;
        }
    };
    let cfg = EncoderConfig {
        width: first.width,
        height: first.height,
        ..Default::default()
    };
    let mut enc = match H264Encoder::with_codec("h264_nvenc", cfg.clone())
        .or_else(|_| H264Encoder::new(cfg.clone()))
    {
        Ok(e) => e,
        Err(e) => {
            eprintln!("host: encoder error: {e}");
            return;
        }
    };

    let udp = match UdpSocket::bind(("127.0.0.1", BIND_PORT)) {
        Ok(u) => u,
        Err(e) => {
            eprintln!("host: bind failed: {e}");
            return;
        }
    };
    udp.set_nonblocking(true).ok();
    let mut client_addr: Option<std::net::SocketAddr> = None;
    let mut hello_buf = [0u8; 64];
    let mut frames = 0u64;
    let mut fps_t = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        if let Ok((n, src)) = udp.recv_from(&mut hello_buf) {
            if &hello_buf[..n] == b"HELLO" {
                client_addr = Some(src);
            }
        }
        let pkts = match session.next_frame(Duration::from_millis(16)) {
            Ok(f) => match enc.encode(&f) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("host: encode error: {e}");
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
            },
            Err(e) => {
                eprintln!("host: capture error: {e}");
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if let Some(dst) = client_addr {
            for p in &pkts {
                let _ = udp.send_to(&p.data, dst);
            }
        }
        frames += 1;
        if fps_t.elapsed() >= Duration::from_secs(1) {
            println!("host: {frames} fps");
            frames = 0;
            fps_t = Instant::now();
        }
    }
}
