//! RTSP client for the Sunshine/GameStream control plane (TCP 48010).
//!
//! OPTIONS → DESCRIBE → SETUP (per track) → PLAY. UDP ports are parsed from
//! each SETUP `Transport:` response (`server_port=`) — never hardcoded.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// UDP ports negotiated via RTSP SETUP.
#[derive(Debug, Clone, Copy)]
pub struct StreamPorts {
    pub video: u16,
    pub audio: u16,
    pub control: u16,
}

/// An established RTSP session (post-PLAY). Read side stays available for
/// interleaved `$` frames / teardown requests.
pub struct RtspSession {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    cseq: u32,
    pub ports: StreamPorts,
}

#[derive(Debug, thiserror::Error)]
pub enum RtspError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("rtsp error {status}: {reason}")]
    Status { status: u16, reason: String },
    #[error("no server_port in SETUP transport header")]
    NoServerPort,
}

struct Response {
    status: u16,
    reason: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RtspSession {
    /// Full handshake against a Sunshine host at `host` (e.g. 100.x.x.x:48010).
    pub fn connect(host: SocketAddr) -> Result<Self, RtspError> {
        let stream = TcpStream::connect_timeout(&host, Duration::from_secs(5))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut session = Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            cseq: 0,
            ports: StreamPorts { video: 0, audio: 0, control: 0 },
        };
        session.request("OPTIONS", "rtsp://x/", None, false)?;
        let sdp = session.request("DESCRIBE", "rtsp://x/", Some("Accept: application/sdp\r\n"), false)?;
        let tracks = parse_track_ids(&String::from_utf8_lossy(&sdp));
        let mut ports = Vec::new();
        for track in &tracks {
            ports.push(session.setup(*track)?);
        }
        let get = |i: usize| ports.get(i).copied().unwrap_or(0);
        session.ports = StreamPorts {
            video: get(0),
            audio: get(1),
            control: get(2).max(get(1) + 1),
        };
        session.request("PLAY", "rtsp://x/", None, false)?;
        Ok(session)
    }

    fn setup(&mut self, track_id: u32) -> Result<u16, RtspError> {
        let url = format!("rtsp://x/stream=0?video=decoder&audio=decoder&trackID={track_id}");
        let resp = self.request_full("SETUP", &url, Some("Transport: RTP/AVP/UDP;unicast\r\n"))?;
        let transport = resp
            .headers
            .iter()
            .find(|(k, _)| k == "transport")
            .map(|(_, v)| v.clone())
            .ok_or(RtspError::NoServerPort)?;
        // server_port=R-R ; first value is the server→client stream port.
        let spec = transport.split(';').find(|p| p.trim_start().starts_with("server_port="))
            .ok_or(RtspError::NoServerPort)?;
        let ports = spec.trim_start().trim_start_matches("server_port=");
        let first = ports.split('-').next().unwrap_or("").trim();
        first.parse::<u16>().map_err(|_| RtspError::NoServerPort)
    }

    /// Send a request, read the full response. `raw` keeps body-less replies too.
    fn request(
        &mut self,
        method: &str,
        url: &str,
        extra: Option<&str>,
        _raw: bool,
    ) -> Result<Vec<u8>, RtspError> {
        let resp = self.request_full(method, url, extra)?;
        Ok(resp.body)
    }

    fn request_full(
        &mut self,
        method: &str,
        url: &str,
        extra: Option<&str>,
    ) -> Result<Response, RtspError> {
        self.cseq += 1;
        let mut req = format!(
            "{method} {url} RTSP/1.0\r\nCSeq: {}\r\nUser-Agent: rustfast\r\n",
            self.cseq
        );
        if let Some(e) = extra {
            req.push_str(e);
        }
        req.push_str("\r\n");
        self.writer.write_all(req.as_bytes())?;
        self.writer.flush()?;

        let resp = self.read_response()?;
        if !(200..300).contains(&resp.status) {
            return Err(RtspError::Status { status: resp.status, reason: resp.reason });
        }
        Ok(resp)
    }

    fn read_response(&mut self) -> Result<Response, RtspError> {
        let mut status_line = String::new();
        self.reader.read_line(&mut status_line)?;
        let mut parts = status_line.split_whitespace();
        let _ver = parts.next();
        let status: u16 = parts.next().unwrap_or("0").parse().unwrap_or(0);
        let reason = parts.collect::<Vec<_>>().join(" ");

        let mut headers = Vec::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            self.reader.read_line(&mut line)?;
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim().to_lowercase();
                let v = v.trim().to_string();
                if k == "content-length" {
                    content_length = v.parse().unwrap_or(0);
                }
                headers.push((k, v));
            }
        }
        let mut body = vec![0u8; content_length];
        self.reader.read_exact(&mut body)?;
        Ok(Response { status, reason, headers, body })
    }
}

/// Track IDs from SDP `a=control:` attributes; fallback 0,1,2 (video/audio/control).
fn parse_track_ids(sdp: &str) -> Vec<u32> {
    let ids: Vec<u32> = sdp
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("a=control:")
                .and_then(|c| c.rsplit('/').next())
                .and_then(|t| t.trim().parse().ok())
        })
        .collect();
    if ids.is_empty() { vec![0, 1, 2] } else { ids }
}
