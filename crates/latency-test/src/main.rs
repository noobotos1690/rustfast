//! Capture → H.264 encode latency benchmark (two-thread pipeline).
//!
//! Capture thread: DXGI `AcquireNextFrame` in a tight loop → bounded(2)
//! ring (drop-oldest) of `(Arc<Frame>, t_acquire)`.
//! Encode thread: pops frames, encodes, reports timings to the main thread.
//!
//! Usage:
//!   cargo run --release -p latency-test -- [--output IDX|DISPLAYn]
//!       [--width W] [--height H] [--fps F] [--frames N]
//!       [--list-outputs] [--probe-only] [--diagnose-virtual-display]

use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender};
use streaming::capture::dxgi::DxgiCapture;
use streaming::{EncoderConfig, H264Encoder, ScreenCapture};
use virtual_display::{
    attached_monitor_names, display_devices, DisplayMode, VirtualDisplayManager,
};

const DEFAULT_FRAMES: usize = 300;
const RING_CAP: usize = 2;

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// How to obtain the capture device.
enum CaptureSpec {
    /// `DxgiCapture::for_output(index)` on the default adapter.
    Index(usize),
    /// `DxgiCapture::for_device("\\.\DISPLAYn")` across all adapters.
    Device(String),
}

struct FrameMsg {
    frame: Arc<streaming::Frame>,
    /// Instant `AcquireNextFrame` returned (post-acquire timestamp).
    t_acquire: Instant,
}

struct StatMsg {
    t_acquire: Instant,
    t_encode_start: Instant,
    t_encode_end: Instant,
    convert: Duration,
    packets: usize,
}

/// Capture thread body: create capture, pump frames into the ring.
fn capture_loop(
    spec: CaptureSpec,
    frames_n: usize,
    tx: Sender<FrameMsg>,
    drain: Receiver<FrameMsg>,
) {
    let mut capture = match &spec {
        CaptureSpec::Index(i) => DxgiCapture::for_output(*i),
        CaptureSpec::Device(n) => DxgiCapture::for_device(n),
    }
    .expect("failed to open DXGI capture");
    eprintln!(
        "capture thread: {}x{}",
        capture.width(),
        capture.height()
    );

    // Warmup outside the timed window.
    for _ in 0..30 {
        if capture.next_frame(Duration::from_millis(100)).is_ok() {}
    }

    for _ in 0..frames_n {
        let frame = match capture.next_frame(Duration::from_millis(200)) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("capture error: {e}");
                break;
            }
        };
        let msg = FrameMsg {
            frame: Arc::new(frame),
            t_acquire: Instant::now(),
        };
        // Drop-oldest: if the ring is full, discard the stalest frame.
        if let Err(crossbeam_channel::TrySendError::Full(m)) = tx.try_send(msg) {
            // Drop the oldest queued frame to make room.
            let _ = drain.try_recv();
            let _ = tx.try_send(m);
        }
    }
    eprintln!("capture thread: done");
}

/// Encode thread body: pop frames, encode, report stats.
fn encode_loop(
    rx: Receiver<FrameMsg>,
    stats: Sender<StatMsg>,
    cfg: EncoderConfig,
    force: Option<String>,
) {
    let mut encoder: Option<H264Encoder> = None;
    let mut codec_name = String::new();

    while let Ok(msg) = rx.recv() {
        // Lazily create the encoder once we know the real frame size.
        if encoder.is_none() {
            let c = EncoderConfig {
                width: msg.frame.width,
                height: msg.frame.height,
                ..cfg.clone()
            };
            match make_encoder(&c, force.as_deref()) {
                Some((name, e)) => {
                    codec_name = name.clone();
                    eprintln!("encoder: {name}");
                    encoder = Some(e);
                }
                None => {
                    eprintln!("no usable H.264 encoder");
                    return;
                }
            }
        }
        let enc = encoder.as_mut().unwrap();
        let t0 = Instant::now();
        match enc.encode(&msg.frame) {
            Ok(pkts) => {
                let _ = stats.send(StatMsg {
                    t_acquire: msg.t_acquire,
                    t_encode_start: t0,
                    t_encode_end: Instant::now(),
                    convert: enc.last_convert_time(),
                    packets: pkts.len(),
                });
            }
            Err(e) => eprintln!("encode error: {e}"),
        }
    }
    eprintln!("encode thread ({codec_name}): done");
}

