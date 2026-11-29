//! Offline launch configuration validation only. Never opens a socket or starts a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchIntent { Dormant, RequestLocalDiagnostics, RequestTcpDiagnostics(u16) }

pub fn launch_intent(args: &[String]) -> Result<LaunchIntent, &'static str> {
    let mut capable = None;
    let mut enable = false;
    let mut port = None;
    for arg in args {
        match arg.as_str() {
            "--capability=dynamic" | "--capability=none" => {
                if capable.replace(arg == "--capability=dynamic").is_some() {
                    return Err("duplicate capability");
                }
            }
            "--debugger" => {
                if enable { return Err("duplicate debugger option"); }
                enable = true;
            }
            s if s.starts_with("--debugger-port=") => {
                if port.is_some() { return Err("duplicate port"); }
                let value = &s["--debugger-port=".len()..];
                if value.is_empty() || value.len() > 5 ||
                    !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("invalid port");
                }
                let n: u16 = value.parse().map_err(|_| "invalid port")?;
                if n == 0 { return Err("invalid port"); }
                port = Some(n);
            }
            _ => return Err("unsupported option"),
        }
    }
    let capable = capable.ok_or("missing declared capability")?;
    if port.is_some() && !enable { return Err("port does not activate diagnostics"); }
    if enable && !capable { return Err("stripped build cannot request diagnostics"); }
    if !enable { return Ok(LaunchIntent::Dormant); }
    Ok(match port {
        Some(n) => LaunchIntent::RequestTcpDiagnostics(n),
        None => LaunchIntent::RequestLocalDiagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(args: &[&str]) -> Result<LaunchIntent, &'static str> {
        launch_intent(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }
    #[test]
    fn activation_intent_is_explicit_and_capability_checked() {
        assert_eq!(run(&["--capability=dynamic"]), Ok(LaunchIntent::Dormant));
        assert_eq!(run(&["--capability=none"]), Ok(LaunchIntent::Dormant));
        assert_eq!(run(&["--capability=dynamic", "--debugger"]), Ok(LaunchIntent::RequestLocalDiagnostics));
        for port in ["1", "7420", "65535"] {
            let arg = format!("--debugger-port={port}");
            assert_eq!(run(&["--debugger", &arg, "--capability=dynamic"]),
                Ok(LaunchIntent::RequestTcpDiagnostics(port.parse().unwrap())));
        }
    }
    #[test]
    fn invalid_or_ambiguous_options_fail_closed() {
        for args in [
            vec![], vec!["--debugger"], vec!["--capability=none", "--debugger"],
            vec!["--capability=dynamic", "--debugger-port=7420"],
            vec!["--capability=dynamic", "--debugger", "--debugger"],
            vec!["--capability=none", "--capability=dynamic"],
            vec!["--capability=dynamic", "--debugger", "--debugger-port=1", "--debugger-port=2"],
            vec!["--capability=dynamic", "--debugger-bind=0.0.0.0"],
        ] { assert!(run(&args).is_err()); }
        for port in ["", "0", "65536", "-1", "+1", "1.0", " 1", "123456", "abc"] {
            assert!(run(&["--capability=dynamic", "--debugger", &format!("--debugger-port={port}")]).is_err());
        }
    }
}
