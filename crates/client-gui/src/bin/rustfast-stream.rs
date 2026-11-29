//! Launch a Sunshine stream through the installed Moonlight client.
//!
//! Usage:
//!   rustfast-stream <host_tailscale_ip> [options]
//!
//! Options:
//!   --bitrate <mbps>     Stream bitrate in Mbps (default 30)
//!   --fps <n>            Frame rate (default 60)
//!   --app <name>         Sunshine app name (default "Desktop")
//!   --moonlight <path>   Path to moonlight.exe (else PATH / common dirs)
//!   --height <px>        720 or 1080 (default 1080)
//!
//! Pairing is a one-time manual step (PIN via https://<host>:47990).

use std::path::PathBuf;
use std::process::Command;

const DEFAULT_HOST_APP: &str = "Desktop";

fn find_moonlight(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = override_path {
        let p = PathBuf::from(p);
        return p.exists().then_some(p);
    }
    // PATH lookup.
    if let Ok(out) = Command::new("where").arg("moonlight.exe").output() {
        if out.status.success() {
            let first = String::from_utf8_lossy(&out.stdout).lines().next()?.trim().to_string();
            if !first.is_empty() {
                return Some(PathBuf::from(first));
            }
        }
    }
    // Common install locations.
    let candidates = [
        r"C:\Program Files\Moonlight Game Streaming\moonlight.exe",
        r"C:\Program Files (x86)\Moonlight Game Streaming\moonlight.exe",
    ];
    candidates.iter().map(PathBuf::from).find(|p| p.exists())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut host: Option<String> = None;
    let mut bitrate = 30u32;
    let mut fps = 60u32;
    let mut height = 1080u32;
    let mut app = DEFAULT_HOST_APP.to_string();
    let mut moonlight_path: Option<String> = None;

    while let Some(a) = args.next() {
        match a.as_str() {
            "--bitrate" => bitrate = args.next().and_then(|v| v.parse().ok()).unwrap_or(30),
            "--fps" => fps = args.next().and_then(|v| v.parse().ok()).unwrap_or(60),
            "--app" => app = args.next().unwrap_or_else(|| app.clone()),
            "--moonlight" => moonlight_path = args.next(),
            "--height" => height = args.next().and_then(|v| v.parse().ok()).unwrap_or(1080),
            "-h" | "--help" => {
                println!("{}", include_str!("rustfast-stream.rs").lines().take(14).collect::<Vec<_>>().join("\n"));
                return;
            }
            _ if host.is_none() => host = Some(a),
            _ => {
                eprintln!("unexpected argument: {a}");
                std::process::exit(2);
            }
        }
    }

    let Some(host) = host else {
        eprintln!("error: host Tailscale IP required, e.g. rustfast-stream 100.x.y.z");
        std::process::exit(2);
    };

    let Some(exe) = find_moonlight(moonlight_path.as_deref()) else {
        eprintln!("error: moonlight.exe not found.");
        eprintln!("  Install Moonlight Game Streaming, or pass --moonlight <path>.");
        std::process::exit(1);
    };

    // moonlight stream flags (verify with `moonlight stream --help` on your
    // installed version — flag spellings vary slightly between releases).
    let mut cmd = Command::new(&exe);
    cmd.arg("stream")
        .arg(format!("--{}", if height == 720 { "720" } else { "1080" }))
        .arg("--fps")
        .arg(fps.to_string())
        .arg("--bitrate")
        .arg(bitrate.to_string())
        .arg(&host)
        .arg(&app);

    println!("launching: {:?} ({}p{} @ {}fps, {} Mbps) -> {} {}",
        exe, height, "", fps, bitrate, host, app);

    match cmd.status() {
        Ok(s) if s.success() => println!("stream ended cleanly"),
        Ok(s) => {
            eprintln!("moonlight exited with {s}");
            std::process::exit(s.code().unwrap_or(1));
        }
        Err(e) => {
            eprintln!("failed to launch {}: {e}", exe.display());
            std::process::exit(1);
        }
    }
}
