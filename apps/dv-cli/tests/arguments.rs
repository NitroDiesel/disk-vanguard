use std::process::Command;

fn assert_usage_error(args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_dvg")).args(args).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn malformed_drive_selection_never_falls_back_to_all_drives() {
    for cmd in ["info", "smart"] {
        assert_usage_error(&[cmd, "-1"]);
        assert_usage_error(&[cmd, "typo"]);
        assert_usage_error(&[cmd, "0", "1"]);
    }
}

#[test]
fn malformed_report_options_are_refused_before_export() {
    assert_usage_error(&["report", "--format", "csv", "--out", "-"]);
    assert_usage_error(&["report", "--format", "json", "--format", "md", "--out", "-"]);
    assert_usage_error(&["report", "--out", "-", "--redct"]);
    assert_usage_error(&["report", "--out", "-", "--format"]);
}

#[test]
fn watch_requires_complete_options() {
    for flag in ["--exec", "--remote", "--webhook"] {
        assert_usage_error(&["watch", "--once", flag]);
        assert_usage_error(&["watch", flag, "--once"]);
    }
    assert_usage_error(&["watch", "--once", "--interval", "10", "--interval", "20"]);
    assert_usage_error(&["watch", "--once", "--webhook", "https://example.invalid", "--service-webhook"]);
}
