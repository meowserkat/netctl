//! Minimal syslog receiver (UDP, RFC 3164 and RFC 5424). Messages are matched to a
//! device by source address and stored for the Syslog views, like LibreNMS's syslog.

use crate::engine::Engine;
use crate::store::SyslogMsg;
use std::net::IpAddr;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub facility: u8,
    /// 0 emergency … 7 debug
    pub severity: u8,
    pub program: String,
    pub message: String,
}

static CISCO_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"%([A-Z0-9_]+-\d-[A-Z0-9_]+):(.*)$").unwrap());

pub const LEVELS: [&str; 8] = ["emergency", "alert", "critical", "error", "warning", "notice", "info", "debug"];

/// Parse one datagram. Anything without a `<PRI>` is kept as a notice.
pub fn parse(raw: &str) -> Parsed {
    let raw = raw.trim_end_matches(['\n', '\r', '\0']);
    let (pri, rest) = match raw.strip_prefix('<').and_then(|r| r.split_once('>')) {
        Some((p, rest)) if p.len() <= 3 && p.chars().all(|c| c.is_ascii_digit()) => (p.parse::<u16>().unwrap_or(13), rest),
        _ => (13, raw),
    };
    let (facility, severity) = ((pri / 8).min(23) as u8, (pri % 8) as u8);
    // RFC 5424: "1 2026-12-20T01:00:00Z host app procid msgid [sd] msg"
    if let Some(r) = rest.strip_prefix("1 ") {
        let parts: Vec<&str> = r.splitn(6, ' ').collect();
        if parts.len() == 6 {
            let mut msg = parts[5];
            if msg.starts_with('-') {
                msg = msg[1..].trim_start();
            } else if msg.starts_with('[') {
                // skip structured data: [..][..]
                let mut depth = 0;
                let mut end = 0;
                for (i, c) in msg.char_indices() {
                    match c {
                        '[' => depth += 1,
                        ']' => {
                            depth -= 1;
                            if depth == 0 {
                                end = i + 1;
                                if !msg[end..].starts_with('[') {
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                msg = msg[end..].trim_start();
            }
            let program = if parts[2] == "-" { "" } else { parts[2] };
            return Parsed { facility, severity, program: program.into(), message: msg.trim_start_matches('\u{feff}').into() };
        }
    }
    // Cisco: "45: *Dec 20 01:02:03.456: %LINK-3-UPDOWN: Interface ..." — the mnemonic is the program.
    if let Some(m) = CISCO_RE.captures(rest) {
        return Parsed { facility, severity, program: m[1].into(), message: m[2].trim().into() };
    }
    // RFC 3164: "Dec 20 01:00:00 host prog[pid]: msg" — vendors vary a lot, so be lenient.
    let mut body = rest.trim_start();
    if body.is_char_boundary(15) && body.len() > 15 && body.as_bytes().get(3) == Some(&b' ') && body.as_bytes().get(6) == Some(&b' ') {
        body = body[15..].trim_start();
        // optional hostname before the tag
        if let Some((first, after)) = body.split_once(' ') {
            if !first.ends_with(':') && !first.contains('[') && after.contains(':') {
                body = after;
            }
        }
    }
    let (program, message) = match body.split_once(": ") {
        Some((tag, msg)) if tag.len() <= 48 && !tag.contains(' ') => (tag.split('[').next().unwrap_or(tag), msg),
        _ => ("", body),
    };
    Parsed { facility, severity, program: program.into(), message: message.into() }
}

/// Listen on `addr` and store what arrives. Runs until the process exits.
pub fn spawn(engine: Arc<Engine>, addr: String) {
    tokio::spawn(async move {
        let sock = match tokio::net::UdpSocket::bind(&addr).await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("syslog: cannot listen on {addr}: {e} (ports below 1024 need root or CAP_NET_BIND_SERVICE)");
                return;
            }
        };
        tracing::info!("syslog: listening on udp://{addr}");
        let tx = spawn_writer(engine.clone());
        let mut dropped = 0u64;
        let mut buf = vec![0u8; 8192];
        loop {
            let (n, from) = match sock.recv_from(&mut buf).await {
                Ok(x) => x,
                Err(e) => {
                    tracing::debug!("syslog: receive: {e}");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
            };
            let ip = from.ip().to_canonical();
            let text = String::from_utf8_lossy(&buf[..n]);
            let parsed = parse(&text);
            let device = engine.device_for_ip(ip).unwrap_or_else(|| ip.to_string());
            let msg = SyslogMsg { ts: crate::store::now(), device, source: ip.to_string(), parsed };
            // A full queue means messages arrive faster than the disk takes them: drop, don't block.
            if tx.try_send(msg).is_err() {
                dropped += 1;
                if dropped.is_power_of_two() {
                    tracing::warn!("syslog: {dropped} message(s) dropped, arriving faster than they can be stored");
                }
            }
        }
    });
}

/// Store messages from a queue in batches on a thread of their own, so a burst of syslog
/// costs one disk write instead of one each and never holds up the dashboard.
fn spawn_writer(engine: Arc<Engine>) -> mpsc::Sender<SyslogMsg> {
    let (tx, mut rx) = mpsc::channel::<SyslogMsg>(10_000);
    std::thread::spawn(move || {
        let mut since_trim = 0;
        while let Some(first) = rx.blocking_recv() {
            let mut batch = vec![first];
            while batch.len() < 1000 {
                let Ok(m) = rx.try_recv() else { break };
                batch.push(m);
            }
            if let Err(e) = engine.store.add_syslog(&batch) {
                tracing::warn!("syslog: storing {} message(s): {e:#}", batch.len());
            }
            since_trim += batch.len();
            if since_trim >= 50_000 {
                since_trim = 0;
                let _ = engine.store.trim_syslog();
            }
        }
    });
    tx
}

pub fn ip_matches(host: &str, ip: IpAddr) -> bool {
    host.trim_matches(['[', ']']).parse::<IpAddr>().map(|h| h.to_canonical() == ip).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3164_cisco_and_tplink() {
        let p = parse("<189>45: *Dec 20 01:02:03.456: %LINK-3-UPDOWN: Interface GigabitEthernet1/0/5, changed state to up");
        assert_eq!((p.facility, p.severity), (23, 5));
        assert_eq!(p.program, "LINK-3-UPDOWN");
        assert!(p.message.starts_with("Interface GigabitEthernet1/0/5"));
        let p = parse("<14>Dec 20 01:02:03 SG2210XMP-M2 SSH: Login the CLI by admin on ssh (10.0.0.5).");
        assert_eq!(p.severity, 6);
        assert_eq!(p.program, "SSH");
        assert_eq!(p.message, "Login the CLI by admin on ssh (10.0.0.5).");
    }

    #[test]
    fn rfc5424() {
        let p = parse("<165>1 2026-12-20T01:02:03Z fw1 filterlog 123 - [x@1 a=\"b\"] block in on igb0");
        assert_eq!(p.severity, 5);
        assert_eq!(p.program, "filterlog");
        assert_eq!(p.message, "block in on igb0");
    }

    #[test]
    fn multibyte_at_header_boundary() {
        // Byte 15 falls inside a character: this used to panic and stop the receiver.
        let p = parse("<14>Dec 20 01:02:0\u{fffd}\u{fffd}\u{fffd} hello");
        assert!(p.message.contains("hello"));
    }

    #[test]
    fn no_pri() {
        assert_eq!(parse("hello").message, "hello");
    }
}
