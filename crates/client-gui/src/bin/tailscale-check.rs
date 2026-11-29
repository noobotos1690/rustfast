//! Tailscale pre-flight check: verifies direct P2P vs DERP/peer-relay path.
//! Run: cargo run -p client-gui --bin tailscale-check -- <host_tailscale_ip>
//!
//! Verdict is based on the LAST `pong ... via` line of `tailscale ping --c 20`
//! (later pongs reflect the settled path):
//!   via DERP(...)        -> DERP relay
//!   via peer-relay(...)  -> peer relay
//!   via <ip:port>/<host> -> direct path

use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Direct,
    Derp,
    PeerRelay,
    Unknown,
}

/// Classify `tailscale ping` output by its LAST `pong ... via` line.
/// Earlier pongs may traverse DERP while the path is still settling; the
/// final pong is the authoritative path.
pub fn classify_ping(output: &str) -> PathKind {
    let mut last: Option<PathKind> = None;
    for line in output.lines() {
        if !line.contains("pong") {
            continue;
        }
        let Some(idx) = line.find("via") else { continue };
        let rest = line[idx + 3..].trim_start();
        let token = rest.split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
        last = Some(if token.starts_with("DERP") {
            PathKind::Derp
        } else if token.starts_with("peer-relay") || token.starts_with("peer-relax") {
            PathKind::PeerRelay
        } else if !token.is_empty() {
            PathKind::Direct
        } else {
            PathKind::Unknown
        });
    }
    last.unwrap_or(PathKind::Unknown)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_via_ip_port() {
        let out = "pong from host (100.64.1.2) via 203.0.113.5:41641 in 12ms\n";
        assert_eq!(classify_ping(out), PathKind::Direct);
    }

    #[test]
    fn relay_only_output_is_relay() {
        let out = "pong from host (100.64.1.2) via DERP(fra) in 40ms\n";
        assert_eq!(classify_ping(out), PathKind::Derp);
    }

    #[test]
    fn peer_relay() {
        let out = "pong from host (100.64.1.2) via peer-relay(ams) in 30ms\n";
        assert_eq!(classify_ping(out), PathKind::PeerRelay);
    }

    #[test]
    fn timeouts_only_is_unknown() {
        assert_eq!(classify_ping("timeout\nno reply\n"), PathKind::Unknown);
    }

    #[test]
    fn last_pong_wins() {
        // Path settles: early DERP pong, later direct pong -> Direct.
        let out = "pong from host via DERP(fra) in 40ms\npong from host via 203.0.113.5:41641 in 12ms\n";
        assert_eq!(classify_ping(out), PathKind::Direct);
        // And the reverse: direct then relayed -> Derp.
        let out2 = "pong from host via 203.0.113.5:41641 in 12ms\npong from host via DERP(fra) in 40ms\n";
        assert_eq!(classify_ping(out2), PathKind::Derp);
    }

    #[test]
    fn ignores_non_pong_via_lines() {
        // 'via' in non-pong context must not count.
        let out = "some log via DERP(fra) mention\npong from host via 1.2.3.4:5 in 9ms\n";
        assert_eq!(classify_ping(out), PathKind::Direct);
    }
}
