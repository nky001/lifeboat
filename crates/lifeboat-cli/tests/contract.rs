//! The command-line contract, exercised against the real binary. Nothing here
//! needs Docker.

// Test code: a panic is the failure report.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn lifeboat(directory: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lifeboat"))
        .current_dir(directory)
        .args(["--state-dir", "state"])
        .args(args)
        .env_remove("LIFEBOAT_CONFIG")
        .env_remove("LIFEBOAT_STATE_DIR")
        // Point at nothing, so that no test can reach a real engine.
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .stdin(Stdio::null())
        .output()
        .expect("the binary runs")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("not killed by a signal")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn help_and_version_succeed_and_document_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let help = lifeboat(dir.path(), &["--help"]);
    assert_eq!(code(&help), 0);
    for line in [
        "0   PASS",
        "1   FAIL",
        "2   INCONCLUSIVE",
        "3   BLOCKED",
        "4   CANCELLED",
    ] {
        assert!(text(&help.stdout).contains(line), "missing {line}");
    }
    assert_eq!(code(&lifeboat(dir.path(), &["--version"])), 0);
}

#[test]
fn usage_errors_never_collide_with_verdict_codes() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &[][..],
        &["--nonsense"],
        &["frobnicate"],
        &["check", "--candidate", "no-equals-sign"],
        &["cleanup"],
        &["report", "../../etc/passwd"],
        &["runs", "show", "UPPER"],
    ] {
        assert_eq!(code(&lifeboat(dir.path(), args)), 64, "{args:?}");
    }
}

#[test]
fn errors_say_what_happened_what_was_affected_and_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lifeboat.toml"), "version = 1\ntypo = 1\n").unwrap();
    let output = lifeboat(dir.path(), &["config", "validate"]);
    assert_eq!(code(&output), 64);
    let stderr = text(&output.stderr);
    for part in ["error:", "typo", "production: not modified", "next:"] {
        assert!(stderr.contains(part), "missing {part:?} in {stderr}");
    }
}

#[test]
fn json_mode_keeps_stdout_machine_readable() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["--json", "adapters", "list"][..],
        &["--json", "runs", "list"],
        // A failing command must still print exactly one JSON document.
        &["--json", "report"],
    ] {
        let output = lifeboat(dir.path(), args);
        let parsed: Result<serde_json::Value, _> = serde_json::from_slice(&output.stdout);
        assert!(parsed.is_ok(), "{args:?}: {}", text(&output.stdout));
    }
}

#[test]
fn init_writes_a_valid_file_once() {
    let dir = tempfile::tempdir().unwrap();
    let first = lifeboat(dir.path(), &["init"]);
    assert_eq!(code(&first), 0, "{}", text(&first.stderr));
    assert_eq!(code(&lifeboat(dir.path(), &["config", "validate"])), 0);

    std::fs::write(dir.path().join("lifeboat.toml"), "version = 1\n# mine\n").unwrap();
    assert_eq!(code(&lifeboat(dir.path(), &["init"])), 64);
    let kept = std::fs::read_to_string(dir.path().join("lifeboat.toml")).unwrap();
    assert!(kept.contains("# mine"), "an existing file was overwritten");
    assert_eq!(code(&lifeboat(dir.path(), &["init", "--force"])), 0);
}

#[test]
fn shell_completions_are_generated() {
    let dir = tempfile::tempdir().unwrap();
    for shell in ["bash", "zsh", "fish"] {
        let output = lifeboat(dir.path(), &["completions", shell]);
        assert_eq!(code(&output), 0);
        assert!(text(&output.stdout).contains("lifeboat"), "{shell}");
    }
}

#[test]
fn quiet_mode_silences_progress_but_not_errors() {
    let dir = tempfile::tempdir().unwrap();
    let ok = lifeboat(dir.path(), &["--quiet", "init"]);
    assert!(ok.stderr.is_empty(), "{}", text(&ok.stderr));
    let failed = lifeboat(dir.path(), &["--quiet", "report"]);
    assert!(text(&failed.stderr).contains("error:"));
}

#[test]
fn plain_output_has_no_escape_sequences() {
    let dir = tempfile::tempdir().unwrap();
    let output = lifeboat(dir.path(), &["--color", "never", "adapters", "list"]);
    assert_eq!(code(&output), 0);
    assert!(!output.stdout.contains(&0x1b));
}

/// The MCP server speaks only the protocol on stdout, and a refused call runs
/// nothing.
#[test]
fn the_mcp_server_speaks_only_json_rpc_on_stdout() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lifeboat"))
        .current_dir(dir.path())
        .args(["--state-dir", "state", "mcp"])
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the binary runs");
    let mut stdin = child.stdin.take().expect("stdin");
    for line in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"lifeboat_check","arguments":{"candidates":{"app":"x:1"}}}}"#,
    ] {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin); // End of input ends the server.
    let output = child.wait_with_output().expect("the server ends");
    assert_eq!(code(&output), 0);
    let lines: Vec<serde_json::Value> = text(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("every stdout line is JSON"))
        .collect();
    assert_eq!(lines.len(), 3, "the notification gets no reply");
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "lifeboat");
    assert!(lines[1]["result"]["tools"].as_array().unwrap().len() >= 9);
    assert_eq!(lines[2]["result"]["isError"], true);
}
