//! Alert delivery: webhooks (Slack, Discord, Microsoft Teams, ntfy, or any JSON endpoint) and the user's own command.

/// Builds the JSON body for a generic webhook. `text` (Slack, Teams) and `content` (Discord) carry the same
/// human-readable line, the rest is structured for automation.
pub fn payload(model: &str, serial: &str, index: u32, health: Option<u8>, temp: Option<i16>, events: &[String]) -> String {
    let line = format!("Disk Vanguard: drive {index} {model} — {}", events.join("; "));
    serde_json::json!({
        "text": line, "content": line, "source": "disk-vanguard",
        "drive": {"index": index, "model": model, "serial": serial, "health": health, "temperature_c": temp},
        "events": events,
    }).to_string()
}

/// The system curl: `%SystemRoot%\System32\curl.exe` on Windows, `curl` from PATH elsewhere.
fn curl_path() -> std::path::PathBuf {
    if cfg!(windows) {
        std::env::var_os("SystemRoot").map(|r| std::path::PathBuf::from(r).join("System32").join("curl.exe")).unwrap_or_else(|| "curl.exe".into())
    } else {
        "curl".into()
    }
}

/// What changed for the worse between two history samples of a drive. `temp` is the state of the newer sample.
pub fn changes(prev: &dv_history::Record, cur: &dv_history::Record, temp: dv_core::TempState) -> Vec<String> {
    let mut v = Vec::new();
    if let (Some(a), Some(b)) = (prev.health, cur.health)
        && b < a
    {
        v.push(format!("health dropped {a}% -> {b}%"));
    }
    match (prev.status, cur.status) {
        (0 | 3, 1) => v.push("status became WARNING".into()),
        (0 | 1 | 3, 2) => v.push("status became CRITICAL".into()),
        (0..=2, 3) => v.push("health data became unavailable".into()),
        _ => {}
    }
    if cur.problems > prev.problems {
        v.push(format!("problem counter rose {} -> {}", prev.problems, cur.problems));
    }
    if matches!(temp, dv_core::TempState::Warning | dv_core::TempState::Critical) {
        v.push(format!("temperature {} ({temp:?})", cur.temp_c.map(|t| format!("{t}°C")).unwrap_or_default()));
    }
    v
}

/// Evaluate each monitor transition once, including the very first high temperature or critical reading.
pub fn monitor_changes(prev: Option<&dv_history::Record>, cur: &dv_history::Record, t: &dv_core::TempReport) -> Vec<String> {
    use dv_core::TempState;
    let initial = dv_history::Record { status: 3, problems: cur.problems, ..Default::default() };
    let prev = prev.unwrap_or(&initial);
    let rising = match t.state {
        TempState::Warning => prev.temp_c.is_none_or(|v| v < t.limits.warning_c),
        TempState::Critical => prev.temp_c.is_none_or(|v| v < t.limits.critical_c),
        _ => false,
    };
    changes(prev, cur, if rising { t.state } else { TempState::Unknown })
}

/// Runs the user's alert command with details in environment variables (no shell, no interpolation of drive data).
pub fn run_command(cmd: &str, index: u32, model: &str, serial: &str, events: &[String]) -> Result<(), String> {
    let mut parts = cmd.split_whitespace();
    let Some(prog) = parts.next() else { return Err("empty command".into()) };
    let mut child = std::process::Command::new(prog)
        .args(parts)
        .env("DVG_DRIVE_INDEX", index.to_string())
        .env("DVG_MODEL", model)
        .env("DVG_SERIAL", serial)
        .env("DVG_EVENTS", events.join("; "))
        .stdin(std::process::Stdio::null())
        .spawn().map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("alert command failed ({status})")),
            Ok(None) if start.elapsed().as_secs() < 30 => std::thread::sleep(std::time::Duration::from_millis(50)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().map_or_else(|| "alert command timed out".into(), |e| e.to_string()));
            }
        }
    }
}

