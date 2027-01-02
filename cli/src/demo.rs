//! `atto-debug demo-target`: a simulated Atto actor runtime that embeds the
//! agent exactly as compiler-generated code would. Used by the integration
//! tests and to try the debugger without a compiler integration.
//!
//! Supervisor tree:
//!   /root/http/pool   Worker x4      (handles requests, queries the DB)
//!   /root/db          DbConn x2      (fails ~2%; bursts cause restart storms)
//!   /root/cache       Cache x1
//! Worker -> DbConn and Worker -> Cache messages cross supervisor boundaries.

use atto_debug_agent::{probe, transport, Agent, AgentConfig};
use atto_debug_proto::{ActorInfo, BuildIdentity, FieldDecl, FieldTy, RequestCtx, SiteDecl, SiteKind};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const ACCEPT: u32 = 0;
pub const SPAWN: u32 = 1;
pub const QUERY_DB: u32 = 2;
pub const DB_HANDLE: u32 = 3;
pub const DB_CRASH: u32 = 4;
pub const DB_RESTART: u32 = 5;
pub const DB_ESCALATE: u32 = 6;
pub const RESPOND: u32 = 7;
pub const TO_CACHE: u32 = 8;

fn f(name: &str, ty: FieldTy) -> FieldDecl { FieldDecl { name: name.into(), ty } }

pub fn sites() -> Vec<SiteDecl> {
    use FieldTy::*;
    let s = |ordinal, kind, symbol: &str, line, fields| SiteDecl {
        ordinal, semantic_id: format!("demo.atto::{symbol}@{line}"), kind, symbol: symbol.into(), file: "demo/server.atto".into(), line, fields,
    };
    vec![
        s(ACCEPT, SiteKind::FnEntry, "Acceptor.accept", 12, vec![f("path", Str)]),
        s(SPAWN, SiteKind::ActorSpawn, "Supervisor.spawn", 30, vec![f("actor_id", Int), f("actor_type", Str), f("supervisor", Str)]),
        s(QUERY_DB, SiteKind::ActorSend, "Worker.query_db", 48, vec![f("msg", Str), f("to_actor_type", Str), f("to_supervisor", Str), f("attempt", Int)]),
        s(DB_HANDLE, SiteKind::ActorReceive, "DbConn.handle", 71, vec![f("msg", Str), f("latency_us", Int)]),
        s(DB_CRASH, SiteKind::ActorExit, "DbConn.crash", 80, vec![f("actor_id", Int), f("reason", Str)]),
        s(DB_RESTART, SiteKind::SupervisorRestart, "DbSupervisor.restart", 95, vec![f("actor_id", Int), f("actor_type", Str), f("supervisor", Str), f("reason", Str)]),
        s(DB_ESCALATE, SiteKind::SupervisorEscalate, "DbSupervisor.escalate", 104, vec![f("supervisor", Str), f("actor_type", Str), f("reason", Str)]),
        s(RESPOND, SiteKind::FnExit, "Worker.respond", 58, vec![f("status", Int), f("latency_us", Int)]),
        s(TO_CACHE, SiteKind::BoundaryCross, "Worker.cache_put", 52, vec![f("msg", Str), f("to_actor_type", Str), f("to_supervisor", Str)]),
    ]
}

pub struct DemoOpts {
    pub listen: Option<String>,
    pub instance: String,
    pub workers: usize,
    pub rate: u64,
    pub duration: Option<Duration>,
    pub token: Option<String>,
    pub storm_every: u64,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn below(&mut self, n: u64) -> u64 { self.next() % n }
}

