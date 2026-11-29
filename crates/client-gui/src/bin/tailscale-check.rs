//! Tailscale pre-flight check: verifies direct P2P vs DERP/peer-relay path.
//! Run: cargo run -p client-gui --bin tailscale-check -- <host_tailscale_ip>
//!
//! Verdict is based on the LAST `pong ... via` line of `tailscale ping --c 20`
//! (later pongs reflect the settled path):
//!   via DERP(...)        -> DERP relay
//!   via peer-relay(...)  -> peer relay
//!   via <ip:port>/<host> -> direct path

use client_gui::{classify_ping, PathKind};
use std::process::Command;


fn run(args: &[&str]) -> Result<String, String> {
    let out = Command::new("tailscale")
        .args(args)
        .output()
        .map_err(|e| format!("failed to run tailscale: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "tailscale {} exited {}: {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// ping tolerates non-zero exit ("direct connection not established" still
/// prints valid pongs) — return stdout+stderr+status instead of failing.
fn ping(host: &str) -> Result<(String, String, bool), String> {
    let out = Command::new("tailscale")
        .args(["ping", "--c", "20", host])
        .output()
        .map_err(|e| format!("failed to run tailscale: {e}"))?;
    Ok((
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.success(),
    ))
}

fn main() {
    let host = std::env::args().nth(1);

    match run(&["status"]) {
        Ok(s) => println!("== tailscale status ==\n{s}"),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
    match run(&["netcheck"]) {
        Ok(s) => println!("\n== tailscale netcheck ==\n{s}"),
        Err(e) => eprintln!("warning: netcheck failed: {e}"),
    }

    let Some(ip) = host else {
        println!("\n(tip: pass the host's 100.x Tailscale IP to test the path)");
        return;
    };

    println!("\n== tailscale ping --c 20 {ip} ==");
    match ping(&ip) {
        Ok((stdout, stderr, ok)) => {
            print!("{stdout}");
            if !stderr.is_empty() {
                eprint!("{stderr}");
            }
            if !stdout.contains("pong") {
                eprintln!("error: no pong lines in ping output (exit {})", if ok { "0" } else { "non-zero" });
                return;
            }
            if !ok {
                eprintln!("note: tailscale ping exited non-zero — classifying pongs anyway");
            }
            match classify_ping(&stdout) {
                PathKind::Direct => println!("\nVERDICT: direct P2P path."),
                PathKind::Derp => println!(
                    "\nVERDICT: DERP relay. Try: UPnP/NAT-PMP on the router, \
                     UDP 41641 inbound allowed, IPv6 enabled — or a Tailscale \
                     peer relay on a well-connected machine."
                ),
                PathKind::PeerRelay => println!("\nVERDICT: peer relay (better than DERP, still relayed)."),
                PathKind::Unknown => println!("\nVERDICT: could not determine path from ping output."),
            }
        }
        Err(e) => eprintln!("error: ping failed: {e}"),
    }
}