/// Validate before persisting a service setting as well as at delivery time.
pub fn valid_webhook(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")) else { return false };
    !rest.is_empty() && !rest.starts_with(['/', '?', '#'])
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\\'))
}

/// Escape curl's double-quoted config syntax so even multiline drive data stays a single value.
fn curl_value(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\r', "\\r").replace('\n', "\\n").replace('\0', "")
}

/// How far a failed webhook call got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reached {
    /// No byte of the request was sent: no connection, no answer to the connection attempt or no TLS session.
    Nothing,
    /// It broke off or timed out after the request was sent, so the message may have arrived.
    Unknown,
    /// The server answered with an HTTP error.
    Refused,
}

/// Why a webhook call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookError {
    pub message: String,
    pub reached: Reached,
}

impl std::fmt::Display for WebhookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<String> for WebhookError {
    fn from(message: String) -> Self {
        Self { message, reached: Reached::Nothing }
    }
}

/// Where a failed call ended, from curl's exit code and the number of request bytes it reports. The exit code alone cannot
/// tell: 28 is a timeout before as well as after connecting.
fn reached(exit: Option<i32>, sent: &str) -> Reached {
    match (exit, sent.trim().parse::<u64>()) {
        // An HTTP error, because of --fail.
        (Some(22), _) => Reached::Refused,
        (_, Ok(0)) => Reached::Nothing,
        _ => Reached::Unknown,
    }
}