/// Try each encoder in preference order; returns (name, encoder).
/// `force` restricts selection to a single codec name (e.g. "libx264").
fn make_encoder(cfg: &EncoderConfig, force: Option<&str>) -> Option<(String, H264Encoder)> {
    if let Some(name) = force {
        return match H264Encoder::with_codec(name, cfg.clone()) {
            Ok(e) => Some((name.to_string(), e)),
            Err(err) => {
                eprintln!("{name} failed: {err}");
                None
            }
        };
    }
    for name in ["h264_nvenc", "h264_amf", "h264_qsv", "h264_videotoolbox"] {
        match H264Encoder::with_codec(name, cfg.clone()) {
            Ok(e) => return Some((name.to_string(), e)),
            Err(err) => eprintln!("{name} unavailable: {err}"),
        }
    }
    match H264Encoder::new(cfg.clone()) {
        Ok(e) => Some(("libx264".to_string(), e)),
        Err(err) => {
            eprintln!("libx264 failed: {err}");
            None
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn report(name: &str, samples: &[f64]) {
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = s.iter().sum::<f64>() / s.len().max(1) as f64;
    println!(
        "{name}: avg={avg:.3}ms p50={:.3} p95={:.3} p99={:.3}",
        percentile(&s, 0.50),
        percentile(&s, 0.95),
        percentile(&s, 0.99),
    );
}

/// Step-by-step diagnosis of the virtual display driver path. Read-only
/// except for the final `create_monitor` attempt, which is rolled back.
async fn diagnose_virtual_display() -> Result<(), Box<dyn std::error::Error>> {
    println!("== (a) Windows services ==");
    for svc in [
        "Virtual Display Driver",
        "SudoMakerVDD",
        "SudoMaker",
        "Parsec",
        "Sunshine",
        "virtualdisplaydriver",
    ] {
        match std::process::Command::new("sc.exe")
            .args(["query", svc])
            .output()
        {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                let state = text
                    .lines()
                    .find(|l| l.trim_start().starts_with("STATE"))
                    .unwrap_or("(no STATE line)")
                    .trim()
                    .to_string();
                println!("  {svc}: {state}");
            }
            Err(e) => println!("  {svc}: sc.exe failed: {e}"),
        }
    }

    println!("== (b) IPC pipe probe ==");
    let pipe = r"\\.\pipe\virtualdisplaydriver";
    match std::fs::OpenOptions::new().read(true).open(pipe) {
        Ok(_) => println!("  {pipe}: OPENED"),
        Err(e) => println!("  {pipe}: {e:?} (kind={:?})", e.kind()),
    }

    println!("== (c) Display devices ==");
    for d in display_devices() {
        println!(
            "  [{}] {}  desc={:?}  flags=0x{:x} attached={} mirror={} primary={}",
            if d.is_monitor { "monitor " } else { "adapter " },
            d.name,
            d.description,
            d.state_flags,
            d.attached_to_desktop,
            d.mirroring_driver,
            d.primary_device,
        );
    }
    println!("  attached_monitor_names: {:?}", attached_monitor_names());

    println!("== (d) create_monitor stages ==");
    let mut mgr = match VirtualDisplayManager::connect().await {
        Ok(m) => {
            println!("  connect: OK");
            m
        }
        Err(e) => {
            println!("  connect: FAILED -> {e}");
            return Ok(());
        }
    };
    let id = match mgr.add_monitor("diag", vec![DisplayMode::new(640, 480, vec![60])]) {
        Ok(id) => {
            println!("  add_monitor: OK (id={id:?})");
            id
        }
        Err(e) => {
            println!("  add_monitor: FAILED -> {e}");
            return Ok(());
        }
    };
    match mgr.commit().await {
        Ok(()) => println!("  commit: OK"),
        Err(e) => {
            println!("  commit: FAILED -> {e}");
            return Ok(());
        }
    }
    for i in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let names = attached_monitor_names();
        if names.iter().any(|n| n.contains("DISPLAY")) {
            println!("  attach poll {}: {:?}", i, names);
        }
    }
    println!("  final monitor names: {:?}", attached_monitor_names());
    let _ = mgr.destroy_monitor(id).await;
    println!("  cleanup destroy: attempted");
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();

    if has_flag(&args, "--diagnose-virtual-display") {
        return diagnose_virtual_display().await;
    }

    if has_flag(&args, "--list-outputs") {
        for o in DxgiCapture::outputs()? {
            println!(
                "{}  {}x{}  {}",
                o.device_name, o.width, o.height, o.adapter_name
            );
        }
        return Ok(());
    }

    let width: u32 = arg_value(&args, "--width").and_then(|v| v.parse().ok()).unwrap_or(1920);
    let height: u32 = arg_value(&args, "--height").and_then(|v| v.parse().ok()).unwrap_or(1080);
    let fps: u32 = arg_value(&args, "--fps").and_then(|v| v.parse().ok()).unwrap_or(60);
    let frames_n: usize = arg_value(&args, "--frames").and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_FRAMES);
    let output_arg = arg_value(&args, "--output");

    // --probe-only: encoder availability only, no capture needed.
    if has_flag(&args, "--probe-only") {
        let cfg = EncoderConfig {
            width,
            height,
            framerate: fps,
            bitrate: 20_000_000,
            max_bitrate: 0,
            buffer_size: 0,
            keyframe_interval: 120,
            preset: String::new(),
            threads: 0,
        };
        match make_encoder(&cfg, arg_value(&args, "--force-encoder").as_deref()) {
            Some((name, _)) => {
                println!("probe-only: encoder {name} initialized OK");
                return Ok(());
            }
            None => return Err("no usable H.264 encoder".into()),
        }
    }

    // Resolve capture spec; create a virtual monitor if --output absent.
    let mut mgr = None;
    let spec = if let Some(out) = output_arg {
        if let Ok(idx) = out.parse::<usize>() {
            CaptureSpec::Index(idx)
        } else {
            CaptureSpec::Device(out)
        }
    } else {
        let mut m = VirtualDisplayManager::connect().await?;
        let created = m.create_monitor("latency-test", width, height, fps).await?;
        println!(
            "created virtual monitor id={:?} device={:?}",
            created.id, created.device_name
        );
        let name = created
            .device_name
            .ok_or("virtual monitor DeviceName not found in time")?;
        mgr = Some(m);
        CaptureSpec::Device(name)
    };

    // Channels.
    let (frame_tx, frame_rx) = bounded::<FrameMsg>(RING_CAP);
    let (stat_tx, stat_rx) = bounded::<StatMsg>(frames_n);

    let cfg = EncoderConfig {
        width: 0, // patched per-frame inside encode_loop
        height: 0,
        framerate: fps,
        bitrate: 20_000_000,
        max_bitrate: 0,
        buffer_size: 0,
        keyframe_interval: 120,
        preset: String::new(),
        threads: 0,
    };

    let wall_start = Instant::now();
    let drain_rx = frame_rx.clone();
    let cap_thread = std::thread::spawn(move || capture_loop(spec, frames_n, frame_tx, drain_rx));
    let force = arg_value(&args, "--force-encoder");
    let enc_thread = std::thread::spawn(move || encode_loop(frame_rx, stat_tx, cfg, force));

    // Drain stats.
    let mut queue_wait = Vec::with_capacity(frames_n);
    let mut encode_ms = Vec::with_capacity(frames_n);
    let mut total_ms = Vec::with_capacity(frames_n);
    let mut convert_ms = Vec::with_capacity(frames_n);
    let mut packets = 0usize;
    let mut got = 0usize;
    while got < frames_n {
        match stat_rx.recv_timeout(Duration::from_secs(30)) {
            Ok(s) => {
                got += 1;
                packets += s.packets;
                queue_wait.push((s.t_encode_start - s.t_acquire).as_secs_f64() * 1000.0);
                encode_ms.push((s.t_encode_end - s.t_encode_start).as_secs_f64() * 1000.0);
                total_ms.push((s.t_encode_end - s.t_acquire).as_secs_f64() * 1000.0);
                convert_ms.push(s.convert.as_secs_f64() * 1000.0);
            }
            Err(_) => break,
        }
    }
    let wall = wall_start.elapsed();

    cap_thread.join().ok();
    enc_thread.join().ok();

    println!("frames={got} packets={packets} wall={:.2}s effective_fps={:.1}",
        wall.as_secs_f64(),
        got as f64 / wall.as_secs_f64().max(1e-9));
    report("queue_wait_ms", &queue_wait);
    report("avg_encode_ms", &encode_ms);
    report("avg_convert_ms", &convert_ms);
    report("avg_total_ms", &total_ms);

    if let Some(m) = mgr.as_mut() {
        let _ = m.remove_all();
        let _ = m.commit().await;
    }
    Ok(())
}
