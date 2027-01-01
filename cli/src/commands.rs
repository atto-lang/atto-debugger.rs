//! The debugger command language, shared by the REPL, `-c`, fleet mode, the
//! web console and the MCP server so every surface means the same thing.
//!
//! ```text
//! trace fn:Pool.* where attempt >= 3 && ctx.tenant == "acme" cohort pct:5 ttl 120
//! log kind:actor.send "send {msg} to {to_supervisor} for {ctx.user}" level warn
//! count kind:supervisor.restart
//! boundaries on            # arm supervisor/actor boundary monitoring
//! boundaries               # read the boundary report
//! jit on threshold 0       # flip the compiled-tier switch, promote immediately
//! ```

use atto_debug_proto::{Action, Cohort, OnDetach, PatchSpec, Request, SiteKind, SiteSelector};

#[derive(Debug)]
pub enum Breakpoint { Arm(String, u32), Inspect, Resume, Clear }

#[derive(Debug)]
pub enum Cmd {
    Control(Breakpoint),
    Req(Request),
    Resolve(String, u32),
    Follow(std::time::Duration),
    Sleep(std::time::Duration),
    Help,
    Quit,
}

pub const HELP: &str = "\
commands:
  info                                 build identity, jit state, armed sites
  break FILE LINE                      arm one exact site on an enrolled runtime
  stopped | resume | clear-break       inspect, resume or cancel your one-shot stop
  resolve FILE LINE                    find exact breakpoint candidates on each attached build
  sites [SELECTOR]                     list probe sites (#N, id:X, fn:GLOB, kind:K, file:GLOB)
  trace SELECTOR[,SELECTOR] [OPTS]     emit events with the site's declared fields
  log SELECTOR \"TEMPLATE\" [level L] [OPTS]  add a log statement at runtime ({field}, {ctx.user})
  count SELECTOR [OPTS]                count matches only
  boundaries on [ttl S] | boundaries   supervisor/actor boundary monitor and report
  tree                                 actors and supervisors
  patches | rm ID | rm all             list / remove patches
  jit on [threshold N] | jit off       flip compiled probe tier (threshold 0 = now)
  events [N] | follow [SECS]           recent events / stream for SECS (default 30)
  sleep SECS | ping | detach | quit
OPTS: where EXPR  cohort SPEC  ttl SECS  rate N  sample N  max N  id NAME  salt N  keep
cohort SPEC: all | pct:5 | users:a,b | tenants:acme | actor:Worker | sup:/root/db | tag:k=v  (join with +)
";

const OPT_WORDS: [&str; 10] = ["where", "cohort", "ttl", "rate", "sample", "max", "id", "salt", "keep", "level"];

/// Shell-like split (`"..."` keeps spaces, `\\"` escapes). Returns each token's raw text (quotes intact), so
/// probe expressions keep their string literals.
pub fn split_raw(line: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let (mut raw, mut cur) = (String::new(), String::new());
    let mut in_q = false;
    let mut has = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if in_q => match chars.next() {
                Some(n) => { raw.push('\\'); raw.push(n); if n != '"' && n != '\\' { cur.push('\\'); } cur.push(n) }
                None => return Err("dangling escape".into()),
            },
            '"' => { in_q = !in_q; has = true; raw.push('"'); }
            c if c.is_whitespace() && !in_q => {
                if has || !cur.is_empty() { out.push((std::mem::take(&mut raw), std::mem::take(&mut cur))); has = false; }
            }
            c => { cur.push(c); raw.push(c); }
        }
    }
    if in_q { return Err("unterminated quote".into()); }
    if has || !cur.is_empty() { out.push((raw, cur)); }
    Ok(out)
}

