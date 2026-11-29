use atto_debugger::summarize;
use std::io::Write;
use std::process::{Command, Stdio};

const CAPTURE: &str = include_str!("fixtures/actor-events.tsv");

fn cli(arg: &str, input: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_atto-debugger"))
        .arg(arg).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().expect("start offline CLI");
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn library_and_cli_share_fixture_semantics() {
    let s = summarize(CAPTURE.as_bytes()).unwrap();
    assert_eq!((s.events, s.streams, s.actors, s.sequence_gaps), (3, 2, 3, 1));
    let out = cli("summarize", CAPTURE.as_bytes());
    assert!(out.status.success());
    assert_eq!(out.stdout, include_bytes!("fixtures/actor-events.expected").as_slice());
    assert!(out.stderr.is_empty());
}

#[test]
fn invalid_input_produces_no_partial_summary() {
    let invalid = format!("{CAPTURE}invalid\n");
    assert!(summarize(invalid.as_bytes()).is_err());
    let out = cli("summarize", invalid.as_bytes());
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(!out.stderr.is_empty());
}

#[test]
fn unknown_command_has_distinct_exit_status() {
    let out = cli("unknown", b"");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn sequence_boundaries_and_independent_streams() {
    let h = "a".repeat(64);
    let row = |boot: &str, seq: u64| format!("s\t{boot}\t{h}\t{seq}\ta\t0\tsend\n");
    let input = row("b1", 0) + &row("b2", u64::MAX) + &row("b1", u64::MAX);
    let s = summarize(input.as_bytes()).unwrap();
    assert_eq!((s.streams, s.actors, s.sequence_gaps), (2, 2, 1));
    assert!(summarize((input + &row("b1", u64::MAX)).as_bytes()).is_err());
}

#[test]
fn launch_plan_reports_intent_not_listener_state() {
    let exe = env!("CARGO_BIN_EXE_atto-debugger");
    let out = Command::new(exe).args(["plan-launch", "--capability=dynamic", "--debugger", "--debugger-port=7420"]).output().unwrap();
    assert!(out.status.success());
    let output = String::from_utf8(out.stdout).unwrap();
    assert_eq!(output.trim_end(), "intent=RequestTcpDiagnostics(7420) capability=declared_only listener_started=false authorization=unverified");
    for args in [
        ["plan-launch", "--capability=none", "--debugger"],
        ["plan-launch", "--capability=dynamic", "--debugger-port=7420"],
    ] {
        let out = Command::new(exe).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn bare_help_and_version_do_not_request_activation() {
    let exe = env!("CARGO_BIN_EXE_atto-debugger");
    let bare = Command::new(exe).output().unwrap();
    let help = Command::new(exe).arg("--help").output().unwrap();
    assert!(bare.status.success());
    assert!(help.status.success());
    assert_eq!(bare.stdout, help.stdout);
    assert!(String::from_utf8_lossy(&help.stdout).contains("No live attachment"));
    let version = Command::new(exe).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout),
        concat!("atto-debugger ", env!("CARGO_PKG_VERSION"), "\n")
    );
}

#[cfg(unix)]
#[test]
fn invalid_utf8_argument_fails_without_panic_or_partial_output() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let out = Command::new(env!("CARGO_BIN_EXE_atto-debugger"))
        .arg("plan-launch")
        .arg(OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr, b"invalid command arguments: expected UTF-8\n");
}
