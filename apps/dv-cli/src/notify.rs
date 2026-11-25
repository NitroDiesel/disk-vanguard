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
    let curl = if cfg!(windows) {
        std::env::var_os("SystemRoot").map(|r| std::path::PathBuf::from(r).join(r"System32curl.exe")).unwrap_or_else(|| "curl.exe".into())
    } else {
        "curl".into()
    };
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
    fn rejects_non_http_urls() {
        assert!(webhook("file:///etc/passwd", "", "").is_err());
        assert!(webhook("https://x.example/a b", "", "").is_err());
    }
}
