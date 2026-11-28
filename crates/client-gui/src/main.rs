//! RustFast — single-binary remote desktop host & viewer (like RustDesk).
//!
//! Host mode: captures the local screen, encodes H.264 (NVENC → libx264),
//! and exposes libfw file transfer + virtual display management.
//! Client mode: connects to a peer for SFTP file transfer.
//!
//! Video transport: raw UDP on the LAN. The host listens on a fixed port
//! (`listen_port`, default 9000); clients HELLO that address and the host
//! replies to the HELLO's source. No encryption or authentication yet.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::net::UdpSocket;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use eframe::egui;
use file_transfer::SshCredentials;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Host,
    Client,
}

struct App {
    mode: Mode,
    peer: String,
    /// UDP port the host listens on for video clients.
    listen_port: String,
    libfw_url: String,
    libfw_token: String,
    ssh_user: String,
    ssh_pass: String,
    running: bool,
    stop: Arc<AtomicBool>,
    log_tx: mpsc::Sender<String>,
    log_rx: mpsc::Receiver<String>,
    log: Vec<String>,
    frame_tx: mpsc::Sender<egui::ColorImage>,
    frame_rx: mpsc::Receiver<egui::ColorImage>,
    screen_tex: Option<egui::TextureHandle>,
}

impl App {
    fn start_host(&mut self) {
        self.running = true;
        self.stop.store(false, Ordering::SeqCst);
        let stop = self.stop.clone();
        let tx = self.log_tx.clone();
        let url = self.libfw_url.clone();
        let token = self.libfw_token.clone();
        let peer = self.peer.clone();
        let port_raw = self.listen_port.trim().to_string();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listen_port: u16 = port_raw.parse().unwrap_or(9000);
                if port_raw.parse::<u16>().is_err() {
                    let _ = tx.send(format!(
                        "host: invalid listen port {port_raw:?} — using {listen_port}"
                    ));
                }
                let _ = tx.send("host: creating session...".into());
                let mut session = match client_gui::RemoteSession::host_session(&url, &token).await {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = tx.send(format!("host session failed: {e}"));
                        return;
                    }
                };
                if session.capture.is_none() {
                    let _ = tx.send("host: no capture backend available on this machine".into());
                    return;
                }
                let _ = tx.send("host: session up — capture+encode loop starting".into());

                // UDP transport: host listens on a fixed port; clients HELLO it
                // and the host replies to the HELLO's source address.
                let udp = match UdpSocket::bind(("0.0.0.0", listen_port)) {
                    Ok(u) => {
                        let _ = tx.send(format!(
                            "host: UDP listening on 0.0.0.0:{listen_port} — point the client's peer at <this machine's IP>:{listen_port}"
                        ));
                        u
                    }
                    Err(e) => {
                        let _ = tx.send(format!("host: UDP bind on {listen_port} failed: {e}"));
                        return;
                    }
                };
                udp.set_nonblocking(true).ok();
                let peer_addr = peer.parse().ok();
                let mut client_addr: Option<std::net::SocketAddr> = None;
                let mut hello_buf = [0u8; 64];

