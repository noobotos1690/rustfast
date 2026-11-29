//! Tailscale pre-flight check: verifies direct P2P vs DERP/peer-relay path.
//! Run: cargo run -p client-gui --bin tailscale-check -- <host_tailscale_ip>
//!
//! Verdict is based ONLY on `tailscale ping` "via ..." fields:
//!   via DERP(...)      -> DERP relay (slow, ~5-10 Mbps cap possible)
//!   via peer-relay(...) -> peer relay
//!   via <ip:port> / <host> -> direct path

use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Direct,
    Derp,
    PeerRelay,
    Unknown,
}

/// Classify one `tailscale ping` output blob. Direct requires at least one
/// `via <endpoint>` line that is not DERP/peer-relay; DERP/peer-relay win if
/// present anywhere (worst observed path wins — conservative).
pub fn classify_ping(output: &str) -> PathKind {
    let mut saw_direct = false;
    for line in output.lines() {
        let Some(idx) = line.find("via") else { continue };
        let rest = line[idx + 3..].trim_start();
        let token = rest.split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
        if token.starts_with("DERP") {
            return PathKind::Derp;
        }
        if token.starts_with("peer-relay") || token.starts_with("peer-relax") {
            return PathKind::PeerRelay;
        }
        if !token.is_empty() {
            saw_direct = true;
        }
    }
    if saw_direct { PathKind::Direct } else { PathKind::Unknown }
}

fn run(args: &[&str]) -> Result<String, String> {
    let out = Command::new("tailscale")
        .args(args)
        .output()
        .map_err(|e| format!("failed to run tailscale: {e}"))?;
    if !out.status.success() {
        return Err(format!("tailscale {} exited {}: {}",
            args.join(" "), out.status,
            String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn main() {
    let host = std::env::args().nth(1);

    match run(&["status"]) {
        Ok(s) => { println!("== tailscale status ==\n{s}"); }
        Err(e) => { eprintln!("error: {e}"); std::process::exit(1); }
    }
    match run(&["netcheck"]) {
        Ok(s) => println!("\n== tailscale netcheck ==\n{s}"),
        Err(e) => eprintln!("warning: netcheck failed: {e}"),
    }

    let Some(ip) = host else {
        println!("\n(tip: pass the host's 100.x Tailscale IP to test the path)");
        return;
    };

    println!("\n== tailscale ping {ip} ==");
    match run(&["ping", "--c", "3", &ip]) {
        Ok(s) => {
            print!("{s}");
            match classify_ping(&s) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_via_ip_port() {
        let out = "pong from host (100.64.1.2) via 203.0.113.5:41641 in 12ms\n";
        assert_eq!(classify_ping(out), PathKind::Direct);
    }

    #[test]
    fn derp_relay() {
        let out = "pong from host (100.64.1.2) via DERP(fra) in 40ms\n";
        assert_eq!(classify_ping(out), PathKind::Derp);
    }

    #[test]
    fn peer_relay() {
        let out = "pong from host (100.64.1.2) via peer-relay(ams) in 30ms\n";
        assert_eq!(classify_ping(out), PathKind::PeerRelay);
    }

    #[test]
    fn no_via_lines_is_unknown() {
        assert_eq!(classify_ping("timeout\n"), PathKind::Unknown);
    }

    #[test]
    fn derp_wins_over_direct_in_same_output() {
        let out = "via 203.0.113.5:41641 in 10ms\nvia DERP(lhr) in 45ms\n";
        assert_eq!(classify_ping(out), PathKind::Derp);
    }
}
