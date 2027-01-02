//! The debugger command language, shared by the REPL, `-c`, fleet mode, the
//! web console and the MCP server so every surface means the same thing.
//!
//! ```text
//! trace fn:Pool.* where attempt >= 3 && ctx.tenant == "acme" cohort pct:5 ttl 120
//! log kind:actor.send "send {msg} to {to_supervisor} for {ctx.user}" level warn
//! count kind:supervisor.restart
//! break shop.atto:12 where subtotal > 100 hold 60
//! boundaries on            # arm supervisor/actor boundary monitoring
//! boundaries               # read the boundary report
//! jit on threshold 0       # flip the compiled-tier switch, promote immediately
//! ```

use atto_debug_proto::{Action, Cohort, OnDetach, PatchSpec, Request, SiteKind, SiteSelector, StepMode, DEFAULT_HOLD_MS};

#[derive(Debug)]
pub enum Cmd {
    Req(Request),
    /// One held thread. The instance is needed only when several are attached.
    Held { instance: Option<String>, req: Request },
    Resolve(String, u32),
    Follow(std::time::Duration),
    Sleep(std::time::Duration),
    Help,
    Quit,
}

pub const HELP: &str = "\
commands:
  info                                 build identity, jit state, armed sites
  sites [SELECTOR]                     list probe sites (#N, FILE:LINE, id:X, fn:GLOB, kind:K, file:GLOB)
  resolve FILE LINE                    find exact breakpoint candidates on each attached build
  trace SELECTOR[,SELECTOR] [OPTS]     emit events with the site's declared fields
  log SELECTOR \"TEMPLATE\" [level L] [OPTS]  add a log statement at runtime ({field}, {ctx.user})
  count SELECTOR [OPTS]                count matches only
  break SELECTOR [hold S] [OPTS]       hold the thread that gets there (FILE:LINE, fn:GLOB); off after S seconds (default 30)
  stops                                threads held now, with their variables and call stack
  resume [ID]                          let held threads run on (all without ID)
  step ID [into|over|out]              run to the next statement (default over)
  eval ID EXPR                         read-only expression over a held thread's variables
  boundaries on [ttl S] | boundaries   supervisor/actor boundary monitor and report
  tree                                 actors and supervisors
  patches | rm ID | rm all             list / remove patches
  jit on [threshold N] | jit off       flip compiled probe tier (threshold 0 = now)
  events [N] | follow [SECS]           recent events / stream for SECS (default 30)
  sleep SECS | ping | detach | quit
OPTS: where EXPR  cohort SPEC  ttl SECS  rate N  sample N  max N  id NAME  salt N  keep
ID: a stop id, or INSTANCE/ID when several instances are attached
cohort SPEC: all | pct:5 | users:a,b | tenants:acme | actor:Worker | sup:/root/db | tag:k=v  (join with +)
";

const OPT_WORDS: [&str; 11] = ["where", "hold", "cohort", "ttl", "rate", "sample", "max", "id", "salt", "keep", "level"];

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
    if let Some(held) = held_command(&words, &raws)? { return Ok(held); }
    if let ["resolve", file, source_line] = words.as_slice() {
        let line = source_line.parse::<u32>().map_err(|_| "invalid source line")?;
        if line == 0 || file.is_empty() || file.len() > 4096 { return Err("expected FILE LINE".into()); }
        return Ok(Cmd::Resolve((*file).to_string(), line));
    }
    Ok(Cmd::Req(match words.as_slice() {
        [] | ["help"] | ["?"] => return Ok(Cmd::Help),
        ["quit"] | ["exit"] | ["q"] => return Ok(Cmd::Quit),
        ["follow"] => return Ok(Cmd::Follow(std::time::Duration::from_secs(30))),
        ["follow", n] => return Ok(Cmd::Follow(std::time::Duration::from_secs(num(Some(n), "seconds")?))),
        ["sleep", n] => return Ok(Cmd::Sleep(std::time::Duration::from_millis((n.parse::<f64>().map_err(|_| "bad seconds")? * 1000.0) as u64))),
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
        ["stops"] => Request::Stops { after_id: 0, wait_ms: 0 },
        ["resume"] | ["resume", "all"] => Request::Resume { stop_id: None },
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
        ["break", sel, rest @ ..] => {
            let mut p = PatchSpec::new(selectors(sel)?, Action::Break { hold_ms: DEFAULT_HOLD_MS });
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

/// How long `step` waits for the thread to reach its next statement.
pub const STEP_WAIT_MS: u64 = 3_000;

/// `ID` or `INSTANCE/ID`.
pub fn stop_ref(s: &str) -> Result<(Option<String>, u64), String> {
    let (instance, id) = s.rsplit_once('/').map_or((None, s), |(i, id)| (Some(i.to_string()), id));
    Ok((instance, id.parse().map_err(|_| format!("`{s}` is not a stop id (see `stops`)"))?))
}

fn held_command(words: &[&str], raws: &[&str]) -> Result<Option<Cmd>, String> {
    let (stop, make): (&str, Box<dyn Fn(u64) -> Request>) = match words {
        ["resume", id] if *id != "all" => (id, Box::new(|id| Request::Resume { stop_id: Some(id) })),
        ["step", id] => (id, Box::new(|stop_id| Request::Step { stop_id, mode: StepMode::Over, wait_ms: STEP_WAIT_MS })),
        ["step", id, mode] => {
            let mode = StepMode::parse(mode).ok_or("step into, over or out")?;
            (id, Box::new(move |stop_id| Request::Step { stop_id, mode, wait_ms: STEP_WAIT_MS }))
        }
        ["eval", id, _, ..] => {
            let expression = raws[2..].join(" ");
            (id, Box::new(move |stop_id| Request::Evaluate { stop_id, expression: expression.clone() }))
        }
        _ => return Ok(None),
    };
    let (instance, id) = stop_ref(stop)?;
    Ok(Some(Cmd::Held { instance, req: make(id) }))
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
            "hold" => {
                let ms = n(0)?.saturating_mul(1000);
                match &mut p.action { Action::Break { hold_ms } => *hold_ms = ms, _ => return Err("`hold` only applies to `break`".into()) }
                &tail[1..]
            }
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
    fn parses_breakpoints_and_held_thread_commands() {
        let Cmd::Req(Request::Apply { patch }) = parse("break shop.atto:12 where subtotal > 100 && member hold 60 ttl 90").unwrap() else { panic!() };
        assert_eq!(patch.sites, [SiteSelector::Line { file: "shop.atto".into(), line: 12 }]);
        assert_eq!(patch.action, Action::Break { hold_ms: 60_000 });
        assert_eq!((patch.when.as_deref(), patch.ttl_secs), (Some("subtotal > 100 && member"), 90));
        for bad in ["break", "break a.atto:1 keep", "break a.atto:1 hold 9999", "trace a.atto:1 hold 3", "step 1 sideways", "step x", "resume a/b"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(matches!(parse("resume").unwrap(), Cmd::Req(Request::Resume { stop_id: None })));
        assert!(matches!(parse("resume web-1/3").unwrap(), Cmd::Held { instance: Some(ref i), req: Request::Resume { stop_id: Some(3) } } if i == "web-1"));
        assert!(matches!(parse("step 4").unwrap(), Cmd::Held { instance: None, req: Request::Step { stop_id: 4, mode: StepMode::Over, .. } }));
        assert!(matches!(parse(r#"eval 4 ctx.user == "a b""#).unwrap(), Cmd::Held { req: Request::Evaluate { ref expression, .. }, .. } if expression == r#"ctx.user == "a b""#));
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