pub fn parse(line: &str) -> Result<Cmd, String> {
    let toks = split_raw(line)?;
    let words: Vec<&str> = toks.iter().map(|(_, u)| u.as_str()).collect();
    let raws: Vec<&str> = toks.iter().map(|(r, _)| r.as_str()).collect();
    // Raw tokens aligned with `rest` slices below: same length as `words`.
    let raw_tail = |rest: &[&str]| -> Vec<String> { raws[raws.len() - rest.len()..].iter().map(|s| s.to_string()).collect() };
    let num = |s: Option<&&str>, what: &str| -> Result<u64, String> {
        s.ok_or(format!("{what} needs a number"))?.parse::<u64>().map_err(|_| format!("bad {what}"))
    };
    if let ["resolve" | "break", file, source_line] = words.as_slice() {
        let line = source_line.parse::<u32>().map_err(|_| "invalid source line")?;
        if line == 0 || file.is_empty() || file.len() > 4096 { return Err("expected FILE LINE".into()); }
        if words[0] == "break" { return Ok(Cmd::Control(Breakpoint::Arm((*file).into(), line))); }
        return Ok(Cmd::Resolve((*file).to_string(), line));
    }
    Ok(Cmd::Req(match words.as_slice() {
        [] | ["help"] | ["?"] => return Ok(Cmd::Help),
        ["quit"] | ["exit"] | ["q"] => return Ok(Cmd::Quit),
        ["follow"] => return Ok(Cmd::Follow(std::time::Duration::from_secs(30))),
        ["follow", n] => return Ok(Cmd::Follow(std::time::Duration::from_secs(num(Some(n), "seconds")?))),
        ["sleep", n] => return Ok(Cmd::Sleep(std::time::Duration::from_millis((n.parse::<f64>().map_err(|_| "bad seconds")? * 1000.0) as u64))),
        ["stopped"] => return Ok(Cmd::Control(Breakpoint::Inspect)),
        ["resume"] => return Ok(Cmd::Control(Breakpoint::Resume)),
        ["clear-break"] => return Ok(Cmd::Control(Breakpoint::Clear)),
        ["info"] => Request::Info,
        ["sites"] => Request::Sites { filter: None, limit: 200 },
        ["sites", sel] => Request::Sites { filter: Some(SiteSelector::parse(sel)?), limit: 200 },
        ["patches"] => Request::Patches,
        ["rm", "all"] => Request::Remove { patch_id: None },
        ["rm", id] => Request::Remove { patch_id: Some(id.to_string()) },
        ["jit", "off"] => Request::SetJit { enabled: false, threshold: None },
        ["jit", "on"] => Request::SetJit { enabled: true, threshold: None },
        ["jit", "on", "threshold", n] => Request::SetJit { enabled: true, threshold: Some(num(Some(n), "threshold")?) },
        ["events"] => Request::Poll { after_seq: 0, max: 50, wait_ms: 0 },
        ["events", n] => Request::Poll { after_seq: 0, max: num(Some(n), "count")? as usize, wait_ms: 0 },
        ["tree"] => Request::Tree,
        ["boundaries"] => Request::Boundaries,
        ["boundaries", "on", rest @ ..] => {
            let mut p = boundary_patch();
            apply_opts(&mut p, rest, &raw_tail(rest))?;
            Request::Apply { patch: p }
        }
        ["boundaries", "off"] => Request::Remove { patch_id: Some("boundary".into()) },
        ["ping"] => Request::Ping,
        ["detach"] => Request::Detach,
        ["trace", sel, rest @ ..] => {
            let mut p = PatchSpec::new(selectors(sel)?, Action::Trace);
            apply_opts(&mut p, rest, &raw_tail(rest))?;
            Request::Apply { patch: p }
        }
        ["count", sel, rest @ ..] => {
            let mut p = PatchSpec::new(selectors(sel)?, Action::Count);
            apply_opts(&mut p, rest, &raw_tail(rest))?;
            Request::Apply { patch: p }
        }
        ["log", sel, template, rest @ ..] => {
            let mut p = PatchSpec::new(selectors(sel)?, Action::Log { template: template.to_string(), level: "info".into() });
            apply_opts(&mut p, rest, &raw_tail(rest))?;
            Request::Apply { patch: p }
        }
        [w, ..] => return Err(format!("unknown or incomplete command `{w}` (try `help`)")),
    }))
}

pub fn boundary_patch() -> PatchSpec {
    let sites = [SiteKind::ActorSpawn, SiteKind::ActorExit, SiteKind::ActorSend, SiteKind::ActorReceive,
        SiteKind::SupervisorRestart, SiteKind::SupervisorEscalate, SiteKind::BoundaryCross]
        .into_iter().map(SiteSelector::Kind).collect();
    let mut p = PatchSpec::new(sites, Action::Boundary);
    p.id = Some("boundary".into());
    p.rate_per_sec = atto_debug_proto::wire::MAX_RATE_PER_SEC;
    p.ttl_secs = 600;
    p
}

