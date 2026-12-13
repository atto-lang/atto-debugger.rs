//! Measure probe-path cost: disarmed guard, armed + interpreted predicate,
//! armed + compiled-tier predicate. `cargo run --release -p atto-debug-agent --example probe_overhead`
//! Host-only microbenchmark; numbers are indicative, not a qualification.

use atto_debug_agent::{probe, Agent, AgentConfig};
use atto_debug_proto::*;
use std::hint::black_box;
use std::time::Instant;

fn main() {
    let site = SiteDecl { ordinal: 0, semantic_id: "s".into(), kind: SiteKind::FnEntry, symbol: "Svc.call".into(), file: "s.atto".into(), line: 1,
        fields: vec![FieldDecl { name: "attempt".into(), ty: FieldTy::Int }, FieldDecl { name: "msg".into(), ty: FieldTy::Str }] };
    let agent = Agent::new(AgentConfig::new(BuildIdentity::default(), vec![site.clone()]));
    let ctx = RequestCtx { user: Some("u1".into()), tenant: Some("acme".into()), ..Default::default() };
    let n = 20_000_000u64;

    let t = Instant::now();
    for i in 0..n { probe!(agent, black_box(0), &ctx, [black_box(i as i64), "Timeout"]); }
    let disarmed = t.elapsed().as_nanos() as f64 / n as f64;

    let t = Instant::now();
    let mut acc = 0i64;
    for i in 0..n { acc = acc.wrapping_add(black_box(i as i64)); }
    black_box(acc);
    let baseline = t.elapsed().as_nanos() as f64 / n as f64;

    // Exercise the program tiers directly (agent sessions need a transport).
    let pred = "attempt >= 3 && starts_with(msg, \"Time\") && ctx.tenant == \"acme\"";
    let prog = Program::predicate(pred, &site).unwrap();
    let compiled = prog.compile_tier();
    let m = 5_000_000u64;
    let fields_for = |i: u64| [Value::Int((i % 7) as i64), Value::Str("Timeout")];
    let t = Instant::now();
    let mut hits = 0u64;
    for i in 0..m { let f = fields_for(black_box(i)); if prog.eval_interpreted(&Env { fields: &f, ctx: &ctx }).truthy() { hits += 1; } }
    let interp = t.elapsed().as_nanos() as f64 / m as f64;
    let t = Instant::now();
    let mut hits2 = 0u64;
    for i in 0..m { let f = fields_for(black_box(i)); if compiled.eval(&Env { fields: &f, ctx: &ctx }).truthy() { hits2 += 1; } }
    let comp = t.elapsed().as_nanos() as f64 / m as f64;
    assert_eq!(hits, hits2);

    println!("loop baseline              {baseline:6.2} ns/iter");
    println!("disarmed probe! guard      {disarmed:6.2} ns/iter (includes loop)");
    println!("predicate, interpreted     {interp:6.2} ns/eval");
    println!("predicate, compiled tier   {comp:6.2} ns/eval  ({:.1}x)", interp / comp);
    agent.shutdown();
}