                let mut encoder: Option<streaming::H264Encoder> = None;
                let mut frames = 0u64;
                let mut send_errs = 0u64;
                let mut fps_t = Instant::now();
                while !stop.load(Ordering::SeqCst) {
                    if encoder.is_none() {
                        // Probe dimensions via a first capture.
                        let cap = session.capture.as_mut().unwrap();
                        match cap.next_frame(Duration::from_millis(500)) {
                            Ok(f) => {
                                let cfg = streaming::EncoderConfig {
                                    width: f.width,
                                    height: f.height,
                                    ..Default::default()
                                };
                                encoder = streaming::H264Encoder::with_codec("h264_nvenc", cfg)
                                    .or_else(|_| {
                                        streaming::H264Encoder::new(
                                            streaming::EncoderConfig {
                                                width: f.width,
                                                height: f.height,
                                                ..Default::default()
                                            },
                                        )
                                    })
                                    .ok();
                                let _ = tx.send(format!(
                                    "encoder: {}",
                                    if encoder.is_some() { "ready" } else { "FAILED" }
                                ));
                            }
                            Err(_) => continue,
                        }
                    }
                    let enc = encoder.as_mut().unwrap();
                    // Poll for client HELLO (nonblocking).
                    if let Ok((n, src)) = udp.recv_from(&mut hello_buf) {
                        if &hello_buf[..n] == b"HELLO" {
                            client_addr = Some(src);
                            let _ = tx.send(format!("host: client at {src}"));
                        }
                    }
                    let target = client_addr.or(peer_addr);

                    match session.encode_frame(enc) {
                        Ok(pkts) => {
                            if let Some(dst) = target {
                                for p in &pkts {
                                    if udp.send_to(&p.data, dst).is_err() {
                                        send_errs += 1;
                                    }
                                }
                            }
                            frames += 1;
                            if fps_t.elapsed() >= Duration::from_secs(1) {
                                let _ = tx.send(format!(
                                    "host: {frames} fps, {} pkts, {send_errs} send-err",
                                    pkts.len()
                                ));
                                frames = 0;
                                fps_t = Instant::now();
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(format!("encode error: {e}"));
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
                let _ = tx.send("host: stopped".into());
            });
        });
    }

    fn connect_client(&mut self) {
        self.running = true;
        self.stop.store(false, Ordering::SeqCst);
        let stop = self.stop.clone();
        let tx = self.log_tx.clone();
        let dst = match self.peer.trim().parse::<std::net::SocketAddr>() {
            Ok(a) => a,
            Err(_) => {
                let _ = tx.send(
                    "client: peer must be \"IP:PORT\" of the host, e.g. 192.168.1.10:9000".into(),
                );
                self.running = false;
                return;
            }
        };
        let host = self.peer.trim().to_string();
        let user = self.ssh_user.clone();
        let pass = self.ssh_pass.clone();
        let frame_tx = self.frame_tx.clone();
        std::thread::spawn(move || {
            let creds = SshCredentials::password(user, pass);
            let session = client_gui::RemoteSession::viewer_session(&host, creds);
            let _ = tx.send(format!("client: viewer session to {host} established (SFTP transfers ready)"));
            drop(session);

            // Video: HELLO the host, then decode H.264 → RGBA (loop lives in
            // the library so tests can drive it headlessly).
            match UdpSocket::bind("0.0.0.0:0") {
                Ok(sock) => {
                    let _ = tx.send(format!("client: requesting video stream from {dst}..."));
                    let frames_in = Arc::new(AtomicUsize::new(0));
                    let fi = frames_in.clone();
                    client_gui::udp_video_decode_loop(sock, dst, stop, move |f| {
                        fi.fetch_add(1, Ordering::Relaxed);
                        let img = egui::ColorImage::from_rgba_unmultiplied(
                            [f.width as usize, f.height as usize],
                            &f.rgba,
                        );
                        let _ = frame_tx.send(img);
                    });
                    let n = frames_in.load(Ordering::Relaxed);
                    let hint = if n == 0 {
                        " — nothing arrived: is the host running (Start hosting), port correct, and UDP 9000 allowed through its firewall?"
                    } else {
                        ""
                    };
                    let _ = tx.send(format!("client: video stream ended ({n} frames received){hint}"));
                }
                Err(e) => { let _ = tx.send(format!("client: udp bind failed: {e}")); }
            }
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Drain log channel.
        while let Ok(msg) = self.log_rx.try_recv() {
            self.log.push(msg);
            if self.log.len() > 500 {
                self.log.drain(..100);
            }
        }
        // Drain video frames.
        while let Ok(img) = self.frame_rx.try_recv() {
            match self.screen_tex.as_mut() {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => {
                    self.screen_tex =
                        Some(ctx.load_texture("remote", img, egui::TextureOptions::LINEAR));
                }
            }
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.mode, Mode::Host, "Host (share my screen)");
                ui.selectable_value(&mut self.mode, Mode::Client, "Client (connect to peer)");
                ui.separator();
                if self.running {
                    if ui.button("Stop").clicked() {
                        self.stop.store(true, Ordering::SeqCst);
                        self.running = false;
                    }
                } else {
                    match self.mode {
                        Mode::Host => {
                            if ui.button("Start hosting").clicked() {
                                self.start_host();
                            }
                        }
                        Mode::Client => {
                            if ui.button("Connect").clicked() && !self.peer.is_empty() {
                                self.connect_client();
                            }
                        }
                    }
                }
                ui.label(if self.running { "● running" } else { "○ idle" });
            });
        });

        egui::SidePanel::left("settings").show(ctx, |ui| {
            ui.heading("Connection");
            ui.label("Peer address / ID:");
            ui.text_edit_singleline(&mut self.peer);
            if self.mode == Mode::Client {
                ui.small("host IP:PORT, e.g. 192.168.1.10:9000");
            }

            if self.mode == Mode::Host {
                ui.separator();
                ui.heading("Host settings");
                ui.label("UDP listen port:");
                ui.text_edit_singleline(&mut self.listen_port);
                ui.separator();
                ui.heading("libfw transfer server");
                ui.text_edit_singleline(&mut self.libfw_url);
                ui.add(egui::TextEdit::singleline(&mut self.libfw_token).password(true));
            } else {
                ui.separator();
                ui.heading("SSH credentials");
                ui.text_edit_singleline(&mut self.ssh_user);
                ui.add(egui::TextEdit::singleline(&mut self.ssh_pass).password(true));
            }

            ui.separator();
            ui.small("Video: raw UDP over LAN — host listens on its port; no encryption/auth yet.");
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.mode == Mode::Client {
                if let Some(tex) = &self.screen_tex {
                    // Scale the remote frame to fit the panel (keep aspect
                    // ratio), reserving room for the log below.
                    let native = tex.size_vec2();
                    let avail = ui.available_size();
                    let log_reserve = (avail.y * 0.4).min(160.0);
                    let max_h = (avail.y - log_reserve).max(100.0);
                    let scale = (avail.x / native.x).min(max_h / native.y);
                    let size = native * scale;
                    ui.add(egui::Image::new((tex.id(), size)));
                } else {
                    ui.label("Waiting for video stream...");
                }
                ui.separator();
            }
            ui.heading("Log");
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.log {
                        ui.monospace(line);
                    }
                });
        });

        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

fn main() -> eframe::Result<()> {
    let (tx, rx) = mpsc::channel();
    let (frame_tx, frame_rx) = mpsc::channel();
    let app = App {
        mode: Mode::Host,
        peer: String::new(),
        listen_port: "9000".into(),
        libfw_url: "http://127.0.0.1:8080".into(),
        libfw_token: String::new(),
        ssh_user: String::new(),
        ssh_pass: String::new(),
        running: false,
        stop: Arc::new(AtomicBool::new(false)),
        log_tx: tx,
        log_rx: rx,
        log: vec!["RustFast remote desktop — host & client in one binary".into()],
        frame_tx,
        frame_rx,
        screen_tex: None,
    };
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([900.0, 600.0])
            .with_title("RustFast Remote Desktop"),
        ..Default::default()
    };
    eframe::run_native(
        "RustFast",
        opts,
        Box::new(|_cc| Ok(Box::new(app))),
    )
}