fn selectors(s: &str) -> Result<Vec<SiteSelector>, String> {
    s.split(',').filter(|x| !x.is_empty()).map(SiteSelector::parse).collect()
}

fn apply_opts(p: &mut PatchSpec, mut rest: &[&str], raw: &[String]) -> Result<(), String> {
    while let Some((k, tail)) = rest.split_first() {
        let raw_tail = &raw[raw.len() - tail.len()..];
        let val = |i: usize| tail.get(i).copied().ok_or_else(|| format!("`{k}` needs a value"));
        let n = |i: usize| -> Result<u64, String> { val(i)?.parse::<u64>().map_err(|_| format!("bad value for `{k}`")) };
        rest = match *k {
            "where" => {
                let end = tail.iter().position(|w| OPT_WORDS.contains(w)).unwrap_or(tail.len());
                if end == 0 { return Err("`where` needs an expression".into()); }
                let expr = raw_tail[..end].join(" ");
                // A single fully quoted token is the whole expression.
                p.when = Some(if end == 1 && tail[0] != raw_tail[0] && raw_tail[0].starts_with('"') && raw_tail[0].ends_with('"') {
                    tail[0].to_string()
                } else { expr });
                &tail[end..]
            }
            "cohort" => { p.cohort = Cohort::parse(val(0)?)?; &tail[1..] }
            "ttl" => { p.ttl_secs = n(0)?; &tail[1..] }
            "rate" => { p.rate_per_sec = u32::try_from(n(0)?).map_err(|_| "rate too large")?; &tail[1..] }
            "sample" => { p.sample_every = u32::try_from(n(0)?).map_err(|_| "sample too large")?; &tail[1..] }
            "max" => { p.max_events = n(0)?; &tail[1..] }
            "salt" => { p.salt = n(0)?; &tail[1..] }
            "id" => { p.id = Some(val(0)?.to_string()); &tail[1..] }
            "keep" => { p.on_detach = OnDetach::Keep; tail }
            "level" => {
                match &mut p.action { Action::Log { level, .. } => *level = val(0)?.to_string(), _ => return Err("`level` only applies to `log`".into()) }
                &tail[1..]
            }
            other => return Err(format!("unknown option `{other}`")),
        };
    }
    p.validate()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_trace_with_where_and_cohort() {
        let Cmd::Req(Request::Apply { patch }) = parse(r#"trace fn:Pool.*,kind:actor.send where attempt >= 3 && ctx.tenant == "acme" cohort pct:5 ttl 60 keep"#).unwrap() else { panic!() };
        assert_eq!(patch.sites.len(), 2);
        assert_eq!(patch.when.as_deref(), Some(r#"attempt >= 3 && ctx.tenant == "acme""#));
        assert_eq!(patch.ttl_secs, 60);
        assert_eq!(patch.on_detach, OnDetach::Keep);
        assert_eq!(patch.cohort, Cohort::Percent { basis_points: 500 });
    }
    #[test]
    fn where_keeps_string_literals_quoted() {
        let Cmd::Req(Request::Apply { patch }) = parse(r#"trace #1 where "ctx.tenant == \"acme\"" ttl 5"#).unwrap() else { panic!() };
        assert_eq!(patch.when.as_deref(), Some(r#"ctx.tenant == "acme""#));
    }
    #[test]
    fn parses_log_and_rejects_garbage() {
        let Cmd::Req(Request::Apply { patch }) = parse(r#"log kind:actor.send "to {to_supervisor}" level warn"#).unwrap() else { panic!() };
        assert!(matches!(patch.action, Action::Log { ref level, .. } if level == "warn"));
        assert!(parse("trace").is_err());
        assert!(parse("trace #1 ttl").is_err());
        assert!(parse("trace #1 bogus 3").is_err());
        assert!(parse("count #1 level warn").is_err());
        assert!(matches!(parse("jit on threshold 0").unwrap(), Cmd::Req(Request::SetJit { enabled: true, threshold: Some(0) })));
    }
}