/// Pass both the URL (often a credential) and body to curl on stdin. Ignore user curl configuration.
pub fn webhook(url: &str, plain: &str, json: &str) -> Result<(), WebhookError> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    if !valid_webhook(url) {
        return Err("webhook URL must start with https:// or http:// and contain no spaces".to_string().into());
    }
    let curl = curl_path();
    let ntfy = url.contains("ntfy");
    let mut cmd = Command::new(curl);
    cmd.args(["--disable", "--globoff", "--silent", "--show-error", "--fail", "--max-time", "10", "--proto", "=https,http", "-X", "POST"]);
    if ntfy {
        cmd.args(["-H", "Title: Disk Vanguard alert", "-H", "Content-Type: text/plain"]);
    } else {
        cmd.args(["-H", "Content-Type: application/json"]);
    }
    // The answer is not needed. curl prints how many bytes of the request it sent instead.
    cmd.args(["--output", if cfg!(windows) { "NUL" } else { "/dev/null" }, "--write-out", "%{size_request}"]);
    cmd.args(["--config", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl is not available: {e}"))?;
    // data-raw also prevents an initial @ in a plain-text message from being treated as a file.
    let config = format!("url = \"{}\"\ndata-raw = \"{}\"\n", curl_value(url), curl_value(if ntfy { plain } else { json }));
    let sent = child.stdin.take().expect("piped stdin").write_all(config.as_bytes());
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let reached = reached(out.status.code(), &String::from_utf8_lossy(&out.stdout));
        Err(WebhookError { message: String::from_utf8_lossy(&out.stderr).trim().to_string(), reached })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_handles_first_observation_escalation_and_lost_data() {
        use dv_core::TempState;
        use dv_history::Record;
        let mut t = dv_core::TempReport { state: TempState::Warning, current_c: Some(55), recorded_max_c: None, limits: dv_core::temp::DEFAULT_HDD };
        let a = Record { status: 2, temp_c: Some(55), ..Default::default() };
        assert_eq!(monitor_changes(None, &a, &t).len(), 2);
        assert!(monitor_changes(Some(&a), &a, &t).is_empty());
        let b = Record { status: 3, temp_c: Some(65), ..a };
        t.state = TempState::Critical;
        assert_eq!(monitor_changes(Some(&a), &b, &t).len(), 2);
        t.state = TempState::Warning;
        assert_eq!(monitor_changes(Some(&b), &a, &t), ["status became CRITICAL"]);
    }

    #[test]
    fn payload_is_valid_json_shape_and_escaped() {
        let p = payload("A \"quoted\" model", "SN\\1", 2, Some(80), None, &["health dropped 90% -> 80%".into()]);
        assert!(p.contains("\\\"quoted\\\""));
        assert!(p.contains("\"health\":80"));
        assert!(p.contains("\"temperature_c\":null"));
        assert!(p.starts_with('{') && p.ends_with('}'));
    }

    #[test]
    fn windows_curl_is_inside_system32() {
        if cfg!(windows) && std::env::var_os("SystemRoot").is_some() {
            let p = curl_path();
            assert!(p.ends_with("System32/curl.exe") || p.ends_with(r"System32curl.exe"), "{}", p.display());
        }
    }

    /// Answers one request on 127.0.0.1 with `status` and returns the port and the request.
    fn listen(status: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = s.read(&mut buf) {
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                if got.windows(8).any(|w| w == b"\"events\"") && got.ends_with(b"}") {
                    break;
                }
            }
            let _ = s.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
            String::from_utf8_lossy(&got).to_string()
        });
        (port, server)
    }

    /// Real requests to a listener on this machine; nothing leaves it.
    #[test]
    fn webhook_reaches_a_local_listener() {
        let (port, server) = listen("200 OK");
        let json = payload("M", "S", 1, Some(90), Some(40), &["health dropped 95% -> 90%".into()]);
        let sent = webhook(&format!("http://127.0.0.1:{port}/hook"), "plain", &json);
        let got = server.join().unwrap();
        assert!(sent.is_ok(), "{sent:?}");
        assert!(got.starts_with("POST /hook"), "{got}");
        assert!(got.contains("health dropped 95% -> 90%"), "{got}");

        let (port, server) = listen("500 Internal Server Error");
        let refused = webhook(&format!("http://127.0.0.1:{port}/hook"), "plain", &json).unwrap_err();
        server.join().unwrap();
        assert_eq!(refused.reached, Reached::Refused, "{refused}");
        // The listener is gone.
        let gone = webhook(&format!("http://127.0.0.1:{port}/hook"), "plain", &json).unwrap_err();
        assert_eq!(gone.reached, Reached::Nothing, "{gone}");
    }

    /// Accepts one connection on 127.0.0.1, reads what comes first and hangs up without an answer.
    fn hang_up() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = std::io::Read::read(&mut s, &mut [0u8; 4096]);
        });
        port
    }

    #[test]
    fn a_broken_call_counts_as_sent_only_when_the_request_went_out() {
        // The connection works, but there is no TLS session to send anything through.
        let e = webhook(&format!("https://127.0.0.1:{}/hook", hang_up()), "plain", "{}").unwrap_err();
        assert_eq!(e.reached, Reached::Nothing, "{e}");
        let e = webhook(&format!("http://127.0.0.1:{}/hook", hang_up()), "plain", "{}").unwrap_err();
        assert_eq!(e.reached, Reached::Unknown, "{e}");
        // Timeouts, as curl 8.22 reports them: an address that never answers, and a server that takes the request only.
        assert_eq!(reached(Some(28), "0"), Reached::Nothing);
        assert_eq!(reached(Some(28), "154"), Reached::Unknown);
        assert_eq!(reached(Some(22), "154"), Reached::Refused);
        // curl was killed.
        assert_eq!(reached(None, ""), Reached::Unknown);
    }

    #[test]
    fn rejects_non_http_urls() {
        for s in ["https://", "https:///path", "https://a\nb", "http://a\"b", "https://a\\b"] {
            assert!(!valid_webhook(s));
        }
        assert_eq!(curl_value("a\"\nurl = \"x"), "a\\\"\\nurl = \\\"x");
        assert!(webhook("file:///etc/passwd", "", "").is_err());
        assert!(webhook("https://x.example/a b", "", "").is_err());
    }
}
