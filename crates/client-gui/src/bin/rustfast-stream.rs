//! Launch a Sunshine stream through the installed Moonlight client.
//!
//! Usage:
//!   rustfast-stream <host_tailscale_ip> [options]
//!
//! Options:
//!   --bitrate <mbps>     Stream bitrate in Mbps, 1-500 (default 30;
//!                        Moonlight receives Kbps: 30 -> 30000)
//!   --fps <n>            Frame rate (default 60)
//!   --app <name>         Sunshine app name (default "Desktop")
//!   --moonlight <path>   Path to moonlight.exe (else PATH / common dirs)
//!   --height <720|1080>  Resolution (default 1080)
//!
//! Pairing is a one-time manual step (PIN via https://<host>:47990).

use std::path::PathBuf;
use std::process::Command;

const DEFAULT_HOST_APP: &str = "Desktop";
/// Moonlight's --bitrate is Kbps; we accept Mbps and convert.
const KBPS_PER_MBPS: u64 = 1000;
const MIN_KBPS: u64 = 500;
const MAX_KBPS: u64 = 500_000;

#[derive(Debug)]
struct Args {
    host: String,
    bitrate_mbps: u64,
    fps: u64,
    height: u32,
    app: String,
    moonlight: Option<String>,
}

fn parse_args(it: &mut impl Iterator<Item = String>) -> Result<Args, String> {
    let mut host = None;
    let mut bitrate_mbps = 30u64;
    let mut fps = 60u64;
    let mut height = 1080u32;
    let mut app = DEFAULT_HOST_APP.to_string();
    let mut moonlight = None;

    // Option requiring a value; missing value is an error, not a default.
    fn value(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
        it.next().ok_or_else(|| format!("{flag} requires a value"))
    }

    while let Some(a) = it.next() {
        match a.as_str() {
            "--bitrate" => {
                let v = value(it, "--bitrate")?;
                bitrate_mbps = v.parse().map_err(|_| format!("--bitrate: invalid Mbps value '{v}'"))?;
            }
            "--fps" => {
                let v = value(it, "--fps")?;
                fps = v.parse().map_err(|_| format!("--fps: invalid value '{v}'"))?;
            }
            "--app" => app = value(it, "--app")?,
            "--moonlight" => moonlight = Some(value(it, "--moonlight")?),
            "--height" => {
                let v = value(it, "--height")?;
                height = match v.as_str() {
                    "720" => 720,
                    "1080" => 1080,
                    _ => return Err(format!("--height: only 720 or 1080 supported, got '{v}'")),
                };
            }
            "-h" | "--help" => return Err("__help__".into()),
            _ if host.is_none() => host = Some(a),
            _ => return Err(format!("unexpected argument: {a}")),
        }
    }

    let host = host.ok_or_else(|| "host Tailscale IP required, e.g. rustfast-stream 100.x.y.z".to_string())?;

    // Convert Mbps -> Kbps with overflow-safe math and range check.
    let kbps = bitrate_mbps
        .checked_mul(KBPS_PER_MBPS)
        .ok_or_else(|| format!("--bitrate {bitrate_mbps} Mbps overflows"))?;
    if !(MIN_KBPS..=MAX_KBPS).contains(&kbps) {
        return Err(format!(
            "--bitrate {bitrate_mbps} Mbps -> {kbps} Kbps outside allowed {MIN_KBPS}-{MAX_KBPS} Kbps"
        ));
    }

    Ok(Args { host, bitrate_mbps, fps, height, app, moonlight })
}

/// moonlight stream argv (after the exe). Bitrate is passed in Kbps.
fn build_moonlight_args(a: &Args) -> Vec<String> {
    let kbps = a.bitrate_mbps * KBPS_PER_MBPS;
    vec![
        "stream".into(),
        format!("--{}", a.height),
        "--fps".into(),
        a.fps.to_string(),
        "--bitrate".into(),
        kbps.to_string(),
        a.host.clone(),
        a.app.clone(),
    ]
}

fn find_moonlight(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = override_path {
        let p = PathBuf::from(p);
        return p.exists().then_some(p);
    }
    if let Ok(out) = Command::new("where").arg("moonlight.exe").output() {
        if out.status.success() {
            if let Some(first) = String::from_utf8_lossy(&out.stdout).lines().next() {
                let first = first.trim();
                if !first.is_empty() {
                    return Some(PathBuf::from(first));
                }
            }
        }
    }
    [
        r"C:\Program Files\Moonlight Game Streaming\moonlight.exe",
        r"C:\Program Files (x86)\Moonlight Game Streaming\moonlight.exe",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.exists())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = match parse_args(&mut args.into_iter()) {
        Ok(a) => a,
        Err(e) if e == "__help__" => {
            println!("{}", include_str!("rustfast-stream.rs").lines().take(15).collect::<Vec<_>>().join("\n"));
            return;
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    let Some(exe) = find_moonlight(parsed.moonlight.as_deref()) else {
        eprintln!("error: moonlight.exe not found.");
        eprintln!("  Install Moonlight Game Streaming, or pass --moonlight <path>.");
        std::process::exit(1);
    };

    let margs = build_moonlight_args(&parsed);
    println!(
        "launching: {} {} ({}p, {}fps, {}Mbps->{}Kbps) -> {} {}",
        exe.display(),
        margs.join(" "),
        parsed.height,
        parsed.fps,
        parsed.bitrate_mbps,
        parsed.bitrate_mbps * KBPS_PER_MBPS,
        parsed.host,
        parsed.app
    );

    match Command::new(&exe).args(&margs).status() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Args {
        parse_args(&mut v.iter().map(|s| s.to_string())).unwrap()
    }

    #[test]
    fn default_bitrate_converts_to_kbps() {
        let a = args(&["100.1.2.3"]);
        let m = build_moonlight_args(&a);
        let kbps = m.iter().position(|x| x == "--bitrate").map(|i| &m[i + 1]);
        assert_eq!(kbps.map(String::as_str), Some("30000"));
    }

    #[test]
    fn explicit_bitrate() {
        let a = args(&["100.1.2.3", "--bitrate", "45"]);
        let m = build_moonlight_args(&a);
        let i = m.iter().position(|x| x == "--bitrate").unwrap();
        assert_eq!(m[i + 1], "45000");
    }

    #[test]
    fn rejects_missing_value() {
        assert!(parse_args(&mut ["100.1.2.3".to_string(), "--bitrate".to_string()].into_iter()).is_err());
    }

    #[test]
    fn rejects_invalid_bitrate() {
        assert!(parse_args(&mut ["100.1.2.3".to_string(), "--bitrate".to_string(), "abc".to_string()].into_iter()).is_err());
    }

    #[test]
    fn rejects_out_of_range_bitrate() {
        // 0 Mbps -> 0 Kbps < 500; 501 Mbps -> 501000 Kbps > 500000.
        for bad in ["0", "501"] {
            let v = ["100.1.2.3".to_string(), "--bitrate".to_string(), bad.to_string()];
            assert!(parse_args(&mut v.into_iter()).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn rejects_bad_height() {
        let v = ["100.1.2.3".to_string(), "--height".to_string(), "1440".to_string()];
        assert!(parse_args(&mut v.into_iter()).is_err());
    }

    #[test]
    fn boundary_bitrates_ok() {
        // Smallest valid integer Mbps is 1 -> 1000 Kbps; 500 -> 500000 Kbps.
        for ok in ["1", "500"] {
            let v = ["100.1.2.3".to_string(), "--bitrate".to_string(), ok.to_string()];
            assert!(parse_args(&mut v.into_iter()).is_ok(), "{ok} should pass");
        }
    }
}