pub fn run(opts: DemoOpts) -> Result<(), String> {
    let boot = format!("{:x}-{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() & 0xffff_ffff);
    let build = BuildIdentity {
        compiler: "demo-target (simulated attoc output)".into(),
        static_manifest_sha256: {
            let m = format!("{:?}", sites());
            (0..4).map(|i| format!("{:016x}", atto_debug_proto::cohort::stable_hash(m.as_bytes(), i))).collect()
        },
        profile: "sealed-aot".into(),
        instance: opts.instance.clone(),
        boot_id: boot,
        pid: std::process::id(),
    };
    let mut cfg = AgentConfig::new(build, sites());
    cfg.allow_breakpoints = std::env::var("ATTO_DEBUG_BREAK").is_ok_and(|v| v == "1");
    cfg.token = opts.token.clone().or_else(|| std::env::var("ATTO_DEBUG_TOKEN").ok().filter(|t| !t.is_empty()));
    let agent = Agent::new(cfg);

    // Real supervisor table, walked on demand by `tree` queries.
    let table: Arc<Mutex<Vec<ActorInfo>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let t = table.clone();
        agent.set_tree_provider(move || t.lock().unwrap().clone());
    }
    let spawn = |id: u64, ty: &str, sup: &str| {
        table.lock().unwrap().push(ActorInfo { id, actor_type: ty.into(), supervisor: sup.into(), incarnation: 1, restarts: 0, alive: true, last_exit: None });
        let ctx = RequestCtx { supervisor: Some("/root".into()), ..Default::default() };
        probe!(agent, SPAWN, &ctx, [id, ty, sup]);
    };
    for w in 0..opts.workers as u64 { spawn(100 + w, "Worker", "/root/http/pool"); }
    spawn(200, "DbConn", "/root/db");
    spawn(201, "DbConn", "/root/db");
    spawn(300, "Cache", "/root/cache");

    let endpoint = match opts.listen.clone().or_else(|| std::env::var("ATTO_DEBUG").ok().filter(|s| !s.is_empty())) {
        Some(s) => transport::Endpoint::parse(&s)?,
        None => transport::Endpoint::Tcp("127.0.0.1:0".into()),
    };
    let serving = if endpoint == transport::Endpoint::Off { None } else { Some(transport::serve(&agent, &endpoint).map_err(|e| e.to_string())?) };
    if matches!(endpoint, transport::Endpoint::Tcp(_) | transport::Endpoint::Off) || format!("{endpoint:?}").starts_with("Unix") {
        println!("ATTO_DEBUG_LISTENING {}", serving.as_ref().map_or("off", |s| s.endpoint.as_str()));
        let _ = std::io::stdout().flush();
    }

    let start = Instant::now();
    let served = Arc::new(AtomicU64::new(0));
    let restarts = Arc::new(Mutex::new(Vec::<Instant>::new()));
    std::thread::scope(|s| {
        for w in 0..opts.workers as u64 {
            let (agent, table, served, restarts) = (agent.clone(), table.clone(), served.clone(), restarts.clone());
            let opts = &opts;
            s.spawn(move || {
                let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ ((w + 1) * 0x1000_0001));
                let tenants = ["acme", "globex", "initech"];
                let period = Duration::from_nanos(1_000_000_000 / opts.rate.max(1));
                let mut n = 0u64;
                loop {
                    if opts.duration.is_some_and(|d| start.elapsed() >= d) { return; }
                    n += 1;
                    let user = format!("u{}", rng.below(100));
                    let ctx = RequestCtx {
                        user: Some(user), tenant: Some(tenants[rng.below(3) as usize].into()), request: Some(format!("r{w}-{n}")),
                        actor: Some("Worker".into()), actor_id: Some(100 + w), supervisor: Some("/root/http/pool".into()),
                        tags: if rng.below(10) == 0 { vec![("canary".into(), "1".into())] } else { vec![] },
                    };
                    let path = ["/orders", "/users", "/search"][rng.below(3) as usize];
                    probe!(agent, ACCEPT, &ctx, [path]);
                    let t0 = Instant::now();
                    let mut status = 200i64;
                    for attempt in 1..=3i64 {
                        let msg = if path == "/search" { "Query(search)" } else { "Query(select)" };
                        probe!(agent, QUERY_DB, &ctx, [msg, "DbConn", "/root/db", attempt]);
                        let conn = 200 + rng.below(2);
                        let db_ctx = RequestCtx { actor: Some("DbConn".into()), actor_id: Some(conn), supervisor: Some("/root/db".into()), ..ctx.clone() };
                        let latency = 50 + rng.below(400) as i64;
                        probe!(agent, DB_HANDLE, &db_ctx, [msg, latency]);
                        let storm = opts.storm_every > 0 && n % opts.storm_every == 0 && w == 0;
                        if rng.below(50) == 0 || storm {
                            let reason = if storm { "Timeout(pool exhausted)" } else { "ConnectionReset" };
                            probe!(agent, DB_CRASH, &db_ctx, [conn, reason]);
                            let sup_ctx = RequestCtx { actor: Some("DbSupervisor".into()), supervisor: Some("/root/db".into()), ..Default::default() };
                            {
                                let mut t = table.lock().unwrap();
                                if let Some(a) = t.iter_mut().find(|a| a.id == conn) { a.restarts += 1; a.incarnation += 1; a.last_exit = Some(reason.into()); }
                            }
                            probe!(agent, DB_RESTART, &sup_ctx, [conn, "DbConn", "/root/db", reason]);
                            let mut r = restarts.lock().unwrap();
                            r.push(Instant::now());
                            r.retain(|t| t.elapsed() < Duration::from_secs(1));
                            if r.len() >= 20 {
                                r.clear();
                                probe!(agent, DB_ESCALATE, &sup_ctx, ["/root/db", "DbConn", "max restarts (20/1s) exceeded"]);
                            }
                            status = 503;
                            continue;
                        }
                        status = 200;
                        break;
                    }
                    if status == 200 && rng.below(4) == 0 {
                        probe!(agent, TO_CACHE, &ctx, ["Put(result)", "Cache", "/root/cache"]);
                    }
                    probe!(agent, RESPOND, &ctx, [status, t0.elapsed().as_micros() as i64]);
                    served.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(period);
                }
            });
        }
    });
    eprintln!("demo-target {} served {} requests", opts.instance, served.load(Ordering::Relaxed));
    Ok(())
}
