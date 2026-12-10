use std::{
    io::Write,
    process::{Command, Stdio},
};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ai-monitor"))
}

#[test]
fn reads_synthetic_file_and_prints_only_counts() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/synthetic.jsonl"
    );
    let output = cli().args(["ingest", fixture]).output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        summary,
        serde_json::json!({
            "records": 3,
            "bytes": std::fs::metadata(fixture).unwrap().len(),
        })
    );
}

#[test]
fn streams_stdin() {
    let mut child = cli()
        .args(["ingest", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}\n{}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"{\"records\":2,\"bytes\":5}\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn invalid_input_fails_without_a_partial_success_summary() {
    let mut child = cli()
        .args(["ingest", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{}\n{\"private\":\"do-not-print\"")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("line 2"));
    assert!(!error.contains("do-not-print"));
}

#[test]
fn help_and_invalid_arguments_have_explicit_exit_statuses() {
    assert!(cli().arg("--help").output().unwrap().status.success());
    for args in [
        vec![],
        vec!["ingest"],
        vec!["watch"],
        vec!["ingest", "-", "extra"],
    ] {
        let output = cli().args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8(output.stderr).unwrap().contains("Usage:"));
    }
}

#[test]
fn missing_file_and_directory_fail_cleanly() {
    for path in ["tests/fixtures/does-not-exist.jsonl", "tests/fixtures"] {
        let output = cli().args(["ingest", path]).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn reports_output_failure() {
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = cli()
        .args(["ingest", "tests/fixtures/synthetic.jsonl"])
        .stdout(full)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!output.stderr.is_empty());
}
