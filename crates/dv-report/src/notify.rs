//! Alert delivery: webhooks (Slack, Discord, Microsoft Teams, ntfy, or any JSON endpoint) and the user's own command.

/// Builds the JSON body for a generic webhook. `text` (Slack, Teams) and `content` (Discord) carry the same
/// human-readable line, the rest is structured for automation.
pub fn payload(model: &str, serial: &str, index: u32, health: Option<u8>, temp: Option<i16>, events: &[String]) -> String {
    let line = format!("Disk Vanguard: drive {index} {model} — {}", events.join("; "));
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ");
    let ev: Vec<String> = events.iter().map(|e| format!("\"{}\"", esc(e))).collect();
    format!(
        "{{\"text\":\"{t}\",\"content\":\"{t}\",\"source\":\"disk-vanguard\",\"drive\":{{\"index\":{index},\"model\":\"{m}\",\"serial\":\"{s}\",\"health\":{h},\"temperature_c\":{c}}},\"events\":[{e}]}}",
        t = esc(&line),
        m = esc(model),
        s = esc(serial),
        h = health.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
        c = temp.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
        e = ev.join(",")
    )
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
    if cur.status != prev.status && cur.status != 3 && cur.status > prev.status {
        v.push(format!("status became {}", ["good", "WARNING", "CRITICAL", "unknown"][usize::from(cur.status.min(3))]));
    }
    if cur.problems > prev.problems {
        v.push(format!("problem counter rose {} -> {}", prev.problems, cur.problems));
    }
    if matches!(temp, dv_core::TempState::Warning | dv_core::TempState::Critical) {
        v.push(format!("temperature {} ({temp:?})", cur.temp_c.map(|t| format!("{t}°C")).unwrap_or_default()));
    }
    v
}

/// Runs the user's alert command with details in environment variables (no shell, no interpolation of drive data).
pub fn run_command(cmd: &str, index: u32, model: &str, serial: &str, events: &[String]) -> Result<(), String> {
    let mut parts = cmd.split_whitespace();
    let Some(prog) = parts.next() else { return Err("empty command".into()) };
    std::process::Command::new(prog)
        .args(parts)
        .env("DVG_DRIVE_INDEX", index.to_string())
        .env("DVG_MODEL", model)
        .env("DVG_SERIAL", serial)
        .env("DVG_EVENTS", events.join("; "))
        .status()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Posts an alert through the operating system's own `curl` (shipped with Windows 10 1803+ and every Linux
/// distribution), so Disk Vanguard carries no TLS stack of its own. The body goes through stdin and the URL is a
/// single argument; no shell is involved. ntfy topics get a plain-text body (that is what ntfy displays); everything
/// else gets JSON.
pub fn webhook(url: &str, plain: &str, json: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(char::is_whitespace) {
        return Err("webhook URL must start with https:// or http:// and contain no spaces".into());
    }
    let curl = curl_path();
    let ntfy = url.contains("ntfy");
    let mut cmd = Command::new(curl);
    cmd.args(["--silent", "--show-error", "--fail", "--max-time", "10", "--proto", "=https,http", "-X", "POST"]);
    if ntfy {
        cmd.args(["-H", "Title: Disk Vanguard alert", "-H", "Content-Type: text/plain"]);
    } else {
        cmd.args(["-H", "Content-Type: application/json"]);
    }
    cmd.args(["--data-binary", "@-", "--", url]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl is not available: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(if ntfy { plain } else { json }.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Sends a real request to a listener on 127.0.0.1 (nothing leaves the machine) and checks the body arrived.
    #[test]
    fn webhook_reaches_a_local_listener() {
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
                if got.windows(9).any(|w| w == b"\"events\"") && got.ends_with(b"}") {
                    break;
                }
            }
            let _ = s.write_all(b"HTTP/1.1 200 OK
Content-Length: 0
Connection: close

");
            String::from_utf8_lossy(&got).to_string()
        });
        let json = payload("M", "S", 1, Some(90), Some(40), &["health dropped 95% -> 90%".into()]);
        let sent = webhook(&format!("http://127.0.0.1:{port}/hook"), "plain", &json);
        let got = server.join().unwrap();
        assert!(sent.is_ok(), "{sent:?}");
        assert!(got.starts_with("POST /hook"), "{got}");
        assert!(got.contains("health dropped 95% -> 90%"), "{got}");
    }

    #[test]
    fn rejects_non_http_urls() {
        assert!(webhook("file:///etc/passwd", "", "").is_err());
        assert!(webhook("https://x.example/a b", "", "").is_err());
    }
}
