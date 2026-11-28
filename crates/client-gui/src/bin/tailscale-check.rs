//! Tailscale pre-flight check (Step 7): verifies direct P2P vs DERP relay.
//! Run: cargo run -p client-gui --bin tailscale-check -- <host_tailscale_ip>

use std::process::Command;

fn run(args: &[&str]) -> String {
    Command::new("tailscale")
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

fn main() {
    let host = std::env::args().nth(1);

    println!("== tailscale status ==");
    let status = run(&["status"]);
    print!("{status}");
    if status.is_empty() {
        eprintln!("tailscale CLI not found — install from https://tailscale.com/download");
        std::process::exit(1);
    }

    println!("\n== tailscale netcheck ==");
    print!("{}", run(&["netcheck"]));

    if let Some(ip) = host {
        println!("\n== tailscale ping {ip} ==");
        let ping = run(&["ping", &ip]);
        print!("{ping}");
        if ping.contains("via DERP") || ping.contains("relay") {
            println!("\nWARNING: relayed connection — bandwidth capped ~5-10 Mbps.");
            println!("Fixes: allow UDP 41641 inbound, enable UPnP/NAT-PMP on router, prefer IPv6.");
        } else if ping.contains("direct") {
            println!("\nOK: direct P2P path.");
        }
    } else {
        println!("\n(tip: pass the host's 100.x Tailscale IP to test the path)");
    }
}
