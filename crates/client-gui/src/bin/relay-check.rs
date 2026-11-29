//! Relay/reachability diagnostic for Sunshine over Tailscale.
//!
//! Answers three questions:
//!   1. Is a relay in use, and which type? (last `pong ... via` of ping --c 20)
//!   2. Are Sunshine's TCP ports reachable? (47984, 47989, 48010)
//!   3. Were UDP packets to Sunshine's UDP ports sent? (47998, 47999, 48000)
//!
//! UDP has no handshake — a successful send does NOT prove the port is open.
//!
//! Usage: relay-check <host_tailscale_ip>
//! Exit code: non-zero if any TCP port is not Open or relay type is Unknown.
//! This is a diagnostic aid only — it does not fix connectivity.

use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::process::Command;
use std::time::Duration;

use client_gui::{classify_ping, PathKind};

const TCP_PORTS: [u16; 3] = [47984, 47989, 48010];
const UDP_PORTS: [u16; 3] = [47998, 47999, 48000];
const TCP_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TcpStatus {
    Open,
    Closed,
    Timeout,
}

impl TcpStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Closed => "Closed",
            Self::Timeout => "Timeout",
        }
    }
}

/// Format one TCP result row: `TCP 47984  Open`.
fn fmt_tcp_row(port: u16, status: TcpStatus) -> String {
    format!("TCP {port:<6} {}", status.label())
}

fn check_tcp(ip: &str, port: u16) -> TcpStatus {
    let addr = format!("{ip}:{port}");
    let Ok(addrs) = addr.to_socket_addrs() else {
        return TcpStatus::Closed;
    };
    for a in addrs {
        match TcpStream::connect_timeout(&a, TCP_TIMEOUT) {
            Ok(_) => return TcpStatus::Open,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return TcpStatus::Timeout,
            Err(_) => {}
        }
    }
    TcpStatus::Closed
}

/// Best-effort UDP send — returns true if the datagram was handed to the OS.
fn send_udp(ip: &str, port: u16) -> bool {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return false };
    let Ok(addrs) = format!("{ip}:{port}").to_socket_addrs() else { return false };
    addrs
        .filter_map(|a| sock.send_to(b"\x00", a).ok())
        .next()
        .is_some()
}

fn ping_last_path(host: &str) -> (PathKind, String) {
    let out = Command::new("tailscale")
        .args(["ping", "--c", "20", host])
        .output();
    match out {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout).to_string();
            let stderr = String::from_utf8_lossy(&o.stderr).to_string();
            let kind = classify_ping(&stdout);
            let mut text = stdout;
            if !stderr.is_empty() {
                text.push_str(&stderr);
            }
            (kind, text)
        }
        Err(e) => (PathKind::Unknown, format!("failed to run tailscale: {e}")),
    }
}

fn main() {
    let Some(host) = std::env::args().nth(1) else {
        eprintln!("usage: relay-check <host_tailscale_ip>");
        std::process::exit(2);
    };
    // Validate it parses as an IP/socket address pair target.
    if host.parse::<std::net::IpAddr>().is_err() {
        eprintln!("error: '{host}' is not a valid IP address");
        std::process::exit(2);
    }

    // 1. Relay type
    let (relay, ping_out) = ping_last_path(&host);
    println!("== tailscale ping {host} ==\n{ping_out}");
    let relay_label = match relay {
        PathKind::Direct => "Direct",
        PathKind::Derp => "DERP relay",
        PathKind::PeerRelay => "Peer relay",
        PathKind::Unknown => "Unknown (no pong / timeout)",
    };

    // 2. TCP checks
    let tcp: Vec<(u16, TcpStatus)> = TCP_PORTS.iter().map(|&p| (p, check_tcp(&host, p))).collect();

    // 3. UDP sends (best-effort)
    let udp: Vec<(u16, bool)> = UDP_PORTS.iter().map(|&p| (p, send_udp(&host, p))).collect();

    // Table
    println!("\n== relay-check {host} ==");
    println!("{:<22} {}", "Check", "Result");
    println!("{:-<22} {:-<24}", "", "");
    println!("{:<22} {}", "Relay type", relay_label);
    for (port, st) in &tcp {
        println!("{}", fmt_tcp_row(*port, *st));
    }
    for (port, ok) in &udp {
        println!(
            "UDP {port:<6} {}",
            if *ok { "packet sent (does NOT prove open)" } else { "send FAILED" }
        );
    }
    println!("\nNote: UDP 'packet sent' only means the OS accepted the datagram —");
    println!("there is no handshake, so port openness cannot be confirmed this way.");

    let tcp_ok = tcp.iter().all(|(_, s)| *s == TcpStatus::Open);
    if !tcp_ok || relay == PathKind::Unknown {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_row_format() {
        assert_eq!(fmt_tcp_row(47984, TcpStatus::Open), "TCP 47984  Open");
        assert_eq!(fmt_tcp_row(48010, TcpStatus::Timeout), "TCP 48010  Timeout");
    }

    #[test]
    fn closed_port_is_not_open() {
        // Port 1 on localhost refuses immediately -> Closed.
        assert_eq!(check_tcp("127.0.0.1", 1), TcpStatus::Closed);
    }

    #[test]
    fn udp_send_to_localhost() {
        // Sending to localhost UDP should succeed at OS level.
        assert!(send_udp("127.0.0.1", 47998));
    }
}
